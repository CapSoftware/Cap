//! H.264 on Linux AMD and Intel GPUs through VA-API.
//!
//! `h264_vaapi` only encodes frames that already live in a VA surface, so the
//! encoder gets a pool of NV12 surfaces on a render node and each software
//! NV12 frame is uploaded into one just before it is sent. Frames that are
//! already on the GPU as a DMA-BUF are imported as a surface instead
//! (`map_dma_buf`), with no copy.

use std::{
    ffi::CString,
    path::{Path, PathBuf},
    ptr,
};

use ffmpeg::{ffi, frame};

pub(crate) struct VaapiFrames {
    device: *mut ffi::AVBufferRef,
    frames: *mut ffi::AVBufferRef,
    surface: frame::Video,
}

// The buffers are reference counted by FFmpeg and only touched from the
// thread that owns the encoder.
unsafe impl Send for VaapiFrames {}

impl VaapiFrames {
    pub(crate) fn open(node: &Path, width: u32, height: u32) -> Result<Self, String> {
        let path = CString::new(node.as_os_str().as_encoded_bytes())
            .map_err(|_| "render node path has a NUL byte".to_string())?;
        let mut device = ptr::null_mut();
        let ret = unsafe {
            ffi::av_hwdevice_ctx_create(
                &mut device,
                ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
                path.as_ptr(),
                ptr::null_mut(),
                0,
            )
        };
        if ret < 0 {
            return Err(format!("VA-API device: {}", ffmpeg::Error::from(ret)));
        }
        let mut frames = unsafe { ffi::av_hwframe_ctx_alloc(device) };
        if frames.is_null() {
            unsafe { ffi::av_buffer_unref(&mut device) };
            return Err("VA-API frame pool allocation failed".to_string());
        }
        unsafe {
            let context = (*frames).data.cast::<ffi::AVHWFramesContext>();
            (*context).format = ffi::AVPixelFormat::AV_PIX_FMT_VAAPI;
            (*context).sw_format = ffi::AVPixelFormat::AV_PIX_FMT_NV12;
            (*context).width = width as i32;
            (*context).height = height as i32;
            (*context).initial_pool_size = 20;
        }
        let ret = unsafe { ffi::av_hwframe_ctx_init(frames) };
        if ret < 0 {
            unsafe {
                ffi::av_buffer_unref(&mut frames);
                ffi::av_buffer_unref(&mut device);
            }
            return Err(format!(
                "VA-API NV12 surfaces: {}",
                ffmpeg::Error::from(ret)
            ));
        }
        Ok(Self {
            device,
            frames,
            surface: frame::Video::empty(),
        })
    }

    /// # Safety
    /// `encoder` must be an unopened codec context.
    pub(crate) unsafe fn attach(&self, encoder: *mut ffi::AVCodecContext) {
        unsafe { (*encoder).hw_frames_ctx = ffi::av_buffer_ref(self.frames) };
    }

    pub(crate) fn upload(&mut self, source: &frame::Video) -> Result<&frame::Video, ffmpeg::Error> {
        unsafe {
            let surface = self.surface.as_mut_ptr();
            ffi::av_frame_unref(surface);
            let ret = ffi::av_hwframe_get_buffer(self.frames, surface, 0);
            if ret < 0 {
                return Err(ffmpeg::Error::from(ret));
            }
            let ret = ffi::av_hwframe_transfer_data(surface, source.as_ptr(), 0);
            if ret < 0 {
                return Err(ffmpeg::Error::from(ret));
            }
            let ret = ffi::av_frame_copy_props(surface, source.as_ptr());
            if ret < 0 {
                return Err(ffmpeg::Error::from(ret));
            }
        }
        Ok(&self.surface)
    }
}

/// An NV12 frame in a linear DMA-BUF: one memory object, Y at offset 0 and
/// UV at `uv_offset`, both with `pitch` bytes per row.
pub struct DmaBufNv12 {
    pub fd: std::os::fd::RawFd,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub uv_offset: u64,
}

/// `DRM_FORMAT_NV12` and `DRM_FORMAT_MOD_LINEAR` from drm_fourcc.h.
const DRM_FORMAT_NV12: u32 = u32::from_le_bytes(*b"NV12");
const DRM_FORMAT_MOD_LINEAR: u64 = 0;

struct DrmFrameOwner {
    descriptor: Box<ffi::AVDRMFrameDescriptor>,
    _owner: Box<dyn Send>,
}

unsafe extern "C" fn release_drm_frame(opaque: *mut std::ffi::c_void, _data: *mut u8) {
    drop(unsafe { Box::from_raw(opaque.cast::<DrmFrameOwner>()) });
}

/// The DRM PRIME descriptor VA-API imports for `frame`.
pub(crate) fn drm_descriptor(frame: &DmaBufNv12) -> ffi::AVDRMFrameDescriptor {
    let mut descriptor: ffi::AVDRMFrameDescriptor = unsafe { std::mem::zeroed() };
    descriptor.nb_objects = 1;
    descriptor.objects[0].fd = frame.fd;
    descriptor.objects[0].size = frame.size as usize;
    descriptor.objects[0].format_modifier = DRM_FORMAT_MOD_LINEAR;
    descriptor.nb_layers = 1;
    let layer = &mut descriptor.layers[0];
    layer.format = DRM_FORMAT_NV12;
    layer.nb_planes = 2;
    layer.planes[0].object_index = 0;
    layer.planes[0].offset = 0;
    layer.planes[0].pitch = frame.pitch as isize;
    layer.planes[1].object_index = 0;
    layer.planes[1].offset = frame.uv_offset as isize;
    layer.planes[1].pitch = frame.pitch as isize;
    descriptor
}

