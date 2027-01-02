use crate::{
    AudioFrame, SetupCtx, output_pipeline,
    screen_capture::{
        CropBounds, ScreenCaptureConfig, ScreenCaptureFormat, cadence::FrameCadenceGate,
    },
};
use ::windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_CPU_ACCESS_READ,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SUBRESOURCE_DATA, D3D11_TEX2D_VPIV,
    D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView,
};
use ::windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_RATIONAL,
    DXGI_SAMPLE_DESC,
};
use ::windows::core::Interface;
use anyhow::anyhow;
use cap_media_info::{AudioInfo, VideoInfo};
use cap_timestamp::{PerformanceCounterTimestamp, Timestamp};
use cpal::traits::{DeviceTrait, HostTrait};
use futures::{
    FutureExt, StreamExt,
    channel::{mpsc, oneshot},
};
use scap_ffmpeg::*;
use scap_targets::{Display, DisplayId, Window, WindowId, bounds::PhysicalSize};
use std::mem::ManuallyDrop;
use std::{
    borrow::Cow,
    sync::{
        Arc, Mutex,
        atomic::{self, AtomicBool, AtomicU32},
    },
    time::Duration,
};
use tokio_util::{future::FutureExt as _, sync::CancellationToken};
use tracing::*;

// const WINDOW_DURATION: Duration = Duration::from_secs(3);
// const LOG_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub struct Direct3DCapture;

impl Direct3DCapture {
    pub const PIXEL_FORMAT: scap_direct3d::PixelFormat = scap_direct3d::PixelFormat::R8G8B8A8Unorm;
}

impl ScreenCaptureFormat for Direct3DCapture {
    type VideoFormat = scap_direct3d::Frame;

    fn pixel_format() -> ffmpeg::format::Pixel {
        scap_direct3d::PixelFormat::R8G8B8A8Unorm.as_ffmpeg()
    }

    fn audio_info() -> AudioInfo {
        let host = cpal::default_host();
        let Some(output_device) = host.default_output_device() else {
            warn!("No default audio output device available, using fallback audio config");
            return AudioInfo::new(
                ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Packed),
                48_000,
                2,
            )
            .expect("fallback audio config");
        };
        let Ok(supported_config) = output_device.default_output_config() else {
            warn!("Failed to get default output config, using fallback audio config");
            return AudioInfo::new(
                ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Packed),
                48_000,
                2,
            )
            .expect("fallback audio config");
        };

        let mut info = AudioInfo::from_stream_config(&supported_config);
        let sample_format = info.sample_format;
        info.sample_format = match sample_format {
            ffmpeg::format::Sample::U8(_) => {
                ffmpeg::format::Sample::U8(ffmpeg::format::sample::Type::Packed)
            }
            ffmpeg::format::Sample::I16(_) => {
                ffmpeg::format::Sample::I16(ffmpeg::format::sample::Type::Packed)
            }
            ffmpeg::format::Sample::I32(_) => {
                ffmpeg::format::Sample::I32(ffmpeg::format::sample::Type::Packed)
            }
            ffmpeg::format::Sample::I64(_) => {
                ffmpeg::format::Sample::I64(ffmpeg::format::sample::Type::Packed)
            }
            ffmpeg::format::Sample::F32(_) => {
                ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Packed)
            }
            ffmpeg::format::Sample::F64(_) => {
                ffmpeg::format::Sample::F64(ffmpeg::format::sample::Type::Packed)
            }
            other => other,
        };

        info
    }
}

pub enum ScreenFrame {
    Captured(scap_direct3d::Frame),
    Scaled(ScaledScreenFrame),
}

pub struct ScaledScreenFrame {
    texture: Arc<ID3D11Texture2D>,
    pixel_data: Option<Vec<u8>>,
    readback: Option<Arc<D3D11FrameReadback>>,
    width: u32,
    height: u32,
    pixel_format: scap_direct3d::PixelFormat,
}

unsafe impl Send for ScaledScreenFrame {}

struct D3D11FrameReadback {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Mutex<Option<ID3D11Texture2D>>,
    width: u32,
    height: u32,
    pixel_format: scap_direct3d::PixelFormat,
}

impl D3D11FrameReadback {
    fn read(&self, texture: &ID3D11Texture2D) -> Result<Vec<u8>, ::windows::core::Error> {
        let mut staging = self
            .staging
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if staging.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: self.width,
                Height: self.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: pixel_format_dxgi(self.pixel_format),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut created = None;
            unsafe {
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut created))?;
            }
            *staging = Some(created.ok_or_else(::windows::core::Error::from_win32)?);
        }
        let staging = staging
            .as_ref()
            .ok_or_else(::windows::core::Error::from_win32)?;

        unsafe {
            self.context.CopyResource(staging, texture);
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }

        let row_length = self.width as usize * 4;
        let source_stride = mapped.RowPitch as usize;
        let mut pixels = vec![0; row_length * self.height as usize];
        for row in 0..self.height as usize {
            let source_start = row * source_stride;
            let destination_start = row * row_length;
            let copy_length = row_length.min(source_stride);
            unsafe {
                // SAFETY: Map keeps pData valid until the matching Unmap.
                let source = std::slice::from_raw_parts(
                    (mapped.pData as *const u8).add(source_start),
                    copy_length,
                );
                pixels[destination_start..destination_start + copy_length].copy_from_slice(source);
            }
        }
        unsafe {
            self.context.Unmap(staging, 0);
        }

        Ok(pixels)
    }
}

const D3D11_SCALE_TARGET_POOL_SIZE: usize = 3;

struct D3D11ScaleTarget {
    texture: Arc<ID3D11Texture2D>,
    view: ID3D11VideoProcessorOutputView,
}

impl D3D11ScaleTarget {
    fn new(
        device: &ID3D11Device,
        video_device: &ID3D11VideoDevice,
        enumerator: &ID3D11VideoProcessorEnumerator,
        texture_desc: &D3D11_TEXTURE2D_DESC,
    ) -> Result<Self, ::windows::core::Error> {
        let mut texture = None;
        unsafe {
            device.CreateTexture2D(texture_desc, None, Some(&mut texture))?;
        }
        let texture = texture.ok_or_else(::windows::core::Error::from_win32)?;
        let output_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous:
                ::windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
        };
        let mut view = None;
        unsafe {
            video_device.CreateVideoProcessorOutputView(
                &texture,
                enumerator,
                &output_view_desc,
                Some(&mut view),
            )?;
        }
        Ok(Self {
            texture: Arc::new(texture),
            view: view.ok_or_else(::windows::core::Error::from_win32)?,
        })
    }
}

struct D3D11VideoScaler {
    device: ID3D11Device,
    video_device: ID3D11VideoDevice,
    enumerator: ID3D11VideoProcessorEnumerator,
    target_desc: D3D11_TEXTURE2D_DESC,
    context: ID3D11DeviceContext,
    video_context: ID3D11VideoContext,
    processor: ID3D11VideoProcessor,
    input_texture: ID3D11Texture2D,
    input_view: ID3D11VideoProcessorInputView,
    targets: Vec<D3D11ScaleTarget>,
    next_target: usize,
    target_width: u32,
    target_height: u32,
    pixel_format: scap_direct3d::PixelFormat,
    readback: Arc<D3D11FrameReadback>,
    #[cfg(test)]
    targets_created: usize,
}

impl D3D11VideoScaler {
    fn new(
        device: ID3D11Device,
        source_width: u32,
        source_height: u32,
        target_width: u32,
        target_height: u32,
        pixel_format: scap_direct3d::PixelFormat,
    ) -> Result<Self, ::windows::core::Error> {
        let context = unsafe { device.GetImmediateContext()? };
        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_context: ID3D11VideoContext = context.cast()?;
        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat:
                ::windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: 30,
                Denominator: 1,
            },
            InputWidth: source_width,
            InputHeight: source_height,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: 30,
                Denominator: 1,
            },
            OutputWidth: target_width,
            OutputHeight: target_height,
            Usage: ::windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc)? };
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0)? };
        let input_texture_desc = D3D11_TEXTURE2D_DESC {
            Width: source_width,
            Height: source_height,
            MipLevels: 1,
            ArraySize: 1,
            Format: pixel_format_dxgi(pixel_format),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut input_texture = None;
        unsafe {
            device.CreateTexture2D(&input_texture_desc, None, Some(&mut input_texture))?;
        }
        let input_texture = input_texture.ok_or_else(::windows::core::Error::from_win32)?;
        let input_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous:
                ::windows::Win32::Graphics::Direct3D11::D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
        };
        let mut input_view = None;
        unsafe {
            video_device.CreateVideoProcessorInputView(
                &input_texture,
                &enumerator,
                &input_view_desc,
                Some(&mut input_view),
            )?;
        }
        let input_view: ID3D11VideoProcessorInputView =
            input_view.ok_or_else(::windows::core::Error::from_win32)?;
        let texture_desc = D3D11_TEXTURE2D_DESC {
            Width: target_width,
            Height: target_height,
            MipLevels: 1,
            ArraySize: 1,
            Format: pixel_format_dxgi(pixel_format),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut targets = Vec::with_capacity(D3D11_SCALE_TARGET_POOL_SIZE);
        for _ in 0..D3D11_SCALE_TARGET_POOL_SIZE {
            targets.push(D3D11ScaleTarget::new(
                &device,
                &video_device,
                &enumerator,
                &texture_desc,
            )?);
        }
        let readback = Arc::new(D3D11FrameReadback {
            device: device.clone(),
            context: context.clone(),
            staging: Mutex::new(None),
            width: target_width,
            height: target_height,
            pixel_format,
        });

        Ok(Self {
            device,
            video_device,
            enumerator,
            target_desc: texture_desc,
            context,
            video_context,
            processor,
            input_texture,
            input_view,
            targets,
            next_target: 0,
            target_width,
            target_height,
            pixel_format,
            readback,
            #[cfg(test)]
            targets_created: D3D11_SCALE_TARGET_POOL_SIZE,
        })
    }

    fn scale_frame(
        &mut self,
        input: &ID3D11Texture2D,
    ) -> Result<ScaledScreenFrame, ::windows::core::Error> {
        unsafe {
            self.context.CopyResource(&self.input_texture, input);
        }
        let free_target = (0..self.targets.len())
            .map(|offset| (self.next_target + offset) % self.targets.len())
            .find(|&index| Arc::strong_count(&self.targets[index].texture) == 1);
        let overflow;
        let target = if let Some(index) = free_target {
            self.next_target = (index + 1) % self.targets.len();
            &self.targets[index]
        } else {
            overflow = D3D11ScaleTarget::new(
                &self.device,
                &self.video_device,
                &self.enumerator,
                &self.target_desc,
            )?;
            #[cfg(test)]
            {
                self.targets_created += 1;
            }
            &overflow
        };
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
            ..Default::default()
        };
        let blt = unsafe {
            self.video_context.VideoProcessorBlt(
                &self.processor,
                &target.view,
                0,
                std::slice::from_ref(&stream),
            )
        };
        unsafe {
            ManuallyDrop::drop(&mut stream.pInputSurface);
        }
        blt?;

        Ok(ScaledScreenFrame {
            texture: target.texture.clone(),
            pixel_data: None,
            readback: Some(self.readback.clone()),
            width: self.target_width,
            height: self.target_height,
            pixel_format: self.pixel_format,
        })
    }
}

fn pixel_format_ffmpeg(pixel_format: scap_direct3d::PixelFormat) -> ffmpeg::format::Pixel {
    match pixel_format {
        scap_direct3d::PixelFormat::R8G8B8A8Unorm => ffmpeg::format::Pixel::RGBA,
        scap_direct3d::PixelFormat::B8G8R8A8Unorm => ffmpeg::format::Pixel::BGRA,
    }
}

fn pixel_format_dxgi(pixel_format: scap_direct3d::PixelFormat) -> DXGI_FORMAT {
    match pixel_format {
        scap_direct3d::PixelFormat::R8G8B8A8Unorm => DXGI_FORMAT_R8G8B8A8_UNORM,
        scap_direct3d::PixelFormat::B8G8R8A8Unorm => DXGI_FORMAT_B8G8R8A8_UNORM,
    }
}

impl ScreenFrame {
    // COM clones do not retain the pool lease; keep the frame until GPU reads are queued.
    pub fn texture(&self) -> &ID3D11Texture2D {
        match self {
            ScreenFrame::Captured(frame) => frame.texture(),
            ScreenFrame::Scaled(scaled) => &scaled.texture,
        }
    }

    pub fn width(&self) -> u32 {
        match self {
            ScreenFrame::Captured(frame) => frame.width(),
            ScreenFrame::Scaled(scaled) => scaled.width,
        }
    }

    pub fn height(&self) -> u32 {
        match self {
            ScreenFrame::Captured(frame) => frame.height(),
            ScreenFrame::Scaled(scaled) => scaled.height,
        }
    }

    pub fn as_ffmpeg(&self) -> Result<ffmpeg::frame::Video, ::windows::core::Error> {
        match self {
            ScreenFrame::Captured(frame) => {
                use scap_ffmpeg::AsFFmpeg;
                frame.as_ffmpeg()
            }
            ScreenFrame::Scaled(scaled) => {
                let ffmpeg_pixel = pixel_format_ffmpeg(scaled.pixel_format);
                let readback;
                let pixel_data = match &scaled.pixel_data {
                    Some(pixel_data) => Cow::Borrowed(pixel_data.as_slice()),
                    None => {
                        readback = scaled
                            .readback
                            .as_ref()
                            .ok_or_else(::windows::core::Error::from_win32)?
                            .read(&scaled.texture)?;
                        Cow::Borrowed(readback.as_slice())
                    }
                };
                let mut ff_frame =
                    allocate_screen_frame(ffmpeg_pixel, scaled.width, scaled.height)?;
                let dest_stride = ff_frame.stride(0);
                let dest_bytes = ff_frame.data_mut(0);
                let row_length = (scaled.width * 4) as usize;

                for row in 0..scaled.height as usize {
                    let src_start = row * row_length;
                    let dst_start = row * dest_stride;
                    let copy_len = row_length.min(
                        pixel_data
                            .len()
                            .saturating_sub(src_start)
                            .min(dest_bytes.len().saturating_sub(dst_start)),
                    );
                    if copy_len > 0 {
                        dest_bytes[dst_start..dst_start + copy_len]
                            .copy_from_slice(&pixel_data[src_start..src_start + copy_len]);
                    }
                }

                Ok(ff_frame)
            }
        }
    }
}

