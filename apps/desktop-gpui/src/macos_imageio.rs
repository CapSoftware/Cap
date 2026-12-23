use std::ffi::c_void;
use std::path::Path;
use std::ptr;

use cap_gpui_kernels::image_meta::{Colour, ImageMeta};
use core_foundation::base::{CFType, TCFType as _};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use image::RgbaImage;

const CG_IMAGE_ALPHA_LAST: u32 = 3;
const CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 5;
const CG_BITMAP_BYTE_ORDER_32_BIG: u32 = 4 << 12;
const CG_RENDERING_INTENT_DEFAULT: i32 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    #[link_name = "CFRelease"]
    fn cf_release(object: *const c_void);
    #[link_name = "CFDataCreateMutable"]
    fn cf_data_create_mutable(allocator: *const c_void, capacity: isize) -> *mut c_void;
    #[link_name = "CFDataGetLength"]
    fn cf_data_get_length(data: *const c_void) -> isize;
    #[link_name = "CFDataGetBytePtr"]
    fn cf_data_get_byte_ptr(data: *const c_void) -> *const u8;
    #[link_name = "CFPreferencesAppSynchronize"]
    fn cf_preferences_app_synchronize(application_id: CFStringRef) -> u8;
    #[link_name = "CFPreferencesCopyAppValue"]
    fn cf_preferences_copy_app_value(
        key: CFStringRef,
        application_id: CFStringRef,
    ) -> *const c_void;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    #[link_name = "kCGColorSpaceSRGB"]
    static COLOR_SPACE_SRGB: CFStringRef;
    #[link_name = "CGColorSpaceCreateWithName"]
    fn cg_color_space_create_with_name(name: CFStringRef) -> *const c_void;
    #[link_name = "CGColorSpaceCreateWithICCData"]
    fn cg_color_space_create_with_icc_data(data: *const c_void) -> *const c_void;
    #[link_name = "CGColorSpaceRelease"]
    fn cg_color_space_release(space: *const c_void);
    #[link_name = "CGDataProviderCreateWithData"]
    fn cg_data_provider_create_with_data(
        info: *mut c_void,
        data: *const c_void,
        size: usize,
        release_data: Option<unsafe extern "C" fn(*mut c_void, *const c_void, usize)>,
    ) -> *const c_void;
    #[link_name = "CGDataProviderRelease"]
    fn cg_data_provider_release(provider: *const c_void);
    #[link_name = "CGImageCreate"]
    fn cg_image_create(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        space: *const c_void,
        bitmap_info: u32,
        provider: *const c_void,
        decode: *const f64,
        should_interpolate: bool,
        intent: i32,
    ) -> *const c_void;
    #[link_name = "CGImageGetWidth"]
    fn cg_image_get_width(image: *const c_void) -> usize;
    #[link_name = "CGImageGetHeight"]
    fn cg_image_get_height(image: *const c_void) -> usize;
    #[link_name = "CGImageRelease"]
    fn cg_image_release(image: *const c_void);
    #[link_name = "CGBitmapContextCreate"]
    fn cg_bitmap_context_create(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *const c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    #[link_name = "CGBitmapContextCreateImage"]
    fn cg_bitmap_context_create_image(context: *mut c_void) -> *const c_void;
    #[link_name = "CGContextSetRGBFillColor"]
    fn cg_context_set_rgb_fill_color(
        context: *mut c_void,
        red: f64,
        green: f64,
        blue: f64,
        alpha: f64,
    );
    #[link_name = "CGContextFillRect"]
    fn cg_context_fill_rect(context: *mut c_void, rect: CGRect);
    #[link_name = "CGContextDrawImage"]
    fn cg_context_draw_image(context: *mut c_void, rect: CGRect, image: *const c_void);
    #[link_name = "CGContextRelease"]
    fn cg_context_release(context: *mut c_void);
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    #[link_name = "CGImageSourceCreateWithURL"]
    fn cg_image_source_create_with_url(url: *const c_void, options: *const c_void)
    -> *const c_void;
    #[link_name = "CGImageSourceGetCount"]
    fn cg_image_source_get_count(source: *const c_void) -> usize;
    #[link_name = "CGImageSourceCopyPropertiesAtIndex"]
    fn cg_image_source_copy_properties_at_index(
        source: *const c_void,
        index: usize,
        options: *const c_void,
    ) -> *const c_void;
    #[link_name = "CGImageSourceCreateImageAtIndex"]
    fn cg_image_source_create_image_at_index(
        source: *const c_void,
        index: usize,
        options: *const c_void,
    ) -> *const c_void;
    #[link_name = "CGImageSourceCreateThumbnailAtIndex"]
    fn cg_image_source_create_thumbnail_at_index(
        source: *const c_void,
        index: usize,
        options: *const c_void,
    ) -> *const c_void;
    #[link_name = "CGImageDestinationCreateWithData"]
    fn cg_image_destination_create_with_data(
        data: *mut c_void,
        uti: CFStringRef,
        count: usize,
        options: *const c_void,
    ) -> *const c_void;
    #[link_name = "CGImageDestinationCreateWithURL"]
    fn cg_image_destination_create_with_url(
        url: *const c_void,
        uti: CFStringRef,
        count: usize,
        options: *const c_void,
    ) -> *const c_void;
    #[link_name = "CGImageDestinationAddImage"]
    fn cg_image_destination_add_image(
        dest: *const c_void,
        image: *const c_void,
        properties: *const c_void,
    );
    #[link_name = "CGImageDestinationFinalize"]
    fn cg_image_destination_finalize(dest: *const c_void) -> bool;

    #[link_name = "kCGImagePropertyPixelWidth"]
    static IMAGE_PROPERTY_PIXEL_WIDTH: CFStringRef;
    #[link_name = "kCGImagePropertyPixelHeight"]
    static IMAGE_PROPERTY_PIXEL_HEIGHT: CFStringRef;
    #[link_name = "kCGImagePropertyOrientation"]
    static IMAGE_PROPERTY_ORIENTATION: CFStringRef;
    #[link_name = "kCGImagePropertyDPIWidth"]
    static IMAGE_PROPERTY_DPI_WIDTH: CFStringRef;
    #[link_name = "kCGImagePropertyDPIHeight"]
    static IMAGE_PROPERTY_DPI_HEIGHT: CFStringRef;
    #[link_name = "kCGImageSourceShouldCache"]
    static IMAGE_SOURCE_SHOULD_CACHE: CFStringRef;
    #[link_name = "kCGImageSourceCreateThumbnailFromImageAlways"]
    static IMAGE_SOURCE_CREATE_THUMBNAIL_FROM_IMAGE_ALWAYS: CFStringRef;
    #[link_name = "kCGImageSourceCreateThumbnailWithTransform"]
    static IMAGE_SOURCE_CREATE_THUMBNAIL_WITH_TRANSFORM: CFStringRef;
    #[link_name = "kCGImageSourceThumbnailMaxPixelSize"]
    static IMAGE_SOURCE_THUMBNAIL_MAX_PIXEL_SIZE: CFStringRef;
    #[link_name = "kCGImageDestinationLossyCompressionQuality"]
    static IMAGE_DESTINATION_LOSSY_COMPRESSION_QUALITY: CFStringRef;
}

