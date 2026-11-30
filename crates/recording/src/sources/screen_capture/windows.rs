use crate::{
    AudioFrame, SetupCtx, output_pipeline,
    screen_capture::{
        CropBounds, ScreenCaptureConfig, ScreenCaptureFormat, cadence::FrameCadenceGate,
    },
};
use ::windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11Device4, ID3D11Texture2D,
};
use ::windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use ::windows::Win32::{
    Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
    Graphics::Dxgi::{DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, IDXGIDevice},
    System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject},
};
use ::windows::core::{Interface as _, PCWSTR};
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
use std::{
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{self, AtomicBool, AtomicU32, AtomicU64},
        mpsc::{RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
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
    texture: ID3D11Texture2D,
    pixel_data: Vec<u8>,
    width: u32,
    height: u32,
    pixel_format: scap_direct3d::PixelFormat,
}

unsafe impl Send for ScaledScreenFrame {}

impl ScreenFrame {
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
                let ffmpeg_pixel = match scaled.pixel_format {
                    scap_direct3d::PixelFormat::R8G8B8A8Unorm => ffmpeg::format::Pixel::RGBA,
                    scap_direct3d::PixelFormat::B8G8R8A8Unorm => ffmpeg::format::Pixel::BGRA,
                };
                let mut ff_frame =
                    ffmpeg::frame::Video::new(ffmpeg_pixel, scaled.width, scaled.height);
                let dest_stride = ff_frame.stride(0);
                let dest_bytes = ff_frame.data_mut(0);
                let row_length = (scaled.width * 4) as usize;

                for row in 0..scaled.height as usize {
                    let src_start = row * row_length;
                    let dst_start = row * dest_stride;
                    let copy_len = row_length.min(
                        scaled
                            .pixel_data
                            .len()
                            .saturating_sub(src_start)
                            .min(dest_bytes.len().saturating_sub(dst_start)),
                    );
                    if copy_len > 0 {
                        dest_bytes[dst_start..dst_start + copy_len]
                            .copy_from_slice(&scaled.pixel_data[src_start..src_start + copy_len]);
                    }
                }

                Ok(ff_frame)
            }
        }
    }
}

struct FrameScalerState {
    context: ffmpeg::software::scaling::Context,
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
            let src_pixel = match self.pixel_format {
                scap_direct3d::PixelFormat::R8G8B8A8Unorm => ffmpeg::format::Pixel::RGBA,
                scap_direct3d::PixelFormat::B8G8R8A8Unorm => ffmpeg::format::Pixel::BGRA,
            };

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

            self.state = Some(FrameScalerState {
                context,
                source_width: src_width,
                source_height: src_height,
            });
        }

        let buffer = frame.as_buffer().ok()?;
        let src_data = buffer.data();
        let src_stride = buffer.stride() as usize;
        let row_length = (src_width * 4) as usize;

        let src_pixel = match self.pixel_format {
            scap_direct3d::PixelFormat::R8G8B8A8Unorm => ffmpeg::format::Pixel::RGBA,
            scap_direct3d::PixelFormat::B8G8R8A8Unorm => ffmpeg::format::Pixel::BGRA,
        };

        let mut src_frame = ffmpeg::frame::Video::new(src_pixel, src_width, src_height);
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
            ffmpeg::frame::Video::new(src_pixel, self.target_width, self.target_height);
        state.context.run(&src_frame, &mut dst_frame).ok()?;

        let dst_stride = dst_frame.stride(0);
        let dst_row_length = (self.target_width * 4) as usize;
        let total_bytes = dst_row_length * self.target_height as usize;
        let mut pixel_data = vec![0u8; total_bytes];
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

        let dxgi_format = match self.pixel_format {
            scap_direct3d::PixelFormat::R8G8B8A8Unorm => {
                ::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM
            }
            scap_direct3d::PixelFormat::B8G8R8A8Unorm => {
                ::windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM
            }
        };

        let texture_desc = D3D11_TEXTURE2D_DESC {
            Width: self.target_width,
            Height: self.target_height,
            MipLevels: 1,
            ArraySize: 1,
            Format: dxgi_format,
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
            texture,
            pixel_data,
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
        (Some(true), _, _) => Ok(()),
        (Some(false), Some(MICROSOFT_VENDOR_ID), _) => Ok(()),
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

        if let Ok(true) = scap_direct3d::Settings::can_is_cursor_capture_enabled() {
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
                device_loss: None,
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
    device_loss: Option<DeviceLossSignal>,
}

impl VideoSourceConfig {
    /// Rebuild capture on a new device when this one is removed mid-recording
    /// (a driver restart or update), instead of holding the last frame to the
    /// end. `signal` also goes to whatever reads the frames back.
    pub fn recovering_from_device_loss(mut self, signal: DeviceLossSignal) -> Self {
        self.device_loss = Some(signal);
        self
    }
}

pub struct VideoSource {
    video_info: VideoInfo,
    ctrl_tx: std::sync::mpsc::SyncSender<VideoControl>,
    first_frame: Option<oneshot::Receiver<Result<(), String>>>,
    _device_loss_control: Option<Arc<SyncSender<VideoControl>>>,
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
    DeviceLost,
}

const MAX_CAPTURE_RESTARTS: u32 = 3;
const RESTART_DELAY: Duration = Duration::from_secs(1);

/// How many times, in this process, screen capture has been rebuilt after a
/// device loss. It is per process, not per recording: a cursor recorder that
/// sees it change looks its display up by identity once more, and keeps the
/// display it has when no match is certain, so a rebuild in another recording
/// costs it one lookup and can never give it another display.
static CAPTURE_REBUILDS_AFTER_DEVICE_LOSS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn capture_rebuilds_after_device_loss() -> u64 {
    CAPTURE_REBUILDS_AFTER_DEVICE_LOSS.load(atomic::Ordering::Relaxed)
}

const DEVICE_LOSS_POLL: Duration = Duration::from_millis(250);
const DEVICE_LOSS_SLOW_POLL: Duration = Duration::from_secs(2);
const DEVICE_LOSS_FAST_POLLS: Duration = Duration::from_secs(10);
/// A display can come back from a driver restart in one mode and settle in
/// another, so a rebuilt capture is watched this long before it is trusted.
const DEVICE_LOSS_SETTLE: Duration = Duration::from_secs(10);

/// Recovery from a device loss is over, and a closed capturer is once more
/// the lost target it is without recovery, this long after the last rebuild.
fn device_loss_settled(since_last_rebuild: Option<Duration>) -> bool {
    since_last_rebuild.is_some_and(|elapsed| elapsed >= DEVICE_LOSS_SETTLE)
}

/// Whether a Stop that arrives during recovery finds the screen being
/// captured: a capturer exists, and it was built for the target as it is now.
/// Otherwise the picture ended at the loss and never resumed.
fn recovering_capture_delivers(has_capturer: bool, built_for_target: bool) -> bool {
    has_capturer && built_for_target
}

fn adapter_name(device: &ID3D11Device) -> Option<String> {
    let adapter = unsafe { device.cast::<IDXGIDevice>().ok()?.GetAdapter() }.ok()?;
    let description = unsafe { adapter.GetDesc() }.ok()?.Description;
    let len = description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(description.len());
    Some(String::from_utf16_lossy(&description[..len]))
}

fn device_loss_poll_interval(waited: Duration) -> Duration {
    if waited < DEVICE_LOSS_FAST_POLLS {
        DEVICE_LOSS_POLL
    } else {
        DEVICE_LOSS_SLOW_POLL
    }
}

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
    generation: u64,
}

