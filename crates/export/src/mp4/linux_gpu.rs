//! MP4 export on Linux with frames that stay on the GPU.
//!
//! When the encoder today's order picks is NVENC or VA-API and it runs on
//! the GPU that renders, the renderer leaves each NV12 frame in a GPU ring
//! (CUDA for NVENC, DMA-BUF for VA-API) and the encoder reads it there. No
//! frame is read back to the CPU. Anything else, or any failure, exports the
//! way it did before: frames read back, today's encoder order.

use std::{os::fd::AsRawFd, path::PathBuf, sync::Arc, time::Duration};

use cap_enc_ffmpeg::{
    h264::{DmaBufNv12, H264EncoderBuilder, LinuxGpuInput},
    hardware_crash::HardwareEncoderSession,
    linux_gpu_input::CRASH_GUARD_NAME,
    mp4::MP4File,
};
use cap_rendering::{
    RenderVideoConstants,
    linux_gpu::{self as gpu, GpuNv12Output, SharedMemoryKind},
};

use super::ExportFrame;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) input: LinuxGpuInput,
    pub(super) kind: SharedMemoryKind,
}

/// What the plan depends on, read from the system once per export.
#[derive(Debug, Default)]
struct Facts {
    /// The encoder `H264EncoderBuilder::build` would open, if hardware.
    hardware_choice: Option<&'static str>,
    /// The crash guard turned GPU input off after a crash in it.
    gpu_input_disabled: bool,
    /// The renderer's GPU is CUDA device 0 (the device NVENC uses).
    adapter_is_cuda_device: bool,
    /// The renderer's DRM render node.
    adapter_render_node: Option<PathBuf>,
    /// The render node `h264_vaapi` tries first.
    first_vaapi_node: Option<PathBuf>,
}

fn decide(facts: &Facts) -> Option<Plan> {
    if facts.gpu_input_disabled {
        return None;
    }
    match facts.hardware_choice? {
        "h264_nvenc" if facts.adapter_is_cuda_device => Some(Plan {
            input: LinuxGpuInput::Nvenc,
            kind: SharedMemoryKind::Cuda,
        }),
        "h264_vaapi" => {
            let node = facts.adapter_render_node.clone()?;
            (facts.first_vaapi_node.as_ref() == Some(&node)).then_some(Plan {
                input: LinuxGpuInput::Vaapi(node),
                kind: SharedMemoryKind::DmaBuf,
            })
        }
        _ => None,
    }
}

impl Plan {
    /// The GPU input plan for a hardware-adapter export, or `None` for
    /// today's path. Blocking: it may run the encoder's cached self-test.
    pub(super) fn find(
        constants: &RenderVideoConstants,
        builder: &H264EncoderBuilder,
    ) -> Option<Self> {
        if constants.is_software_adapter {
            return None;
        }
        let mut facts = Facts {
            gpu_input_disabled: cap_enc_ffmpeg::hardware_crash::hardware_encoder_disabled(
                CRASH_GUARD_NAME,
            ),
            hardware_choice: builder.linux_hardware_choice(),
            ..Facts::default()
        };
        match facts.hardware_choice {
            Some("h264_nvenc") => {
                let _crash_guard = HardwareEncoderSession::begin(CRASH_GUARD_NAME);
                facts.adapter_is_cuda_device = gpu::init().is_ok()
                    && gpu::adapter_device_uuid(&constants.device)
                        .is_some_and(|uuid| gpu::cuda_device_uuid().is_ok_and(|cuda| cuda == uuid));
            }
            Some("h264_vaapi") => {
                facts.adapter_render_node = gpu::adapter_render_node(&constants.device);
                facts.first_vaapi_node = cap_enc_ffmpeg::h264::linux_vaapi_render_nodes()
                    .into_iter()
                    .next();
            }
            _ => {}
        }
        let plan = decide(&facts);
        tracing::debug!(?facts, ?plan, "GPU frame input plan for export");
        plan
    }
}

/// Whether a failed attempt runs again with CPU frames: only after GPU
/// input failed, once, and not when the person cancelled.
pub(super) fn restart_with_cpu_frames(
    gpu_input_already_off: bool,
    gpu_input_failed: bool,
    cancelled: bool,
) -> bool {
    gpu_input_failed && !gpu_input_already_off && !cancelled
}

