//! Pixels to a saved file: the optional 1x scale, sRGB conversion and 1px
//! border, then the encode in the chosen format. Pure CPU work; callers run
//! it off the main thread.

use image::RgbaImage;

use super::settings::FileFormat;

/// The border colour: black at about 15%, so it reads as a hairline on light
/// and dark backgrounds alike.
pub const BORDER_RGBA: [u8; 4] = [0, 0, 0, 38];

/// Output size after "Scale Retina screenshots to 1x".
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
    image::imageops::resize(
        &image,
        width,
        height,
        image::imageops::FilterType::Lanczos3,
    )
}

/// A 1px frame around the whole image. The canvas grows by one pixel on each
/// side, so nothing of the capture is covered.
pub fn add_border(image: &RgbaImage) -> RgbaImage {
    let (width, height) = image.dimensions();
    let mut out = RgbaImage::from_pixel(width + 2, height + 2, image::Rgba(BORDER_RGBA));
    image::imageops::replace(&mut out, image, 1, 1);
    out
}

pub fn is_opaque(image: &RgbaImage) -> bool {
    image.pixels().all(|pixel| pixel.0[3] == 255)
}

pub fn encode(
    image: &RgbaImage,
    format: FileFormat,
    quality: u8,
    tag_srgb: bool,
) -> Result<Vec<u8>, String> {
    let (width, height) = image.dimensions();
    match format {
        FileFormat::Png => {
            let png = if is_opaque(image) {
                let rgb = cap_gpui_kernels::codec::rgba_to_rgb(image.as_raw());
                if compression_for(width, height) == image::codecs::png::CompressionType::Fast {
                    let mut bytes = Vec::new();
                    image::ImageEncoder::write_image(
                        image::codecs::png::PngEncoder::new_with_quality(
                            &mut bytes,
                            image::codecs::png::CompressionType::Fast,
                            image::codecs::png::FilterType::Adaptive,
                        ),
                        &rgb,
                        width,
                        height,
                        image::ExtendedColorType::Rgb8,
                    )
                    .map_err(|error| error.to_string())?;
                    bytes
                } else {
                    cap_gpui_kernels::png::encode(
                        &rgb,
                        width,
                        height,
                        image::ExtendedColorType::Rgb8,
                    )
                    .map_err(|error| error.to_string())?
                }
            } else {
                cap_gpui_kernels::codec::encode_png_rgba(image.as_raw(), width, height)
                    .map_err(|error| error.to_string())?
            };
            Ok(if tag_srgb { with_srgb_chunk(png) } else { png })
        }
        FileFormat::Jpeg => {
            let rgb = cap_gpui_kernels::codec::flatten_rgba_to_rgb_over_white(image.as_raw());
            cap_gpui_kernels::codec::encode_jpeg_rgb(&rgb, width, height, quality)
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
            Ok(bytes)
        }
        FileFormat::Heic => encode_heic(image, quality),
    }
}

fn compression_for(width: u32, height: u32) -> image::codecs::png::CompressionType {
    // The capture's own rule: past 8MP, speed over size.
    if u64::from(width) * u64::from(height) > 8_000_000 {
        image::codecs::png::CompressionType::Fast
    } else {
        image::codecs::png::CompressionType::Default
    }
}

/// Inserts an `sRGB` chunk (perceptual intent) right after `IHDR`, marking the
/// pixels as sRGB for viewers that colour-manage. Returns the input as it was
/// if it does not look like a PNG.
pub fn with_srgb_chunk(png: Vec<u8>) -> Vec<u8> {
    const SIGNATURE: usize = 8;
    const IHDR_CHUNK: usize = 4 + 4 + 13 + 4;
    let header_end = SIGNATURE + IHDR_CHUNK;
    if png.len() < header_end || &png[12..16] != b"IHDR" {
        return png;
    }
    let mut chunk = Vec::with_capacity(13);
    chunk.extend_from_slice(&1u32.to_be_bytes());
    chunk.extend_from_slice(b"sRGB");
    chunk.push(0);
    let crc = crc32(&chunk[4..]);
    chunk.extend_from_slice(&crc.to_be_bytes());

    let mut out = Vec::with_capacity(png.len() + chunk.len());
    out.extend_from_slice(&png[..header_end]);
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&png[header_end..]);
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