/// Counts the capturers a recording has had, so a closed event that arrives
/// from one already replaced is not taken for the live one's.
#[derive(Clone, Default)]
struct CapturerGeneration(Arc<AtomicU64>);

impl CapturerGeneration {
    fn current(&self) -> u64 {
        self.0.load(atomic::Ordering::Acquire)
    }

    fn replace(&self) {
        self.0.fetch_add(1, atomic::Ordering::AcqRel);
    }
}

fn is_device_loss(error: &::windows::core::Error) -> bool {
    error.code() == DXGI_ERROR_DEVICE_REMOVED || error.code() == DXGI_ERROR_DEVICE_RESET
}

/// Tells a recording's capture thread that its capture device may be gone.
/// Holds the thread's control channel weakly, so the channel still closes
/// when the source is dropped.
#[derive(Clone, Default)]
pub struct DeviceLossSignal(Arc<DeviceLossSignalState>);

#[derive(Default)]
struct DeviceLossSignalState {
    reported: AtomicBool,
    recovering: AtomicBool,
    closed_capturer: AtomicU64,
    control: Mutex<Weak<SyncSender<VideoControl>>>,
}

impl DeviceLossSignal {
    pub fn new() -> Self {
        Self::default()
    }

    /// For the thread that reads captured frames back: a device-loss error is
    /// passed on once, then not again until capture has been rebuilt.
    pub fn report_readback_failure(&self, error: &::windows::core::Error) {
        if is_device_loss(error)
            && !self.0.reported.swap(true, atomic::Ordering::AcqRel)
            && !self.notify()
        {
            self.rearm();
        }
    }

    fn connect(&self, control: &Arc<SyncSender<VideoControl>>) {
        *self
            .0
            .control
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(control);
    }

    /// False only when the capture thread's queue was full.
    fn notify(&self) -> bool {
        let control = self
            .0
            .control
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade();
        control.is_none_or(|control| {
            !matches!(
                control.try_send(VideoControl::DeviceLost),
                Err(std::sync::mpsc::TrySendError::Full(_))
            )
        })
    }

    fn rearm(&self) {
        self.0.reported.store(false, atomic::Ordering::Release);
    }

    /// The capture thread's answer to a reported loss. A healthy device means
    /// the report came from a frame of a device already replaced, so the next
    /// failure may be reported again; a removed one starts recovery.
    fn begin_recovery(&self, device_removed: bool) -> bool {
        if device_removed {
            self.set_recovering(true);
        } else {
            self.rearm();
        }
        device_removed
    }

    fn set_recovering(&self, recovering: bool) {
        self.0
            .recovering
            .store(recovering, atomic::Ordering::Release);
    }

    fn is_recovering(&self) -> bool {
        self.0.recovering.load(atomic::Ordering::Acquire)
    }

    fn report_closed(&self, generation: u64) {
        self.0
            .closed_capturer
            .store(generation + 1, atomic::Ordering::Release);
    }