struct FrameScalerState {
    context: Option<ffmpeg::software::scaling::Context>,
    video_scaler: Option<D3D11VideoScaler>,
    source_width: u32,
    source_height: u32,
}

unsafe impl Send for FrameScalerState {}

struct WindowsFrameScaler {
    target_width: u32,
    target_height: u32,
    pixel_format: scap_direct3d::PixelFormat,
    d3d_device: ID3D11Device,
    state: Option<FrameScalerState>,
}

impl WindowsFrameScaler {
    fn new(
        target_width: u32,
        target_height: u32,
        pixel_format: scap_direct3d::PixelFormat,
        d3d_device: ID3D11Device,
    ) -> Self {
        Self {
            target_width,
            target_height,
            pixel_format,
            d3d_device,
            state: None,
        }
    }

    fn replace_device(&mut self, d3d_device: ID3D11Device) {
        self.d3d_device = d3d_device;
        self.state = None;
    }

    fn scale_frame(&mut self, frame: &scap_direct3d::Frame) -> Option<ScreenFrame> {
        let src_width = frame.width();
        let src_height = frame.height();

        let needs_reinit = self
            .state
            .as_ref()
            .is_none_or(|s| s.source_width != src_width || s.source_height != src_height);

        if needs_reinit {
            let video_scaler = match D3D11VideoScaler::new(
                self.d3d_device.clone(),
                src_width,
                src_height,
                self.target_width,
                self.target_height,
                self.pixel_format,
            ) {
                Ok(scaler) => Some(scaler),
                Err(error) => {
                    warn!(?error, "D3D11 screen scaling unavailable; using CPU scaler");
                    None
                }
            };
            self.state = Some(FrameScalerState {
                context: None,
                video_scaler,
                source_width: src_width,
                source_height: src_height,
            });
        }

        let gpu_result = self
            .state
            .as_mut()?
            .video_scaler
            .as_mut()
            .map(|scaler| scaler.scale_frame(frame.texture()));
        if let Some(result) = gpu_result {
            match result {
                Ok(scaled) => return Some(ScreenFrame::Scaled(scaled)),
                Err(error) => {
                    warn!(?error, "D3D11 screen scaling failed; using CPU scaler");
                    self.state.as_mut()?.video_scaler = None;
                }
            }
        }

        self.scale_frame_cpu(frame, src_width, src_height)
    }

    fn scale_frame_cpu(
        &mut self,
        frame: &scap_direct3d::Frame,
        src_width: u32,
        src_height: u32,
    ) -> Option<ScreenFrame> {
        if self.state.as_ref()?.context.is_none() {
            let src_pixel = pixel_format_ffmpeg(self.pixel_format);
            let context = ffmpeg::software::scaling::Context::get(
                src_pixel,
                src_width,
                src_height,
                src_pixel,
                self.target_width,
                self.target_height,
                ffmpeg::software::scaling::Flags::BILINEAR,
            )
            .ok()?;
            self.state.as_mut()?.context = Some(context);
        }

        let buffer = frame.as_buffer().ok()?;
        let src_data = buffer.data();
        let src_stride = buffer.stride() as usize;
        let row_length = (src_width * 4) as usize;
        let src_pixel = pixel_format_ffmpeg(self.pixel_format);

        let mut src_frame = allocate_screen_frame(src_pixel, src_width, src_height).ok()?;
        let ff_stride = src_frame.stride(0);
        let ff_data = src_frame.data_mut(0);

        for row in 0..src_height as usize {
            let s_start = row * src_stride;
            let d_start = row * ff_stride;
            let copy_len = row_length.min(
                src_data
                    .len()
                    .saturating_sub(s_start)
                    .min(ff_data.len().saturating_sub(d_start)),
            );
            if copy_len > 0 {
                ff_data[d_start..d_start + copy_len]
                    .copy_from_slice(&src_data[s_start..s_start + copy_len]);
            }
        }

        drop(buffer);

        let state = self.state.as_mut()?;
        let mut dst_frame =
            allocate_screen_frame(src_pixel, self.target_width, self.target_height).ok()?;
        state
            .context
            .as_mut()?
            .run(&src_frame, &mut dst_frame)
            .ok()?;

        let dst_stride = dst_frame.stride(0);
        let dst_row_length = (self.target_width * 4) as usize;
        let total_bytes = dst_row_length * self.target_height as usize;
        let mut pixel_data = Vec::new();
        pixel_data.try_reserve_exact(total_bytes).ok()?;
        pixel_data.resize(total_bytes, 0);
        let dst_data = dst_frame.data(0);

        for row in 0..self.target_height as usize {
            let s_start = row * dst_stride;
            let d_start = row * dst_row_length;
            let copy_len = dst_row_length.min(
                dst_data
                    .len()
                    .saturating_sub(s_start)
                    .min(pixel_data.len().saturating_sub(d_start)),
            );
            if copy_len > 0 {
                pixel_data[d_start..d_start + copy_len]
                    .copy_from_slice(&dst_data[s_start..s_start + copy_len]);
            }
        }

        let texture_desc = D3D11_TEXTURE2D_DESC {
            Width: self.target_width,
            Height: self.target_height,
            MipLevels: 1,
            ArraySize: 1,
            Format: pixel_format_dxgi(self.pixel_format),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };

        let subresource_data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixel_data.as_ptr() as *const _,
            SysMemPitch: dst_row_length as u32,
            SysMemSlicePitch: 0,
        };

        let texture = unsafe {
            let mut tex = None;
            self.d3d_device
                .CreateTexture2D(&texture_desc, Some(&subresource_data), Some(&mut tex))
                .ok()?;
            tex?
        };

        Some(ScreenFrame::Scaled(ScaledScreenFrame {
            texture: Arc::new(texture),
            pixel_data: Some(pixel_data),
            readback: None,
            width: self.target_width,
            height: self.target_height,
            pixel_format: self.pixel_format,
        }))
    }
}

pub struct VideoFrame {
    pub frame: ScreenFrame,
    pub timestamp: Timestamp,
}

impl output_pipeline::VideoFrame for VideoFrame {
    fn timestamp(&self) -> Timestamp {
        self.timestamp
    }
}

/// The size a window recording is encoded at: the window's own capture item,
/// floored to even. WGC delivers the window's frames at the item's size, which
/// differs from the window rect (invisible resize borders, odd dimensions), so
/// sizing the output from the rect sends every frame through the CPU scaler.
/// The odd row or column is trimmed on the GPU (`Settings::even_dimensions`),
/// which keeps the frames exactly this size.
pub fn window_capture_size(window: &WindowId) -> Option<PhysicalSize> {
    let size = Window::from_id_direct(window)?
        .raw_handle()
        .try_as_capture_item()
        .ok()?
        .Size()
        .ok()?;
    even_capture_size(size.Width, size.Height)
}

// Windows Graphics Capture refuses any refresh that lands sooner than
// MinUpdateInterval after the last frame it delivered. Set to exactly one
// frame interval, a refresh arriving a hair early is refused and the next one
// is a whole refresh later: 30 fps on a 60 Hz display recorded about 26 fps
// with frames 50 ms apart. The interval sits half a refresh away from every
// refresh it could clash with: when the display rate is a whole multiple of
// the frame rate, Windows keeps every k-th refresh itself; otherwise it offers
// every refresh and the cadence gate keeps the one nearest each frame slot,
// before any copy.
fn wgc_min_update_interval(fps: u32, refresh_hz: f64) -> Duration {
    let fps = f64::from(fps.max(1));
    if !refresh_hz.is_finite() || refresh_hz < fps * 0.98 {
        return Duration::from_secs_f64(0.5 / fps);
    }
    let ratio = refresh_hz / fps;
    let whole = ratio.round();
    let refreshes = if (ratio - whole).abs() <= 0.02 * whole {
        whole - 0.5
    } else {
        0.5
    };
    Duration::from_secs_f64(refreshes / refresh_hz)
}

/// Why a capture keeps the update interval and cadence gate it had before
/// they followed the display refresh. Everything not measured yet stays on
/// that path; an unanswered query counts as not measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeptPacing {
    NoMinUpdateInterval,
    RemoteSession,
    HdrDisplay,
    MixedDpi,
    /// A software adapter (no GPU) records still screens as more frames of
    /// the same picture, and so more keyframes, when it follows the refresh.
    SoftwareAdapter,
    AdapterNotMeasured,
    DisplayOnOtherAdapter,
    RefreshNotMeasured,
    Unknown,
}

/// The fastest refresh an interval that lets Windows deliver more than the
/// frame rate has been measured on. Above it, such an interval would put
/// several times the frame rate through the frame pool, which has not been
/// measured; one that delivers at most the frame rate is the same load as
/// before at any refresh.
const HIGHEST_MEASURED_REFRESH_HZ: f64 = 64.0;

/// Most frames a second Windows delivers with `interval` on a steady
/// display: one per refresh, never two closer than the interval.
fn deliveries_per_second(interval: Duration, refresh_hz: f64) -> f64 {
    let refreshes = (interval.as_secs_f64() * refresh_hz - 1e-9).ceil().max(1.0);
    refresh_hz / refreshes
}

fn refresh_measured(fps: u32, refresh_hz: f64, interval: Duration) -> Result<(), KeptPacing> {
    if !refresh_hz.is_finite() || refresh_hz <= 0.0 {
        return Err(KeptPacing::RefreshNotMeasured);
    }
    if refresh_hz > HIGHEST_MEASURED_REFRESH_HZ
        && deliveries_per_second(interval, refresh_hz) > f64::from(fps.max(1))
    {
        return Err(KeptPacing::RefreshNotMeasured);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, Default)]
struct PacingFacts {
    min_update_interval: Option<bool>,
    remote_session: Option<bool>,
    adapter: scap_direct3d::AdapterFacts,
    uniform_dpi: Option<bool>,
}

const NVIDIA_VENDOR_ID: u32 = 0x10DE;
const MICROSOFT_VENDOR_ID: u32 = 0x1414;

fn refresh_pacing(facts: &PacingFacts) -> Result<(), KeptPacing> {
    match facts.min_update_interval {
        Some(true) => {}
        Some(false) => return Err(KeptPacing::NoMinUpdateInterval),
        None => return Err(KeptPacing::Unknown),
    }
    match facts.remote_session {
        Some(false) => {}
        Some(true) => return Err(KeptPacing::RemoteSession),
        None => return Err(KeptPacing::Unknown),
    }
    match facts.adapter.hdr {
        Some(false) => {}
        Some(true) => return Err(KeptPacing::HdrDisplay),
        None => return Err(KeptPacing::Unknown),
    }
    match facts.uniform_dpi {
        Some(true) => {}
        Some(false) => return Err(KeptPacing::MixedDpi),
        None => return Err(KeptPacing::Unknown),
    }
    match (
        facts.adapter.software,
        facts.adapter.vendor_id,
        facts.adapter.drives_monitor,
    ) {
        (Some(true), _, _) => Err(KeptPacing::SoftwareAdapter),
        (Some(false), Some(MICROSOFT_VENDOR_ID), _) => Err(KeptPacing::SoftwareAdapter),
        (Some(false), Some(NVIDIA_VENDOR_ID), Some(true)) => Ok(()),
        (Some(false), Some(NVIDIA_VENDOR_ID), Some(false)) => {
            Err(KeptPacing::DisplayOnOtherAdapter)
        }
        (Some(false), Some(_), _) => Err(KeptPacing::AdapterNotMeasured),
        _ => Err(KeptPacing::Unknown),
    }
}

fn pacing_facts(display_id: &DisplayId, window: bool, d3d_device: &ID3D11Device) -> PacingFacts {
    let remote_session = Some(unsafe {
        ::windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            ::windows::Win32::UI::WindowsAndMessaging::SM_REMOTESESSION,
        ) != 0
    });
    let adapter = if window {
        // A window can sit on or move to any display, so every one is asked.
        every_display(
            &Display::list()
                .iter()
                .map(|display| {
                    scap_direct3d::adapter_facts(d3d_device, display.raw_handle().inner())
                })
                .collect::<Vec<_>>(),
        )
    } else {
        Display::from_id(display_id)
            .map(|display| scap_direct3d::adapter_facts(d3d_device, display.raw_handle().inner()))
            .unwrap_or_default()
    };
    PacingFacts {
        min_update_interval: scap_direct3d::Settings::can_min_update_interval().ok(),
        remote_session,
        adapter,
        uniform_dpi: uniform_display_scale(),
    }
}

/// What holds for a capture that may be on any of `displays`: HDR on one, or
/// one the capture adapter does not drive, counts for all of them, and an
/// unanswered query on any, or no displays at all, is unknown.
fn every_display(displays: &[scap_direct3d::AdapterFacts]) -> scap_direct3d::AdapterFacts {
    fn none_fail(values: impl Iterator<Item = Option<bool>>, failing: bool) -> Option<bool> {
        let mut unknown = false;
        for value in values {
            match value {
                Some(value) if value == failing => return Some(failing),
                Some(_) => {}
                None => unknown = true,
            }
        }
        (!unknown).then_some(!failing)
    }
    let Some(first) = displays.first() else {
        return scap_direct3d::AdapterFacts::default();
    };
    scap_direct3d::AdapterFacts {
        vendor_id: first
            .vendor_id
            .filter(|_| displays.iter().all(|d| d.vendor_id == first.vendor_id)),
        software: first
            .software
            .filter(|_| displays.iter().all(|d| d.software == first.software)),
        drives_monitor: none_fail(displays.iter().map(|d| d.drives_monitor), false),
        hdr: none_fail(displays.iter().map(|d| d.hdr), true),
    }
}

fn uniform_display_scale() -> Option<bool> {
    let scales = Display::list()
        .iter()
        .map(|display| {
            let physical = display.physical_size()?.width();
            let logical = display.logical_size()?.width();
            (logical > 0.0).then(|| physical / logical)
        })
        .collect::<Option<Vec<f64>>>()?;
    let first = *scales.first()?;
    Some(scales.iter().all(|scale| (scale - first).abs() < 0.01))
}

