use crate::{
    AudioFrame, SetupCtx, output_pipeline,
    screen_capture::{
        CropBounds, ScreenCaptureConfig, ScreenCaptureFormat, cadence::FrameCadenceGate,
    },
};
use ::windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11Device, ID3D11Texture2D,
};
use ::windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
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
                    allocate_screen_frame(ffmpeg_pixel, scaled.width, scaled.height)?;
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
        state.context.run(&src_frame, &mut dst_frame).ok()?;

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

/// Keeps a capture at its frame rate on a display that refreshes faster. After
/// every frame it tells Windows how long to hold the next one back, so that the
/// refresh nearest the next frame slot is the first one delivered. A single
/// interval only does that when the refresh is a whole multiple of the frame
/// rate: 60 fps on 144 Hz takes two and three refreshes in turn, and a frame
/// interval every time recorded 48.
///
/// The holding back is Windows' to do. A change it held back is delivered when
/// the interval ends, while a frame refused on this side is gone: a window
/// that went still right after one was recorded a picture behind until it next
/// changed.
///
/// With a fullscreen app Windows can deliver sooner than asked, as if it heeded
/// a new interval a frame late. So the waits stay between the two either side
/// of the frame rate, and a frame that comes early fills a slot like any other.
/// Chasing the slots more closely recorded 74 fps for 60 on 165 Hz.
///
/// When Windows refuses a new interval, or a display does not report its
/// refresh, the choice falls to this side after all: Windows lets more through
/// than the frame rate and the frames nearest the slots are kept.
///
/// Times are in hundred-nanosecond units, like `SystemRelativeTime`.
#[derive(Debug, Clone, Copy)]
struct RefreshPacer {
    fps: f64,
    frame_interval: i64,
    /// The fastest display's, or the frame interval when that is shorter.
    refresh_interval: f64,
    /// The shortest and the longest wait, while Windows does the holding back.
    waits: Option<(f64, f64)>,
    /// The last one Windows accepted.
    interval: i64,
    refused: bool,
    refresh_read: Option<i64>,
    due: Option<i64>,
    last: Option<i64>,
    last_kept: bool,
}

/// The fastest refresh an interval that lets Windows deliver more than the
/// frame rate has been measured on. Above it, such an interval would put
/// several times the frame rate through the frame pool.
const HIGHEST_MEASURED_REFRESH_HZ: f64 = 64.0;

const REFRESH_READ_INTERVAL: i64 = 10_000_000;

impl RefreshPacer {
    /// Takes the refresh rate of every display the target can be on.
    fn new(fps: u32, refresh_rates: &[f64]) -> Self {
        let fps = f64::from(fps.max(1));
        let mut pacer = Self {
            fps,
            frame_interval: (1e7 / fps).round() as i64,
            refresh_interval: 0.0,
            waits: None,
            interval: 0,
            refused: false,
            refresh_read: None,
            due: None,
            last: None,
            last_kept: false,
        };
        pacer.follow(refresh_rates);
        // Windows may never accept another, so unless every wait is the same
        // the first one has to hold the frame rate by itself.
        pacer.interval = match pacer.waits {
            Some((shortest, longest)) if shortest == longest => shortest as i64,
            _ => pacer.open_interval(),
        };
        pacer
    }

    fn follow(&mut self, refresh_rates: &[f64]) {
        // Windows reports 0 or 1 for a display on its default rate.
        let known = |hz: &f64| hz.is_finite() && *hz > 1.0;
        let fastest = refresh_rates
            .iter()
            .copied()
            .filter(known)
            .fold(self.fps, f64::max);
        self.refresh_interval = 1e7 / fastest;
        let paced = !self.refused && !refresh_rates.is_empty() && refresh_rates.iter().all(known);
        self.waits = paced.then(|| {
            refresh_rates
                .iter()
                .fold((f64::INFINITY, 0.0_f64), |(shortest, longest), hz| {
                    let refresh_interval = 1e7 / hz.max(self.fps);
                    let ratio = hz / self.fps;
                    let whole = ratio.round().max(1.0);
                    // Displays report whole hertz, 59 for 59.94.
                    let (fewest, most) = if (hz - whole * self.fps).abs() <= 1.0 {
                        (whole, whole)
                    } else {
                        (ratio.floor().max(1.0), ratio.ceil())
                    };
                    (
                        shortest.min((fewest - 0.5) * refresh_interval),
                        longest.max((most - 0.5) * refresh_interval),
                    )
                })
        });
    }