#[cfg(test)]
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    #[link_name = "CGImageSourceGetType"]
    fn cg_image_source_get_type(source: *const c_void) -> CFStringRef;
    #[link_name = "kCGImagePropertyDepth"]
    static IMAGE_PROPERTY_DEPTH: CFStringRef;
    #[link_name = "kCGImagePropertyProfileName"]
    static IMAGE_PROPERTY_PROFILE_NAME: CFStringRef;
    #[link_name = "kCGImagePropertyHasAlpha"]
    static IMAGE_PROPERTY_HAS_ALPHA: CFStringRef;
}

struct OwnedRef {
    ptr: *const c_void,
    release: unsafe extern "C" fn(*const c_void),
}

impl OwnedRef {
    fn new(ptr: *const c_void, release: unsafe extern "C" fn(*const c_void)) -> Option<Self> {
        if ptr.is_null() {
            return None;
        }
        Some(Self { ptr, release })
    }

    fn as_ptr(&self) -> *const c_void {
        self.ptr
    }
}

impl Drop for OwnedRef {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { (self.release)(self.ptr) }
        }
    }
}

struct OwnedMutableData(*mut c_void);

struct OwnedContext(*mut c_void);

impl OwnedContext {
    fn new(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() {
            return None;
        }
        Some(Self(ptr))
    }

    fn as_mut_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedContext {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { cg_context_release(self.0) }
        }
    }
}

impl OwnedMutableData {
    fn new() -> Option<Self> {
        let ptr = unsafe { cf_data_create_mutable(ptr::null(), 0) };
        if ptr.is_null() {
            return None;
        }
        Some(Self(ptr))
    }

    fn as_mut_ptr(&self) -> *mut c_void {
        self.0
    }

    fn as_slice(&self) -> &[u8] {
        let len = unsafe { cf_data_get_length(self.0.cast()) };
        if len <= 0 {
            return &[];
        }
        let ptr = unsafe { cf_data_get_byte_ptr(self.0.cast()) };
        if ptr.is_null() {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(ptr, len as usize) }
    }
}

impl Drop for OwnedMutableData {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { cf_release(self.0.cast()) }
        }
    }
}

fn cf_static_string(raw: CFStringRef) -> CFString {
    unsafe { CFString::wrap_under_get_rule(raw) }
}

fn no_cache_options() -> CFDictionary<CFType, CFType> {
    CFDictionary::from_CFType_pairs(&[(
        cf_static_string(unsafe { IMAGE_SOURCE_SHOULD_CACHE }).as_CFType(),
        CFBoolean::false_value().as_CFType(),
    )])
}

fn dict_get_raw(dict: &CFDictionary, key: CFStringRef) -> Option<CFType> {
    let value = dict.find(key.cast::<c_void>())?;
    let ptr = *value;
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { CFType::wrap_under_get_rule(ptr) })
}

fn dict_get_u32(dict: &CFDictionary, key: CFStringRef) -> Option<u32> {
    let number = dict_get_raw(dict, key)?.downcast::<CFNumber>()?;
    u32::try_from(number.to_i64()?).ok()
}

#[cfg(test)]
fn dict_get_f64(dict: &CFDictionary, key: CFStringRef) -> Option<f64> {
    dict_get_raw(dict, key)?.downcast::<CFNumber>()?.to_f64()
}

#[cfg(test)]
fn dict_get_bool(dict: &CFDictionary, key: CFStringRef) -> Option<bool> {
    dict_get_raw(dict, key)?
        .downcast::<CFBoolean>()
        .map(bool::from)
}

#[cfg(test)]
fn dict_get_string(dict: &CFDictionary, key: CFStringRef) -> Option<String> {
    dict_get_raw(dict, key)?
        .downcast::<CFString>()
        .map(|s| s.to_string())
}

fn copy_source_properties(
    source: &OwnedRef,
    options: &CFDictionary<CFType, CFType>,
) -> Option<CFDictionary> {
    let raw = unsafe {
        cg_image_source_copy_properties_at_index(
            source.as_ptr(),
            0,
            options.as_concrete_TypeRef().cast(),
        )
    };
    if raw.is_null() {
        return None;
    }
    Some(unsafe { CFDictionary::wrap_under_create_rule(raw.cast()) })
}

fn create_color_space(colour: &Colour) -> Result<OwnedRef, String> {
    if let Colour::Profile(icc) = colour {
        let data = CFData::from_buffer(icc);
        if let Some(space) = OwnedRef::new(
            unsafe { cg_color_space_create_with_icc_data(data.as_concrete_TypeRef().cast()) },
            cg_color_space_release,
        ) {
            return Ok(space);
        }
    }
    OwnedRef::new(
        unsafe { cg_color_space_create_with_name(COLOR_SPACE_SRGB) },
        cg_color_space_release,
    )
    .ok_or_else(|| "HEIC encoding failed".into())
}

