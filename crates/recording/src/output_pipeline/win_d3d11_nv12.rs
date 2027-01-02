//! Converts captured screens to BT.709 limited-range NV12 at the recorded size
//! on the capture's own D3D11 device, in textures the hardware encoder reads.

use std::mem::ManuallyDrop;

use cap_enc_ffmpeg::d3d11_hw::D3D11HwFrames;
use cap_media_info::{Pixel, VideoInfo, ensure_even};
use tracing::{info, warn};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, E_NOTIMPL, RECT},
        Graphics::{
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_TEX2D_VPIV,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
                D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
                D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
                D3D11_VPIV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device,
                ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext1, ID3D11VideoDevice,
                ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
                ID3D11VideoProcessorInputView,
            },
            Dxgi::Common::{
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
            },
        },
    },
    core::{Error, Interface, Result},
};

use crate::screen_capture::ScreenFrame;

const MAX_CONSECUTIVE_FAILURES: u32 = 3;

fn zero_copy_disabled() -> bool {
    std::env::var("CAP_RECORD_DISABLE_ZERO_COPY")
        .is_ok_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

/// Turns captured screens into frames for the encoder, on the GPU while that
/// works and through system memory otherwise.
#[derive(Default)]
pub(super) struct ScreenConverter {
    gpu: Option<GpuConverter>,
    failures: u32,
}

impl ScreenConverter {
    pub(super) fn new(
        device: Option<&ID3D11Device>,
        input: VideoInfo,
        output_size: Option<(u32, u32)>,
    ) -> Self {
        let (width, height) = output_size.unwrap_or((input.width, input.height));
        let gpu = device.filter(|_| !zero_copy_disabled()).and_then(|device| {
            GpuConverter::new(device, input, ensure_even(width), ensure_even(height))
                .inspect_err(|error| info!(%error, "Screen frames cannot stay on the GPU"))
                .ok()
        });
        Self { gpu, failures: 0 }
    }

    pub(super) fn gpu_frames(&self) -> Option<D3D11HwFrames> {
        self.gpu.as_ref().map(|gpu| gpu.frames.clone())
    }

    pub(super) fn convert(&mut self, frame: &ScreenFrame) -> Result<ffmpeg::frame::Video> {
        if let Some(gpu) = &self.gpu {
            match gpu.convert(frame.texture()) {
                Ok(converted) => {
                    self.failures = 0;
                    return Ok(converted);
                }
                Err(error) => {
                    self.failures += 1;
                    warn!(%error, failures = self.failures, "GPU screen conversion failed");
                    if self.failures == MAX_CONSECUTIVE_FAILURES {
                        warn!("Screen frames go through system memory from now on");
                        self.gpu = None;
                    }
                }
            }
        }
        frame.as_ffmpeg()
    }
}

struct GpuConverter {
    frames: D3D11HwFrames,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    /// Captured textures are not always valid processor input, so each is
    /// copied here first.
    input: ID3D11Texture2D,
    input_desc: D3D11_TEXTURE2D_DESC,
    input_view: ID3D11VideoProcessorInputView,
}

impl GpuConverter {
    fn new(device: &ID3D11Device, input: VideoInfo, width: u32, height: u32) -> Result<Self> {
        // Drivers can offer `ID3D11VideoDevice` without this flag, which
        // `create_d3d_device` leaves out when the adapter may be a virtual
        // display that crashes on video work.
        let flags = unsafe { device.GetCreationFlags() };
        if flags & D3D11_CREATE_DEVICE_VIDEO_SUPPORT.0 == 0 {
            return Err(E_NOTIMPL.into());
        }
        let frames = D3D11HwFrames::new(device, width, height).map_err(ffmpeg_error)?;

        let context = unsafe { device.GetImmediateContext() }?;
        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_context: ID3D11VideoContext1 = context.cast()?;

        let rate = DXGI_RATIONAL {
            Numerator: input.frame_rate.numerator().max(1) as u32,
            Denominator: input.frame_rate.denominator().max(1) as u32,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.width,
            InputHeight: input.height,
            OutputFrameRate: rate,
            OutputWidth: width,
            OutputHeight: height,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content) }?;
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0) }?;
        let rect = |width: u32, height: u32| RECT {
            right: width as i32,
            bottom: height as i32,
            ..Default::default()
        };
        let (source, target) = (rect(input.width, input.height), rect(width, height));
        unsafe {
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            video_context.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            video_context.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            video_context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&source));
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&target));
            video_context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&target));
        }

        let input_desc = D3D11_TEXTURE2D_DESC {
            Width: input.width,
            Height: input.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: match input.pixel_format {
                Pixel::RGBA => DXGI_FORMAT_R8G8B8A8_UNORM,
                Pixel::BGRA => DXGI_FORMAT_B8G8R8A8_UNORM,
                _ => return Err(E_INVALIDARG.into()),
            },
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let input =
            created(|texture| unsafe { device.CreateTexture2D(&input_desc, None, Some(texture)) })?;
        let view = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV::default(),
            },
        };
        let input_view = created(|out| unsafe {
            video_device.CreateVideoProcessorInputView(&input, &enumerator, &view, Some(out))
        })?;

        Ok(Self {
            frames,
            device: device.clone(),
            context,
            video_device,
            video_context,
            enumerator,
            processor,
            input,
            input_desc,
            input_view,
        })
    }

    fn convert(&self, texture: &ID3D11Texture2D) -> Result<ffmpeg::frame::Video> {
        // `CopyResource` silently drops a copy between devices, which is what
        // capture hands over once it has replaced a lost one, or sizes.
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        if unsafe { texture.GetDevice() }? != self.device
            || (desc.Width, desc.Height, desc.Format)
                != (
                    self.input_desc.Width,
                    self.input_desc.Height,
                    self.input_desc.Format,
                )
        {
            return Err(E_INVALIDARG.into());
        }

        let frame = self.frames.frame().map_err(ffmpeg_error)?;
        let output = D3D11HwFrames::texture(&frame).ok_or(Error::from(E_FAIL))?;
        let view = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        let output_view = created(|out| unsafe {
            self.video_device.CreateVideoProcessorOutputView(
                output,
                &self.enumerator,
                &view,
                Some(out),
            )
        })?;
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
            ..Default::default()
        };
        unsafe {
            self.context.CopyResource(&self.input, texture);
            let converted = self.video_context.VideoProcessorBlt(
                &self.processor,
                &output_view,
                0,
                std::slice::from_ref(&stream),
            );
            ManuallyDrop::drop(&mut stream.pInputSurface);
            converted?;
            // The capture reuses its texture as soon as this returns.
            self.context.Flush();
        }
        Ok(frame)
    }
}

