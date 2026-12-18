//! Turns a helper's IOSurface back into the sample buffer the macOS Studio
//! pipeline takes. The helper keeps its own capture buffer until the
//! pipeline lets go of this one: a token attached to the pixel buffer sends
//! `Release` when CoreVideo frees it, however long the encoder held it.

use crate::standby::PipelineMessage;
use cidre::{arc, cm, cv, io as cio};
use std::{
    ffi::c_void,
    sync::{OnceLock, mpsc},
};

pub struct ReleaseToken {
    control: mpsc::Sender<PipelineMessage>,
    slot: u32,
}

impl ReleaseToken {
    pub fn new(control: mpsc::Sender<PipelineMessage>, slot: u32) -> Self {
        Self { control, slot }
    }
}

impl Drop for ReleaseToken {
    fn drop(&mut self) {
        let _ = self
            .control
            .send(PipelineMessage::Release { slot: self.slot });
    }
}

#[repr(C)]
struct AllocatorContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    allocate: extern "C" fn(isize, usize, *mut c_void) -> *mut c_void,
    reallocate: *const c_void,
    deallocate: extern "C" fn(*mut c_void, *mut c_void),
    preferred_size: *const c_void,
}

unsafe extern "C" {
    fn CFAllocatorCreate(allocator: *const c_void, context: *mut AllocatorContext)
    -> *const c_void;
    fn CFDataCreateWithBytesNoCopy(
        allocator: *const c_void,
        bytes: *const u8,
        length: isize,
        deallocator: *const c_void,
    ) -> *const c_void;
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        text: *const std::ffi::c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CVBufferSetAttachment(
        buffer: *const c_void,
        key: *const c_void,
        value: *const c_void,
        mode: u32,
    );
    fn CFRelease(object: *const c_void);
}

extern "C" fn allocate(size: isize, _: usize, _: *mut c_void) -> *mut c_void {
    unsafe { libc::malloc(size.max(1) as usize) }
}

extern "C" fn deallocate(pointer: *mut c_void, _: *mut c_void) {
    if !pointer.is_null() {
        drop(unsafe { Box::from_raw(pointer.cast::<ReleaseToken>()) });
    }
}

struct Statics {
    allocator: usize,
    key: usize,
}

fn statics() -> &'static Statics {
    static STATICS: OnceLock<Statics> = OnceLock::new();
    STATICS.get_or_init(|| {
        let mut context = AllocatorContext {
            version: 0,
            info: std::ptr::null_mut(),
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
            allocate,
            reallocate: std::ptr::null(),
            deallocate,
            preferred_size: std::ptr::null(),
        };
        let allocator = unsafe { CFAllocatorCreate(std::ptr::null(), &mut context) } as usize;
        let key = unsafe {
            CFStringCreateWithCString(
                std::ptr::null(),
                c"CapCaptureHelperSlot".as_ptr(),
                0x0800_0100,
            )
        } as usize;
        Statics { allocator, key }
    })
}

fn attach(pixel: &cv::PixelBuf, token: ReleaseToken) {
    let statics = statics();
    let token = Box::into_raw(Box::new(token));
    if statics.allocator == 0 || statics.key == 0 {
        drop(unsafe { Box::from_raw(token) });
        return;
    }
    unsafe {
        let data = CFDataCreateWithBytesNoCopy(
            std::ptr::null(),
            token.cast::<u8>(),
            std::mem::size_of::<ReleaseToken>() as isize,
            statics.allocator as *const c_void,
        );
        if data.is_null() {
            drop(Box::from_raw(token));
            return;
        }
        CVBufferSetAttachment(
            (pixel as *const cv::PixelBuf).cast(),
            statics.key as *const c_void,
            data,
            0,
        );
        CFRelease(data);
    }
}

/// Keeps the last format description while frames keep their size and format.
#[derive(Default)]
pub struct FormatCache {
    last: Option<(usize, usize, arc::R<cm::VideoFormatDesc>)>,
}

unsafe impl Send for FormatCache {}

impl FormatCache {
    pub fn wrap(
        &mut self,
        surface: &cio::Surf,
        timestamp_ns: u64,
        token: ReleaseToken,
    ) -> Option<arc::R<cm::SampleBuf>> {
        let pixel = cv::PixelBuf::with_io_surf(surface, None).ok()?;
        attach(&pixel, token);
        let (width, height) = (pixel.width(), pixel.height());
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::invalid(),
            pts: cm::Time::new(timestamp_ns as i64, 1_000_000_000),
            dts: cm::Time::invalid(),
        };
        if let Some((w, h, desc)) = &self.last
            && *w == width
            && *h == height
            && let Ok(sample) =
                cm::SampleBuf::with_image_buf(&pixel, true, None, std::ptr::null(), desc, &timing)
        {
            return Some(sample);
        }
        let desc = cm::VideoFormatDesc::with_image_buf(&pixel).ok()?;
        self.last = Some((width, height, desc.clone()));
        cm::SampleBuf::with_image_buf(&pixel, true, None, std::ptr::null(), &desc, &timing).ok()
    }
}
