use cap_media_info::VideoInfo;
use std::{
    ffi::c_void,
    mem::ManuallyDrop,
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{E_ABORT, E_INVALIDARG, RECT},
        Graphics::{
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
                D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEX2D_VPIV,
                D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
                D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
                D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
                D3D11_VIDEO_USAGE_OPTIMAL_QUALITY, D3D11_VPIV_DIMENSION_TEXTURE2D,
                D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11DeviceContext,
                ID3D11Multithread, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoContext1,
                ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
                ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
            },
            Dxgi::Common::{
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT,
                DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8B8A8_UNORM,
                DXGI_RATIONAL, DXGI_SAMPLE_DESC,
            },
        },
    },
    core::{Error as WinError, HRESULT, Interface},
};

/// Covers `HW_CHANNEL_CAPACITY` (6) + `last_frame` repeat cache (1) + up to
/// 17 encoder-retained surfaces while staying under NVENC's 32-surface limit.
pub(super) const RING_SIZE: usize = 24;
pub(super) const HW_CHANNEL_CAPACITY: usize = 6;
/// `E_PENDING` (`0x8000000A`), returned when all NV12 ring slots remain held
/// past `SLOT_ACQUIRE_TIMEOUT`.
pub(super) const RING_STARVED_HRESULT: HRESULT = HRESULT(0x8000_000Au32 as i32);
const SLOT_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(500);