// A window can move to a display with another refresh rate, where an interval
// matched to the first display would refuse refreshes it needs. Half the
// fastest display's refresh offers every refresh on any of them; the cadence
// gate keeps the requested rate.
fn wgc_window_update_interval(fps: u32, fastest_refresh_hz: f64) -> Duration {
    let fps = f64::from(fps.max(1));
    if !fastest_refresh_hz.is_finite() || fastest_refresh_hz < fps * 0.98 {
        return Duration::from_secs_f64(0.5 / fps);
    }
    Duration::from_secs_f64(0.5 / fastest_refresh_hz)
}

/// The fastest attached display's refresh, or 0 (unknown) when any display
/// does not report one, since that display could be the fastest.
fn fastest_display_refresh() -> f64 {
    let rates = Display::list()
        .iter()
        .map(|display| display.refresh_rate())
        .collect::<Vec<_>>();
    if rates.iter().any(|hz| !hz.is_finite() || *hz <= 0.0) {
        return 0.0;
    }
    rates.into_iter().fold(0.0, f64::max)
}

fn even_capture_size(width: i32, height: i32) -> Option<PhysicalSize> {
    let width = (width.max(0) as u32) & !1;
    let height = (height.max(0) as u32) & !1;
    (width > 0 && height > 0).then(|| PhysicalSize::new(width as f64, height as f64))
}

/// A window target captures the window's own GraphicsCaptureItem, so the crop
/// that carves the window out of the display is neither needed nor correct:
/// WGC already hands back just that window, and the crop would additionally
/// pin the recording to wherever the window started out.
fn crop_for_target(
    window: Option<&WindowId>,
    crop_bounds: Option<CropBounds>,
) -> Option<CropBounds> {
    match window {
        Some(_) => None,
        None => crop_bounds,
    }
}

pub fn supports_hidden_cursor() -> bool {
    scap_direct3d::Settings::can_is_cursor_capture_enabled().unwrap_or(false)
}

pub fn supports_isolated_window_capture() -> bool {
    scap_direct3d::is_supported().unwrap_or(false) && supports_hidden_cursor()
}

impl ScreenCaptureConfig<Direct3DCapture> {
    pub async fn to_sources(
        &self,
    ) -> anyhow::Result<(VideoSourceConfig, Option<SystemAudioSourceConfig>)> {
        let crop_bounds = crop_for_target(self.config.window.as_ref(), self.config.crop_bounds);

        let mut settings = scap_direct3d::Settings {
            pixel_format: Direct3DCapture::PIXEL_FORMAT,
            crop: crop_bounds.map(|b| {
                let position = b.position();
                let size = b.size().map(|v| (v / 2.0).floor() * 2.0);

                let left = position.x().max(0.0) as u32;
                let top = position.y().max(0.0) as u32;
                let right = (position.x() + size.width()).max(0.0) as u32;
                let bottom = (position.y() + size.height()).max(0.0) as u32;

                D3D11_BOX {
                    left,
                    top,
                    right: right.max(left),
                    bottom: bottom.max(top),
                    front: 0,
                    back: 1,
                }
            }),
            // Matches `window_capture_size`, which the output is sized from.
            even_dimensions: self.config.window.is_some(),
            // Only a window target follows its item's size; display and area
            // recordings keep the pool they were created with.
            follow_item_size: self.config.window.is_some(),
            ..Default::default()
        };

        if let Ok(true) = scap_direct3d::Settings::can_is_border_required() {
            settings.is_border_required = Some(false);
        }

        if supports_hidden_cursor() {
            settings.is_cursor_capture_enabled = Some(self.config.show_cursor);
        }

        let window = self.config.window.is_some();
        let refresh_hz = if window {
            fastest_display_refresh()
        } else {
            Display::from_id(&self.config.display)
                .map(|display| display.refresh_rate())
                .unwrap_or(0.0)
        };
        let paced_interval = if window {
            wgc_window_update_interval(self.config.fps, refresh_hz)
        } else {
            wgc_min_update_interval(self.config.fps, refresh_hz)
        };
        let pacing = refresh_pacing(&pacing_facts(
            &self.config.display,
            window,
            &self.d3d_device,
        ))
        .and_then(|()| refresh_measured(self.config.fps, refresh_hz, paced_interval));
        match pacing {
            Ok(()) => info!(
                fps = self.config.fps,
                refresh_hz, "Windows capture pacing follows the display refresh"
            ),
            Err(reason) => info!(
                fps = self.config.fps,
                refresh_hz,
                ?reason,
                "Windows capture pacing keeps the frame-interval update interval"
            ),
        }

        if let Ok(true) = scap_direct3d::Settings::can_min_update_interval() {
            settings.min_update_interval = Some(if pacing.is_ok() {
                paced_interval
            } else {
                Duration::from_secs_f64(1.0 / self.config.fps as f64)
            });
        }

        settings.fps = Some(self.config.fps);

        // Store the target's ID instead of GraphicsCaptureItem to avoid COM threading issues
        // The GraphicsCaptureItem will be created on the capture thread
        Ok((
            VideoSourceConfig {
                video_info: self.video_info,
                display_id: self.config.display.clone(),
                window_id: self.config.window.clone(),
                settings,
                d3d_device: self.d3d_device.clone(),
                refresh_pacing: pacing.is_ok(),
            },
            self.system_audio.then_some(SystemAudioSourceConfig),
        ))
    }
}

#[derive(thiserror::Error, Clone, Copy, Debug)]
pub enum VideoSourceError {
    #[error("Screen capture closed")]
    Closed,
}

pub struct VideoSourceConfig {
    video_info: VideoInfo,
    display_id: DisplayId,
    window_id: Option<WindowId>,
    settings: scap_direct3d::Settings,
    pub d3d_device: ID3D11Device,
    refresh_pacing: bool,
}
pub struct VideoSource {
    video_info: VideoInfo,
    ctrl_tx: std::sync::mpsc::SyncSender<VideoControl>,
    first_frame: Option<oneshot::Receiver<Result<(), String>>>,
}

type SharedFirstScreenFrameSender = Arc<Mutex<Option<oneshot::Sender<Result<(), String>>>>>;

#[derive(Clone)]
struct FirstScreenFrame(SharedFirstScreenFrameSender);

impl FirstScreenFrame {
    fn complete(&self, result: Result<(), String>) {
        if let Ok(mut sender) = self.0.lock()
            && let Some(sender) = sender.take()
        {
            let _ = sender.send(result);
        }
    }
}

async fn wait_for_first_screen_frame(
    receiver: oneshot::Receiver<Result<(), String>>,
    timeout: Duration,
) -> anyhow::Result<()> {
    tokio::time::timeout(timeout, receiver)
        .await
        .map_err(|_| anyhow!("Windows screen capture produced no accepted frame within 5s"))?
        .map_err(|_| anyhow!("Windows screen capture closed before its first frame"))?
        .map_err(anyhow::Error::msg)
}

enum VideoControl {
    Start(oneshot::Sender<anyhow::Result<()>>),
    Stop(oneshot::Sender<anyhow::Result<()>>),
    Restart,
    RecreateDevice,
}

const MAX_CAPTURE_RESTARTS: u32 = 3;
const RESTART_DELAY: Duration = Duration::from_secs(1);

