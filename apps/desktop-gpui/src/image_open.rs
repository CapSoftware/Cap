use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use gpui::App;

#[cfg(target_os = "macos")]
pub const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "heic", "heif", "webp", "tif", "tiff"];
#[cfg(not(target_os = "macos"))]
pub const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "tif", "tiff"];

pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
/// How long Cap's own line shows before macOS may ask about the folder.
const FOLDER_NOTICE_LEAD: std::time::Duration = std::time::Duration::from_millis(1200);
pub const MAX_SIDE: u32 = 16_384;
pub const MAX_PIXELS: u64 = 100_000_000;
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Edit,
    Pin,
    Card,
}

impl Then {
    pub fn name(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Pin => "pin",
            Self::Card => "card",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    BadPath,
    NotAnImageName,
    Missing,
    NotAFile,
    TooLarge,
    TooManyPixels,
    NotAnImage,
    Unreadable(String),
    Undecodable(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadPath => write!(f, "The path must be a full path to a file on this computer"),
            Self::NotAnImageName => f.write_str(if cfg!(target_os = "macos") {
                "Choose a PNG, JPEG, HEIC, WebP or TIFF image"
            } else {
                "Choose a PNG, JPEG, WebP or TIFF image"
            }),
            Self::Missing => write!(f, "The file does not exist"),
            Self::NotAFile => write!(f, "That is not a regular file"),
            Self::TooLarge => write!(
                f,
                "Image files must be {} MB or smaller",
                MAX_FILE_BYTES / (1024 * 1024)
            ),
            Self::TooManyPixels => write!(
                f,
                "Images must be at most {MAX_SIDE} pixels on a side and {} megapixels",
                MAX_PIXELS / 1_000_000
            ),
            Self::NotAnImage => write!(f, "The file is not an image Cap can open"),
            Self::Unreadable(error) => write!(f, "Could not read the file: {error}"),
            Self::Undecodable(error) => write!(f, "Could not decode the image: {error}"),
        }
    }
}

pub fn check_path(path: &Path) -> Result<(), OpenError> {
    let raw = path.as_os_str();
    if !path.is_absolute()
        || raw.len() > MAX_PATH_BYTES
        || raw.as_encoded_bytes().contains(&0)
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(OpenError::BadPath);
    }
    #[cfg(windows)]
    if !path
        .to_str()
        .is_some_and(crate::deeplink::is_local_drive_path)
    {
        return Err(OpenError::BadPath);
    }
    if !has_image_extension(path) {
        return Err(OpenError::NotAnImageName);
    }
    Ok(())
}

pub fn has_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

fn open_regular(path: &Path) -> Result<std::fs::File, OpenError> {
    let not_found = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => OpenError::Missing,
        _ => OpenError::Unreadable(error.to_string()),
    };
    let before = std::fs::symlink_metadata(path).map_err(not_found)?;
    if !before.file_type().is_file() {
        return Err(OpenError::NotAFile);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // A FIFO swapped in after the check must not block the open.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|error| {
        #[cfg(unix)]
        if error.raw_os_error() == Some(libc::ELOOP) {
            return OpenError::NotAFile;
        }
        not_found(error)
    })?;
    let opened = file
        .metadata()
        .map_err(|error| OpenError::Unreadable(error.to_string()))?;
    if !opened.file_type().is_file() || opened.file_type().is_symlink() {
        return Err(OpenError::NotAFile);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if opened.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(OpenError::NotAFile);
        }
    }
    Ok(file)
}

pub fn read(path: &Path, max: u64) -> Result<Vec<u8>, OpenError> {
    check_path(path)?;
    let file = open_regular(path)?;
    let length = file
        .metadata()
        .map_err(|error| OpenError::Unreadable(error.to_string()))?
        .len();
    if length > max {
        return Err(OpenError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(length as usize);
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| OpenError::Unreadable(error.to_string()))?;
    if bytes.len() as u64 > max {
        return Err(OpenError::TooLarge);
    }
    Ok(bytes)
}

/// Folders macOS guards with its own "would like to access files" prompt the
/// first time an app reads from them on its own.
fn macos_asks_for_folder(path: &Path) -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    if path.starts_with("/Volumes") {
        return true;
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return false;
    };
    [
        "Desktop",
        "Documents",
        "Downloads",
        "Library/Mobile Documents",
    ]
    .iter()
    .any(|folder| path.starts_with(home.join(folder)))
}

