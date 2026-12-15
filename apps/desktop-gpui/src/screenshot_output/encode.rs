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
    image::imageops::resize(
        &image,
        width,
        height,
        image::imageops::FilterType::Lanczos3,
    )
}

pub fn add_border(image: &RgbaImage) -> RgbaImage {
    let (width, height) = image.dimensions();
    let mut out = RgbaImage::from_pixel(width + 2, height + 2, image::Rgba(BORDER_RGBA));
    image::imageops::replace(&mut out, image, 1, 1);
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
    type VImageConverterRef = *mut c_void;

    const ALPHA_LAST: u32 = 3;
    const KV_IMAGE_NO_ERROR: isize = 0;
    const KV_IMAGE_NO_FLAGS: u32 = 0;

    #[repr(C)]
    struct VImageCGImageFormat {
        bits_per_component: u32,
        bits_per_pixel: u32,
        color_space: CFTypeRef,
        bitmap_info: u32,
        version: u32,
        decode: *const f64,
        rendering_intent: i32,
    }

    #[repr(C)]
    struct VImageBuffer {
        data: *mut c_void,
        height: usize,
        width: usize,
        row_bytes: usize,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayCopyColorSpace(display: u32) -> CFTypeRef;
        fn CGColorSpaceCopyICCData(space: CFTypeRef) -> CFTypeRef;
        fn CGColorSpaceCreateWithICCData(data: CFTypeRef) -> CFTypeRef;
        fn CGColorSpaceCreateWithName(name: CFTypeRef) -> CFTypeRef;
        static kCGColorSpaceSRGB: CFTypeRef;
        #[cfg(test)]
        static kCGColorSpaceDisplayP3: CFTypeRef;
    }

    #[link(name = "Accelerate", kind = "framework")]
    unsafe extern "C" {
        fn vImageConverter_CreateWithCGImageFormat(
            src_format: *const VImageCGImageFormat,
            dest_format: *const VImageCGImageFormat,
            background_color: *const f64,
            flags: u32,
            error: *mut isize,
        ) -> VImageConverterRef;
        fn vImageConverter_Release(converter: VImageConverterRef);
        fn vImageConvert_AnyToAny(
            converter: VImageConverterRef,
            srcs: *const VImageBuffer,
            dests: *const VImageBuffer,
            temp_buffer: *mut c_void,
            flags: u32,
        ) -> isize;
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

    struct Converter(VImageConverterRef);

    impl Converter {
        fn new(value: VImageConverterRef) -> Option<Self> {
            (!value.is_null()).then(|| Self(value))
        }
    }

    impl Drop for Converter {
        fn drop(&mut self) {
            unsafe { vImageConverter_Release(self.0) };
        }
    }

    fn rgba_format(color_space: CFTypeRef) -> VImageCGImageFormat {
        VImageCGImageFormat {
            bits_per_component: 8,
            bits_per_pixel: 32,
            color_space,
            bitmap_info: ALPHA_LAST,
            version: 0,
            decode: std::ptr::null(),
            rendering_intent: 0,
        }
    }

    pub fn display_profile(display: u32) -> Option<Vec<u8>> {
        unsafe {
            let space = Owned::new(CGDisplayCopyColorSpace(display))?;
            copy_icc_data(space.0)
        }
    }

    unsafe fn copy_icc_data(space: CFTypeRef) -> Option<Vec<u8>> {
        unsafe {
            let data = Owned::new(CGColorSpaceCopyICCData(space))?;
            let length = usize::try_from(CFDataGetLength(data.0)).ok()?;
            let bytes = CFDataGetBytePtr(data.0);
            (length > 0 && !bytes.is_null())
                .then(|| std::slice::from_raw_parts(bytes, length).to_vec())
        }
    }

    #[cfg(test)]
    pub fn named_profile(display_p3: bool) -> Option<Vec<u8>> {
        unsafe {
            let name = if display_p3 {
                kCGColorSpaceDisplayP3
            } else {
                kCGColorSpaceSRGB
            };
            let space = Owned::new(CGColorSpaceCreateWithName(name))?;
            copy_icc_data(space.0)
        }
    }

    pub fn convert_to_srgb(
        image: &RgbaImage,
        display: Option<u32>,
        profile: Option<&[u8]>,
    ) -> Option<RgbaImage> {
        let (width, height) = image.dimensions();
        if width == 0 || height == 0 {
            return Some(image.clone());
        }
        let width_usize = usize::try_from(width).ok()?;
        let height_usize = usize::try_from(height).ok()?;
        let row_bytes = width_usize.checked_mul(4)?;
        let total_bytes = row_bytes.checked_mul(height_usize)?;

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
            let src_format = rgba_format(source_space.0);
            let dst_format = rgba_format(srgb.0);

            let mut create_err = KV_IMAGE_NO_ERROR;
            let converter = Converter::new(vImageConverter_CreateWithCGImageFormat(
                &src_format,
                &dst_format,
                std::ptr::null(),
                KV_IMAGE_NO_FLAGS,
                &mut create_err,
            ))?;
            if create_err != KV_IMAGE_NO_ERROR {
                return None;
            }

            let mut out = vec![0u8; total_bytes];
            let src_buffer = VImageBuffer {
                data: image.as_raw().as_ptr() as *mut c_void,
                height: height_usize,
                width: width_usize,
                row_bytes,
            };
            let dst_buffer = VImageBuffer {
                data: out.as_mut_ptr().cast(),
                height: height_usize,
                width: width_usize,
                row_bytes,
            };

            let convert_err = vImageConvert_AnyToAny(
                converter.0,
                &src_buffer,
                &dst_buffer,
                std::ptr::null_mut(),
                KV_IMAGE_NO_FLAGS,
            );
            drop(converter);
            if convert_err != KV_IMAGE_NO_ERROR {
                return None;
            }

            RgbaImage::from_raw(width, height, out)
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

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_display_p3_capture_converts_to_srgb_with_straight_alpha() {
        let p3 = mac::named_profile(true).unwrap();
        let alphas = [255, 128, 5, 1, 0];
        let image = RgbaImage::from_fn(alphas.len() as u32, 1, |x, _| {
            image::Rgba([200, 100, 50, alphas[x as usize]])
        });
        let converted = convert_from_profile(image, None, Some(&p3)).unwrap();
        for (x, &alpha) in alphas.iter().enumerate() {
            assert_eq!(converted.get_pixel(x as u32, 0).0, [215, 93, 31, alpha]);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_srgb_profile_leaves_pixels_unchanged() {
        let srgb = mac::named_profile(false).unwrap();
        let image = RgbaImage::from_fn(256, 4, |x, y| {
            image::Rgba([
                x as u8,
                (x as u8).wrapping_mul(7) ^ y as u8,
                255 - x as u8,
                if y == 0 { 255 } else { (y * 64) as u8 },
            ])
        });
        assert_eq!(
            convert_from_profile(image.clone(), None, Some(&srgb)).unwrap(),
            image
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_invalid_profile_returns_original_image() {
        let image = checker(3, 3, 255);
        assert_eq!(
            convert_from_profile(image.clone(), None, Some(b"not a profile")).unwrap_err(),
            image
        );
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
