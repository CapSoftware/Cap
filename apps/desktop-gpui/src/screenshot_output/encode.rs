//! Pixels to a saved file: the optional 1x scale, sRGB conversion and 1px
//! border, then the encode in the chosen format (PNG, JPEG or WebP) with the
//! file's resolution and colour profile. Pure CPU work; callers run it off the
//! main thread.

use std::sync::Arc;

use cap_gpui_kernels::image_meta::{self, ImageMeta};
use image::RgbaImage;

use super::settings::FileFormat;

/// The border colour: black at about 15%, so it reads as a hairline on light
/// and dark backgrounds alike.
pub const BORDER_RGBA: [u8; 4] = [0, 0, 0, 38];

pub fn scaled_size(width: u32, height: u32, scale: f64) -> (u32, u32) {
    if !(scale.is_finite() && scale > 1.0) {
        return (width, height);
    }
    (
        ((f64::from(width) / scale).round() as u32).max(1),
        ((f64::from(height) / scale).round() as u32).max(1),
    )
}

pub fn scale_to_1x(image: RgbaImage, scale: f64) -> RgbaImage {
    let (width, height) = scaled_size(image.width(), image.height(), scale);
    if (width, height) == image.dimensions() {
        return image;
    }
    cap_gpui_kernels::thumbnail::resize_lanczos3(&image, width, height)
}

pub fn add_border(image: &RgbaImage) -> RgbaImage {
    let (width, height) = image.dimensions();
    let mut out = RgbaImage::new(width + 2, height + 2);
    let width = width as usize;
    let stride = width + 2;
    let pixels = out.as_flat_samples_mut().samples.as_chunks_mut::<4>().0;
    let (top, rest) = pixels.split_at_mut(stride);
    let (middle, bottom) = rest.split_at_mut(height as usize * stride);
    top.fill(BORDER_RGBA);
    bottom.fill(BORDER_RGBA);
    let source = image.as_raw().as_chunks::<4>().0;
    for (y, row) in middle.chunks_exact_mut(stride).enumerate() {
        row[0] = BORDER_RGBA;
        row[1..width + 1].copy_from_slice(&source[y * width..(y + 1) * width]);
        row[width + 1] = BORDER_RGBA;
    }
    out
}

pub fn is_opaque(image: &RgbaImage) -> bool {
    cap_gpui_kernels::screenshot::is_opaque(image.as_raw())
}

/// Whether `png` is an 8-bit RGB PNG (IHDR bit depth 8, colour type 2): the
/// shape of a capture's own PNG, and what [`encode`] writes for an opaque
/// image.
pub fn is_rgb8_png(png: &[u8]) -> bool {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    png.len() >= 33
        && png.starts_with(SIGNATURE)
        && &png[12..16] == b"IHDR"
        && png[24] == 8
        && png[25] == 2
}

/// The clipboard's image flavour: RGB when every pixel is opaque (the same
/// picture in three quarters of the bytes), RGBA otherwise.
pub fn clipboard_png(image: &RgbaImage, meta: &ImageMeta) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    cap_gpui_kernels::png::write_capture(
        &mut bytes,
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|error| error.to_string())?;
    Ok(image_meta::tag_png(bytes, meta))
}

pub fn encode(
    image: &RgbaImage,
    format: FileFormat,
    jpeg_quality: u8,
    meta: &ImageMeta,
) -> Result<Vec<u8>, String> {
    let (width, height) = image.dimensions();
    match format {
        FileFormat::Png => clipboard_png(image, meta),
        FileFormat::Jpeg => {
            let rgb = cap_gpui_kernels::codec::flatten_rgba_to_rgb_over_white(image.as_raw());
            cap_gpui_kernels::codec::encode_jpeg_rgb(&rgb, width, height, jpeg_quality)
                .map(|jpeg| image_meta::tag_jpeg(jpeg, meta))
                .map_err(|error| error.to_string())
        }
        FileFormat::WebP => {
            let mut bytes = Vec::new();
            let encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut bytes);
            if is_opaque(image) {
                let rgb = cap_gpui_kernels::codec::rgba_to_rgb(image.as_raw());
                image::ImageEncoder::write_image(
                    encoder,
                    &rgb,
                    width,
                    height,
                    image::ExtendedColorType::Rgb8,
                )
            } else {
                image::ImageEncoder::write_image(
                    encoder,
                    image.as_raw(),
                    width,
                    height,
                    image::ExtendedColorType::Rgba8,
                )
            }
            .map_err(|error| error.to_string())?;
            Ok(image_meta::tag_webp(bytes, meta))
        }
    }
}