/// Asks the capture device, once at stop, whether it was removed, and hands
/// the answer to `report` as "was it delivering". A removed device delivers
/// no frame and reports nothing while recording, so the picture ends at its
/// last frame. The question runs on a thread of its own and Stop does not
/// wait for it: calls into a removed device have been seen never to return.
/// The pipeline reads the report once every one of its tasks has ended; an
/// answer that arrives after that is not shown for this recording.
fn ask_device_state_at_stop(device: &ID3D11Device, report: impl FnOnce(bool) + Send + 'static) {
    let device = device.clone();
    let stop_requested = std::time::Instant::now();
    let spawned = std::thread::Builder::new()
        .name("cap-capture-device-state".to_owned())
        .spawn(move || {
            let called = std::time::Instant::now();
            let removed = unsafe { device.GetDeviceRemovedReason() }
                .err()
                .map(|error| error.code().0);
            let call_us = called.elapsed().as_micros() as u64;
            report(removed.is_none());
            let since_stop_request_us = stop_requested.elapsed().as_micros() as u64;
            match removed {
                Some(hresult) => warn!(
                    hresult = format!("0x{hresult:08x}"),
                    call_us,
                    since_stop_request_us,
                    "Screen capture device was removed before the recording stopped"
                ),
                None => debug!(
                    call_us,
                    since_stop_request_us, "Screen capture device is present at stop"
                ),
            }
        });
    if let Err(error) = spawned {
        warn!(%error, "Could not ask the screen capture device for its state at stop");
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureClosureKind {
    DeviceRemoved { hresult: i32 },
    TargetLost,
    Transient,
}

fn classify_capture_closure(device: &ID3D11Device) -> CaptureClosureKind {
    unsafe {
        if let Err(e) = device.GetDeviceRemovedReason() {
            return CaptureClosureKind::DeviceRemoved {
                hresult: e.code().0,
            };
        }
    }
    CaptureClosureKind::TargetLost
}

#[derive(Debug, Clone)]
struct CaptureClosureEvent {
    kind: CaptureClosureKind,
    message: String,
}

struct CreateCapturerParams<'a> {
    display_id: &'a DisplayId,
    window_id: Option<&'a WindowId>,
    settings: &'a scap_direct3d::Settings,
    d3d_device: &'a ID3D11Device,
    video_tx: &'a mpsc::Sender<VideoFrame>,
    video_frame_counter: &'a Arc<AtomicU32>,
    video_drop_counter: &'a Arc<AtomicU32>,
    /// Decimated by the cadence gate: expected on high-refresh monitors,
    /// tracked separately from drops so it never trips drop-rate health.
    video_decimated_counter: &'a Arc<AtomicU32>,
    /// Nominal frame interval in QPC hundred-nanosecond units; `None`
    /// disables rate capping.
    cadence_interval_hns: Option<i64>,
    refresh_pacing: bool,
    expected_width: u32,
    expected_height: u32,
    frame_scaler: Arc<Mutex<WindowsFrameScaler>>,
    scaling_logged: Arc<AtomicBool>,
    scaled_frame_count: Arc<AtomicU32>,
    stall_health_tx: output_pipeline::HealthSender,
    first_frame: FirstScreenFrame,
}

fn create_d3d_capturer(
    params: &CreateCapturerParams,
    error_tx: &mpsc::Sender<CaptureClosureEvent>,
) -> anyhow::Result<scap_direct3d::Capturer> {
    let capture_item = match params.window_id {
        // Resolve the handle directly: `from_id` searches `list()`, which
        // skips minimized windows, so a target minimized between selection
        // and capture setup would fail to start despite still existing.
        Some(window_id) => Window::from_id_direct(window_id)
            .ok_or_else(|| anyhow!("Window not found for ID: {:?}", window_id))?
            .raw_handle()
            .try_as_capture_item()
            .map_err(|e| anyhow!("Failed to create window GraphicsCaptureItem: {}", e))?,
        None => Display::from_id(params.display_id)
            .ok_or_else(|| anyhow!("Display not found for ID: {:?}", params.display_id))?
            .raw_handle()
            .try_as_capture_item()
            .map_err(|e| anyhow!("Failed to create GraphicsCaptureItem: {}", e))?,
    };

    scap_direct3d::Capturer::new_with_optional_admission(
        capture_item,
        params.settings.clone(),
        {
            // WGC delivers a frame per screen update (up to the monitor
            // refresh rate on systems without MinUpdateInterval support), so
            // cap delivery at the nominal rate before the frame is copied,
            // converted or queued.
            params
                .cadence_interval_hns
                .filter(|_| params.refresh_pacing)
                .map(|interval| {
                    let video_decimated_counter = params.video_decimated_counter.clone();
                    let mut gate = FrameCadenceGate::nearest_deadline(interval);
                    move |capture_time: windows::Foundation::TimeSpan| {
                        let admitted = gate.admit(capture_time.Duration);
                        if !admitted {
                            video_decimated_counter.fetch_add(1, atomic::Ordering::Relaxed);
                        }
                        admitted
                    }
                })
        },
        {
            let video_frame_counter = params.video_frame_counter.clone();
            let video_drop_counter = params.video_drop_counter.clone();
            let video_decimated_counter = params.video_decimated_counter.clone();
            let mut cadence_gate = params
                .cadence_interval_hns
                .filter(|_| !params.refresh_pacing)
                .map(FrameCadenceGate::new);
            let mut tx = params.video_tx.clone();
            let expected_width = params.expected_width;
            let expected_height = params.expected_height;
            let frame_scaler = params.frame_scaler.clone();
            let scaling_logged = params.scaling_logged.clone();
            let scaled_frame_count = params.scaled_frame_count.clone();
            let stall_health_tx = params.stall_health_tx.clone();
            let first_frame = params.first_frame.clone();
            move |frame| {
                let result = (|| {
                let capture_time = frame.inner().SystemRelativeTime()?;
                if frame.width() == 0 || frame.height() == 0 {
                    return Err(windows::core::Error::new(windows::Win32::Foundation::E_INVALIDARG, "Empty screen frame"));
                }

                if let Some(gate) = cadence_gate.as_mut()
                    && !gate.admit(capture_time.Duration)
                {
                    video_decimated_counter.fetch_add(1, atomic::Ordering::Relaxed);
                    return Ok(());
                }

                let timestamp = Timestamp::PerformanceCounter(
                    PerformanceCounterTimestamp::from_100ns(capture_time.Duration),
                );

                let frame_width = frame.width();
                let frame_height = frame.height();

                let screen_frame =
                    if frame_width != expected_width || frame_height != expected_height {
                        let Ok(mut scaler_guard) = frame_scaler.lock() else {
                            video_drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                            return Ok(());
                        };

                        if !scaling_logged.load(atomic::Ordering::Relaxed) {
                            info!(
                                expected_width,
                                expected_height,
                                frame_width,
                                frame_height,
                                "Display resolution changed, scaling frames to match original dimensions"
                            );
                            scaling_logged.store(true, atomic::Ordering::Relaxed);
                        }

                        match scaler_guard.scale_frame(&frame) {
                            Some(scaled) => {
                                let count =
                                    scaled_frame_count.fetch_add(1, atomic::Ordering::Relaxed) + 1;
                                if count.is_multiple_of(300) {
                                    debug!(scaled_frames = count, "Scaling frames");
                                }
                                scaled
                            }
                            None => {
                                video_drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                return Ok(());
                            }
                        }
                    } else {
                        if scaling_logged.swap(false, atomic::Ordering::Relaxed) {
                            let count = scaled_frame_count.swap(0, atomic::Ordering::Relaxed);
                            info!(
                                scaled_frames = count,
                                "Display dimensions restored, resuming direct capture"
                            );
                            if let Ok(mut guard) = frame_scaler.lock() {
                                guard.state = None;
                            }
                        }
                        ScreenFrame::Captured(frame)
                    };

                match output_pipeline::send_with_stall_budget_futures(
                    &mut tx,
                    VideoFrame {
                        frame: screen_frame,
                        timestamp,
                    },
                    "screen-video",
                    &stall_health_tx,
                ) {
                    output_pipeline::StallSendOutcome::Sent => {
                        video_frame_counter.fetch_add(1, atomic::Ordering::Relaxed);
                        first_frame.complete(Ok(()));
                    }
                    output_pipeline::StallSendOutcome::StalledAndDropped { .. }
                    | output_pipeline::StallSendOutcome::Disconnected => {
                        video_drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                    }
                }
                Ok(())
                })();
                if let Err(error) = &result {
                    first_frame.complete(Err(format!("Windows first screen frame failed: {error}")));
                }
                result
            }
        },
        {
            let first_frame = params.first_frame.clone();
            let mut err_tx = error_tx.clone();
            let device_for_callback = params.d3d_device.clone();
            move || {
                let kind = classify_capture_closure(&device_for_callback);
                let message = match kind {
                    CaptureClosureKind::DeviceRemoved { hresult } => {
                        format!("d3d11 device removed (hresult=0x{hresult:08x})")
                    }
                    CaptureClosureKind::TargetLost => "capture target lost".to_string(),
                    CaptureClosureKind::Transient => "capture closed".to_string(),
                };
                first_frame.complete(Err(message.clone()));
                drop(err_tx.try_send(CaptureClosureEvent { kind, message }));
                Ok(())
            }
        },
        Some(params.d3d_device.clone()),
    )
    .map_err(|error| match &error {
        scap_direct3d::NewCapturerError::CaptureSession(inner)
            if inner.code() == windows::Win32::Foundation::E_ACCESSDENIED =>
        {
            anyhow!(
                "Windows denied Cap access to screen capture. Check that screen capture is allowed for desktop apps in Windows privacy settings and that no security software is blocking it ({error})"
            )
        }
        _ => anyhow!("{error}"),
    })
}

impl output_pipeline::VideoSource for VideoSource {
    type Config = VideoSourceConfig;
    type Frame = VideoFrame;

    async fn setup(
        VideoSourceConfig {
            video_info,
            display_id,
            window_id,
            settings,
            d3d_device,
            refresh_pacing,
        }: Self::Config,
        video_tx: mpsc::Sender<Self::Frame>,
        ctx: &mut output_pipeline::SetupCtx,
    ) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        let (error_tx, mut error_rx) = mpsc::channel::<CaptureClosureEvent>(4);
        let (ctrl_tx, ctrl_rx) = std::sync::mpsc::sync_channel::<VideoControl>(4);
        let monitor_ctrl_tx = ctrl_tx.clone();

        let (first_tx, first_rx) = oneshot::channel();
        let first_frame = FirstScreenFrame(Arc::new(Mutex::new(Some(first_tx))));
        let tokio_rt = tokio::runtime::Handle::current();
        let restart_counter: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));

        let expected_width = video_info.width;
        let expected_height = video_info.height;
        let frame_scaler = Arc::new(Mutex::new(WindowsFrameScaler::new(
            expected_width,
            expected_height,
            Direct3DCapture::PIXEL_FORMAT,
            d3d_device.clone(),
        )));
        let scaling_logged: Arc<AtomicBool> = Arc::new(AtomicBool::new(false));
        let scaled_frame_count: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));

        // Belt-and-braces alongside WGC's MinUpdateInterval: on systems where
        // that API is unsupported (or silently ineffective) the gate keeps
        // high-refresh monitors from recording far more frames than the
        // nominal rate. For sources at or below nominal it admits everything.
        let cadence_interval_hns = if std::env::var("CAP_DISABLE_CAPTURE_CADENCE").is_ok() {
            info!("Capture cadence gate disabled via CAP_DISABLE_CAPTURE_CADENCE");
            None
        } else {
            let fps = video_info.fps();
            (fps > 0).then(|| 10_000_000i64 / fps as i64)
        };

        let stats_health_tx = ctx.health_tx().clone();
        let capture_at_stop = ctx.screen_capture_at_stop();
        ctx.tasks().spawn_thread("d3d-capture-thread", {
            let restart_counter = restart_counter.clone();
            let frame_scaler = frame_scaler.clone();
            let scaling_logged = scaling_logged.clone();
            let scaled_frame_count = scaled_frame_count.clone();
            let stats_health_tx = stats_health_tx.clone();
            move || {
                cap_mediafoundation_utils::thread_init();

                let video_frame_counter: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
                let video_drop_counter: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
                let video_decimated_counter: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
                let cancel_token = CancellationToken::new();
                let mut error_tx = error_tx;
                let mut d3d_device = d3d_device;

                macro_rules! build_params {
                    ($device:expr) => {
                        CreateCapturerParams {
                            display_id: &display_id,
                            window_id: window_id.as_ref(),
                            settings: &settings,
                            d3d_device: $device,
                            video_tx: &video_tx,
                            video_frame_counter: &video_frame_counter,
                            video_drop_counter: &video_drop_counter,
                            video_decimated_counter: &video_decimated_counter,
                            cadence_interval_hns,
                            refresh_pacing,
                            expected_width,
                            expected_height,
                            frame_scaler: frame_scaler.clone(),
                            scaling_logged: scaling_logged.clone(),
                            scaled_frame_count: scaled_frame_count.clone(),
                            stall_health_tx: stats_health_tx.clone(),
                            first_frame: first_frame.clone(),
                        }
                    };
                }

                let mut capturer = match create_d3d_capturer(&build_params!(&d3d_device), &error_tx) {
                    Ok(c) => {
                        trace!("D3D capturer created successfully");
                        Some(c)
                    }
                    Err(e) => {
                        error!("Failed to create D3D capturer: {}", e);
                        // `start` reads why from here: its reply channel only
                        // says the thread is gone.
                        first_frame.complete(Err(format!("{e:#}")));
                        return Err(e);
                    }
                };

                let Ok(VideoControl::Start(reply)) = ctrl_rx.recv() else {
                    error!("Failed to receive Start control message - channel disconnected");
                    return Err(anyhow!("Control channel disconnected before Start"));
                };

                tokio_rt.spawn(
                    {
                        let video_frame_counter = video_frame_counter.clone();
                        let video_drop_counter = video_drop_counter.clone();
                        let video_decimated_counter = video_decimated_counter.clone();
                        let restart_counter = restart_counter.clone();
                        let scaled_frame_count = scaled_frame_count.clone();
                        let stats_health_tx = stats_health_tx.clone();
                        async move {
                            loop {
                                tokio::time::sleep(Duration::from_secs(5)).await;
                                let captured = video_frame_counter.load(atomic::Ordering::Relaxed);
                                let dropped = video_drop_counter.load(atomic::Ordering::Relaxed);
                                let decimated =
                                    video_decimated_counter.load(atomic::Ordering::Relaxed);
                                let restarts = restart_counter.load(atomic::Ordering::Relaxed);
                                let scaled = scaled_frame_count.load(atomic::Ordering::Relaxed);
                                // Decimated frames are the cadence gate doing
                                // its job on a high-refresh monitor, not a
                                // health problem; keep them out of drop rate.
                                let total = captured + dropped;
                                if dropped > 0 || restarts > 0 || scaled > 0 {
                                    let drop_pct = if total > 0 {
                                        100.0 * dropped as f64 / total as f64
                                    } else {
                                        0.0
                                    };
                                    warn!(
                                        captured = captured,
                                        dropped = dropped,
                                        drop_pct = format!("{:.1}%", drop_pct),
                                        decimated = decimated,
                                        restarts = restarts,
                                        scaled_frames = scaled,
                                        "Screen capture stats"
                                    );
                                    if drop_pct > 5.0 {
                                        output_pipeline::emit_health(
                                            &stats_health_tx,
                                            output_pipeline::PipelineHealthEvent::FrameDropRateHigh {
                                                source: "screen-video".to_string(),
                                                rate_pct: drop_pct,
                                            },
                                        );
                                    }
                                } else {
                                    debug!(
                                        captured = captured,
                                        decimated = decimated,
                                        "Screen capture frames"
                                    );
                                }
                            }
                        }
                    }
                    .with_cancellation_token_owned(cancel_token.clone())
                    .in_current_span(),
                );
                let drop_guard = cancel_token.drop_guard();

                trace!("Starting D3D capturer");
                let start_result = capturer
                    .as_mut()
                    .map(|c| c.start().map_err(Into::into))
                    .unwrap_or(Err(anyhow!("No capturer available")));
                if let Err(ref e) = start_result {
                    error!("Failed to start D3D capturer: {}", e);
                }
                if reply.send(start_result).is_err() {
                    error!("Failed to send start result - receiver dropped");
                    return Ok(());
                }

                loop {
                    match ctrl_rx.recv() {
                        Ok(VideoControl::Stop(reply)) => {
                            let at_stop = capture_at_stop.clone();
                            ask_device_state_at_stop(&d3d_device, move |delivering| {
                                at_stop.report(delivering)
                            });
                            let stopped: anyhow::Result<()> = match capturer.take() {
                                Some(mut cap) => cap.stop().map_err(Into::into),
                                None => Ok(()),
                            };
                            let _ = reply.send(stopped);
                            break;
                        }
                        Ok(VideoControl::RecreateDevice) => {
                            warn!("Recreating D3D device after device-lost");
                            if let Some(mut old) = capturer.take() {
                                let _ = old.stop();
                                drop(old);
                            }
                            match crate::capture_pipeline::create_d3d_device() {
                                Ok(new_device) => {
                                    info!("Recreated D3D device after device-lost");
                                    d3d_device = new_device;
                                    frame_scaler
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .replace_device(d3d_device.clone());
                                }
                                Err(e) => {
                                    error!(error = %e, "Failed to recreate D3D device");
                                    let _ = error_tx.try_send(CaptureClosureEvent {
                                        kind: CaptureClosureKind::Transient,
                                        message: format!("recreate_device_failed: {e}"),
                                    });
                                    continue;
                                }
                            }
                            match create_d3d_capturer(&build_params!(&d3d_device), &error_tx) {
                                Ok(mut new_cap) => match new_cap.start() {
                                    Ok(()) => {
                                        info!(
                                            "Windows screen capture resumed after device recreation"
                                        );
                                        output_pipeline::emit_health(
                                            &stats_health_tx,
                                            output_pipeline::PipelineHealthEvent::SourceRestarted,
                                        );
                                        capturer = Some(new_cap);
                                    }
                                    Err(e) => {
                                        warn!(error = %e, "Failed to start capturer after device recreation");
                                        let _ = error_tx.try_send(CaptureClosureEvent {
                                            kind: CaptureClosureKind::Transient,
                                            message: format!("recreate_start_failed: {e}"),
                                        });
                                    }
                                },
                                Err(e) => {
                                    warn!(error = %e, "Failed to recreate capturer after device recreation");
                                    let _ = error_tx.try_send(CaptureClosureEvent {
                                        kind: CaptureClosureKind::Transient,
                                        message: format!("recreate_capturer_failed: {e}"),
                                    });
                                }
                            }
                        }
                        Ok(VideoControl::Restart) => {
                            info!("Restarting Windows screen capture");
                            output_pipeline::emit_health(
                                &stats_health_tx,
                                output_pipeline::PipelineHealthEvent::SourceRestarting,
                            );
                            if let Some(mut old) = capturer.take() {
                                let _ = old.stop();
                                drop(old);
                            }

                            match create_d3d_capturer(&build_params!(&d3d_device), &error_tx) {
                                Ok(mut new_cap) => match new_cap.start() {
                                    Ok(()) => {
                                        let count = restart_counter
                                            .fetch_add(1, atomic::Ordering::Relaxed)
                                            + 1;
                                        info!(
                                            restart_count = count,
                                            "Windows screen capture restarted successfully"
                                        );
                                        output_pipeline::emit_health(
                                            &stats_health_tx,
                                            output_pipeline::PipelineHealthEvent::SourceRestarted,
                                        );
                                        capturer = Some(new_cap);
                                    }
                                    Err(e) => {
                                        warn!(error = %e, "Failed to start restarted capturer");
                                        let _ = error_tx.try_send(CaptureClosureEvent {
                                            kind: CaptureClosureKind::Transient,
                                            message: format!("restart_start_failed: {e}"),
                                        });
                                    }
                                },
                                Err(e) => {
                                    warn!(error = %e, "Failed to recreate capturer");
                                    let _ = error_tx.try_send(CaptureClosureEvent {
                                        kind: CaptureClosureKind::Transient,
                                        message: format!("restart_create_failed: {e}"),
                                    });
                                }
                            }
                        }
                        Ok(VideoControl::Start(_)) => {}
                        Err(_) => break,
                    }
                }

                drop(drop_guard);

                Ok(())
            }
        });

        let monitor_health_tx = ctx.health_tx().clone();
        ctx.tasks().spawn("d3d-capture", async move {
            let mut restart_count = 0u32;

            while let Some(event) = error_rx.next().await {
                let is_device_lost = matches!(event.kind, CaptureClosureKind::DeviceRemoved { .. });
                match event.kind {
                    CaptureClosureKind::DeviceRemoved { hresult } => {
                        error!(
                            hresult = format!("0x{:08x}", hresult),
                            message = %event.message,
                            "Windows D3D device removed"
                        );
                        output_pipeline::emit_health(
                            &monitor_health_tx,
                            output_pipeline::PipelineHealthEvent::DeviceLost {
                                subsystem: "d3d11".to_string(),
                            },
                        );
                    }
                    CaptureClosureKind::TargetLost => {
                        warn!(message = %event.message, "Windows capture target lost");
                        output_pipeline::emit_health(
                            &monitor_health_tx,
                            output_pipeline::PipelineHealthEvent::CaptureTargetLost {
                                target: "display".to_string(),
                            },
                        );
                        return Err(anyhow!("Windows capture target lost: {}", event.message));
                    }
                    CaptureClosureKind::Transient => {}
                }

                if restart_count < MAX_CAPTURE_RESTARTS {
                    restart_count += 1;
                    warn!(
                        restart_count,
                        max_restarts = MAX_CAPTURE_RESTARTS,
                        message = %event.message,
                        "Windows capture interrupted, attempting restart"
                    );
                    tokio::time::sleep(RESTART_DELAY).await;
                    let control = if is_device_lost {
                        VideoControl::RecreateDevice
                    } else {
                        VideoControl::Restart
                    };
                    if monitor_ctrl_tx.try_send(control).is_err() {
                        return Err(anyhow!("Failed to send restart signal to capture thread"));
                    }
                    continue;
                }

                return Err(anyhow!(
                    "Windows screen capture failed after {} restart attempts: {}",
                    MAX_CAPTURE_RESTARTS,
                    event.message
                ));
            }

            Ok(())
        });

        Ok(Self {
            video_info,
            ctrl_tx,
            first_frame: Some(first_rx),
        })
    }

    fn video_info(&self) -> VideoInfo {
        self.video_info
    }

    fn start(&mut self) -> futures::future::BoxFuture<'_, anyhow::Result<()>> {
        let (tx, rx) = oneshot::channel();
        let _ = self.ctrl_tx.send(VideoControl::Start(tx));

        let first_frame = self.first_frame.take();
        async move {
            tokio::time::timeout(Duration::from_secs(5), async move {
                let first_frame =
                    first_frame.ok_or_else(|| anyhow!("Windows screen source already started"))?;
                match rx.await {
                    Ok(started) => started?,
                    Err(_) => {
                        return Err(match first_frame.await {
                            Ok(Err(reason)) => anyhow!(reason),
                            _ => anyhow!("Windows screen capture stopped before it started"),
                        });
                    }
                }
                wait_for_first_screen_frame(first_frame, Duration::from_secs(5)).await
            })
            .await
            .map_err(|_| {
                anyhow!("Windows screen startup did not acknowledge an accepted frame within 5s")
            })?
        }
        .boxed()
    }

    fn stop(&mut self) -> futures::future::BoxFuture<'_, anyhow::Result<()>> {
        let (tx, rx) = oneshot::channel();
        let _ = self.ctrl_tx.send(VideoControl::Stop(tx));

        async {
            rx.await??;
            Ok(())
        }
        .boxed()
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum StartCapturingError {
    #[error("AlreadyCapturing")]
    AlreadyCapturing,
    #[error("CreateCapturer/{0}")]
    CreateCapturer(scap_direct3d::NewCapturerError),
    #[error("StartCapturer/{0}")]
    StartCapturer(::windows::core::Error),
}

