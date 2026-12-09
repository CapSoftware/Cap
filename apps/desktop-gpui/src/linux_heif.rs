//! HEIC on Linux through libheif, loaded by full path the first time it is
//! needed. Opening decodes with the system's libheif when it has an HEVC
//! decoder, else with the copy Cap's packages carry (it decodes HEVC through
//! their FFmpeg). Saving encodes only through the system's libheif, so Save as
//! offers HEIC only when the system has an HEVC encoder.
//!
//! The system's copy loads first: its plugins link to `libheif.so.1`, and the
//! loader binds them to the first copy with that name.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use image::RgbaImage;

const LIBRARY: &str = "libheif.so.1";
/// `heif_compression_HEVC`, `heif_colorspace_RGB`,
/// `heif_chroma_interleaved_RGBA` and `heif_channel_interleaved` in heif.h.
const HEVC: c_int = 1;
const RGB: c_int = 1;
const RGBA: c_int = 11;
const INTERLEAVED: c_int = 10;
const QUALITY: c_int = 90;

/// The package that adds libheif's HEVC decoder on Debian and Ubuntu.
pub const DECODER_PACKAGE: &str = "libheif-plugin-libde265";

#[repr(C)]
struct HeifError {
    code: c_int,
    subcode: c_int,
    message: *const c_char,
}

type Ptr = *mut c_void;
type Release = unsafe extern "C" fn(Ptr);

struct Api {
    have_decoder: unsafe extern "C" fn(c_int) -> c_int,
    have_encoder: unsafe extern "C" fn(c_int) -> c_int,
    context_alloc: unsafe extern "C" fn() -> Ptr,
    context_free: Release,
    read_from_memory: unsafe extern "C" fn(Ptr, *const c_void, usize, *const c_void) -> HeifError,
    primary_handle: unsafe extern "C" fn(Ptr, *mut Ptr) -> HeifError,
    handle_width: unsafe extern "C" fn(Ptr) -> c_int,
    handle_height: unsafe extern "C" fn(Ptr) -> c_int,
    handle_release: Release,
    decode_image: unsafe extern "C" fn(Ptr, *mut Ptr, c_int, c_int, *const c_void) -> HeifError,
    image_width: unsafe extern "C" fn(Ptr, c_int) -> c_int,
    image_height: unsafe extern "C" fn(Ptr, c_int) -> c_int,
    plane_readonly: unsafe extern "C" fn(Ptr, c_int, *mut c_int) -> *const u8,
    plane: unsafe extern "C" fn(Ptr, c_int, *mut c_int) -> *mut u8,
    image_release: Release,
    image_create: unsafe extern "C" fn(c_int, c_int, c_int, c_int, *mut Ptr) -> HeifError,
    add_plane: unsafe extern "C" fn(Ptr, c_int, c_int, c_int, c_int) -> HeifError,
    encoder_for_format: unsafe extern "C" fn(Ptr, c_int, *mut Ptr) -> HeifError,
    lossy_quality: unsafe extern "C" fn(Ptr, c_int) -> HeifError,
    encoder_release: Release,
    encode_image: unsafe extern "C" fn(Ptr, Ptr, Ptr, *const c_void, *mut Ptr) -> HeifError,
    write_to_file: unsafe extern "C" fn(Ptr, *const c_char) -> HeifError,
    path: PathBuf,
    _library: libloading::Library,
}

fn symbol<T: Copy>(library: &libloading::Library, name: &[u8]) -> Result<T, libloading::Error> {
    Ok(*unsafe { library.get::<T>(name)? })
}