pub fn encode_rgba_heic(
    image: &RgbaImage,
    meta: &ImageMeta,
    quality: Option<f64>,
) -> Result<Vec<u8>, String> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    if width == 0 || height == 0 {
        return Err("HEIC encoding failed".into());
    }
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| "HEIC encoding failed".to_string())?;
    let color_space = create_color_space(&meta.colour)?;
    let opaque = cap_gpui_kernels::screenshot::is_opaque(image);
    let alpha_info = if opaque {
        CG_IMAGE_ALPHA_NONE_SKIP_LAST
    } else {
        CG_IMAGE_ALPHA_LAST
    };
    let bitmap_info = alpha_info | CG_BITMAP_BYTE_ORDER_32_BIG;
    let raw = image.as_raw();
    // SAFETY: `dest`, `cg_image`, and `provider` are explicitly dropped after synchronous
    // `CGImageDestinationFinalize` returns and before `raw` is released.
    let provider = OwnedRef::new(
        unsafe {
            cg_data_provider_create_with_data(ptr::null_mut(), raw.as_ptr().cast(), raw.len(), None)
        },
        cg_data_provider_release,
    )
    .ok_or_else(|| "HEIC encoding failed".to_string())?;
    let cg_image = OwnedRef::new(
        unsafe {
            cg_image_create(
                width,
                height,
                8,
                32,
                bytes_per_row,
                color_space.as_ptr(),
                bitmap_info,
                provider.as_ptr(),
                ptr::null(),
                false,
                CG_RENDERING_INTENT_DEFAULT,
            )
        },
        cg_image_release,
    )
    .ok_or_else(|| "HEIC encoding failed".to_string())?;
    let output = OwnedMutableData::new().ok_or_else(|| "HEIC encoding failed".to_string())?;
    let uti = CFString::from_static_string("public.heic");
    let dest = OwnedRef::new(
        unsafe {
            cg_image_destination_create_with_data(
                output.as_mut_ptr(),
                uti.as_concrete_TypeRef(),
                1,
                ptr::null(),
            )
        },
        cf_release,
    )
    .ok_or_else(|| "HEIC encoding failed".to_string())?;

    let mut properties: Vec<(CFType, CFType)> = Vec::new();
    if let Some(q) = quality
        && q.is_finite()
    {
        properties.push((
            cf_static_string(unsafe { IMAGE_DESTINATION_LOSSY_COMPRESSION_QUALITY }).as_CFType(),
            CFNumber::from(q.clamp(0.0, 1.0)).as_CFType(),
        ));
    }
    if let Some(dpi) = meta.dpi
        && dpi.is_finite()
        && dpi > 0.0
    {
        properties.push((
            cf_static_string(unsafe { IMAGE_PROPERTY_DPI_WIDTH }).as_CFType(),
            CFNumber::from(dpi).as_CFType(),
        ));
        properties.push((
            cf_static_string(unsafe { IMAGE_PROPERTY_DPI_HEIGHT }).as_CFType(),
            CFNumber::from(dpi).as_CFType(),
        ));
    }
    let props_dict = (!properties.is_empty()).then(|| CFDictionary::from_CFType_pairs(&properties));
    let props_ptr = props_dict
        .as_ref()
        .map_or(ptr::null(), |dict| dict.as_concrete_TypeRef().cast());

    unsafe {
        cg_image_destination_add_image(dest.as_ptr(), cg_image.as_ptr(), props_ptr);
    }
    let finalized = unsafe { cg_image_destination_finalize(dest.as_ptr()) };
    drop(dest);
    drop(cg_image);
    drop(provider);
    drop(color_space);

    if !finalized {
        return Err("HEIC encoding failed".into());
    }
    let bytes = output.as_slice();
    if bytes.is_empty() {
        return Err("HEIC encoding failed".into());
    }
    Ok(bytes.to_vec())
}

fn create_thumbnail(source: &OwnedRef, max_pixel_size: u32) -> Option<OwnedRef> {
    let options = CFDictionary::from_CFType_pairs(&[
        (
            cf_static_string(unsafe { IMAGE_SOURCE_CREATE_THUMBNAIL_FROM_IMAGE_ALWAYS })
                .as_CFType(),
            CFBoolean::true_value().as_CFType(),
        ),
        (
            cf_static_string(unsafe { IMAGE_SOURCE_CREATE_THUMBNAIL_WITH_TRANSFORM }).as_CFType(),
            CFBoolean::true_value().as_CFType(),
        ),
        (
            cf_static_string(unsafe { IMAGE_SOURCE_THUMBNAIL_MAX_PIXEL_SIZE }).as_CFType(),
            CFNumber::from(i64::from(max_pixel_size)).as_CFType(),
        ),
        (
            cf_static_string(unsafe { IMAGE_SOURCE_SHOULD_CACHE }).as_CFType(),
            CFBoolean::false_value().as_CFType(),
        ),
    ]);
    OwnedRef::new(
        unsafe {
            cg_image_source_create_thumbnail_at_index(
                source.as_ptr(),
                0,
                options.as_concrete_TypeRef().cast(),
            )
        },
        cg_image_release,
    )
}

fn render_to_srgb_opaque(image: &OwnedRef) -> Result<OwnedRef, String> {
    let width = unsafe { cg_image_get_width(image.as_ptr()) };
    let height = unsafe { cg_image_get_height(image.as_ptr()) };
    if width == 0 || height == 0 {
        return Err("decoded image has empty dimensions".into());
    }
    let color_space = OwnedRef::new(
        unsafe { cg_color_space_create_with_name(COLOR_SPACE_SRGB) },
        cg_color_space_release,
    )
    .ok_or_else(|| "failed to create sRGB color space".to_string())?;
    let bitmap_info = CG_IMAGE_ALPHA_NONE_SKIP_LAST | CG_BITMAP_BYTE_ORDER_32_BIG;
    let context = OwnedContext::new(unsafe {
        cg_bitmap_context_create(
            ptr::null_mut(),
            width,
            height,
            8,
            0,
            color_space.as_ptr(),
            bitmap_info,
        )
    })
    .ok_or_else(|| "failed to create sRGB bitmap context".to_string())?;
    let rect = CGRect {
        x: 0.0,
        y: 0.0,
        width: width as f64,
        height: height as f64,
    };
    unsafe {
        cg_context_set_rgb_fill_color(context.as_mut_ptr(), 1.0, 1.0, 1.0, 1.0);
        cg_context_fill_rect(context.as_mut_ptr(), rect);
        cg_context_draw_image(context.as_mut_ptr(), rect, image.as_ptr());
    }
    OwnedRef::new(
        unsafe { cg_bitmap_context_create_image(context.as_mut_ptr()) },
        cg_image_release,
    )
    .ok_or_else(|| "failed to create sRGB image".to_string())
}