fn fits(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_SIDE
        && height <= MAX_SIDE
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

pub fn decode(bytes: &[u8]) -> Result<image::RgbaImage, OpenError> {
    use image::ImageDecoder as _;
    let format = image::guess_format(bytes).ok();
    let format = match format {
        Some(
            format @ (image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Tiff),
        ) => format,
        _ => {
            #[cfg(target_os = "macos")]
            if is_heif(bytes) {
                return heif::decode(bytes, MAX_SIDE);
            }
            return Err(OpenError::NotAnImage);
        }
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(decode_error)?;
    let (width, height) = decoder.dimensions();
    if !fits(width, height) {
        return Err(OpenError::TooManyPixels);
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    image.apply_orientation(orientation);
    Ok(image.into_rgba8())
}

#[cfg(target_os = "macos")]
pub fn decode_heif_within(bytes: &[u8], max_side: u32) -> Result<image::RgbaImage, OpenError> {
    if !is_heif(bytes) {
        return Err(OpenError::NotAnImage);
    }
    heif::decode(bytes, max_side)
}

fn decode_error(error: image::ImageError) -> OpenError {
    match error {
        image::ImageError::Limits(_) => OpenError::TooManyPixels,
        error => OpenError::Undecodable(error.to_string()),
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_heif(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && matches!(
            &bytes[8..12],
            b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1"
        )
}

#[cfg(any(target_os = "macos", test))]
fn demultiply_heif(pixels: &mut [u8]) {
    // Bound the second pass when a transparent pixel follows a long opaque prefix.
    for block in pixels.chunks_mut(4096) {
        cap_gpui_kernels::screenshot::demultiply(block);
    }
}

#[cfg(target_os = "macos")]
mod heif {
    use std::ffi::c_void;

    use core_foundation::base::{CFType, TCFType as _};
    use core_foundation::boolean::CFBoolean;
    use core_foundation::data::CFData;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use core_foundation::string::{CFString, CFStringRef};

    use super::{OpenError, fits};

    type CGImageSourceRef = *const c_void;
    type CGImageRef = *const c_void;
    type CGColorSpaceRef = *const c_void;
    type CGContextRef = *const c_void;

    #[repr(C)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        fn CGImageSourceCreateWithData(
            data: *const c_void,
            options: *const c_void,
        ) -> CGImageSourceRef;
        fn CGImageSourceGetCount(source: CGImageSourceRef) -> usize;
        fn CGImageSourceCopyPropertiesAtIndex(
            source: CGImageSourceRef,
            index: usize,
            options: *const c_void,
        ) -> *const c_void;
        fn CGImageSourceCreateThumbnailAtIndex(
            source: CGImageSourceRef,
            index: usize,
            options: *const c_void,
        ) -> CGImageRef;
        static kCGImagePropertyPixelWidth: CFStringRef;
        static kCGImagePropertyPixelHeight: CFStringRef;
        static kCGImageSourceShouldCache: CFStringRef;
        static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
        static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
        static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        static kCGColorSpaceSRGB: CFStringRef;
        fn CGColorSpaceCreateWithName(name: CFStringRef) -> CGColorSpaceRef;
        fn CGColorSpaceRelease(space: CGColorSpaceRef);
        fn CGImageGetWidth(image: CGImageRef) -> usize;
        fn CGImageGetHeight(image: CGImageRef) -> usize;
        fn CGImageRelease(image: CGImageRef);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: CGColorSpaceRef,
            bitmap_info: u32,
        ) -> CGContextRef;
        fn CGContextDrawImage(context: CGContextRef, rect: CGRect, image: CGImageRef);
        fn CGContextRelease(context: CGContextRef);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }

    /// `kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big`: RGBA.
    const RGBA: u32 = 1 | (4 << 12);

    struct Owned(*const c_void, unsafe extern "C" fn(*const c_void));
    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { (self.1)(self.0) }
            }
        }
    }

    fn property(properties: &CFDictionary<CFString, CFType>, key: CFStringRef) -> Option<u32> {
        let key = unsafe { CFString::wrap_under_get_rule(key) };
        let value = properties.find(&key)?;
        let number = value.downcast::<CFNumber>()?;
        u32::try_from(number.to_i64()?).ok()
    }

    pub(super) fn decode(bytes: &[u8], max_side: u32) -> Result<image::RgbaImage, OpenError> {
        let data = CFData::from_buffer(bytes);
        let no_cache = CFDictionary::from_CFType_pairs(&[(
            unsafe { CFString::wrap_under_get_rule(kCGImageSourceShouldCache) }.as_CFType(),
            CFBoolean::false_value().as_CFType(),
        )]);
        let source = Owned(
            unsafe {
                CGImageSourceCreateWithData(
                    data.as_concrete_TypeRef().cast(),
                    no_cache.as_concrete_TypeRef().cast(),
                )
            },
            CFRelease,
        );
        if source.0.is_null() || unsafe { CGImageSourceGetCount(source.0) } == 0 {
            return Err(OpenError::NotAnImage);
        }
        let properties = unsafe {
            CGImageSourceCopyPropertiesAtIndex(source.0, 0, no_cache.as_concrete_TypeRef().cast())
        };
        if properties.is_null() {
            return Err(OpenError::NotAnImage);
        }
        let properties: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_create_rule(properties.cast()) };
        let (Some(width), Some(height)) = (
            property(&properties, unsafe { kCGImagePropertyPixelWidth }),
            property(&properties, unsafe { kCGImagePropertyPixelHeight }),
        ) else {
            return Err(OpenError::NotAnImage);
        };
        if !fits(width, height) {
            return Err(OpenError::TooManyPixels);
        }
        let options = CFDictionary::from_CFType_pairs(&[
            (
                unsafe {
                    CFString::wrap_under_get_rule(kCGImageSourceCreateThumbnailFromImageAlways)
                }
                .as_CFType(),
                CFBoolean::true_value().as_CFType(),
            ),
            (
                unsafe {
                    CFString::wrap_under_get_rule(kCGImageSourceCreateThumbnailWithTransform)
                }
                .as_CFType(),
                CFBoolean::true_value().as_CFType(),
            ),
            (
                unsafe { CFString::wrap_under_get_rule(kCGImageSourceThumbnailMaxPixelSize) }
                    .as_CFType(),
                CFNumber::from(i64::from(width.max(height).min(max_side))).as_CFType(),
            ),
            (
                unsafe { CFString::wrap_under_get_rule(kCGImageSourceShouldCache) }.as_CFType(),
                CFBoolean::false_value().as_CFType(),
            ),
        ]);
        let image = Owned(
            unsafe {
                CGImageSourceCreateThumbnailAtIndex(
                    source.0,
                    0,
                    options.as_concrete_TypeRef().cast(),
                )
            },
            CGImageRelease,
        );
        if image.0.is_null() {
            return Err(OpenError::Undecodable(
                "the system could not decode it".into(),
            ));
        }
        let (width, height) = unsafe { (CGImageGetWidth(image.0), CGImageGetHeight(image.0)) };
        let (Ok(w), Ok(h)) = (u32::try_from(width), u32::try_from(height)) else {
            return Err(OpenError::TooManyPixels);
        };
        if !fits(w, h) {
            return Err(OpenError::TooManyPixels);
        }
        let mut pixels = vec![0u8; width * height * 4];
        let space = Owned(
            unsafe { CGColorSpaceCreateWithName(kCGColorSpaceSRGB) },
            CGColorSpaceRelease,
        );
        let context = Owned(
            unsafe {
                CGBitmapContextCreate(
                    pixels.as_mut_ptr().cast(),
                    width,
                    height,
                    8,
                    width * 4,
                    space.0,
                    RGBA,
                )
            },
            CGContextRelease,
        );
        if context.0.is_null() {
            return Err(OpenError::Undecodable("no drawing context".into()));
        }
        unsafe {
            CGContextDrawImage(
                context.0,
                CGRect {
                    origin: CGPoint { x: 0., y: 0. },
                    size: CGSize {
                        width: width as f64,
                        height: height as f64,
                    },
                },
                image.0,
            );
        }
        drop(context);
        super::demultiply_heif(&mut pixels);
        image::RgbaImage::from_raw(w, h, pixels)
            .ok_or_else(|| OpenError::Undecodable("bad buffer".into()))
    }
}