    fn interval(&self) -> Duration {
        Duration::from_nanos(self.interval as u64 * 100)
    }

    /// Lets every refresh through up to the highest measured one, and never fewer
    /// than the frame rate.
    fn open_interval(&self) -> i64 {
        let let_through = self
            .refresh_interval
            .max(1e7 / HIGHEST_MEASURED_REFRESH_HZ)
            .min(self.frame_interval as f64);
        (let_through / 2.0) as i64
    }

    /// Half a refresh short of the one nearest a slot `until_due` away.
    fn wait(&self, until_due: i64) -> i64 {
        let Some((shortest, longest)) = self.waits else {
            return self.open_interval();
        };
        let refreshes = (until_due as f64 / self.refresh_interval).round();
        ((refreshes - 0.5) * self.refresh_interval).clamp(shortest, longest) as i64
    }

    /// Whether to keep a frame. `refresh_rates` is asked once a second, since
    /// a display can change its refresh during a recording.
    fn pace(
        &mut self,
        time: i64,
        refresh_rates: impl FnOnce() -> Vec<f64>,
        hold_next_back: impl FnOnce(i64) -> windows::core::Result<()>,
    ) -> bool {
        let last = self.last.replace(time);
        // The second picture of a refresh (see `recorded_time`) shares the slot
        // of the first, or is refused with it.
        if last == Some(time) {
            return self.last_kept;
        }
        if self
            .refresh_read
            .is_none_or(|read| !(0..REFRESH_READ_INTERVAL).contains(&(time - read)))
        {
            self.refresh_read = Some(time);
            self.follow(&refresh_rates());
        }
        // The first frame, one that ends a still stretch and one from a clock
        // that went back start the slots again.
        let slot = self
            .due
            .filter(|due| last.is_some_and(|last| last < time) && time < due + self.frame_interval)
            .unwrap_or(time);
        let furthest_ahead = if self.waits.is_some() {
            // Frames only get this far ahead when Windows ignores the interval.
            self.frame_interval * 3 / 2
        } else {
            self.open_interval()
        };
        self.last_kept = slot - time <= furthest_ahead;
        if !self.last_kept {
            return false;
        }
        let due = slot + self.frame_interval;
        self.due = Some(due);

        let interval = self.wait(due - time);
        if (interval - self.interval).abs() as f64 > self.refresh_interval / 8.0 {
            match hold_next_back(interval) {
                Ok(()) => self.interval = interval,
                Err(error) => {
                    self.waits = None;
                    if !std::mem::replace(&mut self.refused, true) {
                        warn!(
                            %error,
                            interval,
                            "Windows refused a new update interval, choosing frames after delivery"
                        );
                    }
                }
            }
        }
        true
    }
}

/// One millisecond, which no display's refresh is shorter than. It does not
/// follow the reported refresh, since that can be missing or out of date.
const SECOND_PICTURE_DELAY: i64 = 10_000;