const DEVICE_POLL_INTERVAL: Duration = Duration::from_secs(2);
const SILENCE_CHUNK_DURATION: Duration = Duration::from_millis(20);
const SILENCE_CHUNKS_ON_SWITCH: usize = 5;

pub struct SystemAudioSourceConfig;

struct CapturerState {
    capturer: Option<scap_cpal::Capturer>,
    is_started: bool,
    device_name: String,
}

pub struct SystemAudioSource {
    state: Arc<std::sync::Mutex<CapturerState>>,
    cancel_token: CancellationToken,
    audio_info: AudioInfo,
}

struct SystemAudioResampler {
    context: ffmpeg::software::resampling::Context,
}

impl SystemAudioResampler {
    fn create(source_info: &AudioInfo, target_info: &AudioInfo) -> Option<Self> {
        // The capture frames come from `scap_ffmpeg::DataExt::as_ffmpeg`, which tags
        // them with `ChannelLayout::default(channels)`. swr revalidates each frame's
        // layout against the context and silently drops it on a mismatch, so the
        // context must use the same `default` layout — the named `channel_layout()`
        // masks diverge for 3/4/5/6-channel devices (e.g. a 5.1 loopback output) and
        // would silence system audio entirely.
        let source_layout = source_info.packed_channel_layout();
        let context = ffmpeg::software::resampler(
            (
                source_info.sample_format,
                source_layout,
                source_info.sample_rate,
            ),
            (
                target_info.sample_format,
                target_info.channel_layout(),
                target_info.sample_rate,
            ),
        )
        .ok()?;
        Some(Self { context })
    }

    fn resample(
        &mut self,
        input: ffmpeg::frame::Audio,
        timestamp: Timestamp,
    ) -> Option<AudioFrame> {
        let input_samples = input.samples();
        let src_rate = self.context.input().rate.max(1) as u64;
        let target = *self.context.output();
        let dst_rate = target.rate.max(1) as u64;

        let pending_output_samples = self
            .context
            .delay()
            .map(|d| d.output.max(0) as u64)
            .unwrap_or(0);
        let resampled_from_input = (input_samples as u64)
            .saturating_mul(dst_rate)
            .div_ceil(src_rate);
        let capacity = pending_output_samples
            .saturating_add(resampled_from_input)
            .saturating_add(16)
            .min(i32::MAX as u64) as usize;

        let mut output = ffmpeg::frame::Audio::new(target.format, capacity, target.channel_layout);
        self.context.run(&input, &mut output).ok()?;
        if output.samples() == 0 {
            return None;
        }
        // Use the input frame's capture timestamp directly (no resampler-delay offset):
        // the muxer reconciles the timeline via capture timestamps + sample counts, and
        // subtracting the swr delay makes resampled frames overlap, causing the muxer to
        // drop ~0.8s of audio up front (see the mic path for the same fix).
        Some(AudioFrame::new(output, timestamp))
    }
}

fn get_current_device_name() -> String {
    let host = cpal::default_host();
    host.default_output_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default()
}

fn create_silence_frame(info: &AudioInfo, sample_count: usize) -> ffmpeg::frame::Audio {
    let mut frame =
        ffmpeg::frame::Audio::new(info.sample_format, sample_count, info.channel_layout());
    for i in 0..frame.planes() {
        frame.data_mut(i).fill(0);
    }
    frame.set_rate(info.sample_rate);
    frame
}

fn create_system_audio_capturer(
    mut tx: mpsc::Sender<AudioFrame>,
    frame_counter: Arc<AtomicU32>,
    drop_counter: Arc<AtomicU32>,
    error_flag: Arc<AtomicBool>,
    last_timestamp: Arc<std::sync::Mutex<Option<Timestamp>>>,
    _target_info: AudioInfo,
    stall_health_tx: output_pipeline::HealthSender,
) -> Result<scap_cpal::Capturer, scap_cpal::CapturerError> {
    let device_info = Direct3DCapture::audio_info();
    let target_info = crate::sources::audio_mixer::AudioMixer::INFO;
    let device_differs_from_target = !device_info.matches_format(&target_info);
    let mut capture_clock =
        crate::sources::capture_clock::CaptureClock::new(cap_timestamp::Timestamps::now());

    let mut resampler = if device_differs_from_target {
        info!(
            device_rate = device_info.sample_rate,
            device_channels = device_info.channels,
            device_format = ?device_info.sample_format,
            target_rate = target_info.sample_rate,
            target_channels = target_info.channels,
            target_format = ?target_info.sample_format,
            "System audio device differs from output target, creating resampler"
        );
        SystemAudioResampler::create(&device_info, &target_info)
    } else {
        None
    };

    scap_cpal::create_capturer(
        {
            let frame_counter = frame_counter.clone();
            let drop_counter = drop_counter.clone();
            let last_timestamp = last_timestamp.clone();
            move |data, info, config| {
                use scap_ffmpeg::*;

                thread_local! {
                    static MMCSS_HANDLE: std::cell::RefCell<
                        Option<cap_mediafoundation_utils::MmcssAudioHandle>,
                    > = const { std::cell::RefCell::new(None) };
                }
                MMCSS_HANDLE.with(|cell| {
                    let mut h = cell.borrow_mut();
                    if h.is_none() {
                        *h = cap_mediafoundation_utils::MmcssAudioHandle::register_audio();
                    }
                });

                let buffer_duration = Duration::from_secs_f64(
                    data.len() as f64
                        / f64::from(config.channels.max(1))
                        / f64::from(config.sample_rate.0.max(1)),
                );
                let timestamp = capture_clock.timestamp(
                    Timestamp::from_cpal(info.timestamp().capture),
                    std::time::Instant::now(),
                    buffer_duration,
                );
                let raw_frame = data.as_ffmpeg(config);

                let frame = if let Some(ref mut ctx) = resampler {
                    match ctx.resample(raw_frame, timestamp) {
                        Some(f) => f,
                        None => {
                            drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                            return;
                        }
                    }
                } else {
                    AudioFrame::new(raw_frame, timestamp)
                };

                if let Ok(mut guard) = last_timestamp.lock() {
                    *guard = Some(timestamp);
                }

                match output_pipeline::send_with_stall_budget_futures(
                    &mut tx,
                    frame,
                    "screen-system-audio",
                    &stall_health_tx,
                ) {
                    output_pipeline::StallSendOutcome::Sent => {
                        frame_counter.fetch_add(1, atomic::Ordering::Relaxed);
                    }
                    output_pipeline::StallSendOutcome::StalledAndDropped { .. }
                    | output_pipeline::StallSendOutcome::Disconnected => {
                        drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                    }
                }
            }
        },
        {
            let error_flag = error_flag.clone();
            move |e| {
                warn!("System audio CPAL stream error: {e}");
                error_flag.store(true, atomic::Ordering::Relaxed);
            }
        },
    )
}

impl output_pipeline::AudioSource for SystemAudioSource {
    type Config = SystemAudioSourceConfig;

    fn setup(
        _: Self::Config,
        tx: mpsc::Sender<AudioFrame>,
        ctx: &mut SetupCtx,
    ) -> impl Future<Output = anyhow::Result<Self>> + 'static
    where
        Self: Sized,
    {
        let cancel_token = ctx.stop_token().child_token();

        ctx.tasks().spawn("system-audio", {
            let cancel = cancel_token.clone();
            async move {
                cancel.cancelled().await;
                Ok(())
            }
        });

        let audio_info = crate::sources::audio_mixer::AudioMixer::INFO;
        let device_name = get_current_device_name();

        let frame_counter: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
        let drop_counter: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
        let error_flag = Arc::new(AtomicBool::new(false));
        let last_timestamp: Arc<std::sync::Mutex<Option<Timestamp>>> =
            Arc::new(std::sync::Mutex::new(None));
        let device_switch_count: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
        let silence_frame_count: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));

        let stall_health_tx_for_setup = ctx.health_tx().clone();
        let setup_result = create_system_audio_capturer(
            tx.clone(),
            frame_counter.clone(),
            drop_counter.clone(),
            error_flag.clone(),
            last_timestamp.clone(),
            audio_info,
            stall_health_tx_for_setup,
        );

        let state = Arc::new(std::sync::Mutex::new(CapturerState {
            capturer: None,
            is_started: false,
            device_name,
        }));

        let stall_health_tx_for_watcher = ctx.health_tx().clone();
        let runtime = tokio::runtime::Handle::current();
        ctx.tasks().spawn_thread("system-audio-watcher", {
            let state = state.clone();
            let mut watcher_tx = tx.clone();
            let frame_counter = frame_counter.clone();
            let drop_counter = drop_counter.clone();
            let error_flag = error_flag.clone();
            let last_timestamp = last_timestamp.clone();
            let cancel = cancel_token.clone();
            let device_switch_count = device_switch_count.clone();
            let silence_frame_count = silence_frame_count.clone();
            let stall_health_tx = stall_health_tx_for_watcher;

            move || {
                let silence_chunk_samples = (audio_info.sample_rate as f64
                    * SILENCE_CHUNK_DURATION.as_secs_f64())
                .ceil() as usize;

                loop {
                    if runtime
                        .block_on(async {
                            tokio::time::timeout(DEVICE_POLL_INTERVAL, cancel.cancelled()).await
                        })
                        .is_ok()
                    {
                        break;
                    }

                    let current_name = get_current_device_name();
                    let mut guard = match state.lock() {
                        Ok(g) => g,
                        Err(_) => break,
                    };

                    let stream_error = error_flag.swap(false, atomic::Ordering::Relaxed);
                    let device_changed = current_name != guard.device_name;
                    let needs_retry = guard.capturer.is_none() && guard.is_started;

                    if !device_changed && !stream_error && !needs_retry {
                        continue;
                    }

                    if device_changed {
                        info!(
                            old_device = guard.device_name,
                            new_device = current_name,
                            "Default audio output device changed"
                        );
                        device_switch_count.fetch_add(1, atomic::Ordering::Relaxed);
                    } else if stream_error {
                        info!("System audio stream error detected, recreating capturer");
                    } else {
                        info!("Retrying system audio capturer creation");
                    }

                    let was_started = guard.is_started;

                    if let Some(old_capturer) = guard.capturer.take() {
                        if was_started {
                            let _ = old_capturer.pause();
                        }
                        drop(old_capturer);
                    }

                    let base_ts = last_timestamp.lock().ok().and_then(|g| *g);
                    if let Some(mut ts) = base_ts {
                        let chunk_duration = Duration::from_secs_f64(
                            silence_chunk_samples as f64 / audio_info.sample_rate as f64,
                        );
                        for _ in 0..SILENCE_CHUNKS_ON_SWITCH {
                            ts = ts + chunk_duration;
                            let silence = create_silence_frame(&audio_info, silence_chunk_samples);
                            let frame = AudioFrame::new(silence, ts);
                            match output_pipeline::send_with_stall_budget_futures(
                                &mut watcher_tx,
                                frame,
                                "screen-system-audio:silence-fill",
                                &stall_health_tx,
                            ) {
                                output_pipeline::StallSendOutcome::Sent => {
                                    silence_frame_count.fetch_add(1, atomic::Ordering::Relaxed);
                                }
                                output_pipeline::StallSendOutcome::StalledAndDropped { .. } => {
                                    drop_counter.fetch_add(1, atomic::Ordering::Relaxed);
                                    break;
                                }
                                output_pipeline::StallSendOutcome::Disconnected => break,
                            }
                        }
                        if let Ok(mut lt) = last_timestamp.lock() {
                            *lt = Some(ts);
                        }
                    }

                    match create_system_audio_capturer(
                        watcher_tx.clone(),
                        frame_counter.clone(),
                        drop_counter.clone(),
                        error_flag.clone(),
                        last_timestamp.clone(),
                        audio_info,
                        stall_health_tx.clone(),
                    ) {
                        Ok(new_capturer) => {
                            if was_started {
                                match new_capturer.play() {
                                    Ok(()) => {
                                        info!(
                                            device = current_name,
                                            "System audio capturer restarted on new device"
                                        );
                                    }
                                    Err(e) => {
                                        warn!(
                                            device = current_name,
                                            error = %e,
                                            "Failed to start capturer on new device, will retry"
                                        );
                                        guard.device_name = current_name;
                                        continue;
                                    }
                                }
                            }
                            guard.capturer = Some(new_capturer);
                            guard.device_name = current_name;
                        }
                        Err(e) => {
                            warn!(
                                device = current_name,
                                error = %e,
                                "Failed to create capturer for new audio device, will retry"
                            );
                            guard.device_name = current_name;
                        }
                    }
                }

                Ok(())
            }
        });

        let cancel = cancel_token.clone();

        async move {
            let capturer = setup_result.map_err(|e| anyhow!("{e}"))?;
            if capturer.has_silence_keepalive() {
                info!("System audio loopback silence keepalive active");
            } else {
                warn!(
                    "System audio loopback has no silence keepalive; \
                     capture will only produce packets while other apps play audio"
                );
            }
            if let Ok(mut guard) = state.lock() {
                guard.capturer = Some(capturer);
            }

            tokio::spawn({
                let cancel = cancel.clone();
                async move {
                    loop {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                            _ = cancel.cancelled() => break,
                        }
                        let captured = frame_counter.load(atomic::Ordering::Relaxed);
                        let dropped = drop_counter.load(atomic::Ordering::Relaxed);
                        let switches = device_switch_count.load(atomic::Ordering::Relaxed);
                        let silence = silence_frame_count.load(atomic::Ordering::Relaxed);
                        let total = captured + dropped;

                        if dropped > 0 || switches > 0 {
                            let drop_pct = if total > 0 {
                                100.0 * dropped as f64 / total as f64
                            } else {
                                0.0
                            };
                            warn!(
                                captured = captured,
                                dropped = dropped,
                                drop_pct = format!("{:.1}%", drop_pct),
                                device_switches = switches,
                                silence_frames = silence,
                                "System audio capture stats"
                            );
                        } else if captured > 0 {
                            debug!(captured = captured, "System audio frames captured");
                        }
                    }
                }
            });

            Ok(Self {
                state,
                cancel_token: cancel,
                audio_info,
            })
        }
    }

    fn audio_info(&self) -> cap_media_info::AudioInfo {
        self.audio_info
    }

    fn start(&mut self) -> impl Future<Output = anyhow::Result<()>> {
        let result = match self.state.lock() {
            Ok(mut guard) => {
                guard.is_started = true;
                match &guard.capturer {
                    Some(c) => c.play().map_err(|e| anyhow!("{e}")),
                    None => Ok(()),
                }
            }
            Err(_) => Err(anyhow!("System audio state lock poisoned")),
        };
        async move { result }
    }

    fn stop(&mut self) -> impl Future<Output = anyhow::Result<()>> {
        self.cancel_token.cancel();
        if let Ok(guard) = self.state.lock()
            && let Some(ref capturer) = guard.capturer
            && let Err(err) = capturer.pause()
        {
            warn!("system audio capturer pause failed: {err}");
        }
        async { Ok(()) }
    }
}