pub fn import(path: &Path) -> Result<PathBuf, OpenError> {
    let bytes = read(path, MAX_FILE_BYTES)?;
    let image = decode(&bytes)?;
    drop(bytes);
    crate::import::write_image_bundle(path, image).map_err(OpenError::Unreadable)
}

pub fn open(path: PathBuf, then: Then, from_link: bool, cx: &mut App) {
    tracing::info!(
        then = then.name(),
        from_link,
        "opening an image from outside Cap"
    );
    let asks_first = from_link && macos_asks_for_folder(&path);
    if asks_first {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        crate::text_capture::show_link_opening(name, cx);
    }
    cx.spawn(async move |cx| {
        if asks_first {
            cx.background_executor().timer(FOLDER_NOTICE_LEAD).await;
        }
        let imported = cx
            .background_executor()
            .spawn(async move { import(&path) })
            .await;
        match imported {
            Ok(bundle) => cx.update(|cx| {
                finish(bundle, then, cx);
                if from_link {
                    crate::text_capture::show_link_notice(
                        crate::text_capture::LinkNotice::Image,
                        cx,
                    );
                }
            }),
            Err(error) => {
                tracing::warn!(%error, "could not open the image");
                // Not the import's modal dialog: another app's bad link must
                // not hold Cap until someone answers it.
                cx.update(|cx| crate::text_capture::show_image_open_failed(error.to_string(), cx));
            }
        }
    })
    .detach();
}

