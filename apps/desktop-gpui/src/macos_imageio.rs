use std::borrow::Cow;
use std::ffi::c_void;
use std::path::Path;

use cap_gpui_kernels::image_meta::{Colour, ImageMeta};
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use image::{RgbImage, RgbaImage};

type CFTypeRef = *const c_void;
type CFMutableDataRef = *mut c_void;

const ALPHA_NONE: u32 = 0;
const ALPHA_LAST: u32 = 3;
const ALPHA_NONE_SKIP_LAST: u32 = 5;
const CG_COLOR_SPACE_MODEL_RGB: i32 = 1;
const KV_IMAGE_NO_ERROR: isize = 0;
const KV_IMAGE_NO_ALLOCATE: u32 = 512;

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

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithURL(url: CFTypeRef, options: CFTypeRef) -> CFTypeRef;
    fn CGImageSourceGetCount(source: CFTypeRef) -> usize;
    fn CGImageSourceCopyPropertiesAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn CGImageSourceCreateImageAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn CGImageSourceCreateThumbnailAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn CGImageDestinationCreateWithData(
        data: CFMutableDataRef,
        ut_type: CFStringRef,
        count: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn CGImageDestinationCreateWithURL(
        url: CFTypeRef,
        ut_type: CFStringRef,
        count: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn CGImageDestinationAddImage(dest: CFTypeRef, image: CFTypeRef, properties: CFTypeRef);
    fn CGImageDestinationFinalize(dest: CFTypeRef) -> bool;

    static kCGImagePropertyPixelWidth: CFStringRef;
    static kCGImagePropertyPixelHeight: CFStringRef;
    static kCGImagePropertyOrientation: CFStringRef;
    static kCGImagePropertyDPIWidth: CFStringRef;
    static kCGImagePropertyDPIHeight: CFStringRef;
    static kCGImageSourceShouldCache: CFStringRef;
    static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
    static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
    static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
    static kCGImageDestinationLossyCompressionQuality: CFStringRef;
}

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn vImageBuffer_InitWithCGImage(
        buf: *mut VImageBuffer,
        format: *mut VImageCGImageFormat,
        background_color: *const f64,
        image: CFTypeRef,
        flags: u32,
    ) -> isize;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: CFStringRef;
    fn CGColorSpaceCreateWithName(name: CFStringRef) -> CFTypeRef;
    fn CGColorSpaceCreateWithICCData(data: CFTypeRef) -> CFTypeRef;
    fn CGColorSpaceGetModel(space: CFTypeRef) -> i32;
    fn CGImageGetWidth(image: CFTypeRef) -> usize;
    fn CGImageGetHeight(image: CFTypeRef) -> usize;
    fn CGImageGetColorSpace(image: CFTypeRef) -> CFTypeRef;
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
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFDataCreateMutable(allocator: CFTypeRef, capacity: isize) -> CFMutableDataRef;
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

fn file_url(path: &Path) -> Option<CFURL> {
    let absolute = if path.is_absolute() {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(std::env::current_dir().ok()?.join(path))
    };
    CFURL::from_path(&*absolute, false)
}

fn no_cache_options() -> CFDictionary<CFString, CFType> {
    CFDictionary::from_CFType_pairs(&[(
        unsafe { CFString::wrap_under_get_rule(kCGImageSourceShouldCache) },
        CFBoolean::false_value().as_CFType(),
    )])
}

fn prop_u32(properties: &CFDictionary<CFString, CFType>, key: CFStringRef) -> Option<u32> {
    let key = unsafe { CFString::wrap_under_get_rule(key) };
    let value = properties.find(&key)?;
    let number = value.downcast::<CFNumber>()?;
    u32::try_from(number.to_i64()?).ok()
}

fn open_source(path: &Path) -> Option<(Owned, CFDictionary<CFString, CFType>)> {
    let url = file_url(path)?;
    let no_cache = no_cache_options();
    let source = Owned::new(unsafe {
        CGImageSourceCreateWithURL(
            url.as_concrete_TypeRef().cast(),
            no_cache.as_concrete_TypeRef().cast(),
        )
    })?;
    if unsafe { CGImageSourceGetCount(source.0) } == 0 {
        return None;
    }
    Some((source, no_cache))
}

fn decode_cg_image(
    source: &Owned,
    no_cache: &CFDictionary<CFString, CFType>,
    max_dimension: Option<u32>,
) -> Option<Owned> {
    let props_ref = unsafe {
        CGImageSourceCopyPropertiesAtIndex(source.0, 0, no_cache.as_concrete_TypeRef().cast())
    };
    let (dims, orientation) = if props_ref.is_null() {
        (None, 1)
    } else {
        let props: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_create_rule(props_ref.cast()) };
        let w = prop_u32(&props, unsafe { kCGImagePropertyPixelWidth });
        let h = prop_u32(&props, unsafe { kCGImagePropertyPixelHeight });
        let orientation = prop_u32(&props, unsafe { kCGImagePropertyOrientation }).unwrap_or(1);
        (w.zip(h), orientation)
    };

    let needs_downscale = max_dimension
        .zip(dims)
        .is_some_and(|(cap, (w, h))| w > cap || h > cap);
    let target_max = if needs_downscale {
        max_dimension
    } else if orientation != 1 {
        dims.map(|(w, h)| w.max(h))
    } else {
        None
    };

    if let Some(max_px) = target_max {
        let options = CFDictionary::from_CFType_pairs(&[
            (
                unsafe {
                    CFString::wrap_under_get_rule(kCGImageSourceCreateThumbnailFromImageAlways)
                },
                CFBoolean::true_value().as_CFType(),
            ),
            (
                unsafe {
                    CFString::wrap_under_get_rule(kCGImageSourceCreateThumbnailWithTransform)
                },
                CFBoolean::true_value().as_CFType(),
            ),
            (
                unsafe { CFString::wrap_under_get_rule(kCGImageSourceThumbnailMaxPixelSize) },
                CFNumber::from(i64::from(max_px)).as_CFType(),
            ),
            (
                unsafe { CFString::wrap_under_get_rule(kCGImageSourceShouldCache) },
                CFBoolean::false_value().as_CFType(),
            ),
        ]);
        Owned::new(unsafe {
            CGImageSourceCreateThumbnailAtIndex(source.0, 0, options.as_concrete_TypeRef().cast())
        })
    } else {
        Owned::new(unsafe {
            CGImageSourceCreateImageAtIndex(source.0, 0, no_cache.as_concrete_TypeRef().cast())
        })
    }
}