    fn take_closed(&self, generation: u64) -> bool {
        self.0
            .closed_capturer
            .compare_exchange(
                generation + 1,
                0,
                atomic::Ordering::AcqRel,
                atomic::Ordering::Acquire,
            )
            .is_ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClosureHandling {
    /// From a capturer that has since been replaced.
    Stale,
    Recover,
    /// Only between a reported device loss and `DEVICE_LOSS_SETTLE` after the
    /// last rebuild: the display can be renumbered once more when the adapter
    /// returns, and the recovery in progress rebuilds the capturer for it.
    LeftToRecovery,
    AsBefore,
}

/// `recovering` is `None` when device-loss recovery is off for this source,
/// and `Some(true)` only inside the window described on `LeftToRecovery`.
fn closure_handling(
    kind: CaptureClosureKind,
    generation: u64,
    current_generation: u64,
    recovering: Option<bool>,
) -> ClosureHandling {
    if generation != current_generation {
        return ClosureHandling::Stale;
    }
    match (recovering, kind) {
        (Some(_), CaptureClosureKind::DeviceRemoved { .. }) => ClosureHandling::Recover,
        (Some(true), _) => ClosureHandling::LeftToRecovery,
        _ => ClosureHandling::AsBefore,
    }
}

/// Wakes the capture thread when its device is removed, through the event
/// Direct3D offers for that, so nothing runs while the device is healthy.
struct DeviceRemovedWatch {
    device: ID3D11Device4,
    cookie: u32,
    event: HANDLE,
    cancelled: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

// The event is a process-wide kernel handle, usable from any thread.
unsafe impl Send for DeviceRemovedWatch {}

impl DeviceRemovedWatch {
    /// `None` leaves the recording without this trigger and changes nothing
    /// else about it: capture has already started when this runs.
    fn register(device: &ID3D11Device, signal: &DeviceLossSignal) -> Option<Self> {
        let device = device
            .cast::<ID3D11Device4>()
            .inspect_err(|error| debug!(%error, "No device-removed event on this capture device"))
            .ok();
        Self::register_on(device, signal)
    }

    fn register_on(device: Option<ID3D11Device4>, signal: &DeviceLossSignal) -> Option<Self> {
        let device = device?;
        let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .inspect_err(|error| debug!(%error, "No event for the capture device's removal"))
            .ok()?;
        let cookie = match unsafe { device.RegisterDeviceRemovedEvent(event) } {
            Ok(cookie) => cookie,
            Err(error) => {
                debug!(%error, "Capture device removal could not be watched");
                let _ = unsafe { CloseHandle(event) };
                return None;
            }
        };

        let cancelled = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new()
            .name("d3d-device-removed".to_string())
            .stack_size(64 * 1024)
            .spawn({
                let cancelled = cancelled.clone();
                let signal = signal.clone();
                let event = event.0 as usize;
                move || {
                    let event = HANDLE(event as *mut std::ffi::c_void);
                    if unsafe { WaitForSingleObject(event, INFINITE) } != WAIT_OBJECT_0 {
                        return;
                    }
                    while !cancelled.load(atomic::Ordering::Acquire) && !signal.notify() {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            });

        match thread {
            Ok(thread) => Some(Self {
                device,
                cookie,
                event,
                cancelled,
                thread: Some(thread),
            }),
            Err(error) => {
                debug!(%error, "Capture device removal could not be watched");
                unsafe {
                    device.UnregisterDeviceRemoved(cookie);
                    let _ = CloseHandle(event);
                }
                None
            }
        }
    }
}

impl Drop for DeviceRemovedWatch {
    fn drop(&mut self) {
        let started = Instant::now();
        self.cancelled.store(true, atomic::Ordering::Release);
        unsafe {
            self.device.UnregisterDeviceRemoved(self.cookie);
            let _ = SetEvent(self.event);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = unsafe { CloseHandle(self.event) };
        debug!(
            unwatch_us = started.elapsed().as_micros() as u64,
            "Capture device removal watch ended"
        );
    }
}

struct DeviceLossRecovery {
    signal: DeviceLossSignal,
    display: Option<scap_targets::DisplayIdentity>,
    watch: Option<DeviceRemovedWatch>,
}

impl DeviceLossRecovery {
    fn watch(&mut self, device: &ID3D11Device) {
        self.unwatch();
        let started = Instant::now();
        self.watch = DeviceRemovedWatch::register(device, &self.signal);
        debug!(
            register_us = started.elapsed().as_micros() as u64,
            watching = self.watch.is_some(),
            "Capture device removal watch"
        );
    }

    fn unwatch(&mut self) {
        drop(self.watch.take());
    }
}

/// Everything a capturer is built from, owned, so that it can be built on a
/// thread other than the capture thread.
struct CapturerSetup {
    window_id: Option<WindowId>,
    settings: scap_direct3d::Settings,
    video_tx: mpsc::Sender<VideoFrame>,
    video_frame_counter: Arc<AtomicU32>,
    video_drop_counter: Arc<AtomicU32>,
    video_decimated_counter: Arc<AtomicU32>,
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

impl CapturerSetup {
    fn params<'a>(
        &'a self,
        display_id: &'a DisplayId,
        d3d_device: &'a ID3D11Device,
        generation: u64,
    ) -> CreateCapturerParams<'a> {
        CreateCapturerParams {
            display_id,
            window_id: self.window_id.as_ref(),
            settings: &self.settings,
            d3d_device,
            video_tx: &self.video_tx,
            video_frame_counter: &self.video_frame_counter,
            video_drop_counter: &self.video_drop_counter,
            video_decimated_counter: &self.video_decimated_counter,
            cadence_interval_hns: self.cadence_interval_hns,
            refresh_pacing: self.refresh_pacing,
            expected_width: self.expected_width,
            expected_height: self.expected_height,
            frame_scaler: self.frame_scaler.clone(),
            scaling_logged: self.scaling_logged.clone(),
            scaled_frame_count: self.scaled_frame_count.clone(),
            stall_health_tx: self.stall_health_tx.clone(),
            first_frame: self.first_frame.clone(),
            generation,
        }
    }
}

/// What the recovery worker tells the capture thread, which reads it and
/// never waits for the worker.
#[derive(Default)]
struct RecoveryProgress {
    signals_received: AtomicU64,
    signals_answered: AtomicU64,
    capturing: AtomicBool,
    in_device_call: Mutex<Option<(&'static str, Instant)>>,
    /// Set once Stop has been answered. The wake that tells the worker can
    /// be lost to a full queue, so every pass reads this first.
    stop_answered: AtomicBool,
}

impl RecoveryProgress {
    fn in_device_call(&self) -> Option<(&'static str, Instant)> {
        *self
            .in_device_call
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn set_device_call(&self, call: Option<(&'static str, Instant)>) {
        *self
            .in_device_call
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = call;
    }

    /// Runs a call into the graphics device, or one that releases what it
    /// owns, marked as in flight for as long as it has not returned.
    fn device_call<T>(&self, name: &'static str, call: impl FnOnce() -> T) -> T {
        self.set_device_call(Some((name, Instant::now())));
        let result = call();
        self.set_device_call(None);
        result
    }

    fn stop_answered(&self) -> bool {
        self.stop_answered.load(atomic::Ordering::Acquire)
    }

    /// Runs a device call that starts capture, unless Stop has been answered.
    fn unless_stopped<T>(&self, name: &'static str, call: impl FnOnce() -> T) -> Option<T> {
        (!self.stop_answered()).then(|| self.device_call(name, call))
    }

    fn delivering(&self) -> bool {
        worker_capture_delivers(
            self.capturing.load(atomic::Ordering::Acquire),
            self.signals_received.load(atomic::Ordering::Acquire),
            self.signals_answered.load(atomic::Ordering::Acquire),
        )
    }
}

/// Whether a Stop finds the screen being captured once a worker owns capture:
/// the worker holds a capturer built for the target and has answered every
/// loss signal so far. A signal is answered when a pass that began after it
/// has asked the device and found it healthy, or has rebuilt capture; a worker
/// that never returns from that question leaves it unanswered. A worker inside
/// any later call, with no signal pending, still has a capturer that delivers
/// by itself.
fn worker_capture_delivers(capturing: bool, signals_received: u64, signals_answered: u64) -> bool {
    capturing && signals_answered == signals_received
}

struct StopWake {
    replied_at: Instant,
    device: ID3D11Device,
    frame_scaler: Arc<Mutex<WindowsFrameScaler>>,
}

enum RecoveryWake {
    LossSignalled,
    Stop(StopWake),
}

enum RecoveryEnd {
    Settled,
    Stop(Option<StopWake>),
}

/// The Stop wake of a worker that has read the stop flag. The capture thread
/// sets the flag and then sends the wake or gives its sender up, without a
/// device call in between, so this waits for whichever comes. Loss wakes
/// queued before it no longer matter.
fn stop_wake(wake_rx: &std::sync::mpsc::Receiver<RecoveryWake>) -> Option<StopWake> {
    wake_rx.iter().find_map(|wake| match wake {
        RecoveryWake::Stop(stop) => Some(stop),
        RecoveryWake::LossSignalled => None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerRoute {
    AnswerStop,
    Forward,
    Ignore,
}

/// Where a control message goes once a worker owns capture: the capture
/// thread then has no capturer and makes no call into a device.
fn worker_route(control: &VideoControl) -> WorkerRoute {
    match control {
        VideoControl::Stop(_) => WorkerRoute::AnswerStop,
        VideoControl::DeviceLost | VideoControl::Restart | VideoControl::RecreateDevice => {
            WorkerRoute::Forward
        }
        VideoControl::Start(_) => WorkerRoute::Ignore,
    }
}

/// Ends the frame channel and the closure-event channel for every holder, so
/// the pipeline tasks that read them finish while a worker still holds
/// senders of both.
fn close_capture_channels(
    video_tx: &mpsc::Sender<VideoFrame>,
    error_tx: &mut mpsc::Sender<CaptureClosureEvent>,
) {
    video_tx.clone().close_channel();
    error_tx.close_channel();
}

/// The capture thread's side of the thread that owns capture from the first
/// loss signal on. Calls into a removed device have been seen never to
/// return, so every such call is made there, and the capture thread goes on
/// reading its control channel.
struct RecoveryWorker {
    wake: SyncSender<RecoveryWake>,
    progress: Arc<RecoveryProgress>,
}

impl RecoveryWorker {
    /// Starts the thread first and hands it capture afterwards, so a thread
    /// that cannot be started leaves capture where it is.
    fn spawn() -> Option<(Self, SyncSender<RecoveryContext>)> {
        let (wake, wake_rx) = std::sync::mpsc::sync_channel::<RecoveryWake>(8);
        let (hand_over, context_rx) = std::sync::mpsc::sync_channel::<RecoveryContext>(1);
        let progress = Arc::new(RecoveryProgress::default());
        progress
            .signals_received
            .store(1, atomic::Ordering::Release);
        let span = Span::current();
        std::thread::Builder::new()
            .name("d3d-capture-recovery".to_string())
            .spawn({
                let progress = progress.clone();
                move || {
                    let _span = span.enter();
                    cap_mediafoundation_utils::thread_init();
                    if let Ok(context) = context_rx.recv() {
                        context.run(&wake_rx, &progress);
                    }
                }
            })
            .inspect_err(|error| warn!(%error, "Could not start the capture recovery thread"))
            .ok()?;
        Some((Self { wake, progress }, hand_over))
    }

    fn loss_signalled(&self) {
        self.progress
            .signals_received
            .fetch_add(1, atomic::Ordering::AcqRel);
        let _ = self.wake.try_send(RecoveryWake::LossSignalled);
    }

    /// Whether capture was delivering, read without waiting for the worker,
    /// which stops its capturer afterwards. This thread's last references to
    /// the device go to the worker, so that releasing them is not a call this
    /// thread makes.
    fn answer_stop(
        self,
        device: ID3D11Device,
        frame_scaler: Arc<Mutex<WindowsFrameScaler>>,
    ) -> bool {
        let delivering = self.progress.delivering();
        if let Some((call, since)) = self.progress.in_device_call() {
            warn!(
                call,
                for_ms = since.elapsed().as_millis() as u64,
                "Capture recovery is inside a call into the graphics device; stop does not wait for it"
            );
        }
        let wake = RecoveryWake::Stop(StopWake {
            replied_at: Instant::now(),
            device,
            frame_scaler,
        });
        self.progress
            .stop_answered
            .store(true, atomic::Ordering::Release);
        if let Err(
            std::sync::mpsc::TrySendError::Full(unsent)
            | std::sync::mpsc::TrySendError::Disconnected(unsent),
        ) = self.wake.try_send(wake)
        {
            std::mem::forget(unsent);
        }
        delivering
    }
}

type RecoveryTarget = (DisplayId, (u32, u32));

struct RecoveryContext {
    recovery: DeviceLossRecovery,
    capturer: Option<scap_direct3d::Capturer>,
    d3d_device: ID3D11Device,
    display_id: DisplayId,
    setup: CapturerSetup,
    capturer_generation: CapturerGeneration,
    error_tx: mpsc::Sender<CaptureClosureEvent>,
}

impl RecoveryContext {
    fn run(
        mut self,
        wake_rx: &std::sync::mpsc::Receiver<RecoveryWake>,
        progress: &RecoveryProgress,
    ) {
        progress
            .capturing
            .store(self.capturer.is_some(), atomic::Ordering::Release);
        let mut signalled = true;
        loop {
            if !std::mem::take(&mut signalled) {
                match wake_rx.recv() {
                    Ok(RecoveryWake::LossSignalled) => {}
                    Ok(RecoveryWake::Stop(stop)) => return self.stop(progress, Some(stop)),
                    Err(_) => return self.stop(progress, None),
                }
            }
            if progress.stop_answered() {
                return self.stop(progress, stop_wake(wake_rx));
            }
            let received = progress.signals_received.load(atomic::Ordering::Acquire);
            let device_removed = progress.device_call("device state", || {
                unsafe { self.d3d_device.GetDeviceRemovedReason() }.is_err()
            });
            if !self.recovery.signal.begin_recovery(device_removed) {
                progress
                    .signals_answered
                    .store(received, atomic::Ordering::Release);
                continue;
            }
            match self.recover(wake_rx, progress) {
                RecoveryEnd::Settled => {
                    self.recovery.signal.set_recovering(false);
                    self.recovery.signal.rearm();
                }
                RecoveryEnd::Stop(stop) => return self.stop(progress, stop),
            }
        }
    }

    fn recover(
        &mut self,
        wake_rx: &std::sync::mpsc::Receiver<RecoveryWake>,
        progress: &RecoveryProgress,
    ) -> RecoveryEnd {
        let mut lost_at: Option<Instant> = None;
        let mut phase_started = Instant::now();
        let mut settling_since: Option<Instant> = None;
        let mut built_for: Option<RecoveryTarget> = None;
        let mut seen: Option<(RecoveryTarget, Instant)> = None;
        let mut failed_attempts = 0u32;
        let mut no_hardware_adapter = false;
        let mut target_missing_logged = false;

        loop {
            if progress.stop_answered() {
                return RecoveryEnd::Stop(stop_wake(wake_rx));
            }
            let received = progress.signals_received.load(atomic::Ordering::Acquire);
            let pass_started = Instant::now();
            let removed = progress.device_call("device state", || {
                unsafe { self.d3d_device.GetDeviceRemovedReason() }.err()
            });
            if let Some(error) = removed {
                let asked_us = pass_started.elapsed().as_micros() as u64;
                progress.capturing.store(false, atomic::Ordering::Release);
                if lost_at.is_none() {
                    info!(
                        hresult = format!("0x{:08x}", error.code().0),
                        "Windows capture device lost, holding the last frame until capture is rebuilt"
                    );
                    output_pipeline::emit_health(
                        &self.setup.stall_health_tx,
                        output_pipeline::PipelineHealthEvent::DeviceLost {
                            subsystem: "d3d11".to_string(),
                        },
                    );
                    lost_at = Some(Instant::now());
                    phase_started = Instant::now();
                    settling_since = None;
                    built_for = None;
                    seen = None;
                }
                let step = Instant::now();
                progress.device_call("removal watch", || self.recovery.unwatch());
                let unwatch_us = step.elapsed().as_micros() as u64;
                let step = Instant::now();
                if let Some(mut old) = self.capturer.take() {
                    progress.device_call("capturer stop", move || {
                        let _ = old.stop();
                    });
                }
                let capturer_stop_us = step.elapsed().as_micros() as u64;
                // While the driver restarts only a software adapter is left,
                // and a device made on it would carry the rest of the
                // recording.
                let step = Instant::now();
                let hardware_adapter = progress.device_call("adapter selection", || {
                    cap_d3d_adapter::select_capture_adapter(None).is_ok()
                });
                let adapter_us = step.elapsed().as_micros() as u64;
                debug!(
                    asked_us,
                    unwatch_us,
                    capturer_stop_us,
                    adapter_us,
                    hardware_adapter,
                    "Capture device loss pass"
                );
                let adapter_ready = hardware_adapter
                    || lost_at.is_some_and(|at| at.elapsed() >= DEVICE_LOSS_FAST_POLLS);
                if adapter_ready {
                    let step = Instant::now();
                    let created = progress.device_call(
                        "device creation",
                        crate::capture_pipeline::create_d3d_device,
                    );
                    debug!(
                        device_us = step.elapsed().as_micros() as u64,
                        created = created.is_ok(),
                        "Capture device creation after a loss"
                    );
                    match created {
                        Ok(new_device) => {
                            no_hardware_adapter = !hardware_adapter;
                            phase_started = Instant::now();
                            progress.device_call("device swap", || {
                                self.d3d_device = new_device;
                                self.setup
                                    .frame_scaler
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .replace_device(self.d3d_device.clone());
                                self.recovery.watch(&self.d3d_device);
                            });
                        }
                        Err(error) => {
                            debug!(%error, "No capture device to rebuild on yet");
                        }
                    }
                }
            }

            if self.capturer.is_some()
                && self
                    .recovery
                    .signal
                    .take_closed(self.capturer_generation.current())
            {
                built_for = None;
            }

            let device_ready = progress.device_call("device state", || {
                unsafe { self.d3d_device.GetDeviceRemovedReason() }.is_ok()
            });
            let target_size = if device_ready {
                recovered_capture_target(
                    &mut self.display_id,
                    self.setup.window_id.as_ref(),
                    self.recovery.display.as_ref(),
                )
            } else {
                None
            };
            let target: Option<RecoveryTarget> =
                target_size.map(|size| (self.display_id.clone(), size));

            let mut settled = false;
            match target {
                None => {
                    seen = None;
                    if !target_missing_logged && self.setup.window_id.is_none() && device_ready {
                        target_missing_logged = true;
                        debug!(
                            recorded = ?self.recovery.display,
                            connected = ?Display::list()
                                .iter()
                                .filter_map(Display::identity)
                                .collect::<Vec<_>>(),
                            "Recorded display not found among the connected displays yet"
                        );
                    }
                }
                Some(target) if self.capturer.is_some() && built_for.as_ref() == Some(&target) => {
                    settled = device_loss_settled(settling_since.map(|since| since.elapsed()));
                }
                Some(target) if seen.as_ref().is_none_or(|(seen, _)| *seen != target) => {
                    seen = Some((target, Instant::now()));
                }
                Some(_)
                    if seen
                        .as_ref()
                        .is_some_and(|(_, at)| at.elapsed() < DEVICE_LOSS_POLL) => {}
                Some(target) => {
                    progress.capturing.store(false, atomic::Ordering::Release);
                    if let Some(mut old) = self.capturer.take() {
                        progress.device_call("capturer stop", move || {
                            let _ = old.stop();
                        });
                    }
                    self.capturer_generation.replace();
                    let generation = self.capturer_generation.current();
                    let step = Instant::now();
                    let Some(rebuilt) = progress.unless_stopped("capturer creation", || {
                        create_d3d_capturer(
                            &self
                                .setup
                                .params(&self.display_id, &self.d3d_device, generation),
                            &self.error_tx,
                        )
                        .and_then(|mut rebuilt| {
                            rebuilt.start()?;
                            Ok(rebuilt)
                        })
                    }) else {
                        return RecoveryEnd::Stop(stop_wake(wake_rx));
                    };
                    let rebuild_us = step.elapsed().as_micros() as u64;
                    match rebuilt {
                        Ok(rebuilt) if progress.stop_answered() => {
                            self.capturer = Some(rebuilt);
                            return RecoveryEnd::Stop(stop_wake(wake_rx));
                        }
                        Ok(rebuilt) => {
                            debug!(target = ?target, rebuild_us, "Windows capture rebuilt");
                            CAPTURE_REBUILDS_AFTER_DEVICE_LOSS
                                .fetch_add(1, atomic::Ordering::Relaxed);
                            self.capturer = Some(rebuilt);
                            built_for = Some(target);
                            settling_since = Some(Instant::now());
                            phase_started = Instant::now();
                            failed_attempts = 0;
                            match lost_at.take() {
                                Some(lost_at) => {
                                    info!(
                                        held_secs =
                                            format!("{:.1}", lost_at.elapsed().as_secs_f64()),
                                        "Windows capture resumed after device loss"
                                    );
                                    if no_hardware_adapter {
                                        let adapter = progress
                                            .device_call("adapter name", || {
                                                adapter_name(&self.d3d_device)
                                            })
                                            .unwrap_or_default();
                                        warn!(
                                            adapter,
                                            "No hardware adapter came back after the device loss; capture continues on a fallback adapter"
                                        );
                                    }
                                    output_pipeline::emit_health(
                                        &self.setup.stall_health_tx,
                                        output_pipeline::PipelineHealthEvent::SourceRestarted,
                                    );
                                }
                                None => debug!("Windows capture rebuilt after the display changed"),
                            }
                        }
                        Err(error) => {
                            failed_attempts += 1;
                            if failed_attempts == 1 || failed_attempts.is_multiple_of(20) {
                                warn!(
                                    %error,
                                    attempts = failed_attempts,
                                    "Windows capture not rebuilt yet"
                                );
                            }
                            seen = None;
                        }
                    }
                }
            }

            progress.capturing.store(
                recovering_capture_delivers(self.capturer.is_some(), built_for.is_some()),
                atomic::Ordering::Release,
            );
            progress
                .signals_answered
                .store(received, atomic::Ordering::Release);
            if settled {
                return RecoveryEnd::Settled;
            }

            match wake_rx.recv_timeout(device_loss_poll_interval(phase_started.elapsed())) {
                Ok(RecoveryWake::Stop(stop)) => return RecoveryEnd::Stop(Some(stop)),
                Err(RecvTimeoutError::Disconnected) => return RecoveryEnd::Stop(None),
                Ok(RecoveryWake::LossSignalled) | Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Runs after the capture thread has answered Stop, or has gone.
    fn stop(mut self, progress: &RecoveryProgress, stop: Option<StopWake>) {
        let had_capturer = self.capturer.is_some();
        if let Some(mut capturer) = self.capturer.take() {
            progress.device_call("capturer stop", move || {
                let _ = capturer.stop();
            });
        }
        if let Some(stop) = &stop {
            debug!(
                after_reply_us = stop.replied_at.elapsed().as_micros() as u64,
                had_capturer, "Capture stopped after the stop reply"
            );
        }
        progress.device_call("release", move || {
            self.recovery.unwatch();
            if let Some(StopWake {
                device,
                frame_scaler,
                ..
            }) = stop
            {
                drop(frame_scaler);
                drop(device);
            }
            drop(self);
        });
    }
}

/// What a rebuilt capturer has to match: a display's size under whatever id
/// it has now, or for a window only that it still exists.
fn recovered_capture_target(
    display_id: &mut DisplayId,
    window_id: Option<&WindowId>,
    identity: Option<&scap_targets::DisplayIdentity>,
) -> Option<(u32, u32)> {
    if let Some(window_id) = window_id {
        return Window::from_id_direct(window_id).map(|_| (0, 0));
    }
    // The old id is not trusted once the driver has restarted: Windows may
    // have handed it to another monitor.
    let display = Display::matching(identity?)?;
    *display_id = display.id();
    let size = display.physical_size()?;
    Some((size.width() as u32, size.height() as u32))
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
    generation: u64,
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

    scap_direct3d::Capturer::new_with_admission(
        capture_item,
        params.settings.clone(),
        {
            // WGC delivers a frame per screen update (up to the monitor
            // refresh rate on systems without MinUpdateInterval support), so
            // cap delivery at the nominal rate before the frame is copied,
            // converted or queued.
            let video_decimated_counter = params.video_decimated_counter.clone();
            let mut cadence_gate = params
                .cadence_interval_hns
                .filter(|_| params.refresh_pacing)
                .map(FrameCadenceGate::nearest_deadline);
            move |capture_time: windows::Foundation::TimeSpan| {
                let admitted = cadence_gate
                    .as_mut()
                    .is_none_or(|gate| gate.admit(capture_time.Duration));
                if !admitted {
                    video_decimated_counter.fetch_add(1, atomic::Ordering::Relaxed);
                }
                admitted
            }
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
            let generation = params.generation;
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
                drop(err_tx.try_send(CaptureClosureEvent {
                    kind,
                    message,
                    generation,
                }));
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
            device_loss,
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
        let capturer_generation = CapturerGeneration::default();
        let device_loss_control = device_loss.as_ref().map(|signal| {
            let control = Arc::new(ctrl_tx.clone());
            signal.connect(&control);
            control
        });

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
            let capturer_generation = capturer_generation.clone();
            let device_loss = device_loss.clone();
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
                            generation: capturer_generation.current(),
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

                let mut recovery = device_loss.map(|signal| DeviceLossRecovery {
                    signal,
                    display: match window_id {
                        Some(_) => None,
                        None => Display::from_id(&display_id).and_then(|display| display.identity()),
                    },
                    watch: None,
                });
                if let Some(recovery) = recovery.as_mut() {
                    recovery.watch(&d3d_device);
                }
                let mut worker: Option<RecoveryWorker> = None;

                loop {
                    match ctrl_rx.recv() {
                        Ok(control) if worker.is_some() => match worker_route(&control) {
                            WorkerRoute::AnswerStop => {
                                let (VideoControl::Stop(reply), Some(worker)) =
                                    (control, worker.take())
                                else {
                                    continue;
                                };
                                let delivering = worker.answer_stop(d3d_device, frame_scaler);
                                close_capture_channels(&video_tx, &mut error_tx);
                                capture_at_stop.report(delivering);
                                let _ = reply.send(Ok(()));
                                break;
                            }
                            WorkerRoute::Forward => {
                                if let Some(worker) = &worker {
                                    worker.loss_signalled();
                                }
                            }
                            WorkerRoute::Ignore => {}
                        },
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
                                        generation: capturer_generation.current(),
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
                                            generation: capturer_generation.current(),
                                        });
                                    }
                                },
                                Err(e) => {
                                    warn!(error = %e, "Failed to recreate capturer after device recreation");
                                    let _ = error_tx.try_send(CaptureClosureEvent {
                                        kind: CaptureClosureKind::Transient,
                                        message: format!("recreate_capturer_failed: {e}"),
                                        generation: capturer_generation.current(),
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
                                            generation: capturer_generation.current(),
                                        });
                                    }
                                },
                                Err(e) => {
                                    warn!(error = %e, "Failed to recreate capturer");
                                    let _ = error_tx.try_send(CaptureClosureEvent {
                                        kind: CaptureClosureKind::Transient,
                                        message: format!("restart_create_failed: {e}"),
                                        generation: capturer_generation.current(),
                                    });
                                }
                            }
                        }
                        Ok(VideoControl::DeviceLost) => {
                            let Some(lost) = recovery.take() else {
                                continue;
                            };
                            let Some((started, hand_over)) = RecoveryWorker::spawn() else {
                                recovery = Some(lost);
                                continue;
                            };
                            let _ = hand_over.send(RecoveryContext {
                                recovery: lost,
                                capturer: capturer.take(),
                                d3d_device: d3d_device.clone(),
                                display_id: display_id.clone(),
                                setup: CapturerSetup {
                                    window_id: window_id.clone(),
                                    settings: settings.clone(),
                                    video_tx: video_tx.clone(),
                                    video_frame_counter: video_frame_counter.clone(),
                                    video_drop_counter: video_drop_counter.clone(),
                                    video_decimated_counter: video_decimated_counter.clone(),
                                    cadence_interval_hns,
                                    refresh_pacing,
                                    expected_width,
                                    expected_height,
                                    frame_scaler: frame_scaler.clone(),
                                    scaling_logged: scaling_logged.clone(),
                                    scaled_frame_count: scaled_frame_count.clone(),
                                    stall_health_tx: stats_health_tx.clone(),
                                    first_frame: first_frame.clone(),
                                },
                                capturer_generation: capturer_generation.clone(),
                                error_tx: error_tx.clone(),
                            });
                            worker = Some(started);
                        }
                        Ok(VideoControl::Start(_)) => {}
                        Err(_) => break,
                    }
                }

                if worker.take().is_some() {
                    close_capture_channels(&video_tx, &mut error_tx);
                }

                drop(drop_guard);

                Ok(())
            }
        });

        let monitor_health_tx = ctx.health_tx().clone();
        ctx.tasks().spawn("d3d-capture", async move {
            let mut restart_count = 0u32;

            while let Some(event) = error_rx.next().await {
                match closure_handling(
                    event.kind,
                    event.generation,
                    capturer_generation.current(),
                    device_loss.as_ref().map(DeviceLossSignal::is_recovering),
                ) {
                    ClosureHandling::Stale => {
                        debug!(
                            message = %event.message,
                            "Closed event from a replaced Windows capturer ignored"
                        );
                        continue;
                    }
                    ClosureHandling::Recover => {
                        if let Some(device_loss) = &device_loss {
                            device_loss.notify();
                        }
                        continue;
                    }
                    ClosureHandling::LeftToRecovery => {
                        if let Some(device_loss) = &device_loss {
                            device_loss.report_closed(event.generation);
                        }
                        continue;
                    }
                    ClosureHandling::AsBefore => {}
                }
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
            _device_loss_control: device_loss_control,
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
                                        && (software == Some(true)
                                            || (software == Some(false)
                                                && vendor_id == Some(0x1414))
                                            || (software == Some(false)
                                                && vendor_id == Some(0x10DE)
                                                && drives_monitor == Some(true)));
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
        assert_eq!(enabled, 3 * 5 + 3 + 1);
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

    pub(super) fn warp_device() -> ID3D11Device {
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

#[cfg(test)]
mod device_loss_tests {
    use super::*;
    use ::windows::Win32::{
        Foundation::E_FAIL, Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    };
    use std::sync::mpsc::{Receiver, sync_channel};

    fn connected(
        capacity: usize,
    ) -> (
        DeviceLossSignal,
        Arc<SyncSender<VideoControl>>,
        Receiver<VideoControl>,
    ) {
        let (tx, rx) = sync_channel(capacity);
        let control = Arc::new(tx);
        let signal = DeviceLossSignal::new();
        signal.connect(&control);
        (signal, control, rx)
    }

    fn device_lost_messages(rx: &Receiver<VideoControl>) -> usize {
        rx.try_iter()
            .filter(|message| matches!(message, VideoControl::DeviceLost))
            .count()
    }

    fn error(code: ::windows::core::HRESULT) -> ::windows::core::Error {
        ::windows::core::Error::from(code)
    }

    #[test]
    fn device_loss_closed_event_from_a_replaced_capturer_is_ignored() {
        let removed = CaptureClosureKind::DeviceRemoved { hresult: 0 };
        let generation = CapturerGeneration::default();
        let first = generation.current();
        generation.replace();
        let live = generation.current();
        assert_ne!(first, live);

        for recovering in [None, Some(false), Some(true)] {
            for kind in [
                removed,
                CaptureClosureKind::TargetLost,
                CaptureClosureKind::Transient,
            ] {
                assert_eq!(
                    closure_handling(kind, first, live, recovering),
                    ClosureHandling::Stale
                );
            }
        }
    }

    #[test]
    fn device_loss_closed_events_of_the_live_capturer() {
        let removed = CaptureClosureKind::DeviceRemoved { hresult: 0 };
        let lost = CaptureClosureKind::TargetLost;

        assert_eq!(
            closure_handling(removed, 3, 3, None),
            ClosureHandling::AsBefore
        );
        assert_eq!(
            closure_handling(lost, 3, 3, None),
            ClosureHandling::AsBefore
        );
        assert_eq!(
            closure_handling(CaptureClosureKind::Transient, 0, 0, None),
            ClosureHandling::AsBefore
        );

        assert_eq!(
            closure_handling(removed, 3, 3, Some(false)),
            ClosureHandling::Recover
        );
        assert_eq!(
            closure_handling(removed, 3, 3, Some(true)),
            ClosureHandling::Recover
        );
        assert_eq!(
            closure_handling(lost, 3, 3, Some(false)),
            ClosureHandling::AsBefore
        );
        assert_eq!(
            closure_handling(lost, 3, 3, Some(true)),
            ClosureHandling::LeftToRecovery
        );
    }

    #[test]
    fn device_loss_closed_event_is_left_to_recovery_only_inside_its_window() {
        let signal = DeviceLossSignal::new();
        assert!(!signal.is_recovering());
        for kind in [
            CaptureClosureKind::TargetLost,
            CaptureClosureKind::Transient,
        ] {
            assert_eq!(
                closure_handling(kind, 0, 0, Some(signal.is_recovering())),
                ClosureHandling::AsBefore
            );
            assert_eq!(
                closure_handling(kind, 0, 0, None),
                ClosureHandling::AsBefore
            );
        }

        signal.set_recovering(true);
        assert_eq!(
            closure_handling(
                CaptureClosureKind::TargetLost,
                0,
                0,
                Some(signal.is_recovering())
            ),
            ClosureHandling::LeftToRecovery
        );

        assert!(!device_loss_settled(None));
        assert!(!device_loss_settled(Some(
            DEVICE_LOSS_SETTLE.saturating_sub(Duration::from_millis(1))
        )));
        assert!(device_loss_settled(Some(DEVICE_LOSS_SETTLE)));

        signal.set_recovering(false);
        assert_eq!(
            closure_handling(
                CaptureClosureKind::TargetLost,
                0,
                0,
                Some(signal.is_recovering())
            ),
            ClosureHandling::AsBefore
        );
    }

    #[test]
    fn device_loss_stop_during_recovery_knows_whether_the_picture_resumed() {
        assert!(!recovering_capture_delivers(false, false));
        assert!(!recovering_capture_delivers(false, true));
        assert!(!recovering_capture_delivers(true, false));
        assert!(recovering_capture_delivers(true, true));
    }

    #[test]
    fn device_loss_worker_takes_every_control_message_but_start() {
        let (reply, _answer) = oneshot::channel();
        let (started, _answer) = oneshot::channel();
        for (control, route) in [
            (VideoControl::Stop(reply), WorkerRoute::AnswerStop),
            (VideoControl::DeviceLost, WorkerRoute::Forward),
            (VideoControl::Restart, WorkerRoute::Forward),
            (VideoControl::RecreateDevice, WorkerRoute::Forward),
            (VideoControl::Start(started), WorkerRoute::Ignore),
        ] {
            assert_eq!(worker_route(&control), route);
        }
    }

    #[test]
    fn device_loss_worker_capture_delivers_only_with_every_signal_answered() {
        for (case, capturing, received, answered, delivering) in [
            ("parked in the first question", true, 1, 0, false),
            ("healthy device behind a stale signal", true, 1, 1, true),
            ("device lost, waiting to rebuild", false, 1, 1, false),
            ("rebuilt and settling", true, 1, 1, true),
            ("mid-question on a healthy pass", true, 1, 1, true),
            (
                "parked in a settle question, nothing pending",
                true,
                2,
                2,
                true,
            ),
            (
                "parked in a settle question, a signal pending",
                true,
                3,
                2,
                false,
            ),
            ("lost again while settling", false, 3, 3, false),
        ] {
            assert_eq!(
                worker_capture_delivers(capturing, received, answered),
                delivering,
                "{case}"
            );
        }
    }

    /// Runs `inside` while a worker thread is in a device call it has not
    /// returned from.
    fn while_in_a_device_call(progress: &Arc<RecoveryProgress>, inside: impl FnOnce()) {
        let (entered_tx, entered) = sync_channel(1);
        let (leave, left) = sync_channel::<()>(1);
        let worker = std::thread::spawn({
            let progress = progress.clone();
            move || {
                progress.device_call("device state", || {
                    entered_tx.send(()).unwrap();
                    let _ = left.recv();
                })
            }
        });
        entered.recv().unwrap();
        assert_eq!(
            progress.in_device_call().map(|(call, _)| call),
            Some("device state")
        );
        inside();
        leave.send(()).unwrap();
        worker.join().unwrap();
        assert!(progress.in_device_call().is_none());
    }

    #[test]
    fn device_loss_stop_reads_a_worker_that_is_inside_a_device_call() {
        let first_question = Arc::new(RecoveryProgress::default());
        first_question
            .signals_received
            .store(1, atomic::Ordering::Release);
        first_question
            .capturing
            .store(true, atomic::Ordering::Release);
        while_in_a_device_call(&first_question, || assert!(!first_question.delivering()));

        let settling = Arc::new(RecoveryProgress::default());
        settling
            .signals_received
            .store(1, atomic::Ordering::Release);
        settling
            .signals_answered
            .store(1, atomic::Ordering::Release);
        settling.capturing.store(true, atomic::Ordering::Release);
        while_in_a_device_call(&settling, || {
            assert!(settling.delivering());
            settling
                .signals_received
                .fetch_add(1, atomic::Ordering::AcqRel);
            assert!(!settling.delivering());
        });
    }

    fn stop_answered_by(worker: RecoveryWorker) {
        let scaler = Arc::new(Mutex::new(WindowsFrameScaler::new(
            64,
            36,
            Direct3DCapture::PIXEL_FORMAT,
            frame_scaler_tests::warp_device(),
        )));
        worker.answer_stop(frame_scaler_tests::warp_device(), scaler);
    }

    #[test]
    fn device_loss_stop_answered_mid_pass_starts_no_capturer() {
        for (case, queue, wake_delivered) in [
            ("the wake does not fit the queue", 1, false),
            ("the wake is queued behind a loss wake", 8, true),
        ] {
            let (wake, wake_rx) = sync_channel::<RecoveryWake>(queue);
            wake.try_send(RecoveryWake::LossSignalled).unwrap();
            let progress = Arc::new(RecoveryProgress::default());
            let worker = RecoveryWorker {
                wake,
                progress: progress.clone(),
            };
            assert!(!progress.stop_answered(), "{case}");
            assert_eq!(
                progress.unless_stopped("capturer creation", || 7),
                Some(7),
                "{case}"
            );

            while_in_a_device_call(&progress, || stop_answered_by(worker));

            assert!(progress.stop_answered(), "{case}");
            assert_eq!(
                progress.unless_stopped("capturer creation", || -> u32 {
                    panic!("a capturer was created after Stop was answered")
                }),
                None,
                "{case}"
            );
            assert_eq!(stop_wake(&wake_rx).is_some(), wake_delivered, "{case}");
            assert!(wake_rx.try_recv().is_err(), "{case}");
        }
    }

    #[test]
    fn device_loss_worker_that_reads_the_stop_flag_first_still_takes_the_wake() {
        for _ in 0..50 {
            let (wake, wake_rx) = sync_channel::<RecoveryWake>(8);
            let progress = Arc::new(RecoveryProgress::default());
            let worker_side = std::thread::spawn({
                let progress = progress.clone();
                move || {
                    while !progress.stop_answered() {
                        std::hint::spin_loop();
                    }
                    stop_wake(&wake_rx).is_some()
                }
            });
            stop_answered_by(RecoveryWorker { wake, progress });
            assert!(worker_side.join().unwrap());
        }
    }

    #[test]
    fn device_loss_closed_capture_channels_end_for_every_holder() {
        let (video_tx, mut video_rx) = mpsc::channel::<VideoFrame>(4);
        let (mut error_tx, mut error_rx) = mpsc::channel::<CaptureClosureEvent>(4);
        let mut held_by_worker = (video_tx.clone(), error_tx.clone());

        close_capture_channels(&video_tx, &mut error_tx);

        assert!(matches!(video_rx.next().now_or_never(), Some(None)));
        assert!(matches!(error_rx.next().now_or_never(), Some(None)));
        assert!(
            held_by_worker
                .1
                .try_send(CaptureClosureEvent {
                    kind: CaptureClosureKind::TargetLost,
                    message: String::new(),
                    generation: 0,
                })
                .is_err_and(|error| error.is_disconnected())
        );
        assert!(held_by_worker.0.is_closed());
    }

    #[test]
    fn device_loss_adapter_of_a_software_device_has_a_name() {
        let device = frame_scaler_tests::warp_device();
        assert!(adapter_name(&device).is_some_and(|name| !name.is_empty()));
    }

    #[test]
    fn device_loss_closed_capturer_is_taken_once_and_only_for_its_generation() {
        let signal = DeviceLossSignal::new();
        assert!(!signal.take_closed(0));
        signal.report_closed(0);
        assert!(!signal.take_closed(1));
        assert!(signal.take_closed(0));
        assert!(!signal.take_closed(0));
    }

    #[test]
    fn device_loss_readback_failure_is_reported_once_until_rearmed() {
        let (signal, _control, rx) = connected(4);

        signal.report_readback_failure(&error(E_FAIL));
        assert_eq!(device_lost_messages(&rx), 0);

        signal.report_readback_failure(&error(DXGI_ERROR_DEVICE_REMOVED));
        signal.report_readback_failure(&error(DXGI_ERROR_DEVICE_REMOVED));
        signal.report_readback_failure(&error(DXGI_ERROR_DEVICE_RESET));
        assert_eq!(device_lost_messages(&rx), 1);

        signal.rearm();
        signal.report_readback_failure(&error(DXGI_ERROR_DEVICE_RESET));
        assert_eq!(device_lost_messages(&rx), 1);
    }

    #[test]
    fn device_loss_report_on_a_healthy_device_is_rearmed() {
        let (signal, _control, rx) = connected(8);
        let removed = error(DXGI_ERROR_DEVICE_REMOVED);

        for (device_removed, recovers, next_report_is_sent) in
            [(false, false, true), (true, true, false)]
        {
            signal.rearm();
            signal.set_recovering(false);
            signal.report_readback_failure(&removed);
            assert_eq!(device_lost_messages(&rx), 1);

            assert_eq!(signal.begin_recovery(device_removed), recovers);
            assert_eq!(signal.is_recovering(), recovers);

            signal.report_readback_failure(&removed);
            assert_eq!(device_lost_messages(&rx), usize::from(next_report_is_sent));
        }
    }

    #[test]
    fn device_loss_signal_does_not_keep_the_control_channel_open() {
        let (signal, control, rx) = connected(4);
        drop(control);
        assert!(signal.notify());
        assert!(matches!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));

        let unconnected = DeviceLossSignal::new();
        assert!(unconnected.notify());
        unconnected.report_readback_failure(&error(DXGI_ERROR_DEVICE_REMOVED));
    }

    #[test]
    fn device_loss_signal_reports_a_full_queue() {
        let (signal, _control, rx) = connected(1);
        assert!(signal.notify());
        assert!(!signal.notify());
        assert_eq!(device_lost_messages(&rx), 1);
        assert!(signal.notify());
    }

    #[test]
    fn device_loss_polls_slow_down_after_the_first_seconds() {
        assert_eq!(device_loss_poll_interval(Duration::ZERO), DEVICE_LOSS_POLL);
        assert_eq!(
            device_loss_poll_interval(
                DEVICE_LOSS_FAST_POLLS.saturating_sub(Duration::from_millis(1))
            ),
            DEVICE_LOSS_POLL
        );
        assert_eq!(
            device_loss_poll_interval(DEVICE_LOSS_FAST_POLLS),
            DEVICE_LOSS_SLOW_POLL
        );
    }

    #[test]
    fn device_loss_watch_is_absent_without_the_device_interface() {
        let (signal, _control, rx) = connected(4);
        assert!(DeviceRemovedWatch::register_on(None, &signal).is_none());
        assert_eq!(device_lost_messages(&rx), 0);

        let mut recovery = DeviceLossRecovery {
            signal,
            display: None,
            watch: None,
        };
        recovery.unwatch();
        assert!(recovery.watch.is_none());
    }

    #[test]
    fn device_loss_watch_on_a_healthy_device_sends_nothing() {
        let (signal, _control, rx) = connected(4);
        let device = frame_scaler_tests::warp_device();
        let watch = DeviceRemovedWatch::register(&device, &signal);
        assert!(
            watch.is_some(),
            "the capture device offers no device-removed event"
        );
        drop(watch);
        assert_eq!(device_lost_messages(&rx), 0);
        assert!(unsafe { device.GetDeviceRemovedReason() }.is_ok());
    }

    /// Runs where `CAP_TEST_DEVICE_REMOVAL` is set: it removes a software
    /// device the way an out-of-bounds copy does, which is not something to do
    /// to a developer's GPU.
    #[test]
    fn device_loss_watch_reports_a_removed_device() {
        if std::env::var_os("CAP_TEST_DEVICE_REMOVAL").is_none() {
            return;
        }
        let (signal, _control, rx) = connected(4);
        let device = frame_scaler_tests::warp_device();
        let _watch = DeviceRemovedWatch::register(&device, &signal)
            .expect("the capture device offers a device-removed event");

        let texture = |width: u32, height: u32| {
            let mut texture = None;
            unsafe {
                device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: width,
                        Height: height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    },
                    None,
                    Some(&mut texture),
                )
            }
            .expect("create texture");
            texture.expect("texture")
        };
        let source = texture(16, 16);
        let target = texture(64, 64);
        let context = unsafe { device.GetImmediateContext() }.expect("device context");
        unsafe {
            context.CopySubresourceRegion(
                &target,
                0,
                0,
                0,
                0,
                &source,
                0,
                Some(&D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: 64,
                    bottom: 64,
                    back: 1,
                }),
            );
            context.Flush();
        }

        let reported = rx.recv_timeout(Duration::from_secs(5));
        let removed = unsafe { device.GetDeviceRemovedReason() }.is_err();
        if !removed {
            eprintln!("the software device survived the copy; nothing to report");
            return;
        }
        assert!(
            matches!(reported, Ok(VideoControl::DeviceLost)),
            "the device was removed and its event did not reach the capture thread"
        );
    }
}