pub(super) fn record_zero_copy_disabled() -> bool {
    std::env::var("CAP_RECORD_DISABLE_ZERO_COPY")
        .is_ok_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

struct RingSlot {
    texture: ID3D11Texture2D,
    output_view: ID3D11VideoProcessorOutputView,
}

struct RingState {
    in_use: [bool; RING_SIZE],
    cancelled: bool,
}

struct RingInner {
    device: ID3D11Device,
    output_width: u32,
    output_height: u32,
    slots: Vec<RingSlot>,
    state: Mutex<RingState>,
    slot_freed: Condvar,
}

impl RingInner {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, RingState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Drop guard that cancels any thread waiting for a free ring slot when the
/// encoder thread exits.
pub(super) struct D3D11Nv12RingCancel {
    ring: Arc<RingInner>,
}

impl Drop for D3D11Nv12RingCancel {
    fn drop(&mut self) {
        self.ring.lock_state().cancelled = true;
        self.ring.slot_freed.notify_all();
    }
}

/// Exclusive lease on one NV12 `ID3D11Texture2D` in the recording ring.
/// Clone an `Arc<D3D11Nv12Lease>` when repeating a static frame so the slot
/// stays pinned until both the repeat cache and every in-flight FFmpeg
/// `AVBufferRef` release it.
pub(super) struct D3D11Nv12Lease {
    ring: Arc<RingInner>,
    slot: usize,
}

impl D3D11Nv12Lease {
    pub(super) fn device_ptr(&self) -> *mut c_void {
        self.ring.device.as_raw()
    }

    pub(super) fn texture_ptr(&self) -> *mut c_void {
        self.ring.slots[self.slot].texture.as_raw()
    }

    /// Reads this GPU NV12 texture back into a CPU NV12 `ffmpeg::frame::Video`.
    /// Only used for transitional frames already queued in memory if the
    /// encoder falls back from hardware D3D11 to software `libx264` mid-stream.
    pub(super) fn download_to_nv12_frame(&self) -> windows::core::Result<ffmpeg::frame::Video> {
        let width = self.ring.output_width;
        let height = self.ring.output_height;
        let context = unsafe { self.ring.device.GetImmediateContext() }?;

        let staging_desc = make_texture_desc(
            width,
            height,
            DXGI_FORMAT_NV12,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        );
        let staging = create_texture(&self.ring.device, &staging_desc)?;

        unsafe {
            context.CopyResource(&staging, &self.ring.slots[self.slot].texture);
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }

        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, width, height);
        frame.set_color_space(ffmpeg::color::Space::BT709);
        frame.set_color_range(ffmpeg::color::Range::MPEG);
        unsafe {
            let ptr = frame.as_mut_ptr();
            (*ptr).color_primaries = ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709;
            (*ptr).color_trc = ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        }

        let src_pitch = mapped.RowPitch as usize;
        let src_base = mapped.pData as *const u8;
        let row_bytes = width as usize;

        let copy_result = (|| -> windows::core::Result<()> {
            if src_base.is_null() || src_pitch < row_bytes {
                return Err(WinError::from(E_ABORT));
            }
            unsafe {
                copy_nv12_plane(
                    src_base,
                    src_pitch,
                    &mut frame,
                    0,
                    row_bytes,
                    height as usize,
                )?;
                copy_nv12_plane(
                    src_base.add(height as usize * src_pitch),
                    src_pitch,
                    &mut frame,
                    1,
                    row_bytes,
                    (height / 2) as usize,
                )?;
            }
            Ok(())
        })();

        unsafe {
            context.Unmap(&staging, 0);
        }

        copy_result?;
        Ok(frame)
    }
}

impl Drop for D3D11Nv12Lease {
    fn drop(&mut self) {
        let mut state = self.ring.lock_state();
        state.in_use[self.slot] = false;
        self.ring.slot_freed.notify_one();
    }
}

pub(super) enum ConvertOutcome {
    Hw(Arc<D3D11Nv12Lease>),
    ForeignDevice,
}

/// GPU-only RGBA/BGRA -> BT.709 limited-range NV12 converter backed by
/// `ID3D11VideoProcessor` and a bounded ring of `DXGI_FORMAT_NV12` textures
/// shared directly with FFmpeg's `AV_PIX_FMT_D3D11` encoder.
pub(super) struct D3D11Nv12Converter {
    ring: Arc<RingInner>,
    d3d_context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    video_context1: Option<ID3D11VideoContext1>,
    video_enum: ID3D11VideoProcessorEnumerator,
    video_processor: ID3D11VideoProcessor,
    input_width: u32,
    input_height: u32,
    input_format: DXGI_FORMAT,
    input_texture: ID3D11Texture2D,
    input_view: ID3D11VideoProcessorInputView,
    next_slot: usize,
}

impl D3D11Nv12Converter {
    pub(super) fn new(
        device: ID3D11Device,
        video_config: VideoInfo,
        output_width: u32,
        output_height: u32,
    ) -> windows::core::Result<Self> {
        if video_config.width == 0
            || video_config.height == 0
            || output_width == 0
            || output_height == 0
            || !output_width.is_multiple_of(2)
            || !output_height.is_multiple_of(2)
        {
            return Err(WinError::from(E_INVALIDARG));
        }

        let input_format = dxgi_format_for_ffmpeg(video_config.pixel_format)
            .ok_or_else(|| WinError::from(E_INVALIDARG))?;

        let multithread: ID3D11Multithread = device.cast()?;
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);
        }

        let d3d_context = unsafe { device.GetImmediateContext() }?;
        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_context: ID3D11VideoContext = d3d_context.cast()?;
        let video_context1: Option<ID3D11VideoContext1> = d3d_context.cast().ok();

        let frame_rate = DXGI_RATIONAL {
            Numerator: video_config.frame_rate.numerator().max(1) as u32,
            Denominator: video_config.frame_rate.denominator().max(1) as u32,
        };
        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: frame_rate,
            InputWidth: video_config.width,
            InputHeight: video_config.height,
            OutputFrameRate: frame_rate,
            OutputWidth: output_width,
            OutputHeight: output_height,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        let video_enum = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc) }?;
        let video_processor = unsafe { video_device.CreateVideoProcessor(&video_enum, 0) }?;

        configure_video_processor(
            &video_context,
            video_context1.as_ref(),
            &video_processor,
            video_config.width,
            video_config.height,
            output_width,
            output_height,
        );

        let mut slots = Vec::with_capacity(RING_SIZE);
        for _ in 0..RING_SIZE {
            let texture = create_nv12_output_texture(&device, output_width, output_height)?;
            let output_view = create_output_view(&video_device, &video_enum, &texture)?;
            slots.push(RingSlot {
                texture,
                output_view,
            });
        }

        let (input_texture, input_view) = create_input_texture_and_view(
            &device,
            &video_device,
            &video_enum,
            video_config.width,
            video_config.height,
            input_format,
        )?;

        let ring = Arc::new(RingInner {
            device,
            output_width,
            output_height,
            slots,
            state: Mutex::new(RingState {
                in_use: [false; RING_SIZE],
                cancelled: false,
            }),
            slot_freed: Condvar::new(),
        });

        Ok(Self {
            ring,
            d3d_context,
            video_device,
            video_context,
            video_context1,
            video_enum,
            video_processor,
            input_width: video_config.width,
            input_height: video_config.height,
            input_format,
            input_texture,
            input_view,
            next_slot: 0,
        })
    }

    /// Returns a freshly `AddRef`'d raw `ID3D11Device*` for FFmpeg's
    /// `AVHWDeviceContext`.
    pub(super) fn clone_device_raw(&self) -> *mut c_void {
        self.ring.device.clone().into_raw()
    }

    /// Opaque owner keeping the `ID3D11Device` and NV12 ring textures alive at
    /// least as long as FFmpeg's hardware frames context.
    pub(super) fn ring_owner(&self) -> Box<dyn Send + Sync> {
        Box::new(Arc::clone(&self.ring))
    }

    /// Drop guard for the encoder thread so waiting converters wake on exit.
    pub(super) fn cancel_guard(&self) -> D3D11Nv12RingCancel {
        D3D11Nv12RingCancel {
            ring: Arc::clone(&self.ring),
        }
    }

    pub(super) fn device_is_healthy(&self) -> bool {
        unsafe { self.ring.device.GetDeviceRemovedReason() }.is_ok()
    }

    pub(super) fn convert_texture(
        &mut self,
        src_texture: &ID3D11Texture2D,
    ) -> windows::core::Result<ConvertOutcome> {
        let src_device = unsafe { src_texture.GetDevice() }?;
        if src_device.as_raw() != self.ring.device.as_raw() {
            return Ok(ConvertOutcome::ForeignDevice);
        }

        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src_texture.GetDesc(&mut src_desc) };
        if src_desc.Width == 0
            || src_desc.Height == 0
            || src_desc.SampleDesc.Count != 1
            || (src_desc.Format != DXGI_FORMAT_R8G8B8A8_UNORM
                && src_desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM)
        {
            return Ok(ConvertOutcome::ForeignDevice);
        }

        self.ensure_input_surface(src_desc.Width, src_desc.Height, src_desc.Format)?;

        let src_box = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: src_desc.Width,
            bottom: src_desc.Height,
            back: 1,
        };
        unsafe {
            self.d3d_context.CopySubresourceRegion(
                &self.input_texture,
                0,
                0,
                0,
                0,
                src_texture,
                0,
                Some(&src_box),
            );
        }

        let lease = self.blt_to_next_slot()?;
        Ok(ConvertOutcome::Hw(lease))
    }

    pub(super) fn upload_cpu_frame(
        &mut self,
        frame: &ffmpeg::frame::Video,
    ) -> windows::core::Result<Arc<D3D11Nv12Lease>> {
        let format =
            dxgi_format_for_ffmpeg(frame.format()).ok_or_else(|| WinError::from(E_INVALIDARG))?;
        let width = frame.width();
        let height = frame.height();
        let stride = frame.stride(0);
        let row_bytes = (width as usize).saturating_mul(4);
        if width == 0 || height == 0 || stride < row_bytes {
            return Err(WinError::from(E_INVALIDARG));
        }

        self.ensure_input_surface(width, height, format)?;

        let data = frame.data(0);
        let needed = stride.saturating_mul(height as usize - 1) + row_bytes;
        if data.len() < needed {
            return Err(WinError::from(E_INVALIDARG));
        }

        unsafe {
            self.d3d_context.UpdateSubresource(
                &self.input_texture,
                0,
                None,
                data.as_ptr().cast(),
                stride as u32,
                0,
            );
        }

        self.blt_to_next_slot()
    }

    fn ensure_input_surface(
        &mut self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<()> {
        if self.input_width == width && self.input_height == height && self.input_format == format {
            return Ok(());
        }

        let (input_texture, input_view) = create_input_texture_and_view(
            &self.ring.device,
            &self.video_device,
            &self.video_enum,
            width,
            height,
            format,
        )?;
        self.input_texture = input_texture;
        self.input_view = input_view;
        self.input_width = width;
        self.input_height = height;
        self.input_format = format;
        configure_video_processor(
            &self.video_context,
            self.video_context1.as_ref(),
            &self.video_processor,
            width,
            height,
            self.ring.output_width,
            self.ring.output_height,
        );
        Ok(())
    }

    fn acquire_slot_within(&mut self, timeout: Duration) -> windows::core::Result<D3D11Nv12Lease> {
        let (mut state, _) = self
            .ring
            .slot_freed
            .wait_timeout_while(self.ring.lock_state(), timeout, |state| {
                !state.cancelled && state.in_use.iter().all(|&busy| busy)
            })
            .unwrap_or_else(|e| e.into_inner());
        if state.cancelled {
            return Err(WinError::from(E_ABORT));
        }
        let slot = (0..RING_SIZE)
            .map(|offset| (self.next_slot + offset) % RING_SIZE)
            .find(|&idx| !state.in_use[idx])
            .ok_or_else(|| WinError::from(RING_STARVED_HRESULT))?;
        state.in_use[slot] = true;
        self.next_slot = (slot + 1) % RING_SIZE;
        Ok(D3D11Nv12Lease {
            ring: Arc::clone(&self.ring),
            slot,
        })
    }

    fn blt_to_next_slot(&mut self) -> windows::core::Result<Arc<D3D11Nv12Lease>> {
        let lease = self.acquire_slot_within(SLOT_ACQUIRE_TIMEOUT)?;
        let output_view = &self.ring.slots[lease.slot].output_view;

        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
            ..Default::default()
        }];
        let blt_result = unsafe {
            let res = self.video_context.VideoProcessorBlt(
                &self.video_processor,
                output_view,
                0,
                &streams,
            );
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
            res
        };
        blt_result?;

        unsafe {
            self.d3d_context.Flush();
        }
        Ok(Arc::new(lease))
    }
}