/// Hands one GPU frame to a GPU-input encoder.
pub(super) fn queue_frame(
    encoder: &mut MP4File,
    gpu: &Arc<GpuNv12Output>,
    input: &ExportFrame,
    converted_frame: &mut Option<ffmpeg::frame::Video>,
) -> Result<(), String> {
    if test_hooks::fail_at() == Some(input.frame_number) {
        return Err("test hook: GPU input encoder fails".to_string());
    }
    let video = encoder.video();
    let mut frame = match gpu.dma_buf() {
        Some((fd, size)) => video
            .linux_gpu_vaapi_frame(
                &DmaBufNv12 {
                    fd: fd.as_raw_fd(),
                    size,
                    width: input.width,
                    height: input.height,
                    pitch: gpu.y_stride,
                    uv_offset: gpu.uv_offset,
                },
                Box::new(Arc::clone(gpu)),
            )
            .map_err(|error| format!("VA-API import: {error}"))?,
        None => {
            let mut frame = video
                .linux_gpu_cuda_frame()
                .map_err(|error| format!("CUDA frame: {error}"))?;
            unsafe {
                let raw = frame.as_mut_ptr();
                let source = gpu.cuda_ptr();
                gpu::copy_plane(
                    source,
                    gpu.y_stride as usize,
                    (*raw).data[0] as u64,
                    (*raw).linesize[0] as usize,
                    input.width as usize,
                    input.height as usize,
                )?;
                gpu::copy_plane(
                    source + gpu.uv_offset,
                    gpu.uv_stride as usize,
                    (*raw).data[1] as u64,
                    (*raw).linesize[1] as usize,
                    input.width as usize,
                    input.height as usize / 2,
                )?;
            }
            // The slot goes back to the renderer when `gpu` drops, so the
            // copy must have landed first.
            gpu::synchronize()?;
            frame
        }
    };
    unsafe {
        let raw = frame.as_mut_ptr();
        (*raw).color_range = ffmpeg::ffi::AVColorRange::AVCOL_RANGE_MPEG;
        (*raw).colorspace = ffmpeg::ffi::AVColorSpace::AVCOL_SPC_BT709;
        (*raw).color_primaries = ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709;
        (*raw).color_trc = ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
    }
    frame.set_pts(Some(input.frame_number as i64));
    encoder
        .queue_video_frame_reusable(&mut frame, converted_frame, Duration::MAX)
        .map_err(|error| error.to_string())
}

/// Tightly packed NV12 bytes of a GPU frame, for the first-frame screenshot.
pub(super) fn download(gpu: &GpuNv12Output, width: u32, height: u32) -> Result<Vec<u8>, String> {
    let (width, height) = (width as usize, height as usize);
    let mut data = vec![0u8; width * height * 3 / 2];
    let (y, uv) = data.split_at_mut(width * height);
    match gpu.dma_buf() {
        Some((fd, size)) => {
            let mapping = DmaBufMapping::new(fd.as_raw_fd(), size as usize)?;
            let bytes = mapping.bytes();
            let pitch = gpu.y_stride as usize;
            let uv_offset = gpu.uv_offset as usize;
            if uv_offset + pitch * (height / 2) > bytes.len() {
                return Err("DMA-BUF is smaller than the frame".to_string());
            }
            for row in 0..height {
                y[row * width..(row + 1) * width]
                    .copy_from_slice(&bytes[row * pitch..row * pitch + width]);
            }
            for row in 0..height / 2 {
                let start = uv_offset + row * pitch;
                uv[row * width..(row + 1) * width].copy_from_slice(&bytes[start..start + width]);
            }
        }
        None => {
            gpu::copy_plane_to_host(
                gpu.cuda_ptr(),
                gpu.y_stride as usize,
                y,
                width,
                width,
                height,
            )?;
            gpu::copy_plane_to_host(
                gpu.cuda_ptr() + gpu.uv_offset,
                gpu.uv_stride as usize,
                uv,
                width,
                width,
                height / 2,
            )?;
        }
    }
    Ok(data)
}

/// A read-only CPU mapping of a DMA-BUF, inside a DMA-BUF read sync.
struct DmaBufMapping {
    fd: i32,
    pointer: *mut libc::c_void,
    len: usize,
}

const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
const DMA_BUF_SYNC_READ: u64 = 1;
const DMA_BUF_SYNC_END: u64 = 4;

impl DmaBufMapping {
    fn new(fd: i32, len: usize) -> Result<Self, String> {
        let pointer = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if pointer == libc::MAP_FAILED {
            return Err(format!("mmap: {}", std::io::Error::last_os_error()));
        }
        let mapping = Self { fd, pointer, len };
        mapping.sync(DMA_BUF_SYNC_READ)?;
        Ok(mapping)
    }