pub fn srgb_conversion_available() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

/// The colour profile of the display `display_id` names, as an ICC profile:
/// what a capture's pixels are in until the sRGB option converts them. `None`
/// off macOS, where the capture file stays untagged, or when the display is
/// gone.
pub fn display_profile(display_id: Option<&str>) -> Option<Arc<[u8]>> {
    #[cfg(target_os = "macos")]
    {
        mac::display_profile(display_id?.parse().ok()?).map(Arc::from)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = display_id;
        None
    }
}

/// Converts pixels from the capturing display's colour profile to sRGB, on
/// macOS and on an X11 desktop that publishes the display's profile. Pixels
/// with no such profile are sRGB already and stay as they are; a failed
/// conversion keeps the pixels as they were.
#[cfg(test)]
pub fn convert_to_srgb(image: RgbaImage, display_id: Option<&str>) -> RgbaImage {
    try_convert_to_srgb(image, display_id).unwrap_or_else(|image| image)
}

/// [`convert_to_srgb`], with the pixels back unchanged as the error when the
/// conversion fails, so the file is not tagged sRGB.
#[cfg(test)]
pub fn try_convert_to_srgb(
    image: RgbaImage,
    display_id: Option<&str>,
) -> Result<RgbaImage, RgbaImage> {
    convert_from_profile(image, display_id, None)
}