pub fn convert_image_to_jpeg_within(
    source: &Path,
    output: &Path,
    max_dimension: u32,
    quality: u8,
) -> Result<(), String> {
    if max_dimension == 0 {
        return Err("invalid max dimension".into());
    }
    let source_url = CFURL::from_path(source, false)
        .ok_or_else(|| format!("invalid source path: {}", source.display()))?;
    let output_url = CFURL::from_path(output, false)
        .ok_or_else(|| format!("invalid output path: {}", output.display()))?;
    let no_cache = no_cache_options();
    let img_source = OwnedRef::new(
        unsafe {
            cg_image_source_create_with_url(
                source_url.as_concrete_TypeRef().cast(),
                no_cache.as_concrete_TypeRef().cast(),
            )
        },
        cf_release,
    )
    .ok_or_else(|| format!("failed to open image source: {}", source.display()))?;
    if unsafe { cg_image_source_get_count(img_source.as_ptr()) } == 0 {
        return Err(format!("image source has no images: {}", source.display()));
    }

    let header = copy_source_properties(&img_source, &no_cache);
    let dims = header.as_ref().and_then(|dict| {
        Some((
            dict_get_u32(dict, unsafe { IMAGE_PROPERTY_PIXEL_WIDTH })?,
            dict_get_u32(dict, unsafe { IMAGE_PROPERTY_PIXEL_HEIGHT })?,
        ))
    });
    let orientation = header
        .as_ref()
        .and_then(|dict| dict_get_u32(dict, unsafe { IMAGE_PROPERTY_ORIENTATION }));
    let needs_transform = orientation.is_some_and(|value| value != 1);

    let cg_image = match dims {
        Some((width, height)) if width > 0 && height > 0 => {
            let longest = width.max(height);
            if longest > max_dimension || needs_transform {
                create_thumbnail(&img_source, longest.min(max_dimension))
            } else {
                OwnedRef::new(
                    unsafe {
                        cg_image_source_create_image_at_index(
                            img_source.as_ptr(),
                            0,
                            no_cache.as_concrete_TypeRef().cast(),
                        )
                    },
                    cg_image_release,
                )
            }
        }
        _ => {
            let full = OwnedRef::new(
                unsafe {
                    cg_image_source_create_image_at_index(
                        img_source.as_ptr(),
                        0,
                        no_cache.as_concrete_TypeRef().cast(),
                    )
                },
                cg_image_release,
            );
            match full {
                Some(image) => {
                    let width = unsafe { cg_image_get_width(image.as_ptr()) };
                    let height = unsafe { cg_image_get_height(image.as_ptr()) };
                    let longest = width.max(height);
                    if longest > max_dimension as usize || needs_transform {
                        let capped = u32::try_from(longest)
                            .unwrap_or(max_dimension)
                            .min(max_dimension);
                        create_thumbnail(&img_source, capped)
                    } else {
                        Some(image)
                    }
                }
                None => None,
            }
        }
    }
    .ok_or_else(|| format!("failed to decode image: {}", source.display()))?;

    let srgb_image = render_to_srgb_opaque(&cg_image)?;

    let uti = CFString::from_static_string("public.jpeg");
    let dest = OwnedRef::new(
        unsafe {
            cg_image_destination_create_with_url(
                output_url.as_concrete_TypeRef().cast(),
                uti.as_concrete_TypeRef(),
                1,
                ptr::null(),
            )
        },
        cf_release,
    )
    .ok_or_else(|| format!("failed to create JPEG destination: {}", output.display()))?;
    let compression = f64::from(quality.min(100)) / 100.0;
    let dest_props = CFDictionary::from_CFType_pairs(&[(
        cf_static_string(unsafe { IMAGE_DESTINATION_LOSSY_COMPRESSION_QUALITY }).as_CFType(),
        CFNumber::from(compression).as_CFType(),
    )]);
    unsafe {
        cg_image_destination_add_image(
            dest.as_ptr(),
            srgb_image.as_ptr(),
            dest_props.as_concrete_TypeRef().cast(),
        );
    }
    if !unsafe { cg_image_destination_finalize(dest.as_ptr()) } {
        return Err(format!(
            "failed to write JPEG destination: {}",
            output.display()
        ));
    }
    Ok(())
}

