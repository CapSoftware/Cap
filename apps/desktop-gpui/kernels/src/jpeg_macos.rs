use std::ffi::{c_char, c_void};
use std::ptr;

type CFAllocatorRef = *const c_void;
type CFDataRef = *const c_void;
type CFMutableDataRef = *mut c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFStringRef = *const c_void;
type CFTypeRef = *const c_void;
type CGColorSpaceRef = *const c_void;
type CGDataProviderRef = *const c_void;
type CGImageRef = *const c_void;
type CGImageDestinationRef = *mut c_void;

type CFIndex = isize;
type CFStringEncoding = u32;
type CFNumberType = isize;
type CGBitmapInfo = u32;
type CGColorRenderingIntent = i32;
type VImageError = isize;
type VImagePixelCount = usize;
type VImageFlags = u32;

const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;
const K_CF_NUMBER_FLOAT64_TYPE: CFNumberType = 13;
const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: CGBitmapInfo = 5;
const K_CG_BITMAP_BYTE_ORDER_DEFAULT: CGBitmapInfo = 0;
const K_CG_RENDERING_INTENT_DEFAULT: CGColorRenderingIntent = 0;
const KV_IMAGE_NO_ERROR: VImageError = 0;
const KV_IMAGE_NO_FLAGS: VImageFlags = 0;
const JPEG_MAX_DIMENSION: u32 = u16::MAX as u32;

#[repr(C)]
struct VImageBuffer {
    data: *mut c_void,
    height: VImagePixelCount,
    width: VImagePixelCount,
    row_bytes: usize,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;

    fn CFRelease(cf: CFTypeRef);
    fn CFDataCreateMutable(allocator: CFAllocatorRef, capacity: CFIndex) -> CFMutableDataRef;
    fn CFDataGetLength(data: CFDataRef) -> CFIndex;
    fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
    fn CFStringCreateWithCString(
        allocator: CFAllocatorRef,
        c_str: *const c_char,
        encoding: CFStringEncoding,
    ) -> CFStringRef;
    fn CFNumberCreate(
        allocator: CFAllocatorRef,
        the_type: CFNumberType,
        value_ptr: *const c_void,
    ) -> CFNumberRef;
    fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGColorSpaceRelease(space: CGColorSpaceRef);
    fn CGDataProviderCreateWithData(
        info: *mut c_void,
        data: *const c_void,
        size: usize,
        release_data: *const c_void,
    ) -> CGDataProviderRef;
    fn CGDataProviderRelease(provider: CGDataProviderRef);
    fn CGImageCreate(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: CGBitmapInfo,
        provider: CGDataProviderRef,
        decode: *const f64,
        should_interpolate: bool,
        intent: CGColorRenderingIntent,
    ) -> CGImageRef;
    fn CGImageRelease(image: CGImageRef);
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImageDestinationLossyCompressionQuality: CFStringRef;

    fn CGImageDestinationCreateWithData(
        data: CFMutableDataRef,
        type_id: CFStringRef,
        count: usize,
        options: CFDictionaryRef,
    ) -> CGImageDestinationRef;
    fn CGImageDestinationAddImage(
        idst: CGImageDestinationRef,
        image: CGImageRef,
        properties: CFDictionaryRef,
    );
    fn CGImageDestinationFinalize(idst: CGImageDestinationRef) -> bool;
}

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn vImageConvert_RGB888toRGBA8888(
        src: *const VImageBuffer,
        alpha_map: *const VImageBuffer,
        alpha: u8,
        dest: *const VImageBuffer,
        premultiply: bool,
        flags: VImageFlags,
    ) -> VImageError;
}

struct CfGuard(CFTypeRef);

impl CfGuard {
    fn new(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfGuard {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

struct ColorSpaceGuard(CGColorSpaceRef);

impl ColorSpaceGuard {
    fn new(ptr: CGColorSpaceRef) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }
}

impl Drop for ColorSpaceGuard {
    fn drop(&mut self) {
        unsafe { CGColorSpaceRelease(self.0) };
    }
}

struct DataProviderGuard(CGDataProviderRef);

impl DataProviderGuard {
    fn new(ptr: CGDataProviderRef) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }
}

impl Drop for DataProviderGuard {
    fn drop(&mut self) {
        unsafe { CGDataProviderRelease(self.0) };
    }
}

struct ImageGuard(CGImageRef);

impl ImageGuard {
    fn new(ptr: CGImageRef) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }
}