pub(super) fn convert_from_profile(
    image: RgbaImage,
    display_id: Option<&str>,
    profile: Option<&[u8]>,
) -> Result<RgbaImage, RgbaImage> {
    #[cfg(target_os = "macos")]
    {
        match mac::convert_to_srgb(&image, display_id.and_then(|id| id.parse().ok()), profile) {
            Some(converted) => Ok(converted),
            None => {
                tracing::warn!("sRGB conversion failed; saving the capture's own colours");
                Err(image)
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(profile) = profile {
            return linux::convert_to_srgb(image, profile);
        }
        let Some(profile) = linux::display_profile(display_id) else {
            return Ok(image);
        };
        linux::convert_to_srgb(image, &profile).inspect_err(|_| {
            tracing::warn!("sRGB conversion failed; saving the capture's own colours");
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (display_id, profile);
        Ok(image)
    }
}

/// X11 desktops publish each display's colour profile on the root window:
/// `_ICC_PROFILE` for the first display and `_ICC_PROFILE_<n>` after it, set
/// by colord and the desktop's colour settings. Wayland has no such property
/// for clients, so captures there stay as the compositor drew them.
#[cfg(target_os = "linux")]
mod linux {
    use image::RgbaImage;
    use moxcms::{ColorProfile, Layout, RenderingIntent, TransformOptions};

    pub fn display_profile(display_id: Option<&str>) -> Option<Vec<u8>> {
        if crate::app_windows::uses_wayland() {
            return None;
        }
        root_profile(&atom_name(display_index(display_id)?))
    }

    /// The display a capture was taken on. An image with no display, such as
    /// an imported file, has no display profile to convert from.
    pub(super) fn display_index(display_id: Option<&str>) -> Option<u32> {
        display_id?.parse().ok()
    }

    pub(super) fn atom_name(index: u32) -> String {
        if index == 0 {
            "_ICC_PROFILE".to_string()
        } else {
            format!("_ICC_PROFILE_{index}")
        }
    }

    fn root_profile(name: &str) -> Option<Vec<u8>> {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let atom = conn
            .intern_atom(true, name.as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom;
        if atom == x11rb::NONE {
            return None;
        }
        let reply = conn
            .get_property(false, root, atom, AtomEnum::ANY, 0, u32::MAX / 4)
            .ok()?
            .reply()
            .ok()?;
        (reply.format == 8 && !reply.value.is_empty()).then_some(reply.value)
    }

    /// Converts `image` from the ICC profile `icc` to sRGB. A profile that
    /// moves no primary or grey level by more than one step is sRGB already,
    /// and those pixels come back untouched.
    pub fn convert_to_srgb(image: RgbaImage, icc: &[u8]) -> Result<RgbaImage, RgbaImage> {
        let Ok(source) = ColorProfile::new_from_slice(icc) else {
            return Err(image);
        };
        let options = TransformOptions {
            rendering_intent: RenderingIntent::RelativeColorimetric,
            ..TransformOptions::default()
        };
        let Ok(transform) = source.create_transform_8bit(
            Layout::Rgba,
            &ColorProfile::new_srgb(),
            Layout::Rgba,
            options,
        ) else {
            return Err(image);
        };

        let probe: Vec<u8> = (0..=255u8)
            .flat_map(|v| {
                [
                    [v, 0, 0, 255],
                    [0, v, 0, 255],
                    [0, 0, v, 255],
                    [v, v, v, 255],
                ]
            })
            .flatten()
            .collect();
        let mut probed = vec![0u8; probe.len()];
        if transform.transform(&probe, &mut probed).is_err() {
            return Err(image);
        }
        if probe.iter().zip(&probed).all(|(a, b)| a.abs_diff(*b) <= 1) {
            return Ok(image);
        }

        let (width, height) = image.dimensions();
        let mut out = vec![0u8; image.as_raw().len()];
        if transform.transform(image.as_raw(), &mut out).is_err() {
            return Err(image);
        }
        RgbaImage::from_raw(width, height, out).ok_or(image)
    }
}

#[cfg(target_os = "macos")]
#[allow(non_upper_case_globals)]
mod mac {
    use std::ffi::c_void;

    use image::RgbaImage;

    type CFTypeRef = *const c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    const ALPHA_PREMULTIPLIED_LAST: u32 = 1;
    const ALPHA_LAST: u32 = 3;
    const ALPHA_NONE_SKIP_LAST: u32 = 5;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayCopyColorSpace(display: u32) -> CFTypeRef;
        fn CGColorSpaceCopyICCData(space: CFTypeRef) -> CFTypeRef;
        fn CGColorSpaceCreateWithICCData(data: CFTypeRef) -> CFTypeRef;
        fn CGColorSpaceCreateWithName(name: CFTypeRef) -> CFTypeRef;
        static kCGColorSpaceSRGB: CFTypeRef;
        fn CGDataProviderCreateWithData(
            info: *mut c_void,
            data: *const c_void,
            size: usize,
            release: Option<unsafe extern "C" fn(*mut c_void, *const c_void, usize)>,
        ) -> CFTypeRef;
        fn CGImageCreate(
            width: usize,
            height: usize,
            bits_per_component: usize,
            bits_per_pixel: usize,
            bytes_per_row: usize,
            space: CFTypeRef,
            bitmap_info: u32,
            provider: CFTypeRef,
            decode: *const f64,
            should_interpolate: bool,
            intent: i32,
        ) -> CFTypeRef;
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: CFTypeRef,
            bitmap_info: u32,
        ) -> CFTypeRef;
        fn CGContextDrawImage(context: CFTypeRef, rect: CGRect, image: CFTypeRef);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFDataCreate(allocator: CFTypeRef, data: *const u8, length: isize) -> CFTypeRef;
        fn CFDataGetLength(data: CFTypeRef) -> isize;
        fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
    }

    struct Owned(CFTypeRef);

    impl Owned {
        fn new(value: CFTypeRef) -> Option<Self> {
            (!value.is_null()).then(|| Self(value))
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) };
        }
    }

    /// A CGImage over `image`'s bytes. The bytes must outlive the image; every
    /// caller here releases it before returning.
    fn cg_image(image: &RgbaImage, space: CFTypeRef) -> Option<Owned> {
        let (width, height) = image.dimensions();
        let bytes = image.as_raw();
        let opaque = super::is_opaque(image);
        unsafe {
            let provider = Owned::new(CGDataProviderCreateWithData(
                std::ptr::null_mut(),
                bytes.as_ptr().cast(),
                bytes.len(),
                None,
            ))?;
            Owned::new(CGImageCreate(
                width as usize,
                height as usize,
                8,
                32,
                width as usize * 4,
                space,
                if opaque { ALPHA_NONE_SKIP_LAST } else { ALPHA_LAST },
                provider.0,
                std::ptr::null(),
                false,
                0,
            ))
        }
    }

    pub fn display_profile(display: u32) -> Option<Vec<u8>> {
        unsafe {
            let space = Owned::new(CGDisplayCopyColorSpace(display))?;
            let data = Owned::new(CGColorSpaceCopyICCData(space.0))?;
            let length = usize::try_from(CFDataGetLength(data.0)).ok()?;
            let bytes = CFDataGetBytePtr(data.0);
            (length > 0 && !bytes.is_null())
                .then(|| std::slice::from_raw_parts(bytes, length).to_vec())
        }
    }

    pub fn convert_to_srgb(
        image: &RgbaImage,
        display: Option<u32>,
        profile: Option<&[u8]>,
    ) -> Option<RgbaImage> {
        let (width, height) = image.dimensions();
        let opaque = super::is_opaque(image);
        unsafe {
            let source_space = if let Some(bytes) = profile {
                let data = Owned::new(CFDataCreate(
                    std::ptr::null(),
                    bytes.as_ptr(),
                    bytes.len().try_into().ok()?,
                ))?;
                Owned::new(CGColorSpaceCreateWithICCData(data.0))?
            } else {
                let display = display.unwrap_or_else(|| CGMainDisplayID());
                Owned::new(CGDisplayCopyColorSpace(display))?
            };
            let srgb = Owned::new(CGColorSpaceCreateWithName(kCGColorSpaceSRGB))?;
            let source = cg_image(image, source_space.0)?;

            let mut out = vec![0u8; width as usize * height as usize * 4];
            let context = Owned::new(CGBitmapContextCreate(
                out.as_mut_ptr().cast(),
                width as usize,
                height as usize,
                8,
                width as usize * 4,
                srgb.0,
                if opaque {
                    ALPHA_NONE_SKIP_LAST
                } else {
                    ALPHA_PREMULTIPLIED_LAST
                },
            ))?;
            let rect = CGRect {
                origin: CGPoint { x: 0., y: 0. },
                size: CGSize {
                    width: f64::from(width),
                    height: f64::from(height),
                },
            };
            CGContextDrawImage(context.0, rect, source.0);
            drop(context);

            if opaque {
                for pixel in out.chunks_exact_mut(4) {
                    pixel[3] = 255;
                }
            } else {
                unpremultiply(&mut out);
            }
            RgbaImage::from_raw(width, height, out)
        }
    }

    fn unpremultiply(rgba: &mut [u8]) {
        for pixel in rgba.chunks_exact_mut(4) {
            let alpha = u32::from(pixel[3]);
            if alpha == 0 || alpha == 255 {
                continue;
            }
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }

    #[cfg(test)]
    mod colour_alpha {
        use super::*;
        use std::hint::black_box;
        use std::time::Instant;

        #[test]
        fn shadow_pixels_keep_exact_rounding_across_blocks() {
            let mut bytes = vec![255; 1024 * 3 + 4];
            for (n, pixel) in bytes[1024..2048]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .enumerate()
            {
                pixel.copy_from_slice(&[n as u8, 21, 0, n as u8]);
            }
            bytes[3072..].copy_from_slice(&[20, 30, 40, 63]);
            let before = bytes.clone();
            unpremultiply(&mut bytes);
            for (src, dst) in before
                .as_chunks::<4>()
                .0
                .iter()
                .zip(bytes.as_chunks::<4>().0.iter())
            {
                let a = u32::from(src[3]);
                assert_eq!(src[3], dst[3]);
                for i in 0..3 {
                    let expected = (u32::from(src[i]) * 255 + a / 2)
                        .checked_div(a)
                        .map_or(src[i], |v| v.min(255) as u8);
                    assert_eq!(dst[i], expected);
                }
            }
        }

        #[test]
        #[ignore = "release benchmark"]
        fn benchmark_colour_alpha() {
            for border in [24, 1024] {
                let mut image = image::RgbaImage::from_fn(1920, 1080, |x, y| {
                    if x < border || y < border || x >= 1920 - border || y >= 1080 - border {
                        image::Rgba([0, 0, 0, 95])
                    } else {
                        image::Rgba([66, 70, 44, 255])
                    }
                });
                let mut timings = [std::time::Duration::ZERO; 15];
                for elapsed in &mut timings {
                    let start = Instant::now();
                    for _ in 0..3 {
                        unpremultiply(black_box(image.as_mut()));
                    }
                    *elapsed = start.elapsed();
                }
                timings.sort_unstable();
                eprintln!("{:?}", timings[7] / 3);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(width: u32, height: u32, alpha: u8) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            if (x + y) % 2 == 0 {
                image::Rgba([255, 0, 0, alpha])
            } else {
                image::Rgba([0, 0, 255, alpha])
            }
        })
    }

    #[test]
    fn scaled_screenshots_match_lanczos_with_odd_edges_and_alpha() {
        for (w, h) in [(0, 3), (1, 39), (39, 1), (45, 27), (640, 361)] {
            let mut image = RgbaImage::from_fn(w, h, |x, y| {
                image::Rgba([x as u8, y as u8, (x ^ y) as u8, (x * 7 + y * 3) as u8])
            });
            image.set_transfer_function(image::metadata::CicpTransferCharacteristics::Linear);
            for scale in [1.25, 1.5, 2., 3.] {
                let (width, height) = scaled_size(w, h, scale);
                let expected = image::imageops::resize(
                    &image,
                    width,
                    height,
                    image::imageops::FilterType::Lanczos3,
                );
                let actual = scale_to_1x(image.clone(), scale);
                assert_eq!(actual.color_space(), expected.color_space());
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    #[ignore = "manual screenshot scaling benchmark"]
    fn benchmark_screenshot_1x() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/main-window-expanded.png");
        let image = image::open(path).unwrap().into_rgba8();
        for scale in [1.25, 2.] {
            let (w, h) = scaled_size(image.width(), image.height(), scale);
            let mut samples = [Vec::new(), Vec::new()];
            for trial in 0..11 {
                let mut outputs = Vec::new();
                for index in [trial % 2, 1 - trial % 2] {
                    let input = image.clone();
                    let start = std::time::Instant::now();
                    let result = if index == 0 {
                        image::imageops::resize(&input, w, h, image::imageops::FilterType::Lanczos3)
                    } else {
                        scale_to_1x(input, scale)
                    };
                    samples[index].push(start.elapsed().as_micros());
                    outputs.push(result);
                }
                assert_eq!(outputs[0], outputs[1]);
            }
            let medians = samples.map(|mut values| {
                values.sort_unstable();
                values[5]
            });
            eprintln!("{scale}x to 1x {medians:?} us");
        }
    }

    #[test]
    fn retina_scales_down_by_the_capture_scale() {
        assert_eq!(scaled_size(2880, 1800, 2.0), (1440, 900));
        assert_eq!(scaled_size(3, 3, 2.0), (2, 2));
        assert_eq!(scaled_size(1, 1, 3.0), (1, 1));
        assert_eq!(scaled_size(100, 50, 1.0), (100, 50));
        assert_eq!(scaled_size(100, 50, f64::NAN), (100, 50));
        let scaled = scale_to_1x(checker(40, 20, 255), 2.0);
        assert_eq!(scaled.dimensions(), (20, 10));
        let same = scale_to_1x(checker(40, 20, 255), 1.0);
        assert_eq!(same.dimensions(), (40, 20));
    }

    #[test]
    fn border_grows_the_canvas_and_keeps_the_capture() {
        let image = checker(4, 3, 255);
        let bordered = add_border(&image);
        assert_eq!(bordered.dimensions(), (6, 5));
        assert_eq!(bordered.get_pixel(0, 0).0, BORDER_RGBA);
        assert_eq!(bordered.get_pixel(5, 4).0, BORDER_RGBA);
        assert_eq!(bordered.get_pixel(3, 0).0, BORDER_RGBA);
        for y in 0..3 {
            for x in 0..4 {
                assert_eq!(bordered.get_pixel(x + 1, y + 1), image.get_pixel(x, y));
            }
        }
    }

    #[test]
    fn border_matches_replace_for_transparent_and_narrow_images() {
        for (w, h) in [(0, 0), (0, 7), (5, 0), (1, 1), (1, 33), (65, 1), (37, 25)] {
            let image = RgbaImage::from_fn(w, h, |x, y| {
                image::Rgba((y * w + x).wrapping_mul(2654435761).to_le_bytes())
            });
            let mut expected = RgbaImage::from_pixel(w + 2, h + 2, image::Rgba(BORDER_RGBA));
            image::imageops::replace(&mut expected, &image, 1, 1);
            assert_eq!(add_border(&image), expected);
        }
    }

    #[test]
    fn png_round_trips_and_stays_rgb_when_opaque() {
        let image = checker(8, 6, 255);
        let bytes = encode(&image, FileFormat::Png, 90, &ImageMeta::default()).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(decoded.color(), image::ColorType::Rgb8);
        assert_eq!(decoded.to_rgba8(), image);
    }

    #[test]
    fn png_keeps_alpha() {
        let image = checker(8, 6, 128);
        let bytes = encode(&image, FileFormat::Png, 90, &ImageMeta::default()).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(decoded, image);
    }

    #[test]
    fn srgb_chunk_lands_after_ihdr_and_still_decodes() {
        let image = checker(8, 6, 255);
        let srgb = ImageMeta {
            dpi: None,
            colour: image_meta::Colour::Srgb,
        };
        let bytes = encode(&image, FileFormat::Png, 90, &srgb).unwrap();
        assert_eq!(&bytes[37..41], b"sRGB");
        // The sRGB chunk the option has always written, CRC included.
        assert_eq!(&bytes[33..46], b"\0\0\0\x01sRGB\0\xAE\xCE\x1C\xE9");
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(decoded, image);
    }

    #[test]
    fn every_format_carries_the_resolution_and_profile_over_the_same_pixels() {
        let image = checker(12, 8, 255);
        let meta = ImageMeta {
            dpi: Some(144.),
            colour: image_meta::Colour::Profile(vec![7u8; 500].into()),
        };
        for format in [FileFormat::Png, FileFormat::Jpeg, FileFormat::WebP] {
            let plain = encode(&image, format, 90, &ImageMeta::default()).unwrap();
            let tagged = encode(&image, format, 90, &meta).unwrap();
            assert!(tagged.len() > plain.len(), "{format:?}");
            assert_eq!(
                image::load_from_memory(&tagged).unwrap().to_rgba8(),
                image::load_from_memory(&plain).unwrap().to_rgba8(),
                "{format:?}"
            );
        }
        let png = encode(&image, FileFormat::Png, 90, &meta).unwrap();
        assert_eq!(image_meta::read_png(&png).colour, meta.colour);
        assert_eq!(clipboard_png(&image, &meta).unwrap(), png);
    }

    #[test]
    fn jpeg_flattens_and_honours_quality() {
        let image = RgbaImage::from_fn(64, 64, |x, y| {
            image::Rgba([(x * 4) as u8, (y * 4) as u8, ((x ^ y) * 4) as u8, 255])
        });
        let high = encode(&image, FileFormat::Jpeg, 95, &ImageMeta::default()).unwrap();
        let low = encode(&image, FileFormat::Jpeg, 20, &ImageMeta::default()).unwrap();
        assert_eq!(&high[..2], &[0xFF, 0xD8]);
        assert!(low.len() < high.len());
        let decoded = image::load_from_memory(&high).unwrap();
        assert_eq!(decoded.width(), 64);
        let transparent = RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 0]));
        let flat = encode(&transparent, FileFormat::Jpeg, 90, &ImageMeta::default()).unwrap();
        let pixel = image::load_from_memory(&flat).unwrap().to_rgb8();
        assert!(pixel.get_pixel(1, 1).0.iter().all(|c| *c > 240));
    }

    #[test]
    fn webp_is_lossless() {
        for alpha in [255, 100] {
            let image = checker(9, 7, alpha);
            let bytes = encode(&image, FileFormat::WebP, 90, &ImageMeta::default()).unwrap();
            assert_eq!(&bytes[..4], b"RIFF");
            assert_eq!(&bytes[8..12], b"WEBP");
            let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(decoded, image);
        }
    }

    #[test]
    fn srgb_conversion_keeps_size_and_opacity() {
        let image = checker(5, 4, 255);
        let converted = convert_to_srgb(image.clone(), None);
        assert_eq!(converted.dimensions(), image.dimensions());
        assert!(is_opaque(&converted));
        let translucent = checker(5, 4, 128);
        let converted = convert_to_srgb(translucent, None);
        assert!(converted.pixels().all(|p| p.0[3] == 128));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_offers_the_srgb_option() {
        assert!(srgb_conversion_available());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_display_p3_capture_converts_to_srgb() {
        let p3 = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        let image = RgbaImage::from_fn(2, 1, |x, _| {
            image::Rgba([200, 100, 50, if x == 0 { 255 } else { 128 }])
        });
        let converted = linux::convert_to_srgb(image, &p3).unwrap();
        // Little CMS gives 214.9, 92.6, 31.0 for the same colour.
        assert_eq!(converted.get_pixel(0, 0).0, [215, 93, 31, 255]);
        assert_eq!(converted.get_pixel(1, 0).0, [215, 93, 31, 128]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_srgb_display_leaves_the_pixels_alone() {
        let srgb = moxcms::ColorProfile::new_srgb().encode().unwrap();
        let image = RgbaImage::from_fn(256, 4, |x, y| {
            image::Rgba([
                x as u8,
                (x as u8).wrapping_mul(7) ^ y as u8,
                255 - x as u8,
                255,
            ])
        });
        assert_eq!(linux::convert_to_srgb(image.clone(), &srgb).unwrap(), image);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_broken_profile_keeps_the_capture() {
        let image = checker(3, 3, 255);
        assert_eq!(
            linux::convert_to_srgb(image.clone(), b"not a profile").unwrap_err(),
            image
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn each_display_reads_its_own_profile_atom() {
        assert_eq!(linux::atom_name(0), "_ICC_PROFILE");
        assert_eq!(linux::atom_name(2), "_ICC_PROFILE_2");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_image_from_no_display_keeps_its_colours() {
        assert_eq!(linux::display_index(None), None);
        assert_eq!(linux::display_index(Some("not a display")), None);
        assert_eq!(linux::display_index(Some("1")), Some(1));
        let image = checker(3, 3, 255);
        assert_eq!(try_convert_to_srgb(image.clone(), None).unwrap(), image);
    }
}