fn finish(bundle: PathBuf, then: Then, cx: &mut App) {
    match then {
        Then::Edit => crate::app_windows::open_screenshot_editor(bundle, cx),
        Then::Pin => crate::pinned_screenshots::pin_screenshot(bundle, cx),
        Then::Card => {
            crate::screenshot_card::restore(crate::pinned_screenshots::image_path(&bundle), cx)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_heif_alpha(pixels: &mut [u8]) {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = u16::from(pixel[3]);
            if alpha != 0 && alpha != 255 {
                for channel in &mut pixel[..3] {
                    *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
    }

    #[test]
    fn heif_alpha_matches_core_graphics_cleanup_for_every_channel_and_alpha() {
        let mut pixels = Vec::new();
        for alpha in 0..=255 {
            for value in 0..=255 {
                pixels.extend_from_slice(&[value, 255 - value, value, alpha]);
            }
        }
        let mut expected = pixels.clone();
        reference_heif_alpha(&mut expected);
        demultiply_heif(&mut pixels);
        assert!(pixels == expected);
    }

    #[test]
    fn heif_alpha_handles_transparency_at_block_boundaries_and_in_the_tail() {
        let mut pixels = [21, 42, 63, 255].repeat(3073);
        for index in [1023, 1024, 3072] {
            pixels[4 * index + 3] = 127;
        }
        let mut expected = pixels.clone();
        reference_heif_alpha(&mut expected);
        demultiply_heif(&mut pixels);
        assert_eq!(pixels, expected);
    }

    #[test]
    #[ignore = "manual HEIF alpha benchmark"]
    fn benchmark_heif_alpha() {
        let mut pixels = [0, 0, 0, 255].repeat(3840 * 2160);
        time_heif_alpha("opaque", &mut pixels);
        *pixels.last_mut().unwrap() = 0;
        time_heif_alpha("transparent last pixel", &mut pixels);
        for alpha in pixels.iter_mut().skip(3).step_by(4) {
            *alpha = 128;
        }
        time_heif_alpha("translucent", &mut pixels);
    }

    fn time_heif_alpha(label: &str, pixels: &mut [u8]) {
        let mut times = [Vec::with_capacity(21), Vec::with_capacity(21)];
        for i in 0..21 {
            for j in [i % 2, 1 - i % 2] {
                let start = std::time::Instant::now();
                let data = std::hint::black_box(&mut *pixels);
                if j == 0 {
                    reference_heif_alpha(data);
                } else {
                    demultiply_heif(data);
                }
                times[j].push(start.elapsed().as_micros());
            }
        }
        for samples in &mut times {
            samples.sort_unstable();
        }
        eprintln!("HEIF {label} {} vs {} us", times[0][10], times[1][10]);
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::DynamicImage::new_rgba8(width, height)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        for chunk in [ihdr, b"IDAT".to_vec(), b"IEND".to_vec()] {
            bytes.extend_from_slice(&(chunk.len() as u32 - 4).to_be_bytes());
            bytes.extend_from_slice(&chunk);
            bytes.extend_from_slice(&crc32(&chunk).to_be_bytes());
        }
        bytes
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn paths_must_be_full_local_image_paths() {
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        let full = |rest: &str| PathBuf::from(format!("{root}{rest}"));
        assert_eq!(check_path(&full("shots/a.png")), Ok(()));
        assert_eq!(check_path(&full("shots/a.JPG")), Ok(()));
        assert_eq!(check_path(Path::new("a.png")), Err(OpenError::BadPath));
        assert_eq!(check_path(&full("shots/../a.png")), Err(OpenError::BadPath));
        assert_eq!(
            check_path(&full("shots/a.txt")),
            Err(OpenError::NotAnImageName)
        );
        assert_eq!(check_path(&full("shots/a")), Err(OpenError::NotAnImageName));
        assert_eq!(
            check_path(&full("shots/a.cap")),
            Err(OpenError::NotAnImageName)
        );
        assert_eq!(
            check_path(&PathBuf::from(format!("{root}{}.png", "a".repeat(5000)))),
            Err(OpenError::BadPath)
        );
        #[cfg(windows)]
        assert_eq!(
            check_path(Path::new(r"\\server\share\a.png")),
            Err(OpenError::BadPath)
        );
    }

    #[test]
    fn only_a_regular_image_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.png");
        assert_eq!(read(&missing, MAX_FILE_BYTES), Err(OpenError::Missing));

        let folder = dir.path().join("folder.png");
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(read(&folder, MAX_FILE_BYTES), Err(OpenError::NotAFile));

        let real = dir.path().join("real.png");
        std::fs::write(&real, png(2, 2)).unwrap();
        assert_eq!(read(&real, MAX_FILE_BYTES).unwrap(), png(2, 2));
        assert_eq!(read(&real, 10), Err(OpenError::TooLarge));

        #[cfg(unix)]
        {
            let link = dir.path().join("link.png");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert_eq!(read(&link, MAX_FILE_BYTES), Err(OpenError::NotAFile));
            let fifo = dir.path().join("fifo.png");
            let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            assert_eq!(read(&fifo, MAX_FILE_BYTES), Err(OpenError::NotAFile));
        }
    }

    #[test]
    fn decoding_follows_the_bytes_and_the_limits() {
        assert_eq!(decode(&png(3, 2)).unwrap().dimensions(), (3, 2));

        let mut jpeg = Vec::new();
        image::DynamicImage::new_rgb8(4, 5)
            .write_to(
                &mut std::io::Cursor::new(&mut jpeg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        assert_eq!(decode(&jpeg).unwrap().dimensions(), (4, 5));

        let mut tiff = Vec::new();
        image::DynamicImage::new_rgba8(6, 7)
            .write_to(
                &mut std::io::Cursor::new(&mut tiff),
                image::ImageFormat::Tiff,
            )
            .unwrap();
        assert_eq!(decode(&tiff).unwrap().dimensions(), (6, 7));

        assert_eq!(decode(b"not an image at all"), Err(OpenError::NotAnImage));
        assert_eq!(
            decode(b"GIF89a\x01\x00\x01\x00"),
            Err(OpenError::NotAnImage)
        );
        assert_eq!(decode(&[]), Err(OpenError::NotAnImage));

        // Huge sizes are refused from the header, before any allocation.
        for (width, height) in [(MAX_SIDE + 1, 10), (10, 100_000), (15_000, 15_000)] {
            assert_eq!(
                decode(&png_header(width, height)),
                Err(OpenError::TooManyPixels),
                "{width}x{height}"
            );
        }
        // A truncated file within the limits fails cleanly.
        assert!(matches!(
            decode(&png_header(100, 100)),
            Err(OpenError::Undecodable(_))
        ));
    }

    #[test]
    fn guarded_folders_are_known_on_macos() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        for (path, guarded) in [
            (home.join("Desktop/shot.png"), true),
            (home.join("Documents/a/b.png"), true),
            (home.join("Downloads/c.jpg"), true),
            (
                home.join("Library/Mobile Documents/com~apple~CloudDocs/d.png"),
                true,
            ),
            (PathBuf::from("/Volumes/Card/e.png"), true),
            (home.join("Pictures/f.png"), false),
            (home.join("DesktopPictures/g.png"), false),
            (PathBuf::from("/tmp/h.png"), false),
        ] {
            assert_eq!(
                macos_asks_for_folder(&path),
                guarded && cfg!(target_os = "macos"),
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn heif_is_recognised_by_its_brand() {
        let mut heic = vec![0, 0, 0, 24];
        heic.extend_from_slice(b"ftypheic");
        assert!(is_heif(&heic));
        let mut mp4 = vec![0, 0, 0, 24];
        mp4.extend_from_slice(b"ftypisom");
        assert!(!is_heif(&mp4));
        assert!(!is_heif(b"ftyp"));
    }

    #[test]
    fn errors_say_what_to_fix() {
        assert!(OpenError::TooLarge.to_string().contains("100 MB"));
        let name = OpenError::NotAnImageName.to_string();
        assert!(name.contains("PNG") && name.contains("JPEG"), "{name}");
        assert_eq!(name.contains("HEIC"), cfg!(target_os = "macos"), "{name}");
    }
}