    fn sync(&self, flags: u64) -> Result<(), String> {
        let ret = unsafe { libc::ioctl(self.fd, DMA_BUF_IOCTL_SYNC, &flags) };
        if ret < 0 {
            return Err(format!(
                "DMA_BUF_IOCTL_SYNC: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.pointer.cast::<u8>(), self.len) }
    }
}

impl Drop for DmaBufMapping {
    fn drop(&mut self) {
        let _ = self.sync(DMA_BUF_SYNC_READ | DMA_BUF_SYNC_END);
        unsafe { libc::munmap(self.pointer, self.len) };
    }
}

/// Failure injection for the fallback proof. Read only in `test-hooks`
/// builds, which the app never enables; release builds always get `None`
/// and `false`.
pub(super) mod test_hooks {
    use super::Plan;

    /// `CAP_TEST_LINUX_GPU_INPUT=nvenc` or `vaapi:/dev/dri/renderDNNN`: use
    /// this plan whatever the system offers.
    pub(in crate::mp4) fn forced_plan() -> Option<Plan> {
        #[cfg(feature = "test-hooks")]
        {
            use cap_enc_ffmpeg::h264::LinuxGpuInput;
            use cap_rendering::linux_gpu::SharedMemoryKind;
            let value = std::env::var("CAP_TEST_LINUX_GPU_INPUT").ok()?;
            if value == "nvenc" {
                return Some(Plan {
                    input: LinuxGpuInput::Nvenc,
                    kind: SharedMemoryKind::Cuda,
                });
            }
            let node = value.strip_prefix("vaapi:")?;
            Some(Plan {
                input: LinuxGpuInput::Vaapi(node.into()),
                kind: SharedMemoryKind::DmaBuf,
            })
        }
        #[cfg(not(feature = "test-hooks"))]
        None
    }

    /// `CAP_TEST_LINUX_GPU_INPUT_FAIL_OPEN=1`: the GPU-input encoder fails
    /// to open.
    pub(in crate::mp4) fn fail_open() -> bool {
        #[cfg(feature = "test-hooks")]
        {
            std::env::var("CAP_TEST_LINUX_GPU_INPUT_FAIL_OPEN").as_deref() == Ok("1")
        }
        #[cfg(not(feature = "test-hooks"))]
        false
    }

    /// `CAP_TEST_LINUX_GPU_INPUT_FAIL_AT=N`: GPU input fails on frame N.
    pub(in crate::mp4) fn fail_at() -> Option<u32> {
        #[cfg(feature = "test-hooks")]
        {
            std::env::var("CAP_TEST_LINUX_GPU_INPUT_FAIL_AT")
                .ok()?
                .parse()
                .ok()
        }
        #[cfg(not(feature = "test-hooks"))]
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vaapi_facts(node: &str, first: &str) -> Facts {
        Facts {
            hardware_choice: Some("h264_vaapi"),
            adapter_render_node: Some(node.into()),
            first_vaapi_node: Some(first.into()),
            ..Facts::default()
        }
    }

    #[test]
    fn vaapi_takes_gpu_frames_only_when_it_encodes_on_the_rendering_gpu() {
        assert_eq!(
            decide(&vaapi_facts("/dev/dri/renderD128", "/dev/dri/renderD128")),
            Some(Plan {
                input: LinuxGpuInput::Vaapi("/dev/dri/renderD128".into()),
                kind: SharedMemoryKind::DmaBuf,
            })
        );
        assert_eq!(
            decide(&vaapi_facts("/dev/dri/renderD129", "/dev/dri/renderD128")),
            None
        );
        let mut no_node = vaapi_facts("/dev/dri/renderD128", "/dev/dri/renderD128");
        no_node.adapter_render_node = None;
        assert_eq!(decide(&no_node), None);
    }

    #[test]
    fn nvenc_takes_gpu_frames_only_on_the_cuda_device() {
        let facts = Facts {
            hardware_choice: Some("h264_nvenc"),
            adapter_is_cuda_device: true,
            ..Facts::default()
        };
        assert_eq!(
            decide(&facts),
            Some(Plan {
                input: LinuxGpuInput::Nvenc,
                kind: SharedMemoryKind::Cuda,
            })
        );
        let other_gpu = Facts {
            adapter_is_cuda_device: false,
            ..facts
        };
        assert_eq!(decide(&other_gpu), None);
    }

    #[test]
    fn software_encoding_and_a_crashed_gpu_input_keep_cpu_frames() {
        assert_eq!(decide(&Facts::default()), None);
        let mut crashed = vaapi_facts("/dev/dri/renderD128", "/dev/dri/renderD128");
        crashed.gpu_input_disabled = true;
        assert_eq!(decide(&crashed), None);
        let other = Facts {
            hardware_choice: Some("h264_qsv"),
            ..Facts::default()
        };
        assert_eq!(decide(&other), None);
    }

    #[test]
    fn gpu_input_restarts_once_and_never_after_a_cancel() {
        assert!(restart_with_cpu_frames(false, true, false));
        assert!(!restart_with_cpu_frames(true, true, false));
        assert!(!restart_with_cpu_frames(false, false, false));
        assert!(!restart_with_cpu_frames(false, true, true));
    }
}