pub fn decode_rgb(path: &Path) -> Option<RgbImage> {
    let (source, no_cache) = open_source(path)?;
    let cg_image = decode_cg_image(&source, &no_cache, None)?;

    let (width, height) = unsafe { (CGImageGetWidth(cg_image.0), CGImageGetHeight(cg_image.0)) };
    if width == 0 || height == 0 {
        return None;
    }
    let w_u32 = u32::try_from(width).ok()?;
    let h_u32 = u32::try_from(height).ok()?;
    let row_bytes = width.checked_mul(3)?;
    let total_bytes = row_bytes.checked_mul(height)?;

    let mut rgb = vec![0u8; total_bytes];
    let native_space = unsafe { CGImageGetColorSpace(cg_image.0) };
    let fallback_space;
    let color_space = if !native_space.is_null()
        && unsafe { CGColorSpaceGetModel(native_space) } == CG_COLOR_SPACE_MODEL_RGB
    {
        native_space
    } else {
        fallback_space = Owned::new(unsafe { CGColorSpaceCreateWithName(kCGColorSpaceSRGB) })?;
        fallback_space.0
    };
    let mut format = VImageCGImageFormat {
        bits_per_component: 8,
        bits_per_pixel: 24,
        color_space,
        bitmap_info: ALPHA_NONE,
        version: 0,
        decode: std::ptr::null(),
        rendering_intent: 0,
    };
    let mut buffer = VImageBuffer {
        data: rgb.as_mut_ptr().cast(),
        height,
        width,
        row_bytes,
    };
    let err = unsafe {
        vImageBuffer_InitWithCGImage(
            &mut buffer,
            &mut format,
            std::ptr::null(),
            cg_image.0,
            KV_IMAGE_NO_ALLOCATE,
        )
    };
    if err != KV_IMAGE_NO_ERROR {
        return None;
    }

    RgbImage::from_raw(w_u32, h_u32, rgb)
}