#[cfg(test)]
mod update_interval_tests {
    use super::*;

    const EARLY_OR_LATE: f64 = 0.000_2;

    fn refreshes_taken(interval: f64, refresh: f64, jitter: f64) -> f64 {
        ((interval - jitter) / refresh).floor() + 1.0
    }

    #[test]
    fn windows_keeps_whole_multiples_itself_and_offers_every_refresh_otherwise() {
        for (reported, actual) in [
            (50.0, 50.0),
            (59.0, 59.94),
            (60.0, 59.94),
            (60.0, 60.0),
            (75.0, 75.0),
            (120.0, 120.0),
            (144.0, 144.0),
            (165.0, 165.0),
            (240.0, 240.0),
        ] {
            let refresh = 1.0 / actual;
            for fps in [15u32, 24, 25, 30, 48, 50, 60, 90, 100, 120, 144, 165, 240] {
                if f64::from(fps) > reported {
                    continue;
                }
                let interval = wgc_min_update_interval(fps, reported).as_secs_f64();
                let ratio = actual / f64::from(fps);
                let expected = if (ratio - ratio.round()).abs() <= 0.03 * ratio.round() {
                    ratio.round()
                } else {
                    1.0
                };
                for jitter in [EARLY_OR_LATE, -EARLY_OR_LATE] {
                    let taken = refreshes_taken(interval, refresh, jitter);
                    assert_eq!(
                        taken, expected,
                        "{fps} fps on {actual} Hz (reported {reported}): takes every {taken} refreshes"
                    );
                }
            }
        }
    }

    #[test]
    fn a_full_frame_interval_skips_a_refresh_at_30_fps_on_60_hz() {
        let refresh = 1.0 / 60.0;
        assert_eq!(refreshes_taken(1.0 / 30.0, refresh, EARLY_OR_LATE), 2.0);
        assert_eq!(refreshes_taken(1.0 / 30.0, refresh, -EARLY_OR_LATE), 3.0);
    }

    #[test]
    fn never_longer_than_a_frame_whatever_the_display_reports() {
        for reported in [
            0.0, 1.0, 24.0, 30.0, 59.0, 59.94, 60.0, 64.0, 120.0, 144.0, 240.0, 1000.0,
        ] {
            for fps in [1u32, 15, 24, 25, 30, 48, 50, 60, 90, 120, 144, 240] {
                let interval = wgc_min_update_interval(fps, reported).as_secs_f64();
                assert!(
                    interval < 1.0 / f64::from(fps),
                    "{fps} fps with a reported {reported} Hz: {interval} s is not shorter than a frame"
                );
            }
        }
    }

    fn answers() -> [Option<bool>; 3] {
        [None, Some(true), Some(false)]
    }

