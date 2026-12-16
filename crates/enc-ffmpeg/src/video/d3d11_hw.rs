//! Direct3D 11 hardware-frame input for Windows FFmpeg H.264 encoders.
//!
//! Windows Graphics Capture (`scap-direct3d`) delivers screen frames as
//! GPU-resident `ID3D11Texture2D` surfaces (RGBA/BGRA). Feeding them to FFmpeg
//! encoders as software `AVFrame`s forces a full-resolution GPU-to-CPU staging
//! copy + synchronous `Map` stall, a CPU copy into an `AVFrame`, CPU scaling
//! and RGB-to-YUV conversion, and a CPU-to-GPU upload back to the hardware
//! encoder.
//!
//! Wrapping the capture `ID3D11Device` in FFmpeg's `AV_HWDEVICE_TYPE_D3D11VA`
//! context (and deriving `AV_HWDEVICE_TYPE_QSV` for Intel Quick Sync) lets a
//! single D3D11 `ID3D11VideoProcessor` blit scale and convert RGBA/BGRA to
//! BT.709 limited-range NV12 directly into the encoder's GPU surface pool —
//! zero CPU pixel work and zero PCIe roundtrips.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr::null_mut;
use std::sync::Mutex;

use ffmpeg::sys::{
    AV_HWFRAME_MAP_OVERWRITE, AV_HWFRAME_MAP_WRITE, AVBufferRef, AVCodecContext, AVColorPrimaries,
    AVColorRange, AVColorSpace, AVColorTransferCharacteristic, AVHWDeviceContext, AVHWDeviceType,
    AVHWFramesContext, AVPixelFormat, av_buffer_ref, av_buffer_unref, av_hwdevice_ctx_alloc,
    av_hwdevice_ctx_create_derived, av_hwdevice_ctx_init, av_hwframe_ctx_alloc,
    av_hwframe_ctx_init, av_hwframe_get_buffer, av_hwframe_map, av_hwframe_transfer_data,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_DECODER, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_TEX2D_ARRAY_VPOV, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_VIDEO_COLOR, D3D11_VIDEO_COLOR_0, D3D11_VIDEO_COLOR_RGBA,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_COLOR_SPACE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, D3D11_VPOV_DIMENSION_TEXTURE2DARRAY, ID3D11Device,
    ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D, ID3D11VideoContext,
    ID3D11VideoContext1, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::core::Interface;

/// Mirror of `AVD3D11VADeviceContext` from FFmpeg 7.1 `libavutil/hwcontext_d3d11va.h`.
#[repr(C)]
struct AvD3d11vaDeviceContext {
    device: *mut c_void,
    device_context: *mut c_void,
    video_device: *mut c_void,
    video_context: *mut c_void,
    lock: Option<unsafe extern "C" fn(*mut c_void)>,
    unlock: Option<unsafe extern "C" fn(*mut c_void)>,
    lock_ctx: *mut c_void,
}

/// Mirror of `AVD3D11VAFramesContext` from FFmpeg 7.1 `libavutil/hwcontext_d3d11va.h`.
#[repr(C)]
struct AvD3d11vaFramesContext {
    texture: *mut c_void,
    bind_flags: u32,
    misc_flags: u32,
    texture_infos: *mut c_void,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum D3D11HwTarget {
    /// Direct `AV_PIX_FMT_D3D11` input (`h264_nvenc`, `h264_amf`).
    DirectD3D11,
    /// `AV_PIX_FMT_QSV` derived from `AV_HWDEVICE_TYPE_D3D11VA` (`h264_qsv`).
    DerivedQsv,
}

impl D3D11HwTarget {
    pub fn for_codec(codec_name: &str) -> Option<Self> {
        match codec_name {
            "h264_nvenc" | "h264_amf" => Some(Self::DirectD3D11),
            "h264_qsv" => Some(Self::DerivedQsv),
            _ => None,
        }
    }

    pub fn encoder_pixel_format(self) -> ffmpeg::format::Pixel {
        match self {
            Self::DirectD3D11 => ffmpeg::format::Pixel::D3D11,
            Self::DerivedQsv => ffmpeg::format::Pixel::QSV,
        }
    }

    fn initial_pool_size(self) -> i32 {
        match self {
            // NVENC/AMF keep only a handful of reference/in-flight surfaces plus
            // the converter->encoder queue and repeat-frame hold.
            Self::DirectD3D11 => 24,
            // QSV with look_ahead=0 (VDENC/VBR) needs only async_depth + refs + queue.
            Self::DerivedQsv => 24,
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum D3D11HwError {
    #[error("Failed to allocate D3D11VA hardware device context")]
    DeviceAllocation,
    #[error("Failed to initialize D3D11VA hardware device context: {0}")]
    DeviceInit(ffmpeg::Error),
    #[error("Failed to derive QSV hardware device context from D3D11VA: {0}")]
    QsvDeviceDerivation(ffmpeg::Error),
    #[error("Failed to allocate D3D11VA hardware frames context")]
    FramesAllocation,
    #[error("Failed to initialize D3D11VA hardware frames context: {0}")]
    FramesInit(ffmpeg::Error),
    #[error("Failed to derive QSV hardware frames context from D3D11VA: {0}")]
    QsvFramesDerivation(ffmpeg::Error),
    #[error("Direct3D11 video processor error: {0}")]
    VideoProcessor(windows::core::Error),
    #[error("Failed to allocate hardware frame from D3D11VA pool: {0}")]
    FrameAllocation(ffmpeg::Error),
    #[error("Failed to map D3D11VA frame to QSV surface: {0}")]
    QsvFrameMap(ffmpeg::Error),
    #[error("Hardware frame missing D3D11 texture pointer")]
    MissingTexture,
}

struct ProcessorState {
    input_width: u32,
    input_height: u32,
    input_format: DXGI_FORMAT,
    video_enum: ID3D11VideoProcessorEnumerator,
    video_processor: ID3D11VideoProcessor,
    /// Fallback input texture used only when a caller's texture cannot bind
    /// directly as a `ID3D11VideoProcessorInputView`.
    fallback_input_texture: Option<ID3D11Texture2D>,
    fallback_input_view: Option<ID3D11VideoProcessorInputView>,
    /// Cached output views keyed by `(texture_ptr, array_slice)`.
    output_views: HashMap<(usize, u32), ID3D11VideoProcessorOutputView>,
}

struct D3D11VideoConverter {
    d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    output_width: u32,
    output_height: u32,
    frame_rate: u32,
    state: Option<ProcessorState>,
}

// SAFETY: All accesses are serialized through the owning `Mutex<D3D11VideoConverter>`
// and D3D11 multithread protection + FFmpeg's D3D11VA context lock are enabled.
unsafe impl Send for D3D11VideoConverter {}

impl D3D11VideoConverter {
    fn new(
        d3d_device: ID3D11Device,
        output_width: u32,
        output_height: u32,
        frame_rate: u32,
    ) -> Result<Self, D3D11HwError> {
        let d3d_context =
            unsafe { d3d_device.GetImmediateContext() }.map_err(D3D11HwError::VideoProcessor)?;
        let video_device: ID3D11VideoDevice =
            d3d_device.cast().map_err(D3D11HwError::VideoProcessor)?;
        let video_context: ID3D11VideoContext =
            d3d_context.cast().map_err(D3D11HwError::VideoProcessor)?;

        Ok(Self {
            d3d_device,
            d3d_context,
            video_device,
            video_context,
            output_width,
            output_height,
            frame_rate: frame_rate.max(1),
            state: None,
        })
    }

    fn ensure_processor(
        &mut self,
        input_width: u32,
        input_height: u32,
        input_format: DXGI_FORMAT,
    ) -> Result<&mut ProcessorState, D3D11HwError> {
        let needs_rebuild = self.state.as_ref().is_none_or(|state| {
            state.input_width != input_width
                || state.input_height != input_height
                || state.input_format != input_format
        });

        if needs_rebuild {
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: self.frame_rate,
                    Denominator: 1,
                },
                InputWidth: input_width,
                InputHeight: input_height,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: self.frame_rate,
                    Denominator: 1,
                },
                OutputWidth: self.output_width,
                OutputHeight: self.output_height,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };

            let video_enum = unsafe { self.video_device.CreateVideoProcessorEnumerator(&desc) }
                .map_err(D3D11HwError::VideoProcessor)?;
            let video_processor = unsafe { self.video_device.CreateVideoProcessor(&video_enum, 0) }
                .map_err(D3D11HwError::VideoProcessor)?;

            // Configure exact sRGB full-range -> BT.709 limited-range YCbCr
            // conversion matching the software BT.709 encoder path.
            if let Ok(video_context1) = self.video_context.cast::<ID3D11VideoContext1>() {
                unsafe {
                    video_context1.VideoProcessorSetStreamColorSpace1(
                        &video_processor,
                        0,
                        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                    );
                    video_context1.VideoProcessorSetOutputColorSpace1(
                        &video_processor,
                        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                    );
                }
            } else {
                // Bit layout of D3D11_VIDEO_PROCESSOR_COLOR_SPACE:
                // bit 0: Usage (0 = playback)
                // bit 1: RGB_Range (0 = 0..255 full)
                // bit 2: YCbCr_Matrix (1 = BT.709)
                // bit 3: YCbCr_xvYCC (0 = conventional)
                // bits 4-5: Nominal_Range (1 = 16..235 studio, 2 = 0..255 full)
                let stream_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: (1 << 2) | (2 << 4),
                };
                let output_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: (1 << 2) | (1 << 4),
                };
                unsafe {
                    self.video_context.VideoProcessorSetStreamColorSpace(
                        &video_processor,
                        0,
                        &stream_cs,
                    );
                    self.video_context
                        .VideoProcessorSetOutputColorSpace(&video_processor, &output_cs);
                }
            }

            // Disable automatic image enhancements (denoising, edge enhancement,
            // auto contrast) so screen text stays crisp and deterministic.
            unsafe {
                self.video_context
                    .VideoProcessorSetStreamAutoProcessingMode(&video_processor, 0, false);
            }

            let src_rect = RECT {
                left: 0,
                top: 0,
                right: input_width as i32,
                bottom: input_height as i32,
            };
            let target_rect = RECT {
                left: 0,
                top: 0,
                right: self.output_width as i32,
                bottom: self.output_height as i32,
            };
            // Always set the output target rect and stream dest rect so
            // 16-pixel-padded hardware surfaces (e.g. 1920x1088 for 1080p QSV)
            // receive exact 0..output_width x 0..output_height pixels without
            // stretching into the alignment padding.
            let dest_rect =
                if input_width != self.output_width || input_height != self.output_height {
                    compute_dest_rect(
                        self.output_width as i32,
                        self.output_height as i32,
                        input_width as i32,
                        input_height as i32,
                    )
                } else {
                    target_rect
                };
            let bg = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    RGBA: D3D11_VIDEO_COLOR_RGBA {
                        R: 0.0,
                        G: 0.0,
                        B: 0.0,
                        A: 1.0,
                    },
                },
            };
            unsafe {
                self.video_context.VideoProcessorSetOutputBackgroundColor(
                    &video_processor,
                    false,
                    &bg,
                );
                self.video_context.VideoProcessorSetOutputTargetRect(
                    &video_processor,
                    true,
                    Some(&target_rect),
                );
                self.video_context.VideoProcessorSetStreamSourceRect(
                    &video_processor,
                    0,
                    true,
                    Some(&src_rect),
                );
                self.video_context.VideoProcessorSetStreamDestRect(
                    &video_processor,
                    0,
                    true,
                    Some(&dest_rect),
                );
            }

            self.state = Some(ProcessorState {
                input_width,
                input_height,
                input_format,
                video_enum,
                video_processor,
                fallback_input_texture: None,
                fallback_input_view: None,
                output_views: HashMap::new(),
            });
        }

        Ok(self.state.as_mut().expect("processor initialized above"))
    }

    fn blit(
        &mut self,
        input_texture: &ID3D11Texture2D,
        output_texture: &ID3D11Texture2D,
        output_slice: u32,
    ) -> Result<(), D3D11HwError> {
        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { input_texture.GetDesc(&mut src_desc) };

        let mut dst_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { output_texture.GetDesc(&mut dst_desc) };

        let d3d_device = self.d3d_device.clone();
        let d3d_context = self.d3d_context.clone();
        let video_device = self.video_device.clone();
        let video_context = self.video_context.clone();

        let state = self.ensure_processor(src_desc.Width, src_desc.Height, src_desc.Format)?;

        let input_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
            ..Default::default()
        };

        let direct_input_view = unsafe {
            let mut view = None;
            video_device
                .CreateVideoProcessorInputView(
                    input_texture,
                    &state.video_enum,
                    &input_view_desc,
                    Some(&mut view),
                )
                .ok()
                .and(view)
        };

        let input_view = if let Some(view) = direct_input_view {
            view
        } else {
            if state.fallback_input_view.is_none() {
                let copy_desc = D3D11_TEXTURE2D_DESC {
                    Width: src_desc.Width,
                    Height: src_desc.Height,
                    ArraySize: 1,
                    MipLevels: 1,
                    Format: src_desc.Format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        ..Default::default()
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    ..Default::default()
                };
                let copy_tex = unsafe {
                    let mut tex = None;
                    d3d_device
                        .CreateTexture2D(&copy_desc, None, Some(&mut tex))
                        .map_err(D3D11HwError::VideoProcessor)?;
                    tex.unwrap()
                };
                let copy_view = unsafe {
                    let mut view = None;
                    video_device
                        .CreateVideoProcessorInputView(
                            &copy_tex,
                            &state.video_enum,
                            &input_view_desc,
                            Some(&mut view),
                        )
                        .map_err(D3D11HwError::VideoProcessor)?;
                    view.unwrap()
                };
                state.fallback_input_texture = Some(copy_tex);
                state.fallback_input_view = Some(copy_view);
            }
            let copy_tex = state.fallback_input_texture.as_ref().unwrap();
            unsafe { d3d_context.CopyResource(copy_tex, input_texture) };
            state.fallback_input_view.as_ref().unwrap().clone()
        };

        let out_key = (output_texture.as_raw() as usize, output_slice);
        let output_view = match state.output_views.get(&out_key) {
            Some(view) => view.clone(),
            None => {
                let out_view_desc = if dst_desc.ArraySize > 1 {
                    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2DARRAY,
                        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                            Texture2DArray: D3D11_TEX2D_ARRAY_VPOV {
                                MipSlice: 0,
                                FirstArraySlice: output_slice,
                                ArraySize: 1,
                            },
                        },
                    }
                } else {
                    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                        },
                    }
                };
                let view = unsafe {
                    let mut view = None;
                    video_device
                        .CreateVideoProcessorOutputView(
                            output_texture,
                            &state.video_enum,
                            &out_view_desc,
                            Some(&mut view),
                        )
                        .map_err(D3D11HwError::VideoProcessor)?;
                    view.unwrap()
                };
                state.output_views.insert(out_key, view.clone());
                view
            }
        };

        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            pInputSurface: ManuallyDrop::new(Some(input_view)),
            ..Default::default()
        };

        unsafe {
            video_context
                .VideoProcessorBlt(&state.video_processor, &output_view, 0, &[stream])
                .map_err(D3D11HwError::VideoProcessor)?;
            d3d_context.Flush();
        }

        Ok(())
    }
}