fn load(path: &Path) -> Result<Api, libloading::Error> {
    let library = unsafe { libloading::Library::new(path)? };
    // libheif 1.14 and later load their codec plugins here; older ones have
    // the codecs built in and no `heif_init`.
    if let Ok(init) =
        symbol::<unsafe extern "C" fn(*const c_void) -> HeifError>(&library, b"heif_init\0")
    {
        let _ = unsafe { init(std::ptr::null()) };
    }
    Ok(Api {
        have_decoder: symbol(&library, b"heif_have_decoder_for_format\0")?,
        have_encoder: symbol(&library, b"heif_have_encoder_for_format\0")?,
        context_alloc: symbol(&library, b"heif_context_alloc\0")?,
        context_free: symbol(&library, b"heif_context_free\0")?,
        read_from_memory: symbol(&library, b"heif_context_read_from_memory_without_copy\0")?,
        primary_handle: symbol(&library, b"heif_context_get_primary_image_handle\0")?,
        handle_width: symbol(&library, b"heif_image_handle_get_width\0")?,
        handle_height: symbol(&library, b"heif_image_handle_get_height\0")?,
        handle_release: symbol(&library, b"heif_image_handle_release\0")?,
        decode_image: symbol(&library, b"heif_decode_image\0")?,
        image_width: symbol(&library, b"heif_image_get_width\0")?,
        image_height: symbol(&library, b"heif_image_get_height\0")?,
        plane_readonly: symbol(&library, b"heif_image_get_plane_readonly\0")?,
        plane: symbol(&library, b"heif_image_get_plane\0")?,
        image_release: symbol(&library, b"heif_image_release\0")?,
        image_create: symbol(&library, b"heif_image_create\0")?,
        add_plane: symbol(&library, b"heif_image_add_plane\0")?,
        encoder_for_format: symbol(&library, b"heif_context_get_encoder_for_format\0")?,
        lossy_quality: symbol(&library, b"heif_encoder_set_lossy_quality\0")?,
        encoder_release: symbol(&library, b"heif_encoder_release\0")?,
        encode_image: symbol(&library, b"heif_context_encode_image\0")?,
        write_to_file: symbol(&library, b"heif_context_write_to_file\0")?,
        path: path.to_path_buf(),
        _library: library,
    })
}

impl Api {
    fn decodes(&self) -> bool {
        unsafe { (self.have_decoder)(HEVC) != 0 }
    }

    fn encodes(&self) -> bool {
        unsafe { (self.have_encoder)(HEVC) != 0 }
    }
}

/// Where distributions keep the system's copy. A full path, so the loader
/// never picks a copy from Cap's library path.
fn system_copies() -> [PathBuf; 3] {
    [
        format!("/usr/lib/{}-linux-gnu", std::env::consts::ARCH).into(),
        "/usr/lib64".into(),
        "/usr/lib".into(),
    ]
    .map(|dir: PathBuf| dir.join(LIBRARY))
}

/// Where Cap's packages keep their own copy: next to the executable, or in
/// `../lib/cap` from it (the deb and rpm layout).
fn own_copies() -> Vec<PathBuf> {
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return Vec::new();
    };
    vec![dir.join(LIBRARY), dir.join("../lib/cap").join(LIBRARY)]
}

fn load_first(paths: impl IntoIterator<Item = PathBuf>, skip: Option<&Path>) -> Option<Api> {
    let path = paths.into_iter().find(|path| {
        path.exists()
            && skip.is_none_or(|skip| {
                std::fs::canonicalize(path).ok() != std::fs::canonicalize(skip).ok()
            })
    })?;
    load(&path)
        .inspect_err(|error| tracing::info!(%error, path = %path.display(), "libheif did not load"))
        .ok()
}

struct Libraries {
    /// The system's copy, by full path.
    system: Option<Api>,
    /// The copy Cap's packages carry, by full path.
    own: Option<Api>,
}

static LIBRARIES: OnceLock<Libraries> = OnceLock::new();