impl VaapiFrames {
    /// Imports a DMA-BUF NV12 frame as a VA surface of this pool's context,
    /// with no copy. `owner` lives until the encoder releases the surface, so
    /// the memory behind `frame.fd` must stay unchanged while it lives.
    pub(crate) fn map_dma_buf(
        &self,
        frame: &DmaBufNv12,
        owner: Box<dyn Send>,
    ) -> Result<frame::Video, ffmpeg::Error> {
        let holder = Box::new(DrmFrameOwner {
            descriptor: Box::new(drm_descriptor(frame)),
            _owner: owner,
        });
        let descriptor = (&*holder.descriptor as *const ffi::AVDRMFrameDescriptor).cast_mut();
        let mut source = frame::Video::empty();
        let mut mapped = frame::Video::empty();
        unsafe {
            let holder = Box::into_raw(holder);
            let buffer = ffi::av_buffer_create(
                descriptor.cast::<u8>(),
                std::mem::size_of::<ffi::AVDRMFrameDescriptor>(),
                Some(release_drm_frame),
                holder.cast(),
                0,
            );
            if buffer.is_null() {
                drop(Box::from_raw(holder));
                return Err(ffmpeg::Error::Other {
                    errno: libc_enomem(),
                });
            }
            let raw = source.as_mut_ptr();
            (*raw).format = ffi::AVPixelFormat::AV_PIX_FMT_DRM_PRIME as i32;
            (*raw).width = frame.width as i32;
            (*raw).height = frame.height as i32;
            (*raw).buf[0] = buffer;
            (*raw).data[0] = descriptor.cast::<u8>();

            let target = mapped.as_mut_ptr();
            (*target).format = ffi::AVPixelFormat::AV_PIX_FMT_VAAPI as i32;
            (*target).hw_frames_ctx = ffi::av_buffer_ref(self.frames);
            if (*target).hw_frames_ctx.is_null() {
                return Err(ffmpeg::Error::Other {
                    errno: libc_enomem(),
                });
            }
            let ret = ffi::av_hwframe_map(target, raw, ffi::AV_HWFRAME_MAP_READ as i32);
            if ret < 0 {
                return Err(ffmpeg::Error::from(ret));
            }
        }
        // The mapping holds its own reference to `source`, which releases
        // `owner` when the encoder lets the surface go.
        Ok(mapped)
    }
}

fn libc_enomem() -> i32 {
    12
}

impl Drop for VaapiFrames {
    fn drop(&mut self) {
        unsafe {
            ffi::av_frame_unref(self.surface.as_mut_ptr());
            ffi::av_buffer_unref(&mut self.frames);
            ffi::av_buffer_unref(&mut self.device);
        }
    }
}

/// Render nodes whose kernel driver has a VA-API driver: not NVIDIA (whose
/// encoder is NVENC), and not the virtual vgem and vkms devices.
pub(crate) fn render_nodes() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut nodes = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("renderD"))
        })
        .filter(|path| vaapi_driver(kernel_driver(path).as_deref()))
        .collect::<Vec<_>>();
    nodes.sort();
    nodes
}

fn kernel_driver(node: &Path) -> Option<String> {
    let name = node.file_name()?;
    let link =
        std::fs::read_link(Path::new("/sys/class/drm").join(name).join("device/driver")).ok()?;
    Some(link.file_name()?.to_string_lossy().into_owned())
}

fn vaapi_driver(driver: Option<&str>) -> bool {
    match driver {
        None => false,
        Some(driver) => !(driver.starts_with("nvidia") || matches!(driver, "vgem" | "vkms")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dma_buf_frames_describe_one_linear_nv12_object() {
        let frame = DmaBufNv12 {
            fd: 7,
            size: 6 << 20,
            width: 1920,
            height: 1080,
            pitch: 2048,
            uv_offset: 2048 * 1088,
        };
        let descriptor = drm_descriptor(&frame);
        assert_eq!(descriptor.nb_objects, 1);
        assert_eq!(descriptor.objects[0].fd, 7);
        assert_eq!(descriptor.objects[0].size, 6 << 20);
        assert_eq!(descriptor.objects[0].format_modifier, 0);
        assert_eq!(descriptor.nb_layers, 1);
        let layer = &descriptor.layers[0];
        assert_eq!(layer.format, 0x3231_564e);
        assert_eq!(layer.nb_planes, 2);
        assert_eq!((layer.planes[0].offset, layer.planes[0].pitch), (0, 2048));
        assert_eq!(
            (layer.planes[1].offset, layer.planes[1].pitch),
            (2048 * 1088, 2048)
        );
        assert!(layer.planes.iter().all(|plane| plane.object_index == 0));
    }

    #[test]
    fn only_gpus_with_a_va_api_driver_are_tried() {
        for driver in ["amdgpu", "radeon", "i915", "xe", "nouveau", "virtio-pci"] {
            assert!(vaapi_driver(Some(driver)), "{driver}");
        }
        for driver in ["nvidia", "nvidia-drm", "vgem", "vkms"] {
            assert!(!vaapi_driver(Some(driver)), "{driver}");
        }
        assert!(!vaapi_driver(None));
    }
}