    #[test]
    fn only_measured_setups_follow_the_display_refresh() {
        let mut enabled = 0;
        for min_update_interval in answers() {
            for remote_session in answers() {
                for hdr in answers() {
                    for uniform_dpi in answers() {
                        for software in answers() {
                            for drives_monitor in answers() {
                                for vendor_id in
                                    [None, Some(0x10DE), Some(0x1002), Some(0x8086), Some(0x1414)]
                                {
                                    let facts = PacingFacts {
                                        min_update_interval,
                                        remote_session,
                                        adapter: scap_direct3d::AdapterFacts {
                                            vendor_id,
                                            software,
                                            drives_monitor,
                                            hdr,
                                        },
                                        uniform_dpi,
                                    };
                                    let measured = min_update_interval == Some(true)
                                        && remote_session == Some(false)
                                        && hdr == Some(false)
                                        && uniform_dpi == Some(true)
                                        && software == Some(false)
                                        && vendor_id == Some(0x10DE)
                                        && drives_monitor == Some(true);
                                    assert_eq!(
                                        refresh_pacing(&facts).is_ok(),
                                        measured,
                                        "{facts:?}"
                                    );
                                    enabled += usize::from(measured);
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(enabled, 1);
    }

    #[test]
    fn kept_pacing_names_the_reason() {
        let measured = PacingFacts {
            min_update_interval: Some(true),
            remote_session: Some(false),
            adapter: scap_direct3d::AdapterFacts {
                vendor_id: Some(0x10DE),
                software: Some(false),
                drives_monitor: Some(true),
                hdr: Some(false),
            },
            uniform_dpi: Some(true),
        };
        assert_eq!(refresh_pacing(&measured), Ok(()));
        let with = |change: fn(&mut PacingFacts)| {
            let mut facts = measured;
            change(&mut facts);
            refresh_pacing(&facts)
        };
        assert_eq!(
            with(|f| f.min_update_interval = Some(false)),
            Err(KeptPacing::NoMinUpdateInterval)
        );
        assert_eq!(
            with(|f| f.remote_session = Some(true)),
            Err(KeptPacing::RemoteSession)
        );
        assert_eq!(
            with(|f| f.adapter.hdr = Some(true)),
            Err(KeptPacing::HdrDisplay)
        );
        assert_eq!(
            with(|f| f.uniform_dpi = Some(false)),
            Err(KeptPacing::MixedDpi)
        );
        assert_eq!(
            with(|f| f.adapter.software = Some(true)),
            Err(KeptPacing::SoftwareAdapter)
        );
        assert_eq!(
            with(|f| f.adapter.vendor_id = Some(0x1414)),
            Err(KeptPacing::SoftwareAdapter)
        );
        assert_eq!(
            with(|f| f.adapter.vendor_id = Some(0x8086)),
            Err(KeptPacing::AdapterNotMeasured)
        );
        assert_eq!(
            with(|f| f.adapter.vendor_id = Some(0x1002)),
            Err(KeptPacing::AdapterNotMeasured)
        );
        assert_eq!(
            with(|f| f.adapter.drives_monitor = Some(false)),
            Err(KeptPacing::DisplayOnOtherAdapter)
        );
        assert_eq!(
            with(|f| f.adapter.vendor_id = None),
            Err(KeptPacing::Unknown)
        );
        assert_eq!(with(|f| f.uniform_dpi = None), Err(KeptPacing::Unknown));
    }

    #[test]
    fn a_window_offers_every_refresh_on_any_display() {
        let displays = [50.0, 59.94, 60.0, 75.0, 120.0, 144.0, 165.0, 240.0];
        for fastest in displays {
            for fps in [15u32, 24, 25, 30, 48, 50, 60, 90, 120] {
                if f64::from(fps) > fastest {
                    continue;
                }
                let interval = wgc_window_update_interval(fps, fastest).as_secs_f64();
                assert!(interval < 1.0 / f64::from(fps));
                for actual in displays.iter().filter(|hz| **hz <= fastest) {
                    let taken = refreshes_taken(interval, 1.0 / actual, EARLY_OR_LATE);
                    assert_eq!(
                        taken, 1.0,
                        "{fps} fps window on a {actual} Hz display (fastest {fastest} Hz)"
                    );
                }
            }
        }
        assert_eq!(
            wgc_window_update_interval(30, 0.0),
            Duration::from_secs_f64(0.5 / 30.0)
        );
    }

    /// Frames Windows delivers in `seconds` from a steady display refreshing at
    /// `refresh_hz`, each refresh a little early or late, when no two
    /// deliveries may be closer than `interval`.
    fn delivered(interval: f64, refresh_hz: f64, seconds: f64) -> usize {
        let mut last: Option<f64> = None;
        let mut count = 0;
        for n in 0..(seconds * refresh_hz) as u64 {
            let jitter = if n % 3 == 1 {
                EARLY_OR_LATE
            } else {
                -EARLY_OR_LATE
            };
            let t = n as f64 / refresh_hz + jitter;
            if last.is_none_or(|last| t - last >= interval) {
                last = Some(t);
                count += 1;
            }
        }
        count
    }

    fn paced(fps: u32, refresh_hz: f64, window: bool) -> Duration {
        if window {
            wgc_window_update_interval(fps, refresh_hz)
        } else {
            wgc_min_update_interval(fps, refresh_hz)
        }
    }

    #[test]
    fn above_the_measured_refresh_only_frame_rate_deliveries_follow_it() {
        let mut refreshes: Vec<f64> = (1..=360).map(f64::from).collect();
        refreshes.extend([59.94, 119.88, 143.86, 164.84, 239.76]);
        for refresh_hz in refreshes {
            for fps in [
                1u32, 10, 15, 24, 25, 30, 48, 50, 55, 60, 72, 90, 100, 120, 144, 165, 240,
            ] {
                for window in [false, true] {
                    let interval = paced(fps, refresh_hz, window);
                    match refresh_measured(fps, refresh_hz, interval) {
                        Ok(()) if refresh_hz > HIGHEST_MEASURED_REFRESH_HZ => {
                            let seconds = 10.0;
                            let count = delivered(interval.as_secs_f64(), refresh_hz, seconds);
                            assert!(
                                count as f64 <= f64::from(fps) * seconds + 1.0,
                                "{fps} fps (window {window}) on {refresh_hz} Hz delivers {count} in {seconds} s"
                            );
                        }
                        Ok(()) => {}
                        Err(reason) => {
                            assert_eq!(reason, KeptPacing::RefreshNotMeasured);
                            assert!(
                                refresh_hz > HIGHEST_MEASURED_REFRESH_HZ,
                                "{fps} fps (window {window}) on a measured {refresh_hz} Hz is gated"
                            );
                        }
                    }
                }
            }
        }

        let gated = |fps, refresh_hz, window| {
            refresh_measured(fps, refresh_hz, paced(fps, refresh_hz, window)).is_err()
        };
        assert!(!gated(30, 60.0, false) && !gated(30, 60.0, true));
        assert!(!gated(30, 64.0, false) && !gated(60, 64.0, true));
        assert!(gated(30, 144.0, false), "every refresh on 144 Hz");
        assert!(gated(30, 144.0, true), "a window on a 144 Hz display");
        assert!(gated(60, 240.0, true));
        assert!(
            !gated(48, 144.0, false),
            "every third refresh is 48 a second"
        );
        assert!(!gated(60, 120.0, false) && !gated(60, 240.0, false));
        for unknown in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(gated(30, unknown, false) && gated(30, unknown, true));
        }
    }

    #[test]
    fn a_window_follows_the_display_refresh_only_when_every_display_would() {
        let enabled = |adapter| {
            refresh_pacing(&PacingFacts {
                min_update_interval: Some(true),
                remote_session: Some(false),
                adapter,
                uniform_dpi: Some(true),
            })
        };
        for vendor_id in [None, Some(0x10DE), Some(0x1002), Some(0x8086), Some(0x1414)] {
            for software in answers() {
                let mut displays = Vec::new();
                for hdr in answers() {
                    for drives_monitor in answers() {
                        displays.push(scap_direct3d::AdapterFacts {
                            vendor_id,
                            software,
                            drives_monitor,
                            hdr,
                        });
                    }
                }
                for a in &displays {
                    assert_eq!(every_display(&[*a]), *a);
                    for b in &displays {
                        assert_eq!(
                            enabled(every_display(&[*a, *b])).is_ok(),
                            enabled(*a).is_ok() && enabled(*b).is_ok(),
                            "{a:?} beside {b:?}"
                        );
                    }
                }
            }
        }

        let sdr = scap_direct3d::AdapterFacts {
            vendor_id: Some(0x10DE),
            software: Some(false),
            drives_monitor: Some(true),
            hdr: Some(false),
        };
        let hdr = scap_direct3d::AdapterFacts {
            hdr: Some(true),
            ..sdr
        };
        let other_adapter = scap_direct3d::AdapterFacts {
            drives_monitor: Some(false),
            ..sdr
        };
        let unanswered = scap_direct3d::AdapterFacts { hdr: None, ..sdr };
        assert_eq!(enabled(every_display(&[sdr, sdr])), Ok(()));
        assert_eq!(
            enabled(every_display(&[sdr, hdr])),
            Err(KeptPacing::HdrDisplay)
        );
        assert_eq!(
            enabled(every_display(&[sdr, other_adapter])),
            Err(KeptPacing::DisplayOnOtherAdapter)
        );
        assert_eq!(
            enabled(every_display(&[sdr, unanswered])),
            Err(KeptPacing::Unknown)
        );
        assert_eq!(enabled(every_display(&[])), Err(KeptPacing::Unknown));
    }

    /// Present times from a variable-refresh display under a game: the next
    /// frame arrives anywhere between the display's fastest refresh and
    /// `slowest_hz`, drifting, or in bursts.
    fn variable_refresh(seed: u64, pattern: u32, slowest_hz: f64, fastest_hz: f64) -> Vec<f64> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut uniform = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let (shortest, longest) = (1.0 / fastest_hz, 1.0 / slowest_hz);
        let mut rate = fastest_hz;
        let mut t = 0.0;
        let mut presents = Vec::new();
        while t < 20.0 {
            t += match pattern {
                0 => shortest + (longest - shortest) * uniform(),
                1 => {
                    rate = (rate + 16.0 * uniform() - 8.0).clamp(slowest_hz, fastest_hz);
                    1.0 / rate
                }
                _ => {
                    if uniform() < 0.7 {
                        shortest
                    } else {
                        shortest + (3.0 * longest - shortest) * uniform()
                    }
                }
            };
            presents.push(t);
        }
        presents
    }

    fn admitted(presents: &[f64], interval: f64, mut gate: FrameCadenceGate) -> usize {
        let mut last: Option<f64> = None;
        let mut count = 0;
        for &t in presents {
            if last.is_some_and(|last| t - last < interval) {
                continue;
            }
            last = Some(t);
            if gate.admit(1_000_000_000 + (t * 1e7).round() as i64) {
                count += 1;
            }
        }
        count
    }

    #[test]
    fn variable_refresh_never_admits_fewer_than_main_or_more_than_the_frame_rate() {
        for (fps, refresh_hz) in [
            (24u32, 60.0),
            (25, 50.0),
            (30, 60.0),
            (60, 60.0),
            (30, 64.0),
            (60, 64.0),
            (30, 90.0),
            (45, 90.0),
            (50, 100.0),
            (30, 120.0),
            (40, 120.0),
            (60, 120.0),
            (30, 144.0),
            (48, 144.0),
            (72, 144.0),
            (30, 240.0),
            (60, 240.0),
            (80, 240.0),
        ] {
            let nominal = (1e7 / f64::from(fps)).round() as i64;
            for window in [false, true] {
                let paced_interval = paced(fps, refresh_hz, window);
                let (interval, gate): (f64, fn(i64) -> FrameCadenceGate) =
                    match refresh_measured(fps, refresh_hz, paced_interval) {
                        Ok(()) => (
                            paced_interval.as_secs_f64(),
                            FrameCadenceGate::nearest_deadline,
                        ),
                        Err(_) => (1.0 / f64::from(fps), FrameCadenceGate::new),
                    };
                for slowest_hz in [20.0, 30.0, 48.0] {
                    for pattern in 0..3 {
                        for seed in 0..20 {
                            let presents = variable_refresh(seed, pattern, slowest_hz, refresh_hz);
                            let span = presents.last().unwrap() - presents[0];
                            let main = admitted(
                                &presents,
                                1.0 / f64::from(fps),
                                FrameCadenceGate::new(nominal),
                            );
                            let head = admitted(&presents, interval, gate(nominal));
                            let case = format!(
                                "{fps} fps (window {window}) on {refresh_hz} Hz VRR down to {slowest_hz} Hz, pattern {pattern}, seed {seed}"
                            );
                            assert!(head >= main, "{case}: head {head} < main {main}");
                            assert!(
                                head as f64 <= f64::from(fps) * span + 2.0,
                                "{case}: head {head} in {span:.2} s"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn an_unknown_refresh_rate_keeps_half_a_frame() {
        assert_eq!(
            wgc_min_update_interval(30, 0.0),
            Duration::from_secs_f64(0.5 / 30.0)
        );
        assert_eq!(
            wgc_min_update_interval(0, f64::NAN),
            Duration::from_millis(500)
        );
    }
}

#[cfg(test)]
mod first_screen_frame_tests {
    use super::*;

    fn signal() -> (FirstScreenFrame, oneshot::Receiver<Result<(), String>>) {
        let (sender, receiver) = oneshot::channel();
        (
            FirstScreenFrame(Arc::new(Mutex::new(Some(sender)))),
            receiver,
        )
    }

    #[tokio::test]
    async fn accepted_frame_acknowledges_startup_once() {
        let (signal, receiver) = signal();
        signal.complete(Ok(()));
        signal.complete(Err("later close".into()));
        wait_for_first_screen_frame(receiver, Duration::from_millis(20))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn early_closed_source_cannot_become_ready_on_a_late_frame() {
        let (signal, receiver) = signal();
        signal.complete(Err("capture target lost".into()));
        signal.complete(Ok(()));
        let error = wait_for_first_screen_frame(receiver, Duration::from_millis(20))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("capture target lost"));
    }

    #[tokio::test]
    async fn no_accepted_screen_frame_is_a_startup_error() {
        let (_signal, receiver) = signal();
        let error = wait_for_first_screen_frame(receiver, Duration::from_millis(1))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no accepted frame"));
    }

    #[tokio::test]
    async fn dropped_capture_thread_is_not_startup_success() {
        let (signal, receiver) = signal();
        drop(signal);
        let error = wait_for_first_screen_frame(receiver, Duration::from_millis(20))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("closed before its first frame"));
    }
}
#[cfg(test)]
mod windows_screen_scale_tests {
    use super::*;
    use ::windows::Win32::Foundation::{E_NOINTERFACE, HMODULE};
    use ::windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP};
    use ::windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
    };
    use ::windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1};
    use std::time::Instant;

    fn create_device(selector: &str) -> ID3D11Device {
        let mut device = None;
        if selector == "warp" {
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )
                .expect("create WARP device");
            }
        } else {
            let adapter = if selector == "hardware" {
                cap_d3d_adapter::select_capture_adapter(None)
                    .expect("physical hardware adapter")
                    .adapter
            } else {
                let index = selector.parse::<u32>().expect(
                    "CAP_D3D11_SCALE_ADAPTER must be hardware, warp, or a DXGI adapter index",
                );
                let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1().unwrap() };
                unsafe { factory.EnumAdapters1(index).expect("DXGI adapter index") }
                    .cast()
                    .unwrap()
            };
            unsafe {
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )
                .expect("create device on specified adapter");
            }
        }
        let device = device.unwrap();
        let dxgi_device: IDXGIDevice = device.cast().unwrap();
        let desc = unsafe { dxgi_device.GetAdapter().unwrap().GetDesc().unwrap() };
        let length = desc.Description.iter().take_while(|&&c| c != 0).count();
        println!(
            "ADAPTER selector={selector} description={} vendor_id=0x{:04X} device_id=0x{:04X}",
            String::from_utf16_lossy(&desc.Description[..length]),
            desc.VendorId,
            desc.DeviceId,
        );
        device
    }

    fn selected_device() -> ID3D11Device {
        create_device(&std::env::var("CAP_D3D11_SCALE_ADAPTER").unwrap_or("hardware".into()))
    }

    struct CpuScaler {
        device: ID3D11Device,
        context: ::windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
        staging: ID3D11Texture2D,
        scaler: ffmpeg::software::scaling::Context,
        source_width: u32,
        source_height: u32,
        target_width: u32,
        target_height: u32,
        pixel_format: scap_direct3d::PixelFormat,
    }

    impl CpuScaler {
        fn new(
            device: ID3D11Device,
            source_width: u32,
            source_height: u32,
            target_width: u32,
            target_height: u32,
            pixel_format: scap_direct3d::PixelFormat,
        ) -> Self {
            let context = unsafe { device.GetImmediateContext().unwrap() };
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: source_width,
                Height: source_height,
                MipLevels: 1,
                ArraySize: 1,
                Format: pixel_format_dxgi(pixel_format),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging = None;
            unsafe {
                device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                    .unwrap();
            }
            let scaler = ffmpeg::software::scaling::Context::get(
                pixel_format_ffmpeg(pixel_format),
                source_width,
                source_height,
                pixel_format_ffmpeg(pixel_format),
                target_width,
                target_height,
                ffmpeg::software::scaling::Flags::BILINEAR,
            )
            .unwrap();
            Self {
                device,
                context,
                staging: staging.unwrap(),
                scaler,
                source_width,
                source_height,
                target_width,
                target_height,
                pixel_format,
            }
        }

        fn scale(&mut self, texture: &ID3D11Texture2D) -> ScreenFrame {
            unsafe {
                self.context.CopyResource(&self.staging, texture);
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.context
                    .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .unwrap();
            }
            let source_stride = mapped.RowPitch as usize;
            let source_row_length = self.source_width as usize * 4;
            let mut source_frame = ffmpeg::frame::Video::new(
                pixel_format_ffmpeg(self.pixel_format),
                self.source_width,
                self.source_height,
            );
            let source_ffmpeg_stride = source_frame.stride(0);
            let source_ffmpeg_data = source_frame.data_mut(0);
            for row in 0..self.source_height as usize {
                let source_start = row * source_stride;
                let destination_start = row * source_ffmpeg_stride;
                let copy_length = source_row_length
                    .min(source_ffmpeg_data.len().saturating_sub(destination_start));
                unsafe {
                    // SAFETY: Map keeps pData valid until the matching Unmap.
                    let source = std::slice::from_raw_parts(
                        (mapped.pData as *const u8).add(source_start),
                        copy_length,
                    );
                    source_ffmpeg_data[destination_start..destination_start + copy_length]
                        .copy_from_slice(source);
                }
            }
            unsafe {
                self.context.Unmap(&self.staging, 0);
            }

            let mut output_frame = ffmpeg::frame::Video::new(
                pixel_format_ffmpeg(self.pixel_format),
                self.target_width,
                self.target_height,
            );
            self.scaler.run(&source_frame, &mut output_frame).unwrap();
            let row_length = self.target_width as usize * 4;
            let mut pixel_data = vec![0; row_length * self.target_height as usize];
            let output_stride = output_frame.stride(0);
            let output_data = output_frame.data(0);
            for row in 0..self.target_height as usize {
                let source_start = row * output_stride;
                let destination_start = row * row_length;
                pixel_data[destination_start..destination_start + row_length]
                    .copy_from_slice(&output_data[source_start..source_start + row_length]);
            }

            let texture_desc = D3D11_TEXTURE2D_DESC {
                Width: self.target_width,
                Height: self.target_height,
                MipLevels: 1,
                ArraySize: 1,
                Format: pixel_format_dxgi(self.pixel_format),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: pixel_data.as_ptr().cast(),
                SysMemPitch: row_length as u32,
                SysMemSlicePitch: 0,
            };
            let mut output_texture = None;
            unsafe {
                self.device
                    .CreateTexture2D(&texture_desc, Some(&data), Some(&mut output_texture))
                    .unwrap();
            }
            ScreenFrame::Scaled(ScaledScreenFrame {
                texture: Arc::new(output_texture.unwrap()),
                pixel_data: Some(pixel_data),
                readback: None,
                width: self.target_width,
                height: self.target_height,
                pixel_format: self.pixel_format,
            })
        }
    }

    fn create_source_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        pixel_format: scap_direct3d::PixelFormat,
        solid: Option<[u8; 4]>,
    ) -> ID3D11Texture2D {
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        for y in 0..height {
            for x in 0..width {
                let index = (y as usize * width as usize + x as usize) * 4;
                let rgba = solid.unwrap_or([
                    (x * 255 / (width - 1)) as u8,
                    (y * 255 / (height - 1)) as u8,
                    ((x + y) * 255 / (width + height - 2)) as u8,
                    255,
                ]);
                let channels = match pixel_format {
                    scap_direct3d::PixelFormat::R8G8B8A8Unorm => rgba,
                    scap_direct3d::PixelFormat::B8G8R8A8Unorm => {
                        [rgba[2], rgba[1], rgba[0], rgba[3]]
                    }
                };
                pixels[index..index + 4].copy_from_slice(&channels);
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: pixel_format_dxgi(pixel_format),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        unsafe {
            device
                .CreateTexture2D(&desc, Some(&data), Some(&mut texture))
                .unwrap();
        }
        texture.unwrap()
    }

    fn run_scenario(
        device: &ID3D11Device,
        source: (u32, u32),
        target: (u32, u32),
        pixel_format: scap_direct3d::PixelFormat,
        solid: Option<[u8; 4]>,
        benchmark: bool,
    ) {
        ffmpeg::init().unwrap();
        let mut video_scaler = D3D11VideoScaler::new(
            device.clone(),
            source.0,
            source.1,
            target.0,
            target.1,
            pixel_format,
        )
        .unwrap_or_else(|error| {
            panic!(
                "D3D11 video scaling unavailable: {error:?}. WARP does not expose ID3D11VideoDevice; pixel parity and video-processor benchmarks require a supporting hardware adapter."
            )
        });
        let source_texture = create_source_texture(device, source.0, source.1, pixel_format, solid);
        let mut cpu_scaler = CpuScaler::new(
            device.clone(),
            source.0,
            source.1,
            target.0,
            target.1,
            pixel_format,
        );

        let cpu_output = cpu_scaler.scale(&source_texture).as_ffmpeg().unwrap();
        let gpu_output = ScreenFrame::Scaled(video_scaler.scale_frame(&source_texture).unwrap())
            .as_ffmpeg()
            .unwrap();
        let mut max_error = 0u8;
        let mut total_error = 0u64;
        let mut compared_channels = 0u64;
        let mut channel_max = [0u8; 4];
        let mut channel_total = [0u64; 4];
        let row_length = target.0 as usize * 4;
        for row in 0..target.1 as usize {
            let cpu_start = row * cpu_output.stride(0);
            let gpu_start = row * gpu_output.stride(0);
            let cpu_row = &cpu_output.data(0)[cpu_start..cpu_start + row_length];
            let gpu_row = &gpu_output.data(0)[gpu_start..gpu_start + row_length];
            for (index, (cpu, gpu)) in cpu_row.iter().zip(gpu_row).enumerate() {
                let error = cpu.abs_diff(*gpu);
                max_error = max_error.max(error);
                total_error += error as u64;
                compared_channels += 1;
                channel_max[index % 4] = channel_max[index % 4].max(error);
                channel_total[index % 4] += error as u64;
            }
        }
        let mean_error = total_error as f64 / compared_channels as f64;
        let channel_mean = channel_total.map(|total| total as f64 / (target.0 * target.1) as f64);
        println!(
            "PIXELS {:?} solid={solid:?} {}x{} -> {}x{} max delta {} mean delta {:.6}; channel max {:?} mean {:.6?}",
            pixel_format,
            source.0,
            source.1,
            target.0,
            target.1,
            max_error,
            mean_error,
            channel_max,
            channel_mean,
        );
        assert!(mean_error <= 4.0 && max_error <= 20);

        if !benchmark {
            return;
        }
        for _ in 0..3 {
            std::hint::black_box(cpu_scaler.scale(&source_texture));
            let scaled = ScreenFrame::Scaled(video_scaler.scale_frame(&source_texture).unwrap());
            std::hint::black_box(scaled.as_ffmpeg().unwrap());
        }
        let mut scale_samples = Vec::new();
        let mut software_samples = Vec::new();
        let mut cpu_samples = Vec::new();
        for _ in 0..3 {
            let started = Instant::now();
            for _ in 0..12 {
                std::hint::black_box(video_scaler.scale_frame(&source_texture).unwrap());
            }
            std::hint::black_box(
                video_scaler
                    .readback
                    .read(&video_scaler.targets[0].texture)
                    .unwrap(),
            );
            scale_samples.push(started.elapsed().as_secs_f64() * 1000.0 / 12.0);

            let started = Instant::now();
            for _ in 0..12 {
                let scaled =
                    ScreenFrame::Scaled(video_scaler.scale_frame(&source_texture).unwrap());
                std::hint::black_box(scaled.as_ffmpeg().unwrap());
            }
            software_samples.push(started.elapsed().as_secs_f64() * 1000.0 / 12.0);

            let started = Instant::now();
            for _ in 0..12 {
                std::hint::black_box(cpu_scaler.scale(&source_texture));
            }
            cpu_samples.push(started.elapsed().as_secs_f64() * 1000.0 / 12.0);
        }
        scale_samples.sort_by(f64::total_cmp);
        software_samples.sort_by(f64::total_cmp);
        cpu_samples.sort_by(f64::total_cmp);
        println!(
            "D3D11 {}x{} -> {}x{} scale median {:.3} ms/frame (runs {:.3}, {:.3}, {:.3}); software-output median {:.3} ms/frame (runs {:.3}, {:.3}, {:.3})",
            source.0,
            source.1,
            target.0,
            target.1,
            scale_samples[1],
            scale_samples[0],
            scale_samples[1],
            scale_samples[2],
            software_samples[1],
            software_samples[0],
            software_samples[1],
            software_samples[2]
        );
        println!(
            "CPU {}x{} -> {}x{} median {:.3} ms/frame (runs {:.3}, {:.3}, {:.3}); output textures created {}",
            source.0,
            source.1,
            target.0,
            target.1,
            cpu_samples[1],
            cpu_samples[0],
            cpu_samples[1],
            cpu_samples[2],
            video_scaler.targets_created,
        );
        assert_eq!(video_scaler.targets_created, D3D11_SCALE_TARGET_POOL_SIZE);
    }

    #[test]
    #[ignore = "requires a video-capable adapter; CAP_D3D11_SCALE_ADAPTER=hardware|warp|<DXGI index>"]
    fn d3d11_scale_pixel_parity() {
        let device = selected_device();
        for format in [
            scap_direct3d::PixelFormat::R8G8B8A8Unorm,
            scap_direct3d::PixelFormat::B8G8R8A8Unorm,
        ] {
            run_scenario(&device, (1920, 1080), (1280, 720), format, None, false);
            run_scenario(&device, (3840, 2160), (1920, 1080), format, None, false);
            run_scenario(&device, (638, 358), (318, 178), format, None, false);
            for color in [
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [128, 128, 128, 255],
            ] {
                run_scenario(&device, (64, 48), (32, 24), format, Some(color), false);
            }
        }
    }

    #[test]
    fn d3d11_scale_warp_reports_unsupported_video_processing() {
        let device = create_device("warp");
        let result = D3D11VideoScaler::new(
            device.clone(),
            64,
            48,
            32,
            24,
            scap_direct3d::PixelFormat::R8G8B8A8Unorm,
        );
        let Err(error) = result else {
            panic!("WARP unexpectedly supports ID3D11VideoDevice");
        };
        println!("WARP video processor unsupported: {error:?}; CPU fallback required");
        assert_eq!(error.code(), E_NOINTERFACE);
        for format in [
            scap_direct3d::PixelFormat::R8G8B8A8Unorm,
            scap_direct3d::PixelFormat::B8G8R8A8Unorm,
        ] {
            let source = create_source_texture(&device, 64, 48, format, Some([255, 0, 0, 255]));
            let mut cpu_scaler = CpuScaler::new(device.clone(), 64, 48, 32, 24, format);
            let frame = cpu_scaler.scale(&source).as_ffmpeg().unwrap();
            let expected = match format {
                scap_direct3d::PixelFormat::R8G8B8A8Unorm => [255, 0, 0, 255],
                scap_direct3d::PixelFormat::B8G8R8A8Unorm => [0, 0, 255, 255],
            };
            for row in 0..24 {
                let start = row * frame.stride(0);
                assert!(
                    frame.data(0)[start..start + 32 * 4]
                        .chunks_exact(4)
                        .all(|pixel| pixel == expected)
                );
            }
            println!("WARP CPU scaler {format:?} 64x48 -> 32x24: solid red preserved");
        }
    }

    #[test]
    #[ignore = "requires a video-capable adapter; CAP_D3D11_SCALE_ADAPTER=hardware|<DXGI index>"]
    fn d3d11_scale_pool_reuses_targets_without_allocating() {
        let device = selected_device();
        let format = scap_direct3d::PixelFormat::R8G8B8A8Unorm;
        let source = create_source_texture(&device, 64, 48, format, None);
        let mut scaler = D3D11VideoScaler::new(device, 64, 48, 32, 24, format).unwrap();
        for index in 0..120 {
            let frame = scaler.scale_frame(&source).unwrap();
            assert!(Arc::ptr_eq(
                &frame.texture,
                &scaler.targets[index % D3D11_SCALE_TARGET_POOL_SIZE].texture,
            ));
            drop(frame);
        }
        println!(
            "POOL 120 promptly dropped frames: {} output textures created",
            scaler.targets_created
        );
        assert_eq!(scaler.targets_created, D3D11_SCALE_TARGET_POOL_SIZE);
    }

    #[test]
    #[ignore = "requires a video-capable adapter; CAP_D3D11_SCALE_ADAPTER=hardware|<DXGI index>"]
    fn d3d11_scale_pool_preserves_in_flight_frames() {
        let device = selected_device();
        let format = scap_direct3d::PixelFormat::R8G8B8A8Unorm;
        let mut scaler = D3D11VideoScaler::new(device.clone(), 64, 48, 32, 24, format).unwrap();
        let mut held = Vec::new();
        let mut expected = Vec::new();
        for color in [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]] {
            let source = create_source_texture(&device, 64, 48, format, Some(color));
            let frame = scaler.scale_frame(&source).unwrap();
            expected.push(scaler.readback.read(&frame.texture).unwrap());
            held.push(frame);
        }
        let source = create_source_texture(&device, 64, 48, format, Some([255; 4]));
        for _ in 0..12 {
            let overflow = scaler.scale_frame(&source).unwrap();
            assert!(
                held.iter()
                    .all(|frame| !Arc::ptr_eq(&frame.texture, &overflow.texture))
            );
            drop(overflow);
        }
        assert_eq!(scaler.targets_created, D3D11_SCALE_TARGET_POOL_SIZE + 12);
        for (frame, pixels) in held.iter().zip(&expected) {
            assert_eq!(&scaler.readback.read(&frame.texture).unwrap(), pixels);
        }
        let released = held.remove(1);
        let released_pointer = Arc::as_ptr(&released.texture);
        drop(released);
        let reused = scaler.scale_frame(&source).unwrap();
        assert_eq!(Arc::as_ptr(&reused.texture), released_pointer);
        assert_eq!(scaler.targets_created, D3D11_SCALE_TARGET_POOL_SIZE + 12);
        println!("POOL held frames preserved through 12 overflows; released slot reused");
        drop(scaler);
        let frame = ScreenFrame::Scaled(held.remove(0));
        let pixels = frame.as_ffmpeg().unwrap();
        assert_eq!(&pixels.data(0)[..32 * 4], &expected[0][..32 * 4]);
    }

    #[test]
    #[ignore = "requires a video-capable adapter; CAP_D3D11_SCALE_ADAPTER=hardware|warp|<DXGI index>"]
    fn run_windows_screen_scale_benchmark() {
        let device = selected_device();
        let format = scap_direct3d::PixelFormat::R8G8B8A8Unorm;
        run_scenario(&device, (1920, 1080), (1280, 720), format, None, true);
        run_scenario(&device, (3840, 2160), (1920, 1080), format, None, true);
    }
}

#[cfg(test)]
mod capture_target_tests {
    use super::*;
    use scap_targets::bounds::{PhysicalPosition, PhysicalSize};

    fn bounds() -> CropBounds {
        CropBounds::new(
            PhysicalPosition::new(120.0, 80.0),
            PhysicalSize::new(640.0, 480.0),
        )
    }

    #[test]
    fn a_display_target_keeps_its_crop() {
        let kept = crop_for_target(None, Some(bounds())).expect("crop kept");
        assert_eq!(kept.position().x(), 120.0);
        assert_eq!(kept.size().width(), 640.0);
        assert!(crop_for_target(None, None).is_none());
    }

    #[test]
    fn a_window_recording_is_sized_to_its_capture_item_floored_to_even() {
        let size = even_capture_size(801, 601).expect("size");
        assert_eq!((size.width(), size.height()), (800.0, 600.0));
        let size = even_capture_size(786, 593).expect("size");
        assert_eq!((size.width(), size.height()), (786.0, 592.0));
        assert!(even_capture_size(1, 600).is_none());
        assert!(even_capture_size(-4, 600).is_none());
    }

    #[test]
    fn a_window_target_captures_the_window_rather_than_a_crop_of_the_display() {
        let window: WindowId = "1234".parse().unwrap();
        assert!(crop_for_target(Some(&window), Some(bounds())).is_none());
    }
}

#[cfg(test)]
mod frame_scaler_tests {
    use super::*;
    use ::windows::{
        Win32::{
            Foundation::HMODULE,
            Graphics::{
                Direct3D::D3D_DRIVER_TYPE_WARP,
                Direct3D11::{
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
                },
            },
        },
        core::{IUnknown, Interface},
    };

    fn warp_device() -> ID3D11Device {
        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        }
        .expect("create WARP device");
        device.expect("WARP device")
    }

    #[test]
    fn scaled_frames_are_created_on_the_recreated_device() {
        let recreated = warp_device();
        let scaler = Arc::new(Mutex::new(WindowsFrameScaler::new(
            64,
            36,
            Direct3DCapture::PIXEL_FORMAT,
            warp_device(),
        )));
        scaler.lock().unwrap().replace_device(recreated.clone());

        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let item = Display::primary()
            .raw_handle()
            .try_as_capture_item()
            .expect("display capture item");
        let mut capturer = scap_direct3d::Capturer::new(
            item,
            scap_direct3d::Settings {
                is_border_required: Some(false),
                is_cursor_capture_enabled: Some(false),
                pixel_format: Direct3DCapture::PIXEL_FORMAT,
                ..Default::default()
            },
            {
                let scaler = scaler.clone();
                move |frame| {
                    let scaled = scaler.lock().unwrap().scale_frame(&frame).map(|scaled| {
                        let device = unsafe { scaled.texture().GetDevice() };
                        (scaled.width(), scaled.height(), device)
                    });
                    let _ = tx.try_send(scaled);
                    Ok(())
                }
            },
            || Ok(()),
            Some(recreated.clone()),
        )
        .expect("create capturer");
        capturer.start().expect("start capture");
        let scaled = rx.recv_timeout(Duration::from_secs(10));
        capturer.stop().expect("stop capture");

        let (width, height, device) = scaled
            .expect("a captured frame")
            .expect("the frame is scaled after the device is recreated");
        assert_eq!((width, height), (64, 36));
        assert_eq!(
            device
                .expect("scaled texture device")
                .cast::<IUnknown>()
                .unwrap(),
            recreated.cast::<IUnknown>().unwrap()
        );
    }
}