pub fn copy_app_preference_value(domain: &str, key: &str) -> Option<CFType> {
    let domain = CFString::new(domain);
    let key = CFString::new(key);
    // Synchronize with cfprefsd so changes made by System Settings in another
    // process are visible immediately without spawning `/usr/bin/defaults`.
    unsafe {
        cf_preferences_app_synchronize(domain.as_concrete_TypeRef());
    }
    let raw = unsafe {
        cf_preferences_copy_app_value(key.as_concrete_TypeRef(), domain.as_concrete_TypeRef())
    };
    if raw.is_null() {
        return None;
    }
    Some(unsafe { CFType::wrap_under_create_rule(raw) })
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub struct ImageInfo {
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub orientation: Option<u32>,
    pub bits_per_sample: Option<u32>,
    pub profile: Option<String>,
    pub type_identifier: Option<String>,
    pub has_alpha: bool,
    pub dpi_width: Option<f64>,
    pub dpi_height: Option<f64>,
}

#[cfg(test)]
impl ImageInfo {
    pub fn oriented_dimensions(&self) -> (u32, u32) {
        match self.orientation {
            Some(5..=8) => (self.pixel_height, self.pixel_width),
            _ => (self.pixel_width, self.pixel_height),
        }
    }
}

#[cfg(test)]
pub fn probe_image_info(path: &Path) -> Result<ImageInfo, String> {
    let url =
        CFURL::from_path(path, false).ok_or_else(|| format!("invalid path: {}", path.display()))?;
    let no_cache = no_cache_options();
    let source = OwnedRef::new(
        unsafe {
            cg_image_source_create_with_url(
                url.as_concrete_TypeRef().cast(),
                no_cache.as_concrete_TypeRef().cast(),
            )
        },
        cf_release,
    )
    .ok_or_else(|| format!("failed to open image: {}", path.display()))?;
    if unsafe { cg_image_source_get_count(source.as_ptr()) } == 0 {
        return Err(format!("image has no frames: {}", path.display()));
    }
    let type_ref = unsafe { cg_image_source_get_type(source.as_ptr()) };
    let type_identifier = (!type_ref.is_null()).then(|| cf_static_string(type_ref).to_string());
    let properties = copy_source_properties(&source, &no_cache)
        .ok_or_else(|| format!("missing image properties: {}", path.display()))?;
    let pixel_width = dict_get_u32(&properties, unsafe { IMAGE_PROPERTY_PIXEL_WIDTH })
        .ok_or_else(|| format!("missing pixelWidth: {}", path.display()))?;
    let pixel_height = dict_get_u32(&properties, unsafe { IMAGE_PROPERTY_PIXEL_HEIGHT })
        .ok_or_else(|| format!("missing pixelHeight: {}", path.display()))?;
    Ok(ImageInfo {
        pixel_width,
        pixel_height,
        orientation: dict_get_u32(&properties, unsafe { IMAGE_PROPERTY_ORIENTATION }),
        bits_per_sample: dict_get_u32(&properties, unsafe { IMAGE_PROPERTY_DEPTH }),
        profile: dict_get_string(&properties, unsafe { IMAGE_PROPERTY_PROFILE_NAME }),
        type_identifier,
        has_alpha: dict_get_bool(&properties, unsafe { IMAGE_PROPERTY_HAS_ALPHA }).unwrap_or(false),
        dpi_width: dict_get_f64(&properties, unsafe { IMAGE_PROPERTY_DPI_WIDTH }),
        dpi_height: dict_get_f64(&properties, unsafe { IMAGE_PROPERTY_DPI_HEIGHT }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        #[link_name = "CFGetRetainCount"]
        fn cf_get_retain_count(object: *const c_void) -> isize;
    }

    struct ImageDiff {
        ssim: f64,
        psnr: f64,
        mad_rgb: f64,
        mad_alpha: f64,
    }

    fn rich_test_rgba(width: u32, height: u32, with_alpha: bool) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let r = ((x * 255) / width.max(1)) as u8;
            let g = ((y * 255) / height.max(1)) as u8;
            let checker = if ((x / 16) + (y / 16)) % 2 == 0 {
                220u8
            } else {
                40u8
            };
            let b = if (x % 64 < 3) || (y % 64 < 3) {
                250
            } else {
                ((u16::from(checker)
                    + u16::from(((x.wrapping_mul(3) ^ y.wrapping_mul(5)) & 0x7f) as u8))
                    / 2) as u8
            };
            let a = if !with_alpha {
                255
            } else {
                match (x * 5) / width.max(1) {
                    0 => 0,
                    1 => 64,
                    2 => 128,
                    3 => 192,
                    _ => 255,
                }
            };
            image::Rgba([r, g, b, a])
        })
    }

    fn compare_rgba(a: &RgbaImage, b: &RgbaImage) -> ImageDiff {
        assert_eq!(a.dimensions(), b.dimensions());
        let (w, h) = a.dimensions();
        let mut sq_err = 0f64;
        let mut abs_rgb = 0u64;
        let mut abs_alpha = 0u64;
        let a_raw = a.as_raw();
        let b_raw = b.as_raw();
        for (pa, pb) in a_raw.chunks_exact(4).zip(b_raw.chunks_exact(4)) {
            for c in 0..3 {
                let d = i32::from(pa[c]) - i32::from(pb[c]);
                sq_err += f64::from(d * d);
                abs_rgb += d.unsigned_abs() as u64;
            }
            abs_alpha += pa[3].abs_diff(pb[3]) as u64;
        }
        let pixels = f64::from(w) * f64::from(h);
        let mse = sq_err / (pixels * 3.0);
        let psnr = if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0_f64 * 255.0 / mse).log10()
        };
        let mad_rgb = abs_rgb as f64 / (pixels * 3.0);
        let mad_alpha = abs_alpha as f64 / pixels;

        let luma = |img: &RgbaImage, x: u32, y: u32| -> f64 {
            let [r, g, b, _] = img.get_pixel(x, y).0;
            0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b)
        };
        const C1: f64 = 6.5025;
        const C2: f64 = 58.5225;
        let mut ssim_sum = 0.0;
        let mut blocks = 0u64;
        let bx_count = (w / 8).max(1);
        let by_count = (h / 8).max(1);
        for by in 0..by_count {
            let y0 = by * 8;
            let y1 = (y0 + 8).min(h);
            for bx in 0..bx_count {
                let x0 = bx * 8;
                let x1 = (x0 + 8).min(w);
                let mut sum_x = 0.0;
                let mut sum_y = 0.0;
                let mut n = 0.0;
                for y in y0..y1 {
                    for x in x0..x1 {
                        sum_x += luma(a, x, y);
                        sum_y += luma(b, x, y);
                        n += 1.0;
                    }
                }
                let mu_x = sum_x / n;
                let mu_y = sum_y / n;
                let mut var_x = 0.0;
                let mut var_y = 0.0;
                let mut cov = 0.0;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let dx = luma(a, x, y) - mu_x;
                        let dy = luma(b, x, y) - mu_y;
                        var_x += dx * dx;
                        var_y += dy * dy;
                        cov += dx * dy;
                    }
                }
                var_x /= n;
                var_y /= n;
                cov /= n;
                let num = (2.0 * mu_x * mu_y + C1) * (2.0 * cov + C2);
                let den = (mu_x * mu_x + mu_y * mu_y + C1) * (var_x + var_y + C2);
                ssim_sum += num / den;
                blocks += 1;
            }
        }
        ImageDiff {
            ssim: ssim_sum / blocks as f64,
            psnr,
            mad_rgb,
            mad_alpha,
        }
    }

    fn legacy_sips_encode_heic(image: &RgbaImage, meta: &ImageMeta) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("image.png");
        let heic = dir.path().join("image.heic");
        crate::screenshot_canvas::output::write_image(
            image,
            crate::screenshot_canvas::output::SaveFormat::Png,
            &png,
            meta,
        )
        .unwrap();
        let status = Command::new("/usr/bin/sips")
            .args(["-s", "format", "heic"])
            .arg(&png)
            .arg("--out")
            .arg(&heic)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::read(heic).unwrap()
    }

    fn legacy_sips_convert_jpeg_within(source: &Path, output: &Path, max_dim: u32, quality: u8) {
        let dimensions = image::image_dimensions(source);
        let needs_downscale =
            dimensions.is_ok_and(|(width, height)| width > max_dim || height > max_dim);
        let mut command = Command::new("/usr/bin/sips");
        command
            .arg("-s")
            .arg("format")
            .arg("jpeg")
            .arg("-s")
            .arg("formatOptions")
            .arg(quality.to_string());
        if needs_downscale {
            command.arg("-Z").arg(max_dim.to_string());
        }
        let status = command
            .arg(source)
            .arg("--out")
            .arg(output)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn legacy_sips_probe(path: &Path) -> BTreeMap<String, String> {
        let output = Command::new("/usr/bin/sips")
            .args([
                "-g",
                "pixelWidth",
                "-g",
                "pixelHeight",
                "-g",
                "bitsPerSample",
                "-g",
                "profile",
                "-g",
                "typeIdentifier",
                "-g",
                "hasAlpha",
            ])
            .arg(path)
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        let mut map = BTreeMap::new();
        for line in text.lines() {
            if let Some((key, value)) = line.split_once(':') {
                let key = key.trim();
                let value = value.trim();
                if !key.is_empty() && !key.starts_with('/') {
                    map.insert(key.to_string(), value.to_string());
                }
            }
        }
        map
    }

    fn make_exif_rotated_jpeg(
        dir: &Path,
        name: &str,
        width: u32,
        height: u32,
        orientation: u16,
    ) -> std::path::PathBuf {
        let base_path = dir.join(format!("{name}_base.jpg"));
        let img = image::RgbImage::from_fn(width, height, |x, y| {
            let r = if x < width / 2 { 220 } else { 40 };
            let g = if y < height / 2 { 200 } else { 50 };
            image::Rgb([r, g, 120])
        });
        img.save(&base_path).unwrap();
        let base_bytes = std::fs::read(&base_path).unwrap();
        let mut tiff = vec![
            b'M', b'M', 0x00, 0x2a, 0x00, 0x00, 0x00, 0x08, 0x00, 0x01, 0x01, 0x12, 0x00, 0x03,
            0x00, 0x00, 0x00, 0x01,
        ];
        tiff.extend_from_slice(&orientation.to_be_bytes());
        tiff.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        let mut out = Vec::with_capacity(base_bytes.len() + 10 + tiff.len());
        out.extend_from_slice(&base_bytes[..2]);
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&((8 + tiff.len()) as u16).to_be_bytes());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&tiff);
        out.extend_from_slice(&base_bytes[2..]);
        let path = dir.join(format!("{name}.jpg"));
        std::fs::write(&path, out).unwrap();
        path
    }

    #[test]
    fn encode_heic_matches_sips_at_1080p_and_4k_and_preserves_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let meta = ImageMeta {
            dpi: Some(144.0),
            colour: Colour::Srgb,
        };
        for (width, height) in [(1920, 1080), (3840, 2160)] {
            let source = rich_test_rgba(width, height, false);
            let native_bytes = encode_rgba_heic(&source, &meta, None).unwrap();
            let sips_bytes = legacy_sips_encode_heic(&source, &meta);

            let native_path = dir.path().join(format!("native_{width}x{height}.heic"));
            std::fs::write(&native_path, &native_bytes).unwrap();
            let info = probe_image_info(&native_path).unwrap();
            assert_eq!((info.pixel_width, info.pixel_height), (width, height));
            assert_eq!(info.type_identifier.as_deref(), Some("public.heic"));
            assert!(!info.has_alpha);
            assert_eq!(info.profile.as_deref(), Some("sRGB IEC61966-2.1"));
            assert!((info.dpi_width.unwrap() - 144.0).abs() < 0.5, "{info:?}");
            assert!((info.dpi_height.unwrap() - 144.0).abs() < 0.5, "{info:?}");

            let native_dec = crate::image_open::decode(&native_bytes).unwrap();
            let sips_dec = crate::image_open::decode(&sips_bytes).unwrap();
            assert_eq!(native_dec.dimensions(), (width, height));
            let diff = compare_rgba(&native_dec, &sips_dec);
            eprintln!(
                "PARITY encode_heic {width}x{height}: ssim={:.6} psnr={:.2}dB mad_rgb={:.4} native_bytes={} sips_bytes={}",
                diff.ssim,
                diff.psnr,
                diff.mad_rgb,
                native_bytes.len(),
                sips_bytes.len()
            );
            assert!(
                diff.ssim >= 0.995,
                "{width}x{height} SSIM vs sips too low: {:.6} (PSNR {:.2} dB, MAD {:.3})",
                diff.ssim,
                diff.psnr,
                diff.mad_rgb
            );
            assert!(
                diff.mad_rgb <= 2.0,
                "{width}x{height} MAD vs sips too high: {:.3}",
                diff.mad_rgb
            );
        }

        let alpha_src = rich_test_rgba(320, 180, true);
        let native_alpha = encode_rgba_heic(&alpha_src, &meta, None).unwrap();
        let sips_alpha = legacy_sips_encode_heic(&alpha_src, &meta);
        let native_alpha_dec = crate::image_open::decode(&native_alpha).unwrap();
        let sips_alpha_dec = crate::image_open::decode(&sips_alpha).unwrap();
        let alpha_diff = compare_rgba(&native_alpha_dec, &sips_alpha_dec);
        assert!(
            alpha_diff.ssim >= 0.995,
            "alpha SSIM vs sips too low: {:.6}, mad_rgb={:.3}, mad_alpha={:.3}",
            alpha_diff.ssim,
            alpha_diff.mad_rgb,
            alpha_diff.mad_alpha
        );
        assert!(
            alpha_diff.mad_alpha <= 2.0,
            "alpha MAD vs sips too high: {:.3}",
            alpha_diff.mad_alpha
        );

        let p3_path = Path::new("/System/Library/ColorSync/Profiles/Display P3.icc");
        if let Ok(icc) = std::fs::read(p3_path) {
            let p3_meta = ImageMeta {
                dpi: None,
                colour: Colour::Profile(icc.into()),
            };
            let small = rich_test_rgba(64, 64, false);
            let p3_bytes = encode_rgba_heic(&small, &p3_meta, None).unwrap();
            let p3_out = dir.path().join("p3.heic");
            std::fs::write(&p3_out, &p3_bytes).unwrap();
            let p3_info = probe_image_info(&p3_out).unwrap();
            assert!(
                p3_info
                    .profile
                    .as_deref()
                    .is_some_and(|p| p.contains("Display P3")),
                "{p3_info:?}"
            );
        }

        let bad_icc_meta = ImageMeta {
            dpi: None,
            colour: Colour::Profile(vec![7u8; 64].into()),
        };
        let small = rich_test_rgba(64, 64, false);
        assert!(encode_rgba_heic(&small, &bad_icc_meta, None).is_ok());

        let high_q = encode_rgba_heic(&rich_test_rgba(256, 256, false), &meta, Some(0.95)).unwrap();
        let low_q = encode_rgba_heic(&rich_test_rgba(256, 256, false), &meta, Some(0.35)).unwrap();
        assert!(
            low_q.len() < high_q.len(),
            "low={} high={}",
            low_q.len(),
            high_q.len()
        );

        assert!(encode_rgba_heic(&RgbaImage::new(0, 0), &meta, None).is_err());
    }

    #[test]
    fn encode_heic_releases_data_provider_synchronously() {
        let image = rich_test_rgba(128, 128, false);
        let raw = image.as_raw();
        let color_space = create_color_space(&Colour::Srgb).unwrap();
        let provider = OwnedRef::new(
            unsafe {
                cg_data_provider_create_with_data(
                    ptr::null_mut(),
                    raw.as_ptr().cast(),
                    raw.len(),
                    None,
                )
            },
            cg_data_provider_release,
        )
        .unwrap();
        let cg_image = OwnedRef::new(
            unsafe {
                cg_image_create(
                    128,
                    128,
                    8,
                    32,
                    128 * 4,
                    color_space.as_ptr(),
                    CG_IMAGE_ALPHA_NONE_SKIP_LAST | CG_BITMAP_BYTE_ORDER_32_BIG,
                    provider.as_ptr(),
                    ptr::null(),
                    false,
                    CG_RENDERING_INTENT_DEFAULT,
                )
            },
            cg_image_release,
        )
        .unwrap();
        let output = OwnedMutableData::new().unwrap();
        let uti = CFString::from_static_string("public.heic");
        let dest = OwnedRef::new(
            unsafe {
                cg_image_destination_create_with_data(
                    output.as_mut_ptr(),
                    uti.as_concrete_TypeRef(),
                    1,
                    ptr::null(),
                )
            },
            cf_release,
        )
        .unwrap();
        unsafe {
            cg_image_destination_add_image(dest.as_ptr(), cg_image.as_ptr(), ptr::null());
        }
        assert!(unsafe { cg_image_destination_finalize(dest.as_ptr()) });
        drop(dest);
        drop(cg_image);
        assert_eq!(unsafe { cf_get_retain_count(provider.as_ptr()) }, 1);
    }

    #[test]
    fn convert_to_jpeg_matches_sips_quality_and_dimensions() {
        let dir = tempfile::tempdir().unwrap();
        let png_path = dir.path().join("wallpaper.png");
        let src = rich_test_rgba(3000, 1500, false);
        src.save(&png_path).unwrap();

        let native_out = dir.path().join("native.jpg");
        let sips_out = dir.path().join("sips.jpg");
        convert_image_to_jpeg_within(&png_path, &native_out, 2560, 82).unwrap();
        legacy_sips_convert_jpeg_within(&png_path, &sips_out, 2560, 82);

        let native_info = probe_image_info(&native_out).unwrap();
        let sips_info = probe_image_info(&sips_out).unwrap();
        assert_eq!(native_info.type_identifier.as_deref(), Some("public.jpeg"));
        assert_eq!(
            (native_info.pixel_width, native_info.pixel_height),
            (2560, 1280)
        );
        assert_eq!(
            (native_info.pixel_width, native_info.pixel_height),
            (sips_info.pixel_width, sips_info.pixel_height)
        );

        let native_dec = image::open(&native_out).unwrap().into_rgba8();
        let sips_dec = image::open(&sips_out).unwrap().into_rgba8();
        let diff = compare_rgba(&native_dec, &sips_dec);
        assert!(
            diff.ssim >= 0.99,
            "JPEG resize SSIM vs sips too low: {:.6} (MAD {:.3})",
            diff.ssim,
            diff.mad_rgb
        );

        let small_path = dir.path().join("small.png");
        rich_test_rgba(64, 32, false).save(&small_path).unwrap();
        let small_out = dir.path().join("small.jpg");
        convert_image_to_jpeg_within(&small_path, &small_out, 2560, 82).unwrap();
        assert_eq!(image::image_dimensions(&small_out).unwrap(), (64, 32));
    }

    #[test]
    fn a_display_p3_wallpaper_is_saved_as_srgb() {
        let dir = tempfile::tempdir().unwrap();
        let icc = std::fs::read("/System/Library/ColorSync/Profiles/Display P3.icc").unwrap();
        let p3 = ImageMeta {
            dpi: None,
            colour: Colour::Profile(icc.into()),
        };
        let wallpaper = |size: (u32, u32), colour: [u8; 4]| {
            let image = RgbaImage::from_fn(size.0, size.1, |x, _| {
                if x < size.0 / 2 {
                    image::Rgba(colour)
                } else {
                    image::Rgba([255, 0, 0, 255])
                }
            });
            encode_rgba_heic(&image, &p3, Some(1.0)).unwrap()
        };
        for size in [(64, 32), (3000, 1500)] {
            for colour in [
                [200, 100, 50, 255],
                [40, 120, 200, 255],
                [220, 40, 40, 255],
                [40, 220, 40, 255],
            ] {
                let heic = wallpaper(size, colour);
                let source = dir.path().join("p3.heic");
                let output = dir.path().join("p3.jpg");
                std::fs::write(&source, &heic).unwrap();
                convert_image_to_jpeg_within(&source, &output, 2560, 82).unwrap();

                let srgb = crate::image_open::decode(&heic).unwrap();
                let previous = cap_gpui_kernels::codec::encode_jpeg_rgba_as_rgb(&srgb, 82).unwrap();
                let pixel = |bytes: &[u8]| {
                    let image = image::load_from_memory(bytes).unwrap().into_rgba8();
                    let (w, h) = image.dimensions();
                    image.get_pixel(w / 4, h / 2).0
                };
                let expected = pixel(&previous);
                let saved = pixel(&std::fs::read(&output).unwrap());
                assert!(
                    expected.iter().zip(colour).any(|(e, c)| e.abs_diff(c) > 8),
                    "{colour:?} at {size:?}: expected {expected:?} too close to raw P3"
                );
                assert!(
                    saved.iter().zip(colour).any(|(s, c)| s.abs_diff(c) > 8),
                    "{colour:?} at {size:?}: saved {saved:?} still matches unconverted P3"
                );
                assert!(
                    saved.iter().zip(expected).all(|(s, e)| s.abs_diff(e) <= 4),
                    "{colour:?} at {size:?}: {saved:?} instead of {expected:?}"
                );

                let info = probe_image_info(&output).unwrap();
                if let Some(profile) = info.profile.as_deref() {
                    let lower = profile.to_ascii_lowercase();
                    assert!(
                        !lower.contains("wide color") && !lower.contains("p3"),
                        "{colour:?} at {size:?}: unexpected wide-gamut profile {profile:?}"
                    );
                    assert!(
                        lower.contains("srgb"),
                        "{colour:?} at {size:?}: expected sRGB profile, got {profile:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn probe_image_info_matches_sips_across_formats_and_exif_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let meta = ImageMeta {
            dpi: Some(144.0),
            colour: Colour::Srgb,
        };
        let src = rich_test_rgba(120, 60, false);

        let png_path = dir.path().join("sample.png");
        crate::screenshot_canvas::output::write_image(
            &src,
            crate::screenshot_canvas::output::SaveFormat::Png,
            &png_path,
            &meta,
        )
        .unwrap();

        let jpg_path = dir.path().join("sample.jpg");
        crate::screenshot_canvas::output::write_image(
            &src,
            crate::screenshot_canvas::output::SaveFormat::Jpeg,
            &jpg_path,
            &meta,
        )
        .unwrap();

        let heic_path = dir.path().join("sample.heic");
        std::fs::write(&heic_path, encode_rgba_heic(&src, &meta, None).unwrap()).unwrap();

        let webp_path = dir.path().join("sample.webp");
        crate::screenshot_canvas::output::write_image(
            &src,
            crate::screenshot_canvas::output::SaveFormat::WebP,
            &webp_path,
            &meta,
        )
        .unwrap();

        let exif_path = make_exif_rotated_jpeg(dir.path(), "exif_rot6", 120, 60, 6);

        for path in [&png_path, &jpg_path, &heic_path, &webp_path, &exif_path] {
            let native = probe_image_info(path).unwrap();
            let sips = legacy_sips_probe(path);
            assert_eq!(
                native.pixel_width.to_string(),
                sips["pixelWidth"],
                "{}",
                path.display()
            );
            assert_eq!(
                native.pixel_height.to_string(),
                sips["pixelHeight"],
                "{}",
                path.display()
            );
            if let Some(bps) = sips.get("bitsPerSample") {
                assert_eq!(
                    native.bits_per_sample.map(|v| v.to_string()).as_deref(),
                    Some(bps.as_str()),
                    "{}",
                    path.display()
                );
            }
            if let Some(profile) = sips.get("profile") {
                assert_eq!(
                    native.profile.as_deref(),
                    Some(profile.as_str()),
                    "{}",
                    path.display()
                );
            }
            if let Some(uti) = sips.get("typeIdentifier") {
                assert_eq!(
                    native.type_identifier.as_deref(),
                    Some(uti.as_str()),
                    "{}",
                    path.display()
                );
            }
            if let Some(alpha) = sips.get("hasAlpha") {
                let expected = alpha == "yes";
                assert_eq!(native.has_alpha, expected, "{}", path.display());
            }
        }

        let exif_info = probe_image_info(&exif_path).unwrap();
        assert_eq!(exif_info.orientation, Some(6));
        assert_eq!(exif_info.oriented_dimensions(), (60, 120));

        assert!(probe_image_info(&dir.path().join("missing.png")).is_err());
        let garbage = dir.path().join("garbage.png");
        std::fs::write(&garbage, b"not an image").unwrap();
        assert!(probe_image_info(&garbage).is_err());
    }

    #[test]
    fn copy_app_preference_value_tracks_cross_process_defaults_updates() {
        let domain = format!(
            "com.cap.desktop.gpui.cfpref.test.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = Command::new("/usr/bin/defaults")
                    .args(["delete", &self.0])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let _cleanup = Cleanup(domain.clone());

        assert!(copy_app_preference_value(&domain, "Counter").is_none());

        let write = |val: &str| {
            let status = Command::new("/usr/bin/defaults")
                .args(["write", &domain, "Counter", "-int", val])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        };
        write("42");
        let first = copy_app_preference_value(&domain, "Counter")
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i64());
        assert_eq!(first, Some(42));

        write("99");
        let second = copy_app_preference_value(&domain, "Counter")
            .and_then(|v| v.downcast::<CFNumber>())
            .and_then(|n| n.to_i64());
        assert_eq!(second, Some(99));
    }

    #[test]
    #[ignore = "manual ImageIO/CF benchmark"]
    fn benchmark_macos_imageio_and_cf() {
        fn median(samples: &[Duration]) -> Duration {
            let mut sorted = samples.to_vec();
            sorted.sort_unstable();
            sorted[sorted.len() / 2]
        }

        fn run_interleaved(
            name: &str,
            rounds: usize,
            mut legacy: impl FnMut(),
            mut native: impl FnMut(),
        ) {
            legacy();
            native();
            let mut legacy_times = Vec::with_capacity(rounds);
            let mut native_times = Vec::with_capacity(rounds);
            for round in 0..rounds {
                if round % 2 == 0 {
                    let t0 = Instant::now();
                    legacy();
                    legacy_times.push(t0.elapsed());
                    let t1 = Instant::now();
                    native();
                    native_times.push(t1.elapsed());
                } else {
                    let t1 = Instant::now();
                    native();
                    native_times.push(t1.elapsed());
                    let t0 = Instant::now();
                    legacy();
                    legacy_times.push(t0.elapsed());
                }
            }
            let leg_med = median(&legacy_times);
            let nat_med = median(&native_times);
            let speedup = leg_med.as_secs_f64() / nat_med.as_secs_f64().max(1e-12);
            let fmt_ms = |v: &[Duration]| -> Vec<String> {
                v.iter()
                    .map(|d| format!("{:.3}", d.as_secs_f64() * 1000.0))
                    .collect()
            };
            eprintln!(
                "BENCH {name}: legacy_median={:.3}ms native_median={:.3}ms speedup={speedup:.2}x | legacy_ms={:?} native_ms={:?}",
                leg_med.as_secs_f64() * 1000.0,
                nat_med.as_secs_f64() * 1000.0,
                fmt_ms(&legacy_times),
                fmt_ms(&native_times),
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let meta = ImageMeta {
            dpi: Some(144.0),
            colour: Colour::Srgb,
        };

        let img_1080 = rich_test_rgba(1920, 1080, false);
        run_interleaved(
            "encode_heic_1080p",
            5,
            || {
                let bytes = legacy_sips_encode_heic(&img_1080, &meta);
                assert!(!bytes.is_empty());
            },
            || {
                let bytes = encode_rgba_heic(&img_1080, &meta, None).unwrap();
                assert!(!bytes.is_empty());
            },
        );

        let img_4k = rich_test_rgba(3840, 2160, false);
        run_interleaved(
            "encode_heic_4k",
            5,
            || {
                let bytes = legacy_sips_encode_heic(&img_4k, &meta);
                assert!(!bytes.is_empty());
            },
            || {
                let bytes = encode_rgba_heic(&img_4k, &meta, None).unwrap();
                assert!(!bytes.is_empty());
            },
        );

        let wall_png = dir.path().join("wallpaper_4k.png");
        img_4k.save(&wall_png).unwrap();
        let out_leg = dir.path().join("wall_leg.jpg");
        let out_nat = dir.path().join("wall_nat.jpg");
        run_interleaved(
            "editor_sidebar_snapshot_4k_png_to_2560_jpeg",
            5,
            || legacy_sips_convert_jpeg_within(&wall_png, &out_leg, 2560, 82),
            || convert_image_to_jpeg_within(&wall_png, &out_nat, 2560, 82).unwrap(),
        );

        let wall_1080 = dir.path().join("wallpaper_1080p.png");
        img_1080.save(&wall_1080).unwrap();
        run_interleaved(
            "editor_sidebar_snapshot_1080p_png_to_jpeg",
            5,
            || legacy_sips_convert_jpeg_within(&wall_1080, &out_leg, 2560, 82),
            || convert_image_to_jpeg_within(&wall_1080, &out_nat, 2560, 82).unwrap(),
        );

        let wall_heic = dir.path().join("wallpaper_4k.heic");
        std::fs::write(&wall_heic, encode_rgba_heic(&img_4k, &meta, None).unwrap()).unwrap();
        run_interleaved(
            "editor_sidebar_snapshot_4k_heic_to_2560_jpeg",
            5,
            || {
                let status = Command::new("/usr/bin/sips")
                    .args([
                        "-s",
                        "format",
                        "jpeg",
                        "-s",
                        "formatOptions",
                        "82",
                        "-Z",
                        "2560",
                    ])
                    .arg(&wall_heic)
                    .arg("--out")
                    .arg(&out_leg)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .unwrap();
                assert!(status.success());
            },
            || convert_image_to_jpeg_within(&wall_heic, &out_nat, 2560, 82).unwrap(),
        );

        run_interleaved(
            "screenshot_probe_4k_heic",
            5,
            || {
                let props = legacy_sips_probe(&wall_heic);
                assert_eq!(props["pixelWidth"], "3840");
            },
            || {
                let info = probe_image_info(&wall_heic).unwrap();
                assert_eq!(info.pixel_width, 3840);
            },
        );

        run_interleaved(
            "screenshot_probe_4k_png",
            5,
            || {
                let props = legacy_sips_probe(&wall_png);
                assert_eq!(props["pixelWidth"], "3840");
            },
            || {
                let info = probe_image_info(&wall_png).unwrap();
                assert_eq!(info.pixel_width, 3840);
            },
        );

        let legacy_shortcuts = || {
            let exported = Command::new("/usr/bin/defaults")
                .args(["export", "com.apple.symbolichotkeys", "-"])
                .output();
            let plist = match exported {
                Ok(output) if output.status.success() => output.stdout,
                _ => {
                    return crate::screenshot_shortcuts::macos_owned_combos(
                        &serde_json::Value::Null,
                    );
                }
            };
            let json = Command::new("/usr/bin/plutil")
                .args(["-convert", "json", "-o", "-", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .and_then(|mut child| {
                    if let Some(mut stdin) = child.stdin.take() {
                        stdin.write_all(&plist)?;
                    }
                    child.wait_with_output()
                });
            let prefs = json
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok())
                .unwrap_or(serde_json::Value::Null);
            crate::screenshot_shortcuts::macos_owned_combos(&prefs)
        };

        run_interleaved(
            "screenshot_shortcuts_read_macos_owned",
            5,
            || {
                let owned = legacy_shortcuts();
                std::hint::black_box(owned);
            },
            || {
                let owned = crate::screenshot_shortcuts::read_macos_owned();
                std::hint::black_box(owned);
            },
        );
    }
}