/// Loaded once per run: plugins installed later need a restart of Cap.
/// Loading reads every codec plugin from disk, so `warm` starts it off the
/// UI thread when a screenshot opens.
fn libraries() -> &'static Libraries {
    if let Some(libraries) = LIBRARIES.get() {
        return libraries;
    }
    let started = std::time::Instant::now();
    let libraries = LIBRARIES.get_or_init(|| {
        let system = load_first(system_copies(), None);
        // Cap's own copy only decodes, so it is needed only when the
        // system's cannot.
        let own = if system.as_ref().is_some_and(Api::decodes) {
            None
        } else {
            load_first(own_copies(), system.as_ref().map(|api| api.path.as_path()))
        };
        Libraries { system, own }
    });
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        thread = std::thread::current().name().unwrap_or("unnamed"),
        system = libraries.system.is_some(),
        own = libraries.own.is_some(),
        "libheif ready"
    );
    libraries
}

/// Starts loading libheif on a background thread, once.
pub fn warm() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("libheif-load".into())
            .spawn(|| {
                libraries();
            });
    });
}

fn decoder() -> Option<&'static Api> {
    let libraries = libraries();
    [&libraries.system, &libraries.own]
        .into_iter()
        .flatten()
        .find(|api| api.decodes())
}

fn encoder() -> Option<&'static Api> {
    libraries().system.as_ref().filter(|api| api.encodes())
}

pub fn can_encode() -> bool {
    encoder().is_some()
}

struct Owned(Ptr, Release);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { (self.1)(self.0) }
        }
    }
}