impl Drop for ImageGuard {
    fn drop(&mut self) {
        unsafe { CGImageRelease(self.0) };
    }
}

pub(crate) fn encode_rgba_skip_alpha(
    rgba: &[u8],
    width: u32,
    height: u32,
    quality: u8,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || width > JPEG_MAX_DIMENSION || height > JPEG_MAX_DIMENSION {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w.checked_mul(4)?;
    let expected_len = row_bytes.checked_mul(h)?;
    if rgba.len() != expected_len {
        return None;
    }

    let color_space = ColorSpaceGuard::new(unsafe { CGColorSpaceCreateDeviceRGB() })?;
    let provider = DataProviderGuard::new(unsafe {
        CGDataProviderCreateWithData(
            ptr::null_mut(),
            rgba.as_ptr().cast(),
            rgba.len(),
            ptr::null(),
        )
    })?;
    let image = ImageGuard::new(unsafe {
        CGImageCreate(
            w,
            h,
            8,
            32,
            row_bytes,
            color_space.0,
            K_CG_BITMAP_BYTE_ORDER_DEFAULT | K_CG_IMAGE_ALPHA_NONE_SKIP_LAST,
            provider.0,
            ptr::null(),
            false,
            K_CG_RENDERING_INTENT_DEFAULT,
        )
    })?;

    let quality_f64 = f64::from(quality.clamp(1, 100)) / 100.0;
    let quality_num = CfGuard::new(unsafe {
        CFNumberCreate(
            ptr::null(),
            K_CF_NUMBER_FLOAT64_TYPE,
            (&raw const quality_f64).cast(),
        )
    })?;
    let keys = [unsafe { kCGImageDestinationLossyCompressionQuality }];
    let values = [quality_num.as_ptr()];
    let options = CfGuard::new(unsafe {
        CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )
    })?;

    let uti = CfGuard::new(unsafe {
        CFStringCreateWithCString(
            ptr::null(),
            c"public.jpeg".as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        )
    })?;
    let output_data = CfGuard::new(unsafe { CFDataCreateMutable(ptr::null(), 0).cast() })?;
    let destination = CfGuard::new(unsafe {
        CGImageDestinationCreateWithData(
            output_data.as_ptr().cast_mut(),
            uti.as_ptr(),
            1,
            ptr::null(),
        )
        .cast()
    })?;

    let ok = unsafe {
        CGImageDestinationAddImage(destination.as_ptr().cast_mut(), image.0, options.as_ptr());
        CGImageDestinationFinalize(destination.as_ptr().cast_mut())
    };
    drop(destination);
    drop(image);
    drop(provider);
    if !ok {
        return None;
    }

    let len = unsafe { CFDataGetLength(output_data.as_ptr()) };
    if len <= 0 {
        return None;
    }
    let ptr = unsafe { CFDataGetBytePtr(output_data.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    if bytes.len() < 20 || bytes[..4] != [0xFF, 0xD8, 0xFF, 0xE0] || &bytes[6..11] != b"JFIF\0" {
        return None;
    }
    Some(bytes.to_vec())
}

pub(crate) fn encode_rgb(rgb: &[u8], width: u32, height: u32, quality: u8) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || width > JPEG_MAX_DIMENSION || height > JPEG_MAX_DIMENSION {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let src_row_bytes = w.checked_mul(3)?;
    let expected_len = src_row_bytes.checked_mul(h)?;
    if rgb.len() != expected_len {
        return None;
    }
    let dst_row_bytes = w.checked_mul(4)?;
    let dst_len = dst_row_bytes.checked_mul(h)?;
    let mut rgba = vec![0u8; dst_len];
    let src = VImageBuffer {
        data: rgb.as_ptr().cast_mut().cast(),
        height: h,
        width: w,
        row_bytes: src_row_bytes,
    };
    let dst = VImageBuffer {
        data: rgba.as_mut_ptr().cast(),
        height: h,
        width: w,
        row_bytes: dst_row_bytes,
    };
    let status = unsafe {
        vImageConvert_RGB888toRGBA8888(&src, ptr::null(), 255, &dst, false, KV_IMAGE_NO_FLAGS)
    };
    if status != KV_IMAGE_NO_ERROR {
        return None;
    }
    encode_rgba_skip_alpha(&rgba, width, height, quality)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_meta::{Colour, ImageMeta, tag_jpeg};

    #[test]
    fn native_imageio_jpeg_encodes_rgb_and_rgba_identically() {
        let mut rgba = vec![0u8; 64 * 48 * 4];
        for y in 0..48usize {
            for x in 0..64usize {
                let i = (y * 64 + x) * 4;
                rgba[i] = (x * 4) as u8;
                rgba[i + 1] = (y * 5) as u8;
                rgba[i + 2] = ((x + y) * 2) as u8;
                rgba[i + 3] = 128;
            }
        }
        let rgb = crate::codec::rgba_to_rgb(&rgba);
        let from_rgba = encode_rgba_skip_alpha(&rgba, 64, 48, 92).expect("ImageIO RGBA encode");
        let from_rgb = encode_rgb(&rgb, 64, 48, 92).expect("ImageIO RGB encode");
        assert_eq!(from_rgba, from_rgb);
        assert_eq!(&from_rgba[..4], &[0xFF, 0xD8, 0xFF, 0xE0]);
        assert_eq!(&from_rgba[6..11], b"JFIF\0");

        let decoded = image::load_from_memory_with_format(&from_rgba, image::ImageFormat::Jpeg)
            .expect("decode ImageIO JPEG")
            .into_rgb8();
        assert_eq!(decoded.dimensions(), (64, 48));
        let center = decoded.get_pixel(32, 24).0;
        assert!(center[0].abs_diff(128) <= 6, "red mismatch: {center:?}");
        assert!(center[1].abs_diff(120) <= 6, "green mismatch: {center:?}");
        assert!(center[2].abs_diff(112) <= 6, "blue mismatch: {center:?}");
    }

    #[test]
    fn native_imageio_jpeg_honours_quality_and_tag_jpeg_metadata() {
        let mut rgba = vec![0u8; 64 * 64 * 4];
        for y in 0..64usize {
            for x in 0..64usize {
                let i = (y * 64 + x) * 4;
                rgba[i] = ((x * 7 + y * 3) & 255) as u8;
                rgba[i + 1] = (((x * 5) ^ (y * 11)) & 255) as u8;
                rgba[i + 2] = ((x * 13 + y * 17) & 255) as u8;
                rgba[i + 3] = 255;
            }
        }
        let low = encode_rgba_skip_alpha(&rgba, 64, 64, 20).expect("low quality");
        let high = encode_rgba_skip_alpha(&rgba, 64, 64, 95).expect("high quality");
        assert!(low.len() < high.len());

        let meta = ImageMeta {
            dpi: Some(144.0),
            colour: Colour::Profile(vec![9u8; 400].into()),
        };
        let tagged = tag_jpeg(high.clone(), &meta);
        assert!(tagged.len() > high.len());
        assert_eq!(tagged[13], 1);
        assert_eq!(u16::from_be_bytes([tagged[14], tagged[15]]), 144);
        assert_eq!(u16::from_be_bytes([tagged[16], tagged[17]]), 144);
        assert!(
            tagged.windows(12).any(|w| w == b"ICC_PROFILE\0"),
            "tagged JPEG must contain ICC_PROFILE marker"
        );
        let decoded = image::load_from_memory_with_format(&tagged, image::ImageFormat::Jpeg)
            .expect("tagged JPEG decodes");
        assert_eq!(decoded.width(), 64);
        assert_eq!(decoded.height(), 64);
    }

    #[test]
    fn native_imageio_jpeg_rejects_invalid_inputs() {
        assert!(encode_rgba_skip_alpha(&[], 0, 10, 90).is_none());
        assert!(encode_rgba_skip_alpha(&[], 10, 0, 90).is_none());
        assert!(encode_rgba_skip_alpha(&[0u8; 4], 2, 2, 90).is_none());
        assert!(encode_rgb(&[], 0, 10, 90).is_none());
        assert!(encode_rgb(&[0u8; 3], 2, 2, 90).is_none());
    }

    #[test]
    fn null_guard_constructors_return_none_without_releasing() {
        assert!(CfGuard::new(ptr::null()).is_none());
        assert!(ColorSpaceGuard::new(ptr::null()).is_none());
        assert!(DataProviderGuard::new(ptr::null()).is_none());
        assert!(ImageGuard::new(ptr::null()).is_none());
    }
}