pub fn srgb_conversion_available() -> bool {
    cfg!(target_os = "macos")
}

/// Converts pixels from the capturing display's colour profile to sRGB.
/// Captures elsewhere are already sRGB, so this is macOS only; a failed
/// conversion keeps the pixels as they were.
pub fn convert_to_srgb(image: RgbaImage, display_id: Option<&str>) -> RgbaImage {
    #[cfg(target_os = "macos")]
    {
        match mac::convert_to_srgb(&image, display_id.and_then(|id| id.parse().ok())) {
            Some(converted) => converted,
            None => {
                tracing::warn!("sRGB conversion failed; saving the capture's own colours");
                image
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = display_id;
        image
    }
}

pub fn heic_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(mac::heic_available)
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn encode_heic(image: &RgbaImage, quality: u8) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "macos")]
    {
        mac::encode_heic(image, quality).ok_or_else(|| "The system HEIC encoder failed".to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (image, quality);
        Err("HEIC is not available on this system".into())
    }
}

#[cfg(target_os = "macos")]
#[allow(non_upper_case_globals)]
mod mac {
    use std::ffi::{c_char, c_void};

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
    const UTF8: u32 = 0x0800_0100;
    const NUMBER_DOUBLE: isize = 13;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayCopyColorSpace(display: u32) -> CFTypeRef;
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

    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        fn CGImageDestinationCreateWithData(
            data: CFTypeRef,
            kind: CFTypeRef,
            count: usize,
            options: CFTypeRef,
        ) -> CFTypeRef;
        fn CGImageDestinationAddImage(destination: CFTypeRef, image: CFTypeRef, properties: CFTypeRef);
        fn CGImageDestinationFinalize(destination: CFTypeRef) -> bool;
        fn CGImageDestinationCopyTypeIdentifiers() -> CFTypeRef;
        static kCGImageDestinationLossyCompressionQuality: CFTypeRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> bool;
        fn CFArrayGetCount(array: CFTypeRef) -> isize;
        fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
        fn CFStringCreateWithCString(alloc: CFTypeRef, text: *const c_char, encoding: u32) -> CFTypeRef;
        fn CFDataCreateMutable(alloc: CFTypeRef, capacity: isize) -> CFTypeRef;
        fn CFDataGetLength(data: CFTypeRef) -> isize;
        fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
        fn CFNumberCreate(alloc: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
        fn CFDictionaryCreate(
            alloc: CFTypeRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            count: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFTypeRef;
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
    }

    /// Releases a CF object when dropped; null is allowed and ignored.
    struct Owned(CFTypeRef);

    impl Owned {
        fn new(value: CFTypeRef) -> Option<Self> {
            (!value.is_null()).then_some(Self(value))
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) };
        }
    }

    fn cf_string(text: &std::ffi::CStr) -> Option<Owned> {
        Owned::new(unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) })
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

    pub fn convert_to_srgb(image: &RgbaImage, display: Option<u32>) -> Option<RgbaImage> {
        let (width, height) = image.dimensions();
        let opaque = super::is_opaque(image);
        unsafe {
            let display = display.unwrap_or_else(|| CGMainDisplayID());
            let source_space = Owned::new(CGDisplayCopyColorSpace(display))?;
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

    pub fn heic_available() -> bool {
        unsafe {
            let Some(types) = Owned::new(CGImageDestinationCopyTypeIdentifiers()) else {
                return false;
            };
            let Some(heic) = cf_string(c"public.heic") else {
                return false;
            };
            (0..CFArrayGetCount(types.0))
                .any(|index| CFEqual(CFArrayGetValueAtIndex(types.0, index), heic.0))
        }
    }

    pub fn encode_heic(image: &RgbaImage, quality: u8) -> Option<Vec<u8>> {
        unsafe {
            let srgb = Owned::new(CGColorSpaceCreateWithName(kCGColorSpaceSRGB))?;
            let source = cg_image(image, srgb.0)?;
            let data = Owned::new(CFDataCreateMutable(std::ptr::null(), 0))?;
            let kind = cf_string(c"public.heic")?;
            let destination = Owned::new(CGImageDestinationCreateWithData(
                data.0,
                kind.0,
                1,
                std::ptr::null(),
            ))?;
            let quality = f64::from(quality) / 100.;
            let number = Owned::new(CFNumberCreate(
                std::ptr::null(),
                NUMBER_DOUBLE,
                (&quality as *const f64).cast(),
            ))?;
            let keys = [kCGImageDestinationLossyCompressionQuality];
            let values = [number.0];
            let properties = Owned::new(CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast(),
            ))?;
            CGImageDestinationAddImage(destination.0, source.0, properties.0);
            if !CGImageDestinationFinalize(destination.0) {
                return None;
            }
            drop(destination);
            let length = CFDataGetLength(data.0);
            let bytes = CFDataGetBytePtr(data.0);
            if length <= 0 || bytes.is_null() {
                return None;
            }
            Some(std::slice::from_raw_parts(bytes, length as usize).to_vec())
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
    fn png_round_trips_and_stays_rgb_when_opaque() {
        let image = checker(8, 6, 255);
        let bytes = encode(&image, FileFormat::Png, 90, false).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(decoded.color(), image::ColorType::Rgb8);
        assert_eq!(decoded.to_rgba8(), image);
    }

    #[test]
    fn png_keeps_alpha() {
        let image = checker(8, 6, 128);
        let bytes = encode(&image, FileFormat::Png, 90, false).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(decoded, image);
    }

    #[test]
    fn srgb_chunk_lands_after_ihdr_and_still_decodes() {
        let image = checker(8, 6, 255);
        let bytes = encode(&image, FileFormat::Png, 90, true).unwrap();
        assert_eq!(&bytes[37..41], b"sRGB");
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(decoded, image);
        assert_eq!(with_srgb_chunk(vec![1, 2, 3]), vec![1, 2, 3]);
    }

    #[test]
    fn crc32_matches_the_png_reference() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        assert_eq!(crc32(b"sRGB\0"), 0xAECE_1CE9);
    }

    #[test]
    fn jpeg_flattens_and_honours_quality() {
        let image = RgbaImage::from_fn(64, 64, |x, y| {
            image::Rgba([(x * 4) as u8, (y * 4) as u8, ((x ^ y) * 4) as u8, 255])
        });
        let high = encode(&image, FileFormat::Jpeg, 95, false).unwrap();
        let low = encode(&image, FileFormat::Jpeg, 20, false).unwrap();
        assert_eq!(&high[..2], &[0xFF, 0xD8]);
        assert!(low.len() < high.len());
        let decoded = image::load_from_memory(&high).unwrap();
        assert_eq!(decoded.width(), 64);
        let transparent = RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 0]));
        let flat = encode(&transparent, FileFormat::Jpeg, 90, false).unwrap();
        let pixel = image::load_from_memory(&flat).unwrap().to_rgb8();
        assert!(pixel.get_pixel(1, 1).0.iter().all(|c| *c > 240));
    }

    #[test]
    fn webp_is_lossless() {
        for alpha in [255, 100] {
            let image = checker(9, 7, alpha);
            let bytes = encode(&image, FileFormat::WebP, 90, false).unwrap();
            assert_eq!(&bytes[..4], b"RIFF");
            assert_eq!(&bytes[8..12], b"WEBP");
            let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(decoded, image);
        }
    }

    #[test]
    fn heic_follows_platform_support() {
        let image = checker(16, 16, 255);
        let result = encode(&image, FileFormat::Heic, 80, false);
        if heic_available() {
            let bytes = result.unwrap();
            assert_eq!(&bytes[4..8], b"ftyp");
        } else {
            assert!(result.is_err());
        }
        assert!(!(heic_available() && !cfg!(target_os = "macos")));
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
}