fn check(error: HeifError) -> Result<(), String> {
    if error.code == 0 {
        return Ok(());
    }
    let message = if error.message.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(error.message) }
            .to_string_lossy()
            .into_owned()
    };
    Err(if message.is_empty() {
        format!("libheif error {}.{}", error.code, error.subcode)
    } else {
        message
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecodeError {
    NoDecoder,
    TooLarge,
    Failed(String),
}

impl From<String> for DecodeError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

fn size(
    width: c_int,
    height: c_int,
    fits: fn(u32, u32) -> bool,
) -> Result<(u32, u32), DecodeError> {
    match (u32::try_from(width), u32::try_from(height)) {
        (Ok(width), Ok(height)) if fits(width, height) => Ok((width, height)),
        _ => Err(DecodeError::TooLarge),
    }
}

/// The primary image, oriented, as straight RGBA. `fits` is checked on the
/// header's size before anything is decoded.
pub fn decode(bytes: &[u8], fits: fn(u32, u32) -> bool) -> Result<RgbaImage, DecodeError> {
    let api = decoder().ok_or(DecodeError::NoDecoder)?;
    unsafe {
        let context = Owned((api.context_alloc)(), api.context_free);
        if context.0.is_null() {
            return Err(DecodeError::Failed("no libheif context".into()));
        }
        check((api.read_from_memory)(
            context.0,
            bytes.as_ptr().cast(),
            bytes.len(),
            std::ptr::null(),
        ))?;
        let mut handle = std::ptr::null_mut();
        check((api.primary_handle)(context.0, &mut handle))?;
        let handle = Owned(handle, api.handle_release);
        size(
            (api.handle_width)(handle.0),
            (api.handle_height)(handle.0),
            fits,
        )?;
        let mut image = std::ptr::null_mut();
        check((api.decode_image)(
            handle.0,
            &mut image,
            RGB,
            RGBA,
            std::ptr::null(),
        ))?;
        let image = Owned(image, api.image_release);
        let (width, height) = size(
            (api.image_width)(image.0, INTERLEAVED),
            (api.image_height)(image.0, INTERLEAVED),
            fits,
        )?;
        let row = width as usize * 4;
        let mut stride = 0;
        let plane = (api.plane_readonly)(image.0, INTERLEAVED, &mut stride);
        let Ok(stride) = usize::try_from(stride) else {
            return Err(DecodeError::Failed("bad stride".into()));
        };
        if plane.is_null() || stride < row {
            return Err(DecodeError::Failed("no image plane".into()));
        }
        let mut pixels = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            pixels.extend_from_slice(std::slice::from_raw_parts(plane.add(y * stride), row));
        }
        RgbaImage::from_raw(width, height, pixels)
            .ok_or_else(|| DecodeError::Failed("bad buffer".into()))
    }
}

pub fn encode(image: &RgbaImage, path: &Path) -> Result<(), String> {
    let api = encoder().ok_or("HEIC encoding is not available")?;
    let target = CString::new(path.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
    let (Ok(width), Ok(height)) = (
        c_int::try_from(image.width()),
        c_int::try_from(image.height()),
    ) else {
        return Err("The image is too large for HEIC".into());
    };
    if width == 0 || height == 0 {
        return Err("The image is empty".into());
    }
    let row = image.width() as usize * 4;
    unsafe {
        let context = Owned((api.context_alloc)(), api.context_free);
        if context.0.is_null() {
            return Err("no libheif context".into());
        }
        let mut encoder = std::ptr::null_mut();
        check((api.encoder_for_format)(context.0, HEVC, &mut encoder))?;
        let encoder = Owned(encoder, api.encoder_release);
        check((api.lossy_quality)(encoder.0, QUALITY))?;
        let mut out = std::ptr::null_mut();
        check((api.image_create)(width, height, RGB, RGBA, &mut out))?;
        let out = Owned(out, api.image_release);
        check((api.add_plane)(out.0, INTERLEAVED, width, height, 8))?;
        let mut stride = 0;
        let plane = (api.plane)(out.0, INTERLEAVED, &mut stride);
        let Ok(stride) = usize::try_from(stride) else {
            return Err("bad stride".into());
        };
        if plane.is_null() || stride < row {
            return Err("no image plane".into());
        }
        for (y, source) in image.as_raw().chunks_exact(row).enumerate() {
            std::ptr::copy_nonoverlapping(source.as_ptr(), plane.add(y * stride), row);
        }
        check((api.encode_image)(
            context.0,
            out.0,
            encoder.0,
            std::ptr::null(),
            std::ptr::null_mut(),
        ))?;
        check((api.write_to_file)(context.0, target.as_ptr()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn any_size(_: u32, _: u32) -> bool {
        true
    }

    fn no_size(_: u32, _: u32) -> bool {
        false
    }

    #[test]
    fn saved_heic_opens_again_when_the_codecs_are_there() {
        if !can_encode() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(encode(&RgbaImage::new(0, 4), &dir.path().join("empty.heic")).is_err());
        for (width, height) in [(64, 48), (7, 5)] {
            let image = RgbaImage::from_pixel(width, height, image::Rgba([200, 40, 30, 255]));
            let path = dir.path().join(format!("out-{width}x{height}.heic"));
            encode(&image, &path).unwrap();
            let bytes = std::fs::read(&path).unwrap();
            if decoder().is_none() {
                assert_eq!(decode(&bytes, any_size), Err(DecodeError::NoDecoder));
                continue;
            }
            let back = decode(&bytes, any_size).unwrap();
            assert_eq!(back.dimensions(), (width, height));
            let pixel = back.get_pixel(width / 2, height / 2).0;
            assert!(
                pixel[0].abs_diff(200) < 12
                    && pixel[1].abs_diff(40) < 12
                    && pixel[2].abs_diff(30) < 12,
                "{pixel:?}"
            );
            assert_eq!(decode(&bytes, no_size), Err(DecodeError::TooLarge));
        }
    }

    #[test]
    fn heic_without_a_decoder_says_so() {
        let mut bytes = vec![0, 0, 0, 24];
        bytes.extend_from_slice(b"ftypheic");
        bytes.extend_from_slice(&[0; 12]);
        let result = decode(&bytes, any_size);
        if decoder().is_none() {
            assert_eq!(result, Err(DecodeError::NoDecoder));
        } else {
            assert!(matches!(result, Err(DecodeError::Failed(_))), "{result:?}");
        }
    }
}