fn created<T>(create: impl FnOnce(&mut Option<T>) -> Result<()>) -> Result<T> {
    let mut value = None;
    create(&mut value)?;
    value.ok_or(Error::from(E_FAIL))
}

fn ffmpeg_error(error: ffmpeg::Error) -> Error {
    Error::new(E_FAIL, error.to_string())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use cap_enc_ffmpeg::download_hw_frame;
    use windows::Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_WARP,
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA,
                D3D11CreateDevice,
            },
        },
    };

    fn solid(device: &ID3D11Device, width: u32, height: u32, rgba: [u8; 4]) -> ID3D11Texture2D {
        let pixels = rgba.repeat((width * height) as usize);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        created(|texture| unsafe { device.CreateTexture2D(&desc, Some(&data), Some(texture)) })
            .unwrap()
    }

    fn converter(output: (u32, u32)) -> Option<GpuConverter> {
        let device = crate::capture_pipeline::create_d3d_device().ok()?;
        let input = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Rgba, 320, 180, 60);
        GpuConverter::new(&device, input, output.0, output.1).ok()
    }

    /// A white frame on the GPU, where the machine can convert one.
    pub(crate) fn white_gpu_frame() -> Option<ffmpeg::frame::Video> {
        let gpu = converter((320, 180))?;
        let white = solid(&gpu.device, 320, 180, [255; 4]);
        Some(gpu.convert(&white).unwrap())
    }

    #[test]
    fn converts_to_scaled_bt709_limited_range_nv12() {
        let Some(gpu) = converter((160, 90)) else {
            return;
        };
        for ([r, g, b], yuv) in [
            ([0, 0, 0], [16, 128, 128]),
            ([255, 255, 255], [235, 128, 128]),
            ([255, 0, 0], [63, 102, 240]),
            ([0, 255, 0], [173, 42, 26]),
            ([0, 0, 255], [32, 240, 118]),
            ([128, 128, 128], [126, 128, 128]),
        ] {
            let source = solid(&gpu.device, 320, 180, [r, g, b, 255]);
            let nv12 = download_hw_frame(&gpu.convert(&source).unwrap()).unwrap();
            assert_eq!((nv12.width(), nv12.height()), (160, 90));
            let chroma = 22 * nv12.stride(1) + 80;
            let got = [
                nv12.data(0)[45 * nv12.stride(0) + 80],
                nv12.data(1)[chroma],
                nv12.data(1)[chroma + 1],
            ];
            assert!(
                got.iter().zip(yuv).all(|(a, b)| a.abs_diff(b) <= 2),
                "({r}, {g}, {b}): got {got:?}, expected {yuv:?}"
            );
        }
    }

    #[test]
    fn reuses_a_texture_only_once_its_frame_is_gone() {
        let Some(gpu) = converter((320, 180)) else {
            return;
        };
        let source = solid(&gpu.device, 320, 180, [40, 80, 120, 255]);
        let texture = |frame: &_| D3D11HwFrames::texture(frame).unwrap().as_raw();

        let first = gpu.convert(&source).unwrap();
        let held = texture(&first);
        assert_ne!(texture(&gpu.convert(&source).unwrap()), held);
        drop(first);
        assert_eq!(texture(&gpu.convert(&source).unwrap()), held);
    }

    #[test]
    fn rejects_textures_it_cannot_copy() {
        let Some(gpu) = converter((320, 180)) else {
            return;
        };
        let other = crate::capture_pipeline::create_d3d_device().unwrap();
        assert!(gpu.convert(&solid(&other, 320, 180, [0; 4])).is_err());
        assert!(gpu.convert(&solid(&gpu.device, 160, 90, [0; 4])).is_err());
    }

    #[test]
    fn rejects_a_device_created_without_video_support() {
        let device: ID3D11Device = created(|device| unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(device),
                None,
                None,
            )
        })
        .unwrap();
        let input = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Rgba, 128, 128, 60);
        let error = GpuConverter::new(&device, input, 128, 128).err().unwrap();
        assert_eq!(error.code(), E_NOTIMPL);
    }
}