pub fn export_jpeg_capped(
    source_path: &Path,
    output_path: &Path,
    max_dimension: u32,
    quality: u8,
) -> Result<(), String> {
    let (source, no_cache) = open_source(source_path)
        .ok_or_else(|| "ImageIO could not open source image".to_string())?;
    let cg_image = decode_cg_image(&source, &no_cache, Some(max_dimension))
        .ok_or_else(|| "ImageIO could not decode source image".to_string())?;

    let out_url = file_url(output_path)
        .ok_or_else(|| "ImageIO could not construct output URL".to_string())?;
    let jpeg_type = CFString::from_static_string("public.jpeg");
    let dest = Owned::new(unsafe {
        CGImageDestinationCreateWithURL(
            out_url.as_concrete_TypeRef().cast(),
            jpeg_type.as_concrete_TypeRef(),
            1,
            std::ptr::null(),
        )
    })
    .ok_or_else(|| "ImageIO could not create JPEG destination".to_string())?;

    let quality_fraction = f64::from(quality.min(100)) / 100.0;
    let properties = CFDictionary::from_CFType_pairs(&[(
        unsafe { CFString::wrap_under_get_rule(kCGImageDestinationLossyCompressionQuality) },
        CFNumber::from(quality_fraction).as_CFType(),
    )]);
    let finalized = unsafe {
        CGImageDestinationAddImage(dest.0, cg_image.0, properties.as_concrete_TypeRef().cast());
        CGImageDestinationFinalize(dest.0)
    };
    drop(dest);
    if !finalized {
        let _ = std::fs::remove_file(output_path);
        return Err("ImageIO failed to finalize JPEG".into());
    }
    Ok(())
}