fn compute_dest_rect(dest_w: i32, dest_h: i32, src_w: i32, src_h: i32) -> RECT {
    if dest_w <= 0 || dest_h <= 0 || src_w <= 0 || src_h <= 0 {
        return RECT {
            left: 0,
            top: 0,
            right: dest_w.max(0),
            bottom: dest_h.max(0),
        };
    }

    let dest_aspect = dest_w as f64 / dest_h as f64;
    let src_aspect = src_w as f64 / src_h as f64;

    if (dest_aspect - src_aspect).abs() < 1e-4 {
        return RECT {
            left: 0,
            top: 0,
            right: dest_w,
            bottom: dest_h,
        };
    }

    let (w, h) = if src_aspect > dest_aspect {
        let h = ((dest_w as f64 / src_aspect).round() as i32).clamp(2, dest_h);
        (dest_w, h & !1)
    } else {
        let w = ((dest_h as f64 * src_aspect).round() as i32).clamp(2, dest_w);
        (w & !1, dest_h)
    };
    let x = ((dest_w - w) / 2) & !1;
    let y = ((dest_h - h) / 2) & !1;
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// Manages a D3D11VA hardware frames pool (and optional derived QSV context)
/// plus a D3D11 `ID3D11VideoProcessor` that converts captured RGBA/BGRA
/// `ID3D11Texture2D` frames directly into GPU-resident NV12 `AVFrame`s.
pub struct D3D11HwFrames {
    target: D3D11HwTarget,
    d3d11_device_ctx: *mut AVBufferRef,
    d3d11_frames_ctx: *mut AVBufferRef,
    qsv_device_ctx: *mut AVBufferRef,
    qsv_frames_ctx: *mut AVBufferRef,
    width: u32,
    height: u32,
    converter: Mutex<D3D11VideoConverter>,
}

// SAFETY: FFmpeg AVBufferRef refcounts are atomic, D3D11 multithread protection
// is enabled on the wrapped device, and VideoProcessor calls are serialized by
// both `self.converter` and FFmpeg's `AVD3D11VADeviceContext` recursive lock.
unsafe impl Send for D3D11HwFrames {}
unsafe impl Sync for D3D11HwFrames {}

impl D3D11HwFrames {
    pub fn new(
        d3d_device: ID3D11Device,
        width: u32,
        height: u32,
        frame_rate: u32,
        target: D3D11HwTarget,
    ) -> Result<Self, D3D11HwError> {
        // Enable D3D11 thread safety on the immediate context (ID3D11Multithread
        // lives on ID3D11DeviceContext, not ID3D11Device) because capture,
        // VideoProcessor, and the hardware encoder share this device across threads.
        let converter = D3D11VideoConverter::new(d3d_device.clone(), width, height, frame_rate)?;
        if let Ok(mt) = converter.d3d_context.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        unsafe {
            let mut d3d11_device_ctx =
                av_hwdevice_ctx_alloc(AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA);
            if d3d11_device_ctx.is_null() {
                return Err(D3D11HwError::DeviceAllocation);
            }

            let hw_dev = (*d3d11_device_ctx).data.cast::<AVHWDeviceContext>();
            let d3d11_hwctx = (*hw_dev).hwctx.cast::<AvD3d11vaDeviceContext>();
            // Transfer one owned COM reference to FFmpeg; av_buffer_unref releases it.
            (*d3d11_hwctx).device = d3d_device.into_raw();

            let ret = av_hwdevice_ctx_init(d3d11_device_ctx);
            if ret < 0 {
                av_buffer_unref(&mut d3d11_device_ctx);
                return Err(D3D11HwError::DeviceInit(ffmpeg::Error::from(ret)));
            }

            let (d3d11_frames_ctx, qsv_device_ctx, qsv_frames_ctx) = match target {
                D3D11HwTarget::DirectD3D11 => {
                    let d3d11_frames = match Self::init_d3d11_frames_ctx(
                        d3d11_device_ctx,
                        width,
                        height,
                        target,
                    ) {
                        Ok(frames) => frames,
                        Err(err) => {
                            av_buffer_unref(&mut d3d11_device_ctx);
                            return Err(err);
                        }
                    };
                    (d3d11_frames, null_mut(), null_mut())
                }
                D3D11HwTarget::DerivedQsv => {
                    let mut qsv_dev: *mut AVBufferRef = null_mut();
                    let ret = av_hwdevice_ctx_create_derived(
                        &mut qsv_dev,
                        AVHWDeviceType::AV_HWDEVICE_TYPE_QSV,
                        d3d11_device_ctx,
                        0,
                    );
                    if ret < 0 {
                        av_buffer_unref(&mut d3d11_device_ctx);
                        return Err(D3D11HwError::QsvDeviceDerivation(ffmpeg::Error::from(ret)));
                    }

                    // Allocate the QSV frames context directly on the derived QSV
                    // device so FFmpeg creates the underlying D3D11 child pool
                    // with the exact flags and memory layout oneVPL expects.
                    let mut qsv_frames = av_hwframe_ctx_alloc(qsv_dev);
                    if qsv_frames.is_null() {
                        av_buffer_unref(&mut qsv_dev);
                        av_buffer_unref(&mut d3d11_device_ctx);
                        return Err(D3D11HwError::FramesAllocation);
                    }
                    let ctx = (*qsv_frames).data.cast::<AVHWFramesContext>();
                    (*ctx).format = AVPixelFormat::AV_PIX_FMT_QSV;
                    (*ctx).sw_format = AVPixelFormat::AV_PIX_FMT_NV12;
                    (*ctx).width = width.next_multiple_of(16) as i32;
                    (*ctx).height = height.next_multiple_of(16) as i32;
                    (*ctx).initial_pool_size = target.initial_pool_size();

                    let ret = av_hwframe_ctx_init(qsv_frames);
                    if ret < 0 {
                        av_buffer_unref(&mut qsv_frames);
                        av_buffer_unref(&mut qsv_dev);
                        av_buffer_unref(&mut d3d11_device_ctx);
                        return Err(D3D11HwError::QsvFramesDerivation(ffmpeg::Error::from(ret)));
                    }

                    (null_mut(), qsv_dev, qsv_frames)
                }
            };

            Ok(Self {
                target,
                d3d11_device_ctx,
                d3d11_frames_ctx,
                qsv_device_ctx,
                qsv_frames_ctx,
                width,
                height,
                converter: Mutex::new(converter),
            })
        }
    }

    unsafe fn init_d3d11_frames_ctx(
        d3d11_device_ctx: *mut AVBufferRef,
        width: u32,
        height: u32,
        target: D3D11HwTarget,
    ) -> Result<*mut AVBufferRef, D3D11HwError> {
        // VideoProcessorOutputView requires D3D11_BIND_RENDER_TARGET.
        // Intel QSV requires D3D11_BIND_DECODER (which maps to
        // MFX_MEMTYPE_VIDEO_MEMORY_DECODER_TARGET) and 16-pixel aligned
        // surface dimensions.
        let (surface_w, surface_h) = match target {
            D3D11HwTarget::DerivedQsv => (width.next_multiple_of(16), height.next_multiple_of(16)),
            D3D11HwTarget::DirectD3D11 => (width, height),
        };
        let bind_candidates: &[u32] = match target {
            D3D11HwTarget::DerivedQsv => &[
                (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_DECODER.0) as u32,
                (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                D3D11_BIND_RENDER_TARGET.0 as u32,
            ],
            D3D11HwTarget::DirectD3D11 => &[
                (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                D3D11_BIND_RENDER_TARGET.0 as u32,
            ],
        };

        let mut last_err = None;
        for &bind_flags in bind_candidates {
            let mut frames_ctx = unsafe { av_hwframe_ctx_alloc(d3d11_device_ctx) };
            if frames_ctx.is_null() {
                return Err(D3D11HwError::FramesAllocation);
            }
            unsafe {
                let ctx = (*frames_ctx).data.cast::<AVHWFramesContext>();
                (*ctx).format = AVPixelFormat::AV_PIX_FMT_D3D11;
                (*ctx).sw_format = AVPixelFormat::AV_PIX_FMT_NV12;
                (*ctx).width = surface_w as i32;
                (*ctx).height = surface_h as i32;
                (*ctx).initial_pool_size = target.initial_pool_size();

                let d3d_frames = (*ctx).hwctx.cast::<AvD3d11vaFramesContext>();
                (*d3d_frames).bind_flags = bind_flags;
            }
            let ret = unsafe { av_hwframe_ctx_init(frames_ctx) };
            if ret >= 0 {
                return Ok(frames_ctx);
            }
            unsafe { av_buffer_unref(&mut frames_ctx) };
            last_err = Some(ffmpeg::Error::from(ret));
        }

        Err(D3D11HwError::FramesInit(
            last_err.unwrap_or(ffmpeg::Error::InvalidData),
        ))
    }

    pub fn target(&self) -> D3D11HwTarget {
        self.target
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Attaches the appropriate hardware frames context (`AV_PIX_FMT_D3D11` or
    /// derived `AV_PIX_FMT_QSV`) to an unopened encoder context.
    ///
    /// # Safety
    /// `encoder_ctx` must be a valid, unopened `AVCodecContext`.
    pub(crate) unsafe fn attach_to_encoder(&self, encoder_ctx: *mut AVCodecContext) {
        let frames_ctx = match self.target {
            D3D11HwTarget::DirectD3D11 => self.d3d11_frames_ctx,
            D3D11HwTarget::DerivedQsv => self.qsv_frames_ctx,
        };
        unsafe {
            (*encoder_ctx).hw_frames_ctx = av_buffer_ref(frames_ctx);
        }
    }

    /// Converts and scales `source` (RGBA/BGRA `ID3D11Texture2D` on the same
    /// device) on the GPU into a pooled NV12 hardware `AVFrame` ready for
    /// `H264Encoder::queue_frame`.
    pub fn convert_texture(
        &self,
        source: &ID3D11Texture2D,
    ) -> Result<ffmpeg::frame::Video, D3D11HwError> {
        let mut out_frame = ffmpeg::frame::Video::empty();
        let mut mapped_d3d11 = ffmpeg::frame::Video::empty();

        unsafe {
            let d3d11_raw = match self.target {
                D3D11HwTarget::DirectD3D11 => {
                    let ret =
                        av_hwframe_get_buffer(self.d3d11_frames_ctx, out_frame.as_mut_ptr(), 0);
                    if ret < 0 {
                        return Err(D3D11HwError::FrameAllocation(ffmpeg::Error::from(ret)));
                    }
                    out_frame.as_mut_ptr()
                }
                D3D11HwTarget::DerivedQsv => {
                    let ret = av_hwframe_get_buffer(self.qsv_frames_ctx, out_frame.as_mut_ptr(), 0);
                    if ret < 0 {
                        return Err(D3D11HwError::FrameAllocation(ffmpeg::Error::from(ret)));
                    }
                    let raw_d3d = mapped_d3d11.as_mut_ptr();
                    (*raw_d3d).format = AVPixelFormat::AV_PIX_FMT_D3D11 as i32;
                    let ret = av_hwframe_map(
                        raw_d3d,
                        out_frame.as_ptr(),
                        (AV_HWFRAME_MAP_WRITE as i32) | (AV_HWFRAME_MAP_OVERWRITE as i32),
                    );
                    if ret < 0 {
                        return Err(D3D11HwError::QsvFrameMap(ffmpeg::Error::from(ret)));
                    }
                    raw_d3d
                }
            };

            let tex_ptr = (*d3d11_raw).data[0].cast::<c_void>();
            if tex_ptr.is_null() {
                return Err(D3D11HwError::MissingTexture);
            }
            let slice_index = (*d3d11_raw).data[1] as usize as u32;

            // Borrow the ID3D11Texture2D owned by the hardware frame without
            // taking ownership (do not Release on drop).
            let borrowed_dst = ManuallyDrop::new(ID3D11Texture2D::from_raw(tex_ptr));

            // Guard immediate-context calls with FFmpeg's D3D11VA context lock
            // in addition to our converter mutex.
            let hw_dev = (*self.d3d11_device_ctx).data.cast::<AVHWDeviceContext>();
            let d3d11_hwctx = (*hw_dev).hwctx.cast::<AvD3d11vaDeviceContext>();
            let lock_fn = (*d3d11_hwctx).lock;
            let unlock_fn = (*d3d11_hwctx).unlock;
            let lock_ctx = (*d3d11_hwctx).lock_ctx;

            let blit_result = {
                let mut converter = self
                    .converter
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(lock) = lock_fn {
                    lock(lock_ctx);
                }
                let result = converter.blit(source, &borrowed_dst, slice_index);
                if let Some(unlock) = unlock_fn {
                    unlock(lock_ctx);
                }
                result
            };
            drop(mapped_d3d11);
            blit_result?;

            let raw_out = out_frame.as_mut_ptr();
            (*raw_out).width = self.width as i32;
            (*raw_out).height = self.height as i32;
            (*raw_out).colorspace = AVColorSpace::AVCOL_SPC_BT709;
            (*raw_out).color_range = AVColorRange::AVCOL_RANGE_MPEG;
            (*raw_out).color_primaries = AVColorPrimaries::AVCOL_PRI_BT709;
            (*raw_out).color_trc = AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        }

        Ok(out_frame)
    }
}

impl Drop for D3D11HwFrames {
    fn drop(&mut self) {
        // Drop D3D11 COM views before unreffing FFmpeg's contexts so the device
        // stays alive while views release.
        if let Ok(mut converter) = self.converter.lock() {
            converter.state = None;
        }
        unsafe {
            if !self.qsv_frames_ctx.is_null() {
                av_buffer_unref(&mut self.qsv_frames_ctx);
            }
            if !self.qsv_device_ctx.is_null() {
                av_buffer_unref(&mut self.qsv_device_ctx);
            }
            if !self.d3d11_frames_ctx.is_null() {
                av_buffer_unref(&mut self.d3d11_frames_ctx);
            }
            if !self.d3d11_device_ctx.is_null() {
                av_buffer_unref(&mut self.d3d11_device_ctx);
            }
        }
    }
}

/// Downloads a D3D11 or QSV hardware frame to a software NV12 frame when a
/// hardware encoder is replaced with software mid-recording while hardware
/// frames are still queued.
pub(crate) fn download_hw_frame(
    frame: &ffmpeg::frame::Video,
) -> Result<ffmpeg::frame::Video, ffmpeg::Error> {
    let mut software = ffmpeg::frame::Video::empty();
    unsafe {
        let ret = av_hwframe_transfer_data(software.as_mut_ptr(), frame.as_ptr(), 0);
        if ret < 0 {
            return Err(ffmpeg::Error::from(ret));
        }
        let src = &*frame.as_ptr();
        let dst = &mut *software.as_mut_ptr();
        if src.width > 0 && dst.width > src.width {
            dst.width = src.width;
        }
        if src.height > 0 && dst.height > src.height {
            dst.height = src.height;
        }
        dst.pts = src.pts;
        dst.colorspace = src.colorspace;
        dst.color_range = src.color_range;
        dst.color_primaries = src.color_primaries;
        dst.color_trc = src.color_trc;
    }
    Ok(software)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mux::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};
    use crate::remux::concatenate_m4s_segments_with_init;
    use crate::video::h264::H264Preset;
    use cap_media_info::{Pixel, VideoInfo};
    use std::time::Duration;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
        D3D11_SUBRESOURCE_DATA, D3D11CreateDevice,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;

    fn create_test_d3d11_device() -> Option<ID3D11Device> {
        let mut device = None;
        let feature_levels = [D3D_FEATURE_LEVEL_11_0];
        let result = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        };
        result.ok().and(device)
    }

    fn create_rgba_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> ID3D11Texture2D {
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
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            ..Default::default()
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: rgba.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        unsafe {
            let mut texture = None;
            device
                .CreateTexture2D(&desc, Some(&init), Some(&mut texture))
                .expect("create RGBA test texture");
            texture.unwrap()
        }
    }

    fn decode_first_frame_rgb(mp4_path: &std::path::Path) -> (u32, u32, [u8; 3]) {
        let mut ictx = ffmpeg::format::input(mp4_path).expect("open remuxed mp4");
        let stream = ictx
            .streams()
            .best(ffmpeg::media::Type::Video)
            .expect("video stream");
        let stream_index = stream.index();
        let ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .expect("decoder context");
        let mut decoder = ctx.decoder().video().expect("video decoder");
        let mut decoded = ffmpeg::frame::Video::empty();
        for (s, packet) in ictx.packets() {
            if s.index() != stream_index {
                continue;
            }
            decoder.send_packet(&packet).expect("send packet");
            if decoder.receive_frame(&mut decoded).is_ok() {
                break;
            }
        }
        if decoded.width() == 0 {
            decoder.send_eof().expect("send eof");
            decoder.receive_frame(&mut decoded).expect("receive frame");
        }
        let mut sws = ffmpeg::software::scaling::Context::get(
            decoded.format(),
            decoded.width(),
            decoded.height(),
            ffmpeg::format::Pixel::RGB24,
            decoded.width(),
            decoded.height(),
            ffmpeg::software::scaling::Flags::BILINEAR,
        )
        .expect("sws");
        unsafe {
            let coefs = ffmpeg::ffi::sws_getCoefficients(ffmpeg::ffi::SWS_CS_ITU709);
            ffmpeg::ffi::sws_setColorspaceDetails(
                sws.as_mut_ptr(),
                coefs,
                0,
                coefs,
                1,
                0,
                1 << 16,
                1 << 16,
            );
        }
        let mut rgb = ffmpeg::frame::Video::empty();
        sws.run(&decoded, &mut rgb).expect("convert to rgb24");
        let cx = (rgb.width() / 2) as usize;
        let cy = (rgb.height() / 2) as usize;
        let stride = rgb.stride(0);
        let data = rgb.data(0);
        let off = cy * stride + cx * 3;
        (
            rgb.width(),
            rgb.height(),
            [data[off], data[off + 1], data[off + 2]],
        )
    }

    #[test]
    fn d3d11_hw_segmented_encode_and_scale_roundtrip() {
        ffmpeg::init().ok();
        let Some(device) = create_test_d3d11_device() else {
            eprintln!("skipping: no hardware D3D11 device available");
            return;
        };

        for (in_w, in_h, out_w, out_h) in [
            (1920u32, 1080u32, 1920u32, 1080u32),
            (3840, 2160, 1920, 1080),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let video_info = VideoInfo {
                pixel_format: Pixel::RGBA,
                width: in_w,
                height: in_h,
                time_base: ffmpeg::Rational(1, 1_000_000),
                frame_rate: ffmpeg::Rational(30, 1),
            };
            let config = SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_secs(2),
                preset: H264Preset::Ultrafast,
                bpp: 0.3,
                output_size: Some((out_w, out_h)),
                d3d11_device: Some(device.clone()),
                ..Default::default()
            };
            let mut encoder =
                SegmentedVideoEncoder::init(dir.path().to_path_buf(), video_info, config)
                    .expect("init segmented encoder");

            if !encoder.is_d3d11_hw_input() {
                eprintln!("skipping: D3D11 hw input not active on this adapter");
                return;
            }
            let hw_frames = encoder.d3d11_hw_frames().expect("d3d11 hw frames");
            eprintln!(
                "Testing D3D11 zero-copy {in_w}x{in_h} -> {out_w}x{out_h} with target={:?}",
                hw_frames.target()
            );

            // Solid teal color (R=40, G=160, B=200) to verify BT.709 accuracy and channel order.
            let mut rgba = vec![0u8; (in_w * in_h * 4) as usize];
            for px in rgba.chunks_exact_mut(4) {
                px.copy_from_slice(&[40, 160, 200, 255]);
            }
            let texture = create_rgba_texture(&device, in_w, in_h, &rgba);

            for i in 0..75u64 {
                let frame = hw_frames
                    .convert_texture(&texture)
                    .expect("convert_texture");
                encoder
                    .queue_frame(frame, Duration::from_micros(i * 33_333))
                    .expect("queue_frame");
            }
            encoder.finish().expect("finish");

            let mp4 = dir.path().join("combined.mp4");
            let m4s: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("m4s"))
                .collect();
            assert!(!m4s.is_empty(), "expected .m4s segments");
            let mut m4s = m4s;
            m4s.sort();
            concatenate_m4s_segments_with_init(&dir.path().join("init.mp4"), &m4s, &mp4)
                .expect("remux segments");

            let (dw, dh, [r, g, b]) = decode_first_frame_rgb(&mp4);
            eprintln!(
                "Decoded {dw}x{dh} center pixel RGB=({r}, {g}, {b}) (expected ~40, 160, 200)"
            );
            assert_eq!((dw, dh), (out_w, out_h));
            assert!((r as i32 - 40).abs() <= 4, "R channel mismatch: {r}");
            assert!((g as i32 - 160).abs() <= 4, "G channel mismatch: {g}");
            assert!((b as i32 - 200).abs() <= 4, "B channel mismatch: {b}");
        }
    }

    #[test]
    fn download_hw_frame_preserves_dimensions_and_nv12() {
        ffmpeg::init().ok();
        let Some(device) = create_test_d3d11_device() else {
            return;
        };

        for target in [D3D11HwTarget::DirectD3D11, D3D11HwTarget::DerivedQsv] {
            let Ok(hw_frames) = D3D11HwFrames::new(device.clone(), 1920, 1080, 30, target) else {
                continue;
            };
            let rgba = vec![128u8; 1920 * 1080 * 4];
            let texture = create_rgba_texture(&device, 1920, 1080, &rgba);
            let hw_frame = hw_frames
                .convert_texture(&texture)
                .expect("convert_texture");
            let sw_frame = download_hw_frame(&hw_frame).expect("download_hw_frame");
            assert_eq!((sw_frame.width(), sw_frame.height()), (1920, 1080));
            assert_eq!(sw_frame.format(), ffmpeg::format::Pixel::NV12);
        }
    }
}