fn dxgi_format_for_ffmpeg(pixel: ffmpeg::format::Pixel) -> Option<DXGI_FORMAT> {
    match pixel {
        ffmpeg::format::Pixel::RGBA => Some(DXGI_FORMAT_R8G8B8A8_UNORM),
        ffmpeg::format::Pixel::BGRA => Some(DXGI_FORMAT_B8G8R8A8_UNORM),
        _ => None,
    }
}

fn configure_video_processor(
    video_context: &ID3D11VideoContext,
    video_context1: Option<&ID3D11VideoContext1>,
    video_processor: &ID3D11VideoProcessor,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
) {
    unsafe {
        video_context.VideoProcessorSetStreamAutoProcessingMode(video_processor, 0, false);

        if let Some(vc1) = video_context1 {
            vc1.VideoProcessorSetStreamColorSpace1(
                video_processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            vc1.VideoProcessorSetOutputColorSpace1(
                video_processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
        } else {
            // D3D11_VIDEO_PROCESSOR_COLOR_SPACE bitfield:
            // bit 2 = YCbCr_Matrix (1 = BT.709),
            // bits 4..5 = Nominal_Range (1 = 16-235, 2 = 0-255).
            let input_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (2 << 4),
            };
            let output_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (1 << 4),
            };
            video_context.VideoProcessorSetStreamColorSpace(video_processor, 0, &input_cs);
            video_context.VideoProcessorSetOutputColorSpace(video_processor, &output_cs);
        }

        let src_rect = RECT {
            left: 0,
            top: 0,
            right: input_width as i32,
            bottom: input_height as i32,
        };
        let dst_rect = RECT {
            left: 0,
            top: 0,
            right: output_width as i32,
            bottom: output_height as i32,
        };
        video_context.VideoProcessorSetStreamSourceRect(video_processor, 0, true, Some(&src_rect));
        video_context.VideoProcessorSetStreamDestRect(video_processor, 0, true, Some(&dst_rect));
        video_context.VideoProcessorSetOutputTargetRect(video_processor, true, Some(&dst_rect));
    }
}