pub fn encode_heic(image: &RgbaImage, meta: &ImageMeta) -> Result<Vec<u8>, String> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err("HEIC encoding failed".into());
    }
    let width_usize = usize::try_from(width).map_err(|_| "HEIC encoding failed".to_string())?;
    let height_usize = usize::try_from(height).map_err(|_| "HEIC encoding failed".to_string())?;
    let row_bytes = width_usize
        .checked_mul(4)
        .ok_or_else(|| "HEIC encoding failed".to_string())?;

    let opaque = cap_gpui_kernels::screenshot::is_opaque(image.as_raw());
    let space = match &meta.colour {
        Colour::Profile(bytes) => {
            let data = CFData::from_buffer(bytes);
            Owned::new(unsafe { CGColorSpaceCreateWithICCData(data.as_concrete_TypeRef().cast()) })
                .or_else(|| Owned::new(unsafe { CGColorSpaceCreateWithName(kCGColorSpaceSRGB) }))
        }
        Colour::Srgb | Colour::Untagged => {
            Owned::new(unsafe { CGColorSpaceCreateWithName(kCGColorSpaceSRGB) })
        }
    }
    .ok_or_else(|| "HEIC encoding failed".to_string())?;

    let raw = image.as_raw();
    let provider = Owned::new(unsafe {
        CGDataProviderCreateWithData(std::ptr::null_mut(), raw.as_ptr().cast(), raw.len(), None)
    })
    .ok_or_else(|| "HEIC encoding failed".to_string())?;
    let cg_image = Owned::new(unsafe {
        CGImageCreate(
            width_usize,
            height_usize,
            8,
            32,
            row_bytes,
            space.0,
            if opaque {
                ALPHA_NONE_SKIP_LAST
            } else {
                ALPHA_LAST
            },
            provider.0,
            std::ptr::null(),
            false,
            0,
        )
    })
    .ok_or_else(|| "HEIC encoding failed".to_string())?;

    let data_ptr = unsafe { CFDataCreateMutable(std::ptr::null(), 0) };
    let data = Owned::new(data_ptr.cast()).ok_or_else(|| "HEIC encoding failed".to_string())?;
    let heic_type = CFString::from_static_string("public.heic");
    let dest = Owned::new(unsafe {
        CGImageDestinationCreateWithData(
            data_ptr,
            heic_type.as_concrete_TypeRef(),
            1,
            std::ptr::null(),
        )
    })
    .ok_or_else(|| "HEIC encoding failed".to_string())?;

    let dpi_props = meta
        .dpi
        .filter(|dpi| dpi.is_finite() && *dpi > 0.0)
        .map(|dpi| {
            CFDictionary::from_CFType_pairs(&[
                (
                    unsafe { CFString::wrap_under_get_rule(kCGImagePropertyDPIWidth) },
                    CFNumber::from(dpi).as_CFType(),
                ),
                (
                    unsafe { CFString::wrap_under_get_rule(kCGImagePropertyDPIHeight) },
                    CFNumber::from(dpi).as_CFType(),
                ),
            ])
        });
    let props_ptr = dpi_props
        .as_ref()
        .map_or(std::ptr::null(), |props| props.as_concrete_TypeRef().cast());

    let finalized = unsafe {
        CGImageDestinationAddImage(dest.0, cg_image.0, props_ptr);
        CGImageDestinationFinalize(dest.0)
    };
    drop(dest);
    drop(cg_image);
    drop(provider);
    if !finalized {
        return Err("HEIC encoding failed".into());
    }

    let length = usize::try_from(unsafe { CFDataGetLength(data.0) })
        .map_err(|_| "HEIC encoding failed".to_string())?;
    let ptr = unsafe { CFDataGetBytePtr(data.0) };
    if length == 0 || ptr.is_null() {
        return Err("HEIC encoding failed".into());
    }
    Ok(unsafe { std::slice::from_raw_parts(ptr, length) }.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_gpui_kernels::image_meta::ImageMeta;

    #[test]
    fn heic_round_trips_opaque_and_translucent_with_dpi() {
        let dir = tempfile::tempdir().unwrap();
        let opaque = RgbaImage::from_fn(64, 48, |x, _| {
            if x < 32 {
                image::Rgba([220, 40, 20, 255])
            } else {
                image::Rgba([30, 60, 230, 255])
            }
        });
        let meta = ImageMeta {
            dpi: Some(144.0),
            colour: Colour::Srgb,
        };
        let bytes = encode_heic(&opaque, &meta).unwrap();
        assert!(!bytes.is_empty());
        let heic_path = dir.path().join("opaque.heic");
        std::fs::write(&heic_path, &bytes).unwrap();
        let decoded = decode_rgb(&heic_path).unwrap();
        assert_eq!(decoded.dimensions(), (64, 48));

        let left = decoded.get_pixel(16, 24).0;
        assert!(
            left[0].abs_diff(220) <= 16,
            "unexpected left pixel {left:?}"
        );
        assert!(left[1].abs_diff(40) <= 16, "unexpected left pixel {left:?}");
        assert!(left[2].abs_diff(20) <= 16, "unexpected left pixel {left:?}");

        let right = decoded.get_pixel(48, 24).0;
        assert!(
            right[0].abs_diff(30) <= 16,
            "unexpected right pixel {right:?}"
        );
        assert!(
            right[1].abs_diff(60) <= 16,
            "unexpected right pixel {right:?}"
        );
        assert!(
            right[2].abs_diff(230) <= 16,
            "unexpected right pixel {right:?}"
        );

        let (source, no_cache) = open_source(&heic_path).unwrap();
        let props_ref = unsafe {
            CGImageSourceCopyPropertiesAtIndex(source.0, 0, no_cache.as_concrete_TypeRef().cast())
        };
        assert!(!props_ref.is_null());
        let props: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_create_rule(props_ref.cast()) };
        assert_eq!(
            prop_u32(&props, unsafe { kCGImagePropertyDPIWidth }),
            Some(144)
        );
        assert_eq!(
            prop_u32(&props, unsafe { kCGImagePropertyDPIHeight }),
            Some(144)
        );

        let translucent = RgbaImage::from_fn(96, 32, |x, _| {
            let alpha = if x < 32 {
                255
            } else if x < 64 {
                128
            } else {
                0
            };
            image::Rgba([220, 80, 40, alpha])
        });
        let heic_alpha = encode_heic(&translucent, &ImageMeta::default()).unwrap();
        let decoded_alpha = crate::image_open::decode(&heic_alpha).unwrap();
        assert_eq!(decoded_alpha.dimensions(), (96, 32));

        let solid = decoded_alpha.get_pixel(16, 16).0;
        assert!(solid[0].abs_diff(220) <= 20, "solid pixel {solid:?}");
        assert!(solid[1].abs_diff(80) <= 20, "solid pixel {solid:?}");
        assert!(solid[2].abs_diff(40) <= 20, "solid pixel {solid:?}");
        assert!(solid[3] > 240, "solid pixel {solid:?}");

        let half = decoded_alpha.get_pixel(48, 16).0;
        assert!(half[0].abs_diff(220) <= 24, "half-alpha pixel {half:?}");
        assert!(half[1].abs_diff(80) <= 24, "half-alpha pixel {half:?}");
        assert!(half[2].abs_diff(40) <= 24, "half-alpha pixel {half:?}");
        assert!(half[3].abs_diff(128) <= 16, "half-alpha pixel {half:?}");

        let clear = decoded_alpha.get_pixel(80, 16).0;
        assert!(clear[3] < 15, "transparent pixel {clear:?}");
    }

    #[test]
    fn export_jpeg_capped_respects_max_dimension_on_heic() {
        let dir = tempfile::tempdir().unwrap();
        let source = RgbaImage::from_fn(300, 150, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, 80, 255])
        });
        let heic_path = dir.path().join("source.heic");
        std::fs::write(
            &heic_path,
            encode_heic(&source, &ImageMeta::default()).unwrap(),
        )
        .unwrap();

        let jpg_path = dir.path().join("capped.jpg");
        export_jpeg_capped(&heic_path, &jpg_path, 120, 82).unwrap();
        let (w, h) = image::image_dimensions(&jpg_path).unwrap();
        assert_eq!((w, h), (120, 60));

        let uncapped_path = dir.path().join("uncapped.jpg");
        export_jpeg_capped(&heic_path, &uncapped_path, 2560, 82).unwrap();
        let (w, h) = image::image_dimensions(&uncapped_path).unwrap();
        assert_eq!((w, h), (300, 150));

        assert!(decode_rgb(&dir.path().join("missing.heic")).is_none());
    }

    #[test]
    fn decode_rgb_preserves_display_p3_raw_channel_values() {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            static kCGColorSpaceDisplayP3: CFStringRef;
            fn CGColorSpaceCopyICCData(space: CFTypeRef) -> CFTypeRef;
        }

        let p3_space = Owned::new(unsafe { CGColorSpaceCreateWithName(kCGColorSpaceDisplayP3) })
            .expect("Display P3 color space");
        let icc_ref = Owned::new(unsafe { CGColorSpaceCopyICCData(p3_space.0) })
            .expect("Display P3 ICC data");
        let icc_len = unsafe { CFDataGetLength(icc_ref.0) } as usize;
        let icc_ptr = unsafe { CFDataGetBytePtr(icc_ref.0) };
        let icc = unsafe { std::slice::from_raw_parts(icc_ptr, icc_len) }.to_vec();

        let dir = tempfile::tempdir().unwrap();
        let source = RgbaImage::from_pixel(32, 32, image::Rgba([200, 50, 30, 255]));
        let png =
            cap_gpui_kernels::png::encode(source.as_raw(), 32, 32, image::ExtendedColorType::Rgba8)
                .unwrap();
        let meta = ImageMeta {
            dpi: None,
            colour: Colour::Profile(icc.clone().into()),
        };
        let png_path = dir.path().join("p3.png");
        std::fs::write(&png_path, cap_gpui_kernels::image_meta::tag_png(png, &meta)).unwrap();
        let decoded_png = decode_rgb(&png_path).expect("decode P3 PNG");
        assert_eq!(decoded_png.get_pixel(16, 16).0, [200, 50, 30]);

        let heic_path = dir.path().join("p3.heic");
        std::fs::write(&heic_path, encode_heic(&source, &meta).unwrap()).unwrap();
        let decoded_heic = decode_rgb(&heic_path).expect("decode P3 HEIC");
        let px = decoded_heic.get_pixel(16, 16).0;
        assert!(
            px[0].abs_diff(200) <= 6 && px[1].abs_diff(50) <= 6 && px[2].abs_diff(30) <= 6,
            "expected raw Display P3 RGB near [200, 50, 30], got {px:?}"
        );
    }
}