/// A fullscreen app can flip twice in one refresh, and Windows then delivers
/// both pictures with that refresh's time. The second goes a little on, ahead
/// of the next refresh.
fn recorded_time(time: i64, last: &mut Option<i64>, second_picture_delay: i64) -> i64 {
    if last.replace(time) == Some(time) {
        time + second_picture_delay
    } else {
        time
    }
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
    Unknown,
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

fn target_refresh_rates(display_id: &DisplayId, window: bool) -> Vec<f64> {
    // A window can move to any display.
    let displays = if window {
        Display::list()
    } else {
        Vec::from_iter(Display::from_id(display_id))
    };
    displays.iter().map(Display::refresh_rate).collect()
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
        let refresh_rates = target_refresh_rates(&self.config.display, window);
        let pacer = refresh_pacing(&pacing_facts(
            &self.config.display,
            window,
            &self.d3d_device,
        ))
        .map(|()| RefreshPacer::new(self.config.fps, &refresh_rates));
        match &pacer {
            Ok(_) => info!(
                fps = self.config.fps,
                ?refresh_rates,
                "Windows capture pacing follows the display refresh"
            ),
            Err(reason) => info!(
                fps = self.config.fps,
                ?refresh_rates,
                ?reason,
                "Windows capture pacing keeps the frame-interval update interval"
            ),
        }

        if let Ok(true) = scap_direct3d::Settings::can_min_update_interval() {
            settings.min_update_interval = Some(match &pacer {
                Ok(pacer) => pacer.interval(),
                Err(_) => Duration::from_secs_f64(1.0 / self.config.fps as f64),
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
                pacer: pacer.ok(),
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
    pacer: Option<RefreshPacer>,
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
    pacer: Option<RefreshPacer>,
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

    scap_direct3d::Capturer::new_with_admission(
        capture_item,
        params.settings.clone(),
        params
            .pacer
            .map(|mut pacer| {
                let video_decimated_counter = params.video_decimated_counter.clone();
                let display_id = params.display_id.clone();
                let window = params.window_id.is_some();
                move |capture_time: windows::Foundation::TimeSpan, set_interval: &scap_direct3d::SetMinUpdateInterval| {
                    let keep = pacer.pace(
                        capture_time.Duration,
                        || target_refresh_rates(&display_id, window),
                        |interval| set_interval(Duration::from_nanos(interval as u64 * 100)),
                    );
                    if !keep {
                        video_decimated_counter.fetch_add(1, atomic::Ordering::Relaxed);
                    }
                    keep
                }
            }),
        {
            let video_frame_counter = params.video_frame_counter.clone();
            let video_drop_counter = params.video_drop_counter.clone();
            let video_decimated_counter = params.video_decimated_counter.clone();
            // WGC delivers a frame per screen update (up to the monitor
            // refresh rate on systems without MinUpdateInterval support), so
            // cap delivery at the nominal rate before the frame is converted
            // or queued.
            let mut cadence_gate = params
                .cadence_interval_hns
                .filter(|_| params.pacer.is_none())
                .map(FrameCadenceGate::new);
            let second_picture_delay = params.pacer.map_or(0, |_| SECOND_PICTURE_DELAY);
            let mut last_time = None;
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
                    PerformanceCounterTimestamp::from_100ns(recorded_time(
                        capture_time.Duration,
                        &mut last_time,
                        second_picture_delay,
                    )),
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
            mut settings,
            d3d_device,
            mut pacer,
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
            info!("Capture pacing and cadence gate disabled via CAP_DISABLE_CAPTURE_CADENCE");
            // Left unset, Windows holds frames back by a default of 16 ms.
            settings.min_update_interval = settings
                .min_update_interval
                .map(|_| Duration::from_millis(1));
            pacer = None;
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
                            pacer,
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

    /// Windows' side of a capture. It delivers a changed picture at the first
    /// present no sooner than the interval after its last delivery, and one it
    /// held back stays due until then.
    #[derive(Clone, Copy, Default)]
    struct Windows {
        /// Looks at each present up to this much later than it happened.
        up_to_late: i64,
        /// Heeds a new interval this long after the frame it was set on.
        heeds_after: i64,
        /// Refuses new intervals from the first of these up to the second.
        refuses: (usize, usize),
    }

    /// Reproduces the uneven steps seen while recording a fullscreen app.
    const BUSY: Windows = Windows {
        up_to_late: 40_000,
        heeds_after: 100_000,
        refuses: (0, 0),
    };

    impl Windows {
        /// The pictures `pace` kept, each with its time.
        fn deliver(
            self,
            presents: impl IntoIterator<Item = (f64, usize)>,
            mut interval: i64,
            mut pace: impl FnMut(i64, &mut dyn FnMut(i64) -> windows::core::Result<()>) -> bool,
        ) -> Vec<(i64, usize)> {
            let mut last: Option<(i64, usize)> = None;
            let mut changes = std::collections::VecDeque::new();
            let mut asked = 0;
            let mut kept = Vec::new();
            for (n, (seconds, picture)) in presents.into_iter().enumerate() {
                let time = 1_000_000_000 + (seconds * 1e7).round() as i64;
                let now = time + self.up_to_late * (n as i64 * 7919 % 101) / 100;
                while let Some((at, changed)) = changes.front().copied()
                    && at <= now
                {
                    interval = changed;
                    changes.pop_front();
                }
                if last.is_some_and(|(at, shown)| shown == picture || now - at < interval) {
                    continue;
                }
                last = Some((now, picture));
                let keep = pace(time, &mut |changed| {
                    asked += 1;
                    if (self.refuses.0..self.refuses.1).contains(&(asked - 1)) {
                        return Err(windows::Win32::Foundation::E_FAIL.into());
                    }
                    changes.push_back((now + self.heeds_after, changed));
                    Ok(())
                });
                if keep {
                    kept.push((time, picture));
                }
            }
            kept
        }

        fn paced(
            self,
            fps: u32,
            refresh_rates: impl Fn() -> Vec<f64>,
            presents: impl IntoIterator<Item = (f64, usize)>,
        ) -> Vec<(i64, usize)> {
            let mut pacer = RefreshPacer::new(fps, &refresh_rates());
            self.deliver(presents, pacer.interval, |time, set_interval| {
                pacer.pace(time, &refresh_rates, set_interval)
            })
        }
    }

    /// A Windows that takes every new interval and then ignores it.
    fn keeps(pacer: &mut RefreshPacer, refresh_hz: f64, time: i64) -> bool {
        pacer.pace(time, || vec![refresh_hz], |_| Ok(()))
    }

    /// One frame interval between any two frames, whatever the display.
    fn on_the_frame_interval(
        fps: u32,
        presents: impl IntoIterator<Item = (f64, usize)>,
    ) -> Vec<(i64, usize)> {
        let interval = (1e7 / f64::from(fps)).round() as i64;
        Windows::default().deliver(presents, interval, |_, _| true)
    }

    /// A display that shows a new picture on every refresh, each up to 0.1 ms
    /// early or late.
    fn moving(refresh_hz: f64, seconds: f64) -> impl Iterator<Item = (f64, usize)> {
        (0..(seconds * refresh_hz) as usize).map(move |n| {
            let jitter = ((n * 7919) % 201) as f64 / 1e6 - 1e-4;
            (n as f64 / refresh_hz + jitter, n)
        })
    }

    fn rate(frames: &[(i64, usize)]) -> f64 {
        let span = frames.last().unwrap().0 - frames[0].0;
        (frames.len() - 1) as f64 * 1e7 / span as f64
    }

    #[test]
    fn every_display_fills_the_frame_rate_in_even_steps() {
        for (actual, reported) in [
            (59.94, 59.0),
            (60.0, 60.0),
            (74.97, 75.0),
            (100.0, 100.0),
            (119.88, 120.0),
            (143.98, 144.0),
            (164.9, 165.0),
            (180.0, 180.0),
            (240.0, 240.0),
            (360.0, 360.0),
        ] {
            for fps in [24u32, 25, 30, 48, 50, 60, 90, 120] {
                if f64::from(fps) > actual * 1.01 {
                    continue;
                }
                let frames = Windows::default().paced(fps, || vec![reported], moving(actual, 60.0));
                let recorded = rate(&frames);
                assert!(
                    (recorded / f64::from(fps) - 1.0).abs() < 0.002,
                    "{fps} fps on {actual} Hz: {recorded}"
                );
                let step = actual / f64::from(fps);
                let (fewest, most) = if (step - step.round()).abs() < 0.01 {
                    (step.round(), step.round())
                } else {
                    (step.floor(), step.ceil())
                };
                for pair in frames.windows(2) {
                    let refreshes = (pair[1].1 - pair[0].1) as f64;
                    assert!(
                        (fewest..=most).contains(&refreshes),
                        "{fps} fps on {actual} Hz: a step of {refreshes} refreshes"
                    );
                }
            }
        }
    }

    #[test]
    fn a_windows_that_heeds_the_interval_late_does_not_change_the_frame_rate() {
        for (fps, refresh_hz) in [
            (24u32, 60.0),
            (25, 60.0),
            (60, 75.0),
            (60, 100.0),
            (30, 144.0),
            (60, 144.0),
            (120, 144.0),
            (24, 165.0),
            (60, 165.0),
            (120, 165.0),
            (120, 180.0),
        ] {
            let recorded = rate(&BUSY.paced(fps, || vec![refresh_hz], moving(refresh_hz, 60.0)));
            assert!(
                (recorded / f64::from(fps) - 1.0).abs() < 0.02,
                "{fps} fps on {refresh_hz} Hz: {recorded}"
            );
        }
    }

    #[test]
    fn a_windows_that_ignores_the_interval_is_held_to_the_frame_rate() {
        for (fps, refresh_hz) in [(24u32, 60.0), (30, 60.0), (60, 144.0), (60, 240.0)] {
            let mut pacer = RefreshPacer::new(fps, &[refresh_hz]);
            let recorded = rate(&Windows::default().deliver(
                moving(refresh_hz, 60.0),
                0,
                |time, _| keeps(&mut pacer, refresh_hz, time),
            ));
            assert!(
                (recorded / f64::from(fps) - 1.0).abs() < 0.002,
                "{fps} fps on {refresh_hz} Hz: {recorded}"
            );
        }
    }

    #[test]
    fn one_frame_interval_misses_the_frame_rate_unless_the_refresh_divides_into_it() {
        for (refresh_hz, fps, recorded) in [
            (60.0, 24u32, 20.0),
            (75.0, 60, 37.5),
            (144.0, 30, 28.8),
            (144.0, 60, 48.0),
            (144.0, 120, 72.0),
            (165.0, 60, 55.0),
            (165.0, 120, 82.5),
            (180.0, 120, 90.0),
        ] {
            let fixed = rate(&on_the_frame_interval(fps, moving(refresh_hz, 20.0)));
            assert!(
                (fixed - recorded).abs() < 0.1,
                "{fps} fps on {refresh_hz} Hz: {fixed}"
            );
        }
    }

    #[test]
    fn a_whole_multiple_of_the_frame_rate_never_changes_the_interval() {
        for (fps, refresh_hz) in [
            (30u32, 60.0),
            (60, 60.0),
            (60, 120.0),
            (60, 180.0),
            (60, 240.0),
        ] {
            let mut pacer = RefreshPacer::new(fps, &[refresh_hz]);
            let expected = 1.0 / f64::from(fps) - 0.5 / refresh_hz;
            assert!((pacer.interval().as_secs_f64() - expected).abs() < 1e-6);
            Windows::default().deliver(moving(refresh_hz, 60.0), pacer.interval, |time, _| {
                pacer.pace(
                    time,
                    || vec![refresh_hz],
                    |interval| panic!("{fps} fps on {refresh_hz} Hz asked for {interval}"),
                )
            });
        }
    }

    #[test]
    fn the_last_picture_before_a_still_screen_is_recorded() {
        for (fps, refresh_hz) in [
            (30u32, 60.0),
            (24, 60.0),
            (25, 60.0),
            (60, 75.0),
            (60, 144.0),
            (120, 144.0),
            (60, 165.0),
            (24, 180.0),
            (120, 180.0),
        ] {
            let mut picture = 0;
            let mut shown = Vec::new();
            let mut last_of_each = Vec::new();
            for burst in 0..200 {
                for _ in 0..1 + (burst * 37) % 23 {
                    picture += 1;
                    shown.push(picture);
                }
                last_of_each.push(picture);
                shown.extend(std::iter::repeat_n(picture, refresh_hz as usize / 4));
            }
            for windows in [Windows::default(), BUSY] {
                let recorded = windows
                    .paced(
                        fps,
                        || vec![refresh_hz],
                        shown
                            .iter()
                            .enumerate()
                            .map(|(n, picture)| (n as f64 / refresh_hz, *picture)),
                    )
                    .into_iter()
                    .map(|(_, picture)| picture)
                    .collect::<std::collections::HashSet<_>>();
                let lost = last_of_each
                    .iter()
                    .filter(|picture| !recorded.contains(picture))
                    .count();
                assert_eq!(lost, 0, "{fps} fps on {refresh_hz} Hz");
            }
        }
    }

    #[test]
    fn a_window_keeps_its_frame_rate_on_every_display() {
        for displays in [
            [144.0, 60.0],
            [165.0, 60.0],
            [180.0, 60.0],
            [240.0, 60.0],
            [120.0, 75.0],
            [165.0, 144.0],
        ] {
            for actual in displays {
                for fps in [24u32, 25, 30, 60] {
                    let recorded = rate(&Windows::default().paced(
                        fps,
                        || displays.to_vec(),
                        moving(actual, 30.0),
                    ));
                    assert!(
                        (recorded / f64::from(fps) - 1.0).abs() < 0.005,
                        "{fps} fps on the {actual} Hz of {displays:?}: {recorded}"
                    );
                }
            }
        }
    }

    #[test]
    fn variable_refresh_records_no_less_than_the_frame_interval_and_no_more_than_the_frame_rate() {
        for (fps, refresh_hz) in [
            (24u32, 60.0),
            (30, 60.0),
            (60, 60.0),
            (50, 100.0),
            (30, 120.0),
            (60, 120.0),
            (30, 144.0),
            (60, 144.0),
            (120, 144.0),
            (60, 165.0),
            (120, 165.0),
            (60, 240.0),
        ] {
            for slowest_hz in [20.0, 30.0, 48.0] {
                for pattern in 0..3 {
                    for seed in 0..20 {
                        let presents = variable_refresh(seed, pattern, slowest_hz, refresh_hz)
                            .into_iter()
                            .enumerate()
                            .map(|(n, time)| (time, n))
                            .collect::<Vec<_>>();
                        let span = presents.last().unwrap().0 - presents[0].0;
                        let fixed = on_the_frame_interval(fps, presents.iter().copied()).len();
                        let recorded = Windows::default()
                            .paced(fps, || vec![refresh_hz], presents)
                            .len();
                        let case = format!(
                            "{fps} fps on {refresh_hz} Hz VRR down to {slowest_hz} Hz, pattern {pattern}, seed {seed}"
                        );
                        assert!(recorded >= fixed, "{case}: {recorded} < {fixed}");
                        assert!(
                            recorded as f64 <= f64::from(fps) * span + 3.0,
                            "{case}: {recorded} in {span:.2} s"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_second_picture_of_one_refresh_is_recorded_between_it_and_the_next() {
        let mut pacer = RefreshPacer::new(120, &[144.0]);
        let mut last = None;
        let mut times = Vec::new();
        for time in [1_000_000, 1_000_000, 1_069_444, 1_138_889] {
            assert!(keeps(&mut pacer, 144.0, time));
            times.push(recorded_time(time, &mut last, SECOND_PICTURE_DELAY));
        }
        assert_eq!(times, [1_000_000, 1_010_000, 1_069_444, 1_138_889]);
    }

    #[test]
    fn a_second_picture_stays_ahead_of_the_next_when_the_refresh_is_misreported() {
        for (fps, at_first, later, actual) in [
            (24u32, 1.0, 1.0, 60.0),
            (60, 1.0, 1.0, 144.0),
            (60, 60.0, 144.0, 144.0),
            (60, 60.0, 360.0, 360.0),
        ] {
            let mut pacer = RefreshPacer::new(fps, &[at_first]);
            // Some refreshes show nothing new, so that frames also come late.
            let flipped_twice = moving(actual, 60.0)
                .filter(|(_, n)| n % 7 < 4)
                .flat_map(|(time, n)| [(time, 2 * n), (time, 2 * n + 1)]);
            let frames = Windows::default()
                .deliver(flipped_twice, 0, |time, _| keeps(&mut pacer, later, time));
            let mut last = None;
            let times = frames
                .iter()
                .map(|(time, _)| recorded_time(*time, &mut last, SECOND_PICTURE_DELAY))
                .collect::<Vec<_>>();
            assert!(
                times.is_sorted_by(|earlier, later| earlier < later),
                "{fps} fps on {actual} Hz, reported as {at_first} and then {later}"
            );
        }
    }

    #[test]
    fn both_pictures_of_a_refresh_are_kept_or_neither() {
        for (fps, refresh_hz) in [(24u32, 60.0), (30, 60.0), (60, 144.0), (60, 240.0)] {
            let mut pacer = RefreshPacer::new(fps, &[refresh_hz]);
            let flipped_twice =
                moving(refresh_hz, 60.0).flat_map(|(time, n)| [(time, 2 * n), (time, 2 * n + 1)]);
            // Only a Windows that ignores the interval has frames refused.
            let mut frames = Windows::default().deliver(flipped_twice, 0, |time, _| {
                keeps(&mut pacer, refresh_hz, time)
            });
            let pictures = frames.len();
            frames.dedup_by_key(|(time, _)| *time);
            assert_eq!(pictures, 2 * frames.len(), "{fps} fps on {refresh_hz} Hz");
            let recorded = rate(&frames);
            assert!(
                (recorded / f64::from(fps) - 1.0).abs() < 0.002,
                "{fps} fps on {refresh_hz} Hz: {recorded}"
            );
        }
    }

    #[test]
    fn a_clock_that_goes_back_starts_the_slots_again() {
        let mut pacer = RefreshPacer::new(60, &[144.0]);
        for time in [900_000_000, 900_138_889, 100_000_000, 100_138_889] {
            assert!(keeps(&mut pacer, 144.0, time), "{time}");
        }
    }

    #[test]
    fn a_refused_interval_does_not_slow_a_recording_down() {
        for (fps, refresh_hz) in [
            (24u32, 60.0),
            (25, 60.0),
            (60, 75.0),
            (60, 144.0),
            (120, 144.0),
            (24, 180.0),
        ] {
            for refuses in [(0, usize::MAX), (0, 1), (5, 6)] {
                let windows = Windows {
                    refuses,
                    ..Windows::default()
                };
                let recorded =
                    rate(&windows.paced(fps, || vec![refresh_hz], moving(refresh_hz, 60.0)));
                assert!(
                    (recorded / f64::from(fps) - 1.0).abs() < 0.005,
                    "{fps} fps on {refresh_hz} Hz, refusing {refuses:?}: {recorded}"
                );
            }
        }
    }

    #[test]
    fn a_second_display_that_reports_1_hz_does_not_slow_a_window_down() {
        for unknown in [1.0, 0.0, -1.0, f64::NAN, f64::INFINITY] {
            for displays in [vec![60.0, unknown], vec![144.0, unknown], vec![unknown]] {
                for actual in [60.0, 75.0, 144.0] {
                    for fps in [24u32, 25, 30, 60] {
                        let recorded = rate(&Windows::default().paced(
                            fps,
                            || displays.clone(),
                            moving(actual, 30.0),
                        ));
                        assert!(
                            (recorded / f64::from(fps) - 1.0).abs() < 0.01,
                            "{fps} fps on {actual} Hz with {displays:?}: {recorded}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_refresh_that_changes_during_a_recording_does_not_change_the_frame_rate() {
        for (before, after) in [
            (60.0, 144.0),
            (144.0, 60.0),
            (60.0, 75.0),
            (240.0, 144.0),
            (180.0, 165.0),
        ] {
            for fps in [24u32, 30, 48, 60, 120] {
                let refresh_hz = std::cell::Cell::new(before);
                let presents = moving(before, 10.0).chain(
                    moving(after, 21.0)
                        .map(|(seconds, picture)| (seconds + 10.0, picture + 1_000_000))
                        .inspect(|_| refresh_hz.set(after)),
                );
                let mut frames = Windows::default().paced(fps, || vec![refresh_hz.get()], presents);
                // The pacer notices within a second.
                frames.retain(|(time, _)| *time > 1_000_000_000 + 11 * 10_000_000);
                let recorded = rate(&frames);
                assert!(
                    (recorded / f64::from(fps).min(after) - 1.0).abs() < 0.01,
                    "{fps} fps, {before} Hz to {after} Hz: {recorded}"
                );
            }
        }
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