unsafe fn copy_nv12_plane(
    src_base: *const u8,
    src_pitch: usize,
    frame: &mut ffmpeg::frame::Video,
    plane: usize,
    row_bytes: usize,
    rows: usize,
) -> windows::core::Result<()> {
    if rows == 0 {
        return Ok(());
    }
    let dst_stride = frame.stride(plane);
    let dst = frame.data_mut(plane);
    if dst_stride < row_bytes || dst.len() < (rows - 1) * dst_stride + row_bytes {
        return Err(WinError::from(E_ABORT));
    }
    for row in 0..rows {
        let src = unsafe { std::slice::from_raw_parts(src_base.add(row * src_pitch), row_bytes) };
        let dst_start = row * dst_stride;
        dst[dst_start..dst_start + row_bytes].copy_from_slice(src);
    }
    Ok(())
}

fn make_texture_desc(
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE,
    bind_flags: u32,
    cpu_access_flags: u32,
) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind_flags,
        CPUAccessFlags: cpu_access_flags,
        MiscFlags: 0,
    }
}

fn create_nv12_output_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> windows::core::Result<ID3D11Texture2D> {
    let mut desc = make_texture_desc(
        width,
        height,
        DXGI_FORMAT_NV12,
        D3D11_USAGE_DEFAULT,
        (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        0,
    );
    create_texture(device, &desc).or_else(|_| {
        desc.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
        create_texture(device, &desc)
    })
}

fn create_texture(
    device: &ID3D11Device,
    desc: &D3D11_TEXTURE2D_DESC,
) -> windows::core::Result<ID3D11Texture2D> {
    let mut texture = None;
    unsafe {
        device.CreateTexture2D(desc, None, Some(&mut texture))?;
    }
    texture.ok_or_else(|| WinError::from(E_ABORT))
}

fn create_output_view(
    video_device: &ID3D11VideoDevice,
    video_enum: &ID3D11VideoProcessorEnumerator,
    texture: &ID3D11Texture2D,
) -> windows::core::Result<ID3D11VideoProcessorOutputView> {
    let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
        },
    };
    unsafe {
        let mut view = None;
        video_device.CreateVideoProcessorOutputView(texture, video_enum, &desc, Some(&mut view))?;
        view.ok_or_else(|| WinError::from(E_ABORT))
    }
}

fn create_input_texture_and_view(
    device: &ID3D11Device,
    video_device: &ID3D11VideoDevice,
    video_enum: &ID3D11VideoProcessorEnumerator,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> windows::core::Result<(ID3D11Texture2D, ID3D11VideoProcessorInputView)> {
    let tex_desc = make_texture_desc(
        width,
        height,
        format,
        D3D11_USAGE_DEFAULT,
        (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        0,
    );
    let texture = create_texture(device, &tex_desc)?;

    let view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
        FourCC: 0,
        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPIV {
                MipSlice: 0,
                ArraySlice: 0,
            },
        },
    };
    let view = unsafe {
        let mut v = None;
        video_device.CreateVideoProcessorInputView(
            &texture,
            video_enum,
            &view_desc,
            Some(&mut v),
        )?;
        v.ok_or_else(|| WinError::from(E_ABORT))?
    };
    Ok((texture, view))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::Graphics::Direct3D11::D3D11_SUBRESOURCE_DATA;

    fn solid_rgba_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        rgba: [u8; 4],
    ) -> ID3D11Texture2D {
        let pixels = rgba.repeat((width * height) as usize);
        let desc = make_texture_desc(
            width,
            height,
            DXGI_FORMAT_R8G8B8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            0,
        );
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        unsafe {
            let mut tex = None;
            device
                .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
                .expect("create source RGBA texture");
            tex.unwrap()
        }
    }

    fn expected_bt709_limited_yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
        let r = r as f64 / 255.0;
        let g = g as f64 / 255.0;
        let b = b as f64 / 255.0;
        let y = 16.0 + 219.0 * (0.2126 * r + 0.7152 * g + 0.0722 * b);
        let u = 128.0 + 224.0 * (-0.114572106 * r - 0.385427894 * g + 0.5 * b);
        let v = 128.0 + 224.0 * (0.5 * r - 0.454152908 * g - 0.045847092 * b);
        (
            y.round().clamp(16.0, 235.0) as u8,
            u.round().clamp(16.0, 240.0) as u8,
            v.round().clamp(16.0, 240.0) as u8,
        )
    }

    #[test]
    fn gpu_video_processor_matches_bt709_limited_nv12_and_scales_cleanly() {
        let Ok(device) = crate::capture_pipeline::create_d3d_device() else {
            return;
        };
        let info = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Rgba, 320, 180, 60);
        let Ok(mut converter) = D3D11Nv12Converter::new(device.clone(), info, 160, 90) else {
            return;
        };

        let samples = [
            ([0, 0, 0, 255], "black"),
            ([255, 255, 255, 255], "white"),
            ([255, 0, 0, 255], "red"),
            ([0, 255, 0, 255], "green"),
            ([0, 0, 255, 255], "blue"),
            ([128, 128, 128, 255], "gray"),
        ];

        for (rgba, name) in samples {
            let src = solid_rgba_texture(&device, 320, 180, rgba);
            let lease = match converter.convert_texture(&src).expect("convert") {
                ConvertOutcome::Hw(lease) => lease,
                ConvertOutcome::ForeignDevice => panic!("expected same-device hw conversion"),
            };
            let nv12 = lease.download_to_nv12_frame().expect("download nv12");
            assert_eq!(nv12.width(), 160);
            assert_eq!(nv12.height(), 90);
            let y_stride = nv12.stride(0);
            let uv_stride = nv12.stride(1);
            let y = nv12.data(0)[45 * y_stride + 80];
            let u = nv12.data(1)[22 * uv_stride + 80];
            let v = nv12.data(1)[22 * uv_stride + 81];
            let (ey, eu, ev) = expected_bt709_limited_yuv(rgba[0], rgba[1], rgba[2]);
            assert!(
                y.abs_diff(ey) <= 2 && u.abs_diff(eu) <= 2 && v.abs_diff(ev) <= 2,
                "{name}: got YUV=({y}, {u}, {v}), expected BT.709 limited ({ey}, {eu}, {ev})"
            );
        }
    }

    #[test]
    fn gpu_ring_detects_foreign_device_and_backpressures_until_released() {
        let Ok(device_a) = crate::capture_pipeline::create_d3d_device() else {
            return;
        };
        let Ok(device_b) = crate::capture_pipeline::create_d3d_device() else {
            return;
        };
        let info = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Rgba, 128, 128, 60);
        let Ok(mut converter) = D3D11Nv12Converter::new(device_a.clone(), info, 128, 128) else {
            return;
        };

        let foreign = solid_rgba_texture(&device_b, 128, 128, [10, 20, 30, 255]);
        assert!(matches!(
            converter.convert_texture(&foreign).expect("foreign check"),
            ConvertOutcome::ForeignDevice
        ));

        let src = solid_rgba_texture(&device_a, 128, 128, [40, 80, 120, 255]);
        let mut held = Vec::with_capacity(RING_SIZE);
        for _ in 0..RING_SIZE {
            match converter.convert_texture(&src).expect("fill ring") {
                ConvertOutcome::Hw(lease) => held.push(lease),
                ConvertOutcome::ForeignDevice => panic!("unexpected foreign device"),
            }
        }

        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(25));
            drop(held.pop());
            held
        });
        let next = converter.convert_texture(&src).expect("wrap after release");
        assert!(matches!(next, ConvertOutcome::Hw(_)));
        let _remaining = releaser.join().expect("join releaser");
        let err = converter
            .acquire_slot_within(Duration::from_millis(40))
            .err()
            .expect("full ring must time out");
        assert_eq!(err.code(), RING_STARVED_HRESULT);
        drop(next);
    }

    #[test]
    fn gpu_d3d11_segmented_encoder_encodes_repeats_and_falls_back_to_software() {
        ffmpeg::init().ok();
        let Ok(device) = crate::capture_pipeline::create_d3d_device() else {
            return;
        };
        let info = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Rgba, 320, 180, 30);
        let Ok(mut converter) = D3D11Nv12Converter::new(device.clone(), info, 320, 180) else {
            return;
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let config = cap_enc_ffmpeg::segmented_stream::SegmentedVideoEncoderConfig {
            segment_duration: Duration::from_secs(2),
            preset: cap_enc_ffmpeg::h264::H264Preset::Ultrafast,
            bpp: cap_enc_ffmpeg::h264::H264EncoderBuilder::QUALITY_BPP,
            output_size: Some((320, 180)),
            ..Default::default()
        };
        let mut encoder = unsafe {
            cap_enc_ffmpeg::segmented_stream::SegmentedVideoEncoder::init_with_timed_fragments_d3d11_hw(
                dir.path().to_path_buf(),
                info,
                config,
                true,
                || converter.clone_device_raw(),
                converter.ring_owner(),
            )
        }
        .expect("init segmented encoder");

        if !encoder.is_d3d11_hw_input() {
            return;
        }

        // Encode 32 unique frames (wrapping the 24-slot ring) + 5 repeated frames.
        let mut last_lease = None;
        let mut frame_idx = 0u64;
        for i in 0..32u8 {
            let src = solid_rgba_texture(&device, 320, 180, [i.wrapping_mul(7), 64, 180, 255]);
            let lease = match converter.convert_texture(&src).expect("convert") {
                ConvertOutcome::Hw(lease) => lease,
                ConvertOutcome::ForeignDevice => panic!("unexpected foreign device"),
            };
            let ts = Duration::from_millis(frame_idx * 33);
            frame_idx += 1;
            unsafe {
                encoder
                    .queue_hw_d3d11_texture(
                        lease.device_ptr(),
                        lease.texture_ptr(),
                        Box::new(Arc::clone(&lease)),
                        ts,
                    )
                    .expect("queue hw frame");
            }
            last_lease = Some(lease);
        }
        let repeated = last_lease.expect("last lease");
        for _ in 0..5 {
            let ts = Duration::from_millis(frame_idx * 33);
            frame_idx += 1;
            unsafe {
                encoder
                    .queue_hw_d3d11_texture(
                        repeated.device_ptr(),
                        repeated.texture_ptr(),
                        Box::new(Arc::clone(&repeated)),
                        ts,
                    )
                    .expect("queue repeated hw frame");
            }
        }

        // Exercise mid-recording fallback to software + transitional NV12 + RGBA frames.
        assert!(encoder.fallback_from_d3d11_to_software());
        assert!(!encoder.is_d3d11_hw_input());
        let transitional_nv12 = repeated.download_to_nv12_frame().expect("download nv12");
        encoder
            .queue_frame(transitional_nv12, Duration::from_millis(frame_idx * 33))
            .expect("queue transitional nv12 after fallback");
        frame_idx += 1;

        let mut cpu_rgba = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBA, 320, 180);
        cpu_rgba.data_mut(0).fill(128);
        encoder
            .queue_frame(cpu_rgba, Duration::from_millis(frame_idx * 33))
            .expect("queue cpu rgba after fallback");

        drop(repeated);
        drop(converter);
        encoder.finish().expect("finish segmented encoder");
        assert!(dir.path().join("init.mp4").exists());
    }
}
