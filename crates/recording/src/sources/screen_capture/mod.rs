#[cfg(target_os = "macos")]
use crate::SendableShareableContent;
use cap_cursor_capture::CursorCropBounds;
use cap_media_info::{AudioInfo, VideoInfo, ensure_even};
use scap_targets::{Display, DisplayId, Window, WindowId, bounds::*};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::time::SystemTime;
use tracing::*;

pub mod cadence;
pub mod desktop_area;
pub mod frame_accounting;
pub use desktop_area::*;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod linux_dmabuf_import;
#[cfg(target_os = "linux")]
mod linux_shm;
#[cfg(target_os = "linux")]
pub use linux::*;

pub struct StopCapturing;

#[derive(Debug, Clone, thiserror::Error)]
pub enum StopCapturingError {
    #[error("NotCapturing")]
    NotCapturing,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CaptureWindow {
    pub id: WindowId,
    pub owner_name: String,
    pub name: String,
    pub bounds: LogicalBounds,
    pub refresh_rate: u32,
    pub bundle_identifier: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CaptureDisplay {
    pub id: DisplayId,
    pub name: String,
    pub refresh_rate: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CaptureArea {
    pub screen: CaptureDisplay,
    pub bounds: LogicalBounds,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", tag = "variant")]
pub enum ScreenCaptureTarget {
    Window {
        id: WindowId,
    },
    Display {
        id: DisplayId,
    },
    Area {
        screen: DisplayId,
        bounds: LogicalBounds,
    },
    DesktopArea {
        bounds: PhysicalBounds,
        screens: Vec<DisplayId>,
    },
    CameraOnly,
    AudioOnly,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
pub enum LinuxCaptureSource {
    Display,
    Window { id: WindowId },
    Area,
}

#[cfg(target_os = "linux")]
impl LinuxCaptureSource {
    pub fn from_target(target: &ScreenCaptureTarget) -> Self {
        match target {
            ScreenCaptureTarget::Window { id } => Self::Window { id: id.clone() },
            ScreenCaptureTarget::Area { .. } | ScreenCaptureTarget::DesktopArea { .. } => {
                Self::Area
            }
            ScreenCaptureTarget::Display { .. }
            | ScreenCaptureTarget::CameraOnly
            | ScreenCaptureTarget::AudioOnly => Self::Display,
        }
    }
}

impl ScreenCaptureTarget {
    pub fn is_audio_only(&self) -> bool {
        matches!(self, Self::AudioOnly)
    }

    pub fn is_area(&self) -> bool {
        matches!(self, Self::Area { .. } | Self::DesktopArea { .. })
    }

    pub fn display(&self) -> Option<Display> {
        match self {
            Self::Display { id } => Display::from_id(id),
            Self::Window { id } => Window::from_id(id).and_then(|w| w.display()),
            Self::Area { screen, .. } => Display::from_id(screen),
            Self::DesktopArea { screens, .. } => screens.first().and_then(Display::from_id),
            Self::CameraOnly | Self::AudioOnly => None,
        }
    }

    pub fn window(&self) -> Option<WindowId> {
        match self {
            Self::Window { id } => Some(id.clone()),
            _ => None,
        }
    }

    pub fn cursor_crop(&self) -> Option<CursorCropBounds> {
        match self {
            Self::Display { .. } => {
                #[cfg(target_os = "macos")]
                #[allow(clippy::needless_return)]
                {
                    let display = self.display()?;
                    return Some(CursorCropBounds::new_macos(LogicalBounds::new(
                        LogicalPosition::new(0.0, 0.0),
                        display.raw_handle().logical_size()?,
                    )));
                }

                #[cfg(windows)]
                #[allow(clippy::needless_return)]
                {
                    let display = self.display()?;
                    return Some(CursorCropBounds::new_windows(PhysicalBounds::new(
                        PhysicalPosition::new(0.0, 0.0),
                        display.raw_handle().physical_size()?,
                    )));
                }

                #[cfg(target_os = "linux")]
                #[allow(clippy::needless_return)]
                {
                    let display = self.display()?;
                    return Some(CursorCropBounds::new_linux(PhysicalBounds::new(
                        PhysicalPosition::new(0.0, 0.0),
                        display.raw_handle().physical_size()?,
                    )));
                }
            }
            Self::Window { id } => {
                let window = Window::from_id(id)?;

                #[cfg(target_os = "macos")]
                #[allow(clippy::needless_return)]
                {
                    let display = self.display()?;
                    let display_position = display.raw_handle().logical_position();
                    let window_bounds = window.raw_handle().logical_bounds()?;

                    return Some(CursorCropBounds::new_macos(LogicalBounds::new(
                        LogicalPosition::new(
                            window_bounds.position().x() - display_position.x(),
                            window_bounds.position().y() - display_position.y(),
                        ),
                        window_bounds.size(),
                    )));
                }

                #[cfg(windows)]
                #[allow(clippy::needless_return)]
                {
                    let display_bounds = self.display()?.raw_handle().physical_bounds()?;
                    let window_bounds = window.raw_handle().physical_bounds()?;
                    let relative = PhysicalBounds::new(
                        PhysicalPosition::new(
                            window_bounds.position().x() - display_bounds.position().x(),
                            window_bounds.position().y() - display_bounds.position().y(),
                        ),
                        PhysicalSize::new(
                            window_bounds.size().width(),
                            window_bounds.size().height(),
                        ),
                    );

                    return Some(CursorCropBounds::new_windows(
                        window_crop_on_display(relative, display_bounds.size()).unwrap_or(relative),
                    ));
                }

                #[cfg(target_os = "linux")]
                #[allow(clippy::needless_return)]
                {
                    let display_bounds = self.display()?.raw_handle().physical_bounds()?;
                    let window_bounds = window.raw_handle().physical_bounds()?;

                    return Some(CursorCropBounds::new_linux(PhysicalBounds::new(
                        PhysicalPosition::new(
                            window_bounds.position().x() - display_bounds.position().x(),
                            window_bounds.position().y() - display_bounds.position().y(),
                        ),
                        PhysicalSize::new(
                            window_bounds.size().width(),
                            window_bounds.size().height(),
                        ),
                    )));
                }
            }
            Self::Area { bounds, .. } => {
                #[cfg(target_os = "macos")]
                #[allow(clippy::needless_return)]
                {
                    return Some(CursorCropBounds::new_macos(*bounds));
                }

                #[cfg(windows)]
                #[allow(clippy::needless_return)]
                {
                    let display = self.display()?;
                    let bounds = logical_area_to_physical_bounds(
                        *bounds,
                        display.logical_size()?,
                        display.physical_size()?,
                    )?;

                    return Some(CursorCropBounds::new_windows(bounds));
                }

                #[cfg(target_os = "linux")]
                #[allow(clippy::needless_return)]
                {
                    let display = self.display()?;
                    let bounds = logical_area_to_physical_bounds(
                        *bounds,
                        display.logical_size()?,
                        display.physical_size()?,
                    )?;

                    return Some(CursorCropBounds::new_linux(bounds));
                }
            }
            Self::DesktopArea { bounds, screens } => {
                #[cfg(windows)]
                {
                    let plan = self.resolve_windows_desktop_area_plan()?;
                    let anchor_bounds = Display::from_id(screens.first()?)?
                        .raw_handle()
                        .physical_bounds()?;
                    let _ = bounds;
                    Some(CursorCropBounds::new_windows(desktop_area_cursor_crop(
                        anchor_bounds,
                        &plan,
                    )))
                }

                #[cfg(not(windows))]
                {
                    let _ = (bounds, screens);
                    None
                }
            }
            Self::CameraOnly | Self::AudioOnly => None,
        }
    }

    #[cfg(windows)]
    pub fn resolve_windows_desktop_area_plan(&self) -> Option<DesktopAreaPlan> {
        let Self::DesktopArea { bounds, screens } = self else {
            return None;
        };
        if screens.len() < 2 {
            return None;
        }
        let mut monitors = Vec::with_capacity(screens.len());
        for id in screens {
            let display = Display::from_id(id)?;
            let physical_bounds = display.raw_handle().physical_bounds()?;
            monitors.push((id.clone(), physical_bounds));
        }
        let plan = resolve_desktop_area_plan(*bounds, &monitors)?;
        (plan.regions.len() == screens.len()).then_some(plan)
    }

    pub fn physical_size(&self) -> Option<PhysicalSize> {
        match self {
            Self::Display { id } => Display::from_id(id).and_then(|d| d.physical_size()),
            Self::Window { id } => Window::from_id(id).and_then(|w| w.physical_size()),
            Self::Area { bounds, .. } => {
                let display = self.display()?;

                #[cfg(target_os = "macos")]
                {
                    let scale = display.physical_size()?.width() / display.logical_size()?.width();
                    let size = bounds.size();

                    Some(PhysicalSize::new(
                        size.width() * scale,
                        size.height() * scale,
                    ))
                }

                #[cfg(any(windows, target_os = "linux"))]
                {
                    Some(
                        logical_area_to_physical_bounds(
                            *bounds,
                            display.logical_size()?,
                            display.physical_size()?,
                        )?
                        .size(),
                    )
                }
            }
            Self::DesktopArea { bounds, .. } => {
                #[cfg(windows)]
                {
                    self.resolve_windows_desktop_area_plan()
                        .map(|plan| {
                            PhysicalSize::new(
                                f64::from(plan.canvas_width),
                                f64::from(plan.canvas_height),
                            )
                        })
                        .or_else(|| Some(bounds.size()))
                }
                #[cfg(not(windows))]
                {
                    Some(bounds.size())
                }
            }
            Self::CameraOnly | Self::AudioOnly => None,
        }
    }

    pub fn title(&self) -> Option<String> {
        match self {
            Self::Display { id } => Display::from_id(id).and_then(|d| d.name()),
            Self::Window { id } => Window::from_id(id).and_then(|w| w.name()),
            Self::Area { screen, .. } => Display::from_id(screen).and_then(|d| d.name()),
            Self::DesktopArea { screens, .. } => {
                let names: Vec<String> = screens
                    .iter()
                    .filter_map(|id| Display::from_id(id).and_then(|d| d.name()))
                    .collect();
                if names.is_empty() {
                    Some("Multi-Display".to_string())
                } else {
                    Some(names.join(" + "))
                }
            }
            Self::CameraOnly => Some("Camera".to_string()),
            Self::AudioOnly => Some("Audio".to_string()),
        }
    }

    pub fn kind_str(&self) -> &str {
        match self {
            ScreenCaptureTarget::Display { .. } => "Display",
            ScreenCaptureTarget::Window { .. } => "Window",
            ScreenCaptureTarget::Area { .. } | ScreenCaptureTarget::DesktopArea { .. } => "Area",
            ScreenCaptureTarget::CameraOnly => "Camera",
            ScreenCaptureTarget::AudioOnly => "Audio",
        }
    }
}

pub struct ScreenCaptureConfig<TCaptureFormat: ScreenCaptureFormat> {
    config: Config,
    video_info: VideoInfo,
    start_time: SystemTime,
    pub system_audio: bool,
    _phantom: std::marker::PhantomData<TCaptureFormat>,
    #[cfg(windows)]
    d3d_device: ::windows::Win32::Graphics::Direct3D11::ID3D11Device,
    #[cfg(target_os = "macos")]
    shareable_content: cidre::arc::R<cidre::sc::ShareableContent>,
    #[cfg(target_os = "macos")]
    pub excluded_windows: Vec<WindowId>,
    #[cfg(target_os = "macos")]
    hide_desktop_icons: bool,
    #[cfg(target_os = "macos")]
    leave_out_hidden_sinks: bool,
}

fn constrain_capture_size(size: PhysicalSize, max_size: Option<(u32, u32)>) -> PhysicalSize {
    let width = size.width() as u32;
    let height = size.height() as u32;
    let Some((max_width, max_height)) = max_size else {
        return PhysicalSize::new(ensure_even(width) as f64, ensure_even(height) as f64);
    };

    if width <= max_width && height <= max_height {
        return PhysicalSize::new(ensure_even(width) as f64, ensure_even(height) as f64);
    }

    let width_scale = max_width as f64 / width as f64;
    let height_scale = max_height as f64 / height as f64;
    let scale = width_scale.min(height_scale);
    let constrained_width = ensure_even((width as f64 * scale).round() as u32);
    let constrained_height = ensure_even((height as f64 * scale).round() as u32);

    tracing::info!(
        input_width = width,
        input_height = height,
        output_width = constrained_width,
        output_height = constrained_height,
        max_width,
        max_height,
        "Screen capture input constrained for camera recording"
    );

    PhysicalSize::new(constrained_width as f64, constrained_height as f64)
}

impl<T: ScreenCaptureFormat> std::fmt::Debug for ScreenCaptureConfig<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenCaptureSource")
            // .field("bounds", &self.bounds)
            // .field("output_resolution", &self.output_resolution)
            .field("fps", &self.config.fps)
            .field("video_info", &self.video_info)
            .finish()
    }
}

unsafe impl<T: ScreenCaptureFormat> Send for ScreenCaptureConfig<T> {}
unsafe impl<T: ScreenCaptureFormat> Sync for ScreenCaptureConfig<T> {}

pub trait ScreenCaptureFormat {
    type VideoFormat;

    fn pixel_format() -> ffmpeg::format::Pixel;

    fn audio_info() -> AudioInfo;
}

impl<TCaptureFormat: ScreenCaptureFormat> Clone for ScreenCaptureConfig<TCaptureFormat> {
    fn clone(&self) -> Self {
        Self {
            config: self.config.clone(),
            video_info: self.video_info,
            start_time: self.start_time,
            system_audio: self.system_audio,
            _phantom: std::marker::PhantomData,
            #[cfg(windows)]
            d3d_device: self.d3d_device.clone(),
            #[cfg(target_os = "macos")]
            shareable_content: self.shareable_content.clone(),
            #[cfg(target_os = "macos")]
            excluded_windows: self.excluded_windows.clone(),
            #[cfg(target_os = "macos")]
            hide_desktop_icons: self.hide_desktop_icons,
            #[cfg(target_os = "macos")]
            leave_out_hidden_sinks: self.leave_out_hidden_sinks,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    display: DisplayId,
    crop_bounds: Option<CropBounds>,
    fps: u32,
    show_cursor: bool,
    #[cfg(target_os = "linux")]
    linux_source: LinuxCaptureSource,
    /// Capture this window itself rather than a crop of its display.
    #[cfg(any(target_os = "macos", windows))]
    window: Option<WindowId>,
    #[cfg(windows)]
    desktop_area: Option<DesktopAreaPlan>,
}

#[cfg(target_os = "macos")]
pub type CropBounds = LogicalBounds;

/// `bounds` shrunk to whole, even pixel dimensions at `scale`. The encoder
/// needs even frames; a region an odd number of pixels across would be read
/// whole and squeezed a pixel smaller, resampling, and so softening, every
/// line of text. Reading the even region instead copies pixels one to one.
#[cfg(target_os = "macos")]
pub fn even_pixel_crop(bounds: CropBounds, scale: f64) -> CropBounds {
    let size = bounds.size();
    let pixels = |points: f64| ensure_even((points * scale).floor() as u32) as f64 / scale;
    LogicalBounds::new(
        bounds.position(),
        LogicalSize::new(pixels(size.width()), pixels(size.height())),
    )
}

/// The part of the screen a window-only frame covers once `window` has been
/// resized to a shape other than the frame's `aspect` (width over height).
/// ScreenCaptureKit scales the window to fit the frame and pins it to the
/// top left, so the frame reaches past the window's right or bottom edge.
#[cfg(target_os = "macos")]
pub fn window_frame_bounds(window: CropBounds, aspect: f64) -> CropBounds {
    let size = window.size();
    if !aspect.is_finite() || aspect <= 0. || size.width() <= 0. || size.height() <= 0. {
        return window;
    }
    let size = if size.width() / size.height() > aspect {
        LogicalSize::new(size.width(), size.width() / aspect)
    } else {
        LogicalSize::new(size.height() * aspect, size.height())
    };
    LogicalBounds::new(window.position(), size)
}

#[cfg(windows)]
pub type CropBounds = PhysicalBounds;

#[cfg(target_os = "linux")]
pub type CropBounds = PhysicalBounds;

/// The part of a window that lies on its display, in display pixels. A
/// screen-region capture cannot copy pixels from past the display's edge, and
/// asking it to dropped every frame (#3594).
#[cfg(any(windows, test))]
pub(crate) fn window_crop_on_display(
    window: PhysicalBounds,
    display: PhysicalSize,
) -> Option<PhysicalBounds> {
    let axis = |position: f64, size: f64, extent: f64| {
        if !position.is_finite() || !size.is_finite() || !extent.is_finite() {
            return None;
        }
        let start = position.clamp(0.0, extent);
        let end = (position + size).clamp(0.0, extent);
        (end - start >= 2.0).then_some((start, end - start))
    };
    let (x, width) = axis(
        window.position().x(),
        window.size().width(),
        display.width(),
    )?;
    let (y, height) = axis(
        window.position().y(),
        window.size().height(),
        display.height(),
    )?;
    Some(PhysicalBounds::new(
        PhysicalPosition::new(x, y),
        PhysicalSize::new(width, height),
    ))
}

#[cfg(any(windows, target_os = "linux", test))]
pub(crate) fn logical_area_to_physical_bounds(
    bounds: LogicalBounds,
    logical_display_size: LogicalSize,
    physical_display_size: PhysicalSize,
) -> Option<PhysicalBounds> {
    let (x, width) = logical_axis_to_physical(
        bounds.position().x(),
        bounds.size().width(),
        logical_display_size.width(),
        physical_display_size.width(),
    )?;
    let (y, height) = logical_axis_to_physical(
        bounds.position().y(),
        bounds.size().height(),
        logical_display_size.height(),
        physical_display_size.height(),
    )?;

    Some(PhysicalBounds::new(
        PhysicalPosition::new(x, y),
        PhysicalSize::new(width, height),
    ))
}

#[cfg(any(windows, target_os = "linux", test))]
fn logical_axis_to_physical(
    position: f64,
    size: f64,
    logical_extent: f64,
    physical_extent: f64,
) -> Option<(f64, f64)> {
    if !position.is_finite()
        || !size.is_finite()
        || !logical_extent.is_finite()
        || !physical_extent.is_finite()
        || logical_extent <= 0.0
        || physical_extent <= 0.0
    {
        return None;
    }

    let start = position.clamp(0.0, logical_extent);
    let end = (position + size).clamp(0.0, logical_extent);
    let scale = physical_extent / logical_extent;
    let physical_start = (start.min(end) * scale).round();
    let physical_end = (start.max(end) * scale).round();
    let min_size = 2.0_f64.min(physical_extent);
    let size = (physical_end - physical_start).clamp(min_size, physical_extent);
    let position = physical_start.min(physical_extent - size).max(0.0);

    Some((position, size))
}

impl Config {
    pub fn fps(&self) -> u32 {
        self.fps
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ScreenCaptureInitError {
    #[error("NoDisplay")]
    NoDisplay,
    #[error("NoWindow")]
    NoWindow,
    #[error("Bounds")]
    NoBounds,
}

impl<TCaptureFormat: ScreenCaptureFormat> ScreenCaptureConfig<TCaptureFormat> {
    #[allow(clippy::too_many_arguments)]
    pub async fn init(
        display: scap_targets::Display,
        crop_bounds: Option<CropBounds>,
        show_cursor: bool,
        max_fps: u32,
        max_capture_size: Option<(u32, u32)>,
        start_time: SystemTime,
        system_audio: bool,
        #[cfg(any(target_os = "macos", windows))] window: Option<WindowId>,
        #[cfg(target_os = "linux")] linux_source: LinuxCaptureSource,
        #[cfg(windows)] d3d_device: ::windows::Win32::Graphics::Direct3D11::ID3D11Device,
        #[cfg(target_os = "macos")] shareable_content: SendableShareableContent,
        #[cfg(target_os = "macos")] excluded_windows: Vec<WindowId>,
        // Display and area recordings leave out the audio of apps that only
        // play to a hidden virtual device; audio-only recordings keep it.
        #[cfg(target_os = "macos")] leave_out_hidden_sinks: bool,
    ) -> Result<Self, ScreenCaptureInitError> {
        cap_fail::fail!("ScreenCaptureSource::init");

        let fps = capture_fps(max_fps, display.refresh_rate());

        // Read exactly as many pixels as the frame holds (see `even_pixel_crop`).
        #[cfg(target_os = "macos")]
        let crop_bounds = crop_bounds
            .map(|bounds| even_pixel_crop(bounds, display.raw_handle().scale().unwrap_or(1.0)));

        let native_output_size: PhysicalSize = {
            #[cfg(target_os = "macos")]
            {
                crop_bounds.and_then(|b| {
                    let logical_size = b.size();
                    let scale = display.raw_handle().scale()?;
                    let width = ensure_even((logical_size.width() * scale).round() as u32) as f64;
                    let height = ensure_even((logical_size.height() * scale).round() as u32) as f64;
                    Some(PhysicalSize::new(width, height))
                })
            }

            #[cfg(target_os = "windows")]
            {
                window
                    .as_ref()
                    .and_then(window_capture_size)
                    .or_else(|| crop_bounds.map(|b| b.size().map(|v| (v / 2.0).floor() * 2.0)))
            }

            #[cfg(target_os = "linux")]
            {
                crop_bounds.map(|b| b.size().map(|v| (v / 2.0).floor() * 2.0))
            }
        }
        .or_else(|| display.physical_size())
        .ok_or(ScreenCaptureInitError::NoBounds)?;
        let output_size = constrain_capture_size(native_output_size, max_capture_size);

        // Diagnostic anchor for area/crop capture: `crop_bounds` is the region the
        // capturer will read (physical px on Windows/Linux, logical pts on macOS).
        // For a selection spanning the whole monitor the crop size should match the
        // display's physical size — a smaller value here means the overlay/crop was
        // computed against the wrong coordinate space.
        // (Hoisted into a local because `use tracing::*` glob-imports a `display`
        // helper that would otherwise shadow the `display` binding inside the macro.)
        let display_physical_size = display.physical_size();
        tracing::info!(
            crop_bounds = ?crop_bounds,
            ?display_physical_size,
            native_output_width = native_output_size.width(),
            native_output_height = native_output_size.height(),
            output_width = output_size.width(),
            output_height = output_size.height(),
            "Screen capture configured"
        );

        Ok(Self {
            config: Config {
                display: display.id(),
                crop_bounds,
                fps,
                show_cursor,
                #[cfg(target_os = "linux")]
                linux_source,
                #[cfg(any(target_os = "macos", windows))]
                window,
                #[cfg(windows)]
                desktop_area: None,
            },
            video_info: VideoInfo::from_raw_ffmpeg(
                TCaptureFormat::pixel_format(),
                output_size.width() as u32,
                output_size.height() as u32,
                fps,
            ),
            start_time,
            system_audio,
            _phantom: std::marker::PhantomData,
            #[cfg(windows)]
            d3d_device,
            #[cfg(target_os = "macos")]
            shareable_content: shareable_content.retained(),
            #[cfg(target_os = "macos")]
            hide_desktop_icons: shareable_content.hide_desktop_icons,
            #[cfg(target_os = "macos")]
            excluded_windows,
            #[cfg(target_os = "macos")]
            leave_out_hidden_sinks,
        })
    }

    #[cfg(windows)]
    #[allow(clippy::too_many_arguments)]
    pub async fn init_desktop_area(
        anchor_display: scap_targets::Display,
        plan: DesktopAreaPlan,
        show_cursor: bool,
        max_fps: u32,
        max_capture_size: Option<(u32, u32)>,
        start_time: SystemTime,
        system_audio: bool,
        d3d_device: ::windows::Win32::Graphics::Direct3D11::ID3D11Device,
    ) -> Result<Self, ScreenCaptureInitError> {
        cap_fail::fail!("ScreenCaptureSource::init");

        let max_refresh = plan
            .regions
            .iter()
            .filter_map(|region| Display::from_id(&region.display_id))
            .map(|display| validated_refresh_rate(display.refresh_rate()))
            .max()
            .unwrap_or_else(|| validated_refresh_rate(anchor_display.refresh_rate()));
        let fps = std::cmp::max(1, std::cmp::min(max_fps, max_refresh));

        let native_output_size =
            PhysicalSize::new(f64::from(plan.canvas_width), f64::from(plan.canvas_height));
        let output_size = constrain_capture_size(native_output_size, max_capture_size);

        tracing::info!(
            regions = plan.regions.len(),
            canvas_width = plan.canvas_width,
            canvas_height = plan.canvas_height,
            output_width = output_size.width(),
            output_height = output_size.height(),
            fps,
            "Multi-monitor desktop area capture configured"
        );

        Ok(Self {
            config: Config {
                display: anchor_display.id(),
                crop_bounds: None,
                fps,
                show_cursor,
                window: None,
                desktop_area: Some(plan),
            },
            video_info: VideoInfo::from_raw_ffmpeg(
                TCaptureFormat::pixel_format(),
                output_size.width() as u32,
                output_size.height() as u32,
                fps,
            ),
            start_time,
            system_audio,
            _phantom: std::marker::PhantomData,
            d3d_device,
        })
    }

    #[cfg(windows)]
    pub fn d3d_device(&self) -> &::windows::Win32::Graphics::Direct3D11::ID3D11Device {
        &self.d3d_device
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn info(&self) -> VideoInfo {
        self.video_info
    }

    pub fn audio_info(&self) -> AudioInfo {
        TCaptureFormat::audio_info()
    }
}

pub fn capture_fps<T>(max_fps: u32, reported_refresh_rate: T) -> u32
where
    T: Into<f64>,
{
    std::cmp::max(
        1,
        std::cmp::min(max_fps, validated_refresh_rate(reported_refresh_rate)),
    )
}

fn validated_refresh_rate<T>(reported_refresh_rate: T) -> u32
where
    T: Into<f64>,
{
    let reported_refresh_rate = reported_refresh_rate.into();
    let fallback_refresh = 60;
    let rounded_refresh = reported_refresh_rate.round();
    let is_invalid_refresh = !rounded_refresh.is_finite() || rounded_refresh <= 0.0;
    let capped_refresh = if is_invalid_refresh {
        fallback_refresh as f64
    } else {
        rounded_refresh.min(500.0)
    };

    if is_invalid_refresh {
        warn!(
            ?reported_refresh_rate,
            fallback = fallback_refresh,
            "Display reported invalid refresh rate; falling back to default"
        );
        fallback_refresh
    } else {
        capped_refresh as u32
    }
}

pub fn list_displays() -> Vec<(CaptureDisplay, Display)> {
    scap_targets::Display::list()
        .into_iter()
        .map(|display| {
            let refresh_rate = validated_refresh_rate(display.raw_handle().refresh_rate());

            (
                CaptureDisplay {
                    id: display.id(),
                    name: display
                        .name()
                        .unwrap_or_else(|| format!("Display {}", display.id())),
                    refresh_rate,
                },
                display,
            )
        })
        .collect()
}

// NSFloatingWindowLevel is 3; Stay On Top moves Simulator windows to this level.
#[cfg(target_os = "macos")]
const MACOS_FLOATING_WINDOW_LEVEL: i32 = 3;

#[cfg(target_os = "macos")]
pub fn is_listable_macos_window(
    level: Option<i32>,
    owner_name: &str,
    bundle_identifier: Option<&str>,
    include_accessory_panels: bool,
    is_accessory_application: bool,
) -> bool {
    if owner_name == "Window Server" {
        return false;
    }

    if level == Some(0) {
        return true;
    }

    let is_third_party_bundle = bundle_identifier.is_some_and(|identifier| {
        !identifier.starts_with("com.apple.") && !identifier.starts_with("so.cap.desktop")
    });

    if is_accessory_application {
        return matches!(level, Some(level) if level > 0)
            && include_accessory_panels
            && is_third_party_bundle;
    }

    level == Some(MACOS_FLOATING_WINDOW_LEVEL)
        && bundle_identifier.is_some_and(|identifier| !identifier.starts_with("so.cap.desktop"))
}

pub fn list_windows() -> Vec<(CaptureWindow, Window)> {
    list_windows_inner(false)
}

pub fn list_excludable_windows() -> Vec<(CaptureWindow, Window)> {
    list_windows_inner(true)
}

fn list_windows_inner(_include_accessory_panels: bool) -> Vec<(CaptureWindow, Window)> {
    scap_targets::Window::list()
        .into_iter()
        .flat_map(|v| {
            let name = v.name()?;

            if name.is_empty() {
                return None;
            }

            #[cfg(target_os = "macos")]
            let (owner_name, bundle_identifier) = {
                let owner_name = v.owner_name()?;
                let level = v.raw_handle().level();
                let bundle_identifier = v.raw_handle().bundle_identifier();
                let is_accessory_application = matches!(level, Some(level) if level > 0)
                    && v.raw_handle().is_accessory_application();

                if !is_listable_macos_window(
                    level,
                    &owner_name,
                    bundle_identifier.as_deref(),
                    _include_accessory_panels,
                    is_accessory_application,
                ) {
                    return None;
                }

                (owner_name, bundle_identifier)
            };

            #[cfg(windows)]
            {
                if !v.raw_handle().is_valid() || !v.raw_handle().is_on_screen() {
                    return None;
                }
            }

            #[cfg(not(target_os = "macos"))]
            let owner_name = v.owner_name()?;

            #[cfg(not(target_os = "macos"))]
            let bundle_identifier = None;

            let refresh_rate = v
                .display()
                .map(|display| validated_refresh_rate(display.raw_handle().refresh_rate()))?;

            Some((
                CaptureWindow {
                    id: v.id(),
                    name,
                    owner_name,
                    bounds: v.display_relative_logical_bounds()?,
                    refresh_rate,
                    bundle_identifier,
                },
                v,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_rate_follows_the_display_up_to_the_studio_ceiling() {
        let ceiling = crate::defaults::MAX_STUDIO_FPS;
        for (refresh, expected) in [
            (60.0, 60),
            (59.94, 60),
            (120.0, 120),
            (144.0, 144),
            (165.0, 165),
            (240.0, 240),
            (360.0, 240),
            (0.0, 60),
            (f64::NAN, 60),
        ] {
            assert_eq!(
                capture_fps(ceiling, refresh),
                expected.min(ceiling),
                "{refresh} Hz"
            );
        }
        for (max_fps, refresh, expected) in [
            (60, 144.0, 60),
            (144, 60.0, 60),
            (144, 165.0, 144),
            (24, 60.0, 24),
            (0, 60.0, 1),
        ] {
            assert_eq!(
                capture_fps(max_fps, refresh),
                expected,
                "{max_fps} fps on {refresh} Hz"
            );
        }
    }

    #[test]
    fn h264_bounded_capture_matches_the_encoder_downscale() {
        for (width, height) in [
            (5120, 2880),
            (6016, 3384),
            (5120, 2160),
            (2880, 5120),
            (4096, 2304),
        ] {
            let bounded = constrain_capture_size(
                PhysicalSize::new(width as f64, height as f64),
                Some((crate::H264_MAX_DIMENSION, crate::H264_MAX_DIMENSION)),
            );
            let encoder_size =
                crate::calculate_gpu_compatible_size(width, height, crate::H264_MAX_DIMENSION)
                    .unwrap_or((width, height));
            assert_eq!(
                (bounded.width() as u32, bounded.height() as u32),
                encoder_size,
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn studio_display_recording_size_matches_the_capture_and_encoder_path() {
        for ((width, height), expected) in [
            ((1280, 720), (1280, 720)),
            ((1366, 768), (1366, 768)),
            ((1365, 767), (1364, 766)),
            ((1920, 1080), (1920, 1080)),
            ((2560, 1440), (2560, 1440)),
            ((3440, 1440), (3440, 1440)),
            ((3024, 1964), (3024, 1964)),
            ((3456, 2234), (3456, 2234)),
            ((3840, 2160), (3840, 2160)),
            ((4096, 2160), (4096, 2160)),
            ((5120, 2880), (4096, 2304)),
            ((6016, 3384), (4096, 2304)),
            ((7680, 4320), (4096, 2304)),
            ((5120, 1440), (4096, 1152)),
            ((2160, 3840), (2160, 3840)),
            ((2880, 5120), (2304, 4096)),
        ] {
            let recorded = crate::studio_recording::studio_display_recording_size(width, height);
            assert_eq!(recorded, expected, "{width}x{height}");

            for max_capture_size in [
                None,
                Some((crate::H264_MAX_DIMENSION, crate::H264_MAX_DIMENSION)),
            ] {
                let captured = constrain_capture_size(
                    PhysicalSize::new(width as f64, height as f64),
                    max_capture_size,
                );
                let (captured_width, captured_height) =
                    (captured.width() as u32, captured.height() as u32);
                let encoded = crate::calculate_gpu_compatible_size(
                    captured_width,
                    captured_height,
                    crate::H264_MAX_DIMENSION,
                )
                .unwrap_or((captured_width, captured_height));
                assert_eq!(encoded, recorded, "{width}x{height} {max_capture_size:?}");
            }
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_window_source_preserves_selected_window_id() {
        let id: WindowId = "247".parse().unwrap();
        let target = ScreenCaptureTarget::Window { id: id.clone() };
        let LinuxCaptureSource::Window { id: selected } = LinuxCaptureSource::from_target(&target)
        else {
            panic!("window target must retain a window source");
        };
        assert_eq!(selected, id);
    }

    #[test]
    fn window_crop_stays_on_its_display() {
        let display = PhysicalSize::new(1920.0, 1080.0);
        let crop = |x: f64, y: f64, width: f64, height: f64| {
            window_crop_on_display(
                PhysicalBounds::new(
                    PhysicalPosition::new(x, y),
                    PhysicalSize::new(width, height),
                ),
                display,
            )
            .map(|bounds| {
                (
                    bounds.position().x(),
                    bounds.position().y(),
                    bounds.size().width(),
                    bounds.size().height(),
                )
            })
        };

        assert_eq!(
            crop(100.0, 50.0, 800.0, 600.0),
            Some((100.0, 50.0, 800.0, 600.0))
        );
        assert_eq!(
            crop(1000.0, 500.0, 1000.0, 700.0),
            Some((1000.0, 500.0, 920.0, 580.0))
        );
        assert_eq!(
            crop(-8.0, -8.0, 1936.0, 1096.0),
            Some((0.0, 0.0, 1920.0, 1080.0))
        );
        assert_eq!(crop(1919.0, 0.0, 400.0, 400.0), None);
        assert_eq!(crop(2000.0, 0.0, 400.0, 400.0), None);
        assert_eq!(crop(f64::NAN, 0.0, 400.0, 400.0), None);
    }

    #[test]
    fn logical_area_to_physical_bounds_scales_each_axis() {
        let bounds = LogicalBounds::new(
            LogicalPosition::new(120.0, 80.0),
            LogicalSize::new(640.0, 360.0),
        );
        let physical = logical_area_to_physical_bounds(
            bounds,
            LogicalSize::new(1920.0, 1080.0),
            PhysicalSize::new(3840.0, 2160.0),
        )
        .unwrap();

        assert_eq!(physical.position().x(), 240.0);
        assert_eq!(physical.position().y(), 160.0);
        assert_eq!(physical.size().width(), 1280.0);
        assert_eq!(physical.size().height(), 720.0);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_window_filter_adds_only_third_party_accessory_panels() {
        assert!(is_listable_macos_window(
            Some(0),
            "Example",
            Some("com.example.app"),
            false,
            false,
        ));
        assert!(!is_listable_macos_window(
            Some(3),
            "FreeCastNotes",
            Some("fi.sherbakov.freecastnotes"),
            false,
            true,
        ));
        assert!(is_listable_macos_window(
            Some(3),
            "FreeCastNotes",
            Some("fi.sherbakov.freecastnotes"),
            true,
            true,
        ));
        assert!(is_listable_macos_window(
            Some(3),
            "Example",
            Some("com.example.app"),
            true,
            false,
        ));
        assert!(!is_listable_macos_window(
            Some(25),
            "Control Centre",
            Some("com.apple.controlcenter"),
            true,
            true,
        ));
        assert!(!is_listable_macos_window(
            Some(3),
            "Cap",
            Some("so.cap.desktop.dev"),
            true,
            true,
        ));
        assert!(!is_listable_macos_window(
            Some(0),
            "Window Server",
            None,
            true,
            false,
        ));
        assert!(!is_listable_macos_window(
            None,
            "Example",
            Some("com.example.app"),
            true,
            true,
        ));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_window_filter_lists_floating_app_windows_in_the_picker() {
        assert!(is_listable_macos_window(
            Some(MACOS_FLOATING_WINDOW_LEVEL),
            "Simulator",
            Some("com.apple.iphonesimulator"),
            false,
            false,
        ));
        assert!(is_listable_macos_window(
            Some(MACOS_FLOATING_WINDOW_LEVEL),
            "Example",
            Some("com.example.app"),
            false,
            false,
        ));
        assert!(!is_listable_macos_window(
            Some(MACOS_FLOATING_WINDOW_LEVEL),
            "Cap",
            Some("so.cap.desktop.dev"),
            false,
            false,
        ));
        assert!(!is_listable_macos_window(
            Some(MACOS_FLOATING_WINDOW_LEVEL),
            "cap-gpui",
            None,
            false,
            false,
        ));
        assert!(!is_listable_macos_window(
            Some(MACOS_FLOATING_WINDOW_LEVEL + 1),
            "Example",
            Some("com.example.app"),
            false,
            false,
        ));
        assert!(!is_listable_macos_window(
            Some(25),
            "Control Centre",
            Some("com.apple.controlcenter"),
            false,
            false,
        ));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_window_filter_preserves_normal_windows_and_rejects_other_levels() {
        for accessory in [false, true] {
            assert!(is_listable_macos_window(
                Some(0),
                "Example",
                None,
                false,
                accessory
            ));
        }
        for level in [None, Some(-1), Some(1), Some(2), Some(4), Some(25)] {
            for include_accessory_panels in [false, true] {
                assert!(!is_listable_macos_window(
                    level,
                    "Example",
                    Some("com.example.app"),
                    include_accessory_panels,
                    false,
                ));
            }
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_window_filter_preserves_accessory_panel_exclusions() {
        for level in [Some(3), Some(25)] {
            for bundle in [
                None,
                Some("com.apple.controlcenter"),
                Some("so.cap.desktop.dev"),
            ] {
                for include_accessory_panels in [false, true] {
                    assert!(!is_listable_macos_window(
                        level,
                        "Panel",
                        bundle,
                        include_accessory_panels,
                        true,
                    ));
                }
            }
            assert!(!is_listable_macos_window(
                level,
                "Panel",
                Some("com.example.app"),
                false,
                true,
            ));
            assert!(is_listable_macos_window(
                level,
                "Panel",
                Some("com.example.app"),
                true,
                true,
            ));
        }
        for level in [Some(0), Some(3)] {
            assert!(!is_listable_macos_window(
                level,
                "Window Server",
                Some("com.example.app"),
                false,
                false,
            ));
        }
    }

    #[test]
    fn logical_area_to_physical_bounds_clamps_to_display() {
        let bounds = LogicalBounds::new(
            LogicalPosition::new(-10.0, 100.0),
            LogicalSize::new(2_000.0, 1_000.0),
        );
        let physical = logical_area_to_physical_bounds(
            bounds,
            LogicalSize::new(1920.0, 1080.0),
            PhysicalSize::new(3840.0, 2160.0),
        )
        .unwrap();

        assert_eq!(physical.position().x(), 0.0);
        assert_eq!(physical.position().y(), 200.0);
        assert_eq!(physical.size().width(), 3840.0);
        assert_eq!(physical.size().height(), 1960.0);
    }

    #[test]
    fn logical_area_to_physical_bounds_keeps_edge_crop_inside_display() {
        let bounds = LogicalBounds::new(
            LogicalPosition::new(1930.0, -20.0),
            LogicalSize::new(100.0, 0.0),
        );
        let physical = logical_area_to_physical_bounds(
            bounds,
            LogicalSize::new(1920.0, 1080.0),
            PhysicalSize::new(3840.0, 2160.0),
        )
        .unwrap();

        assert_eq!(physical.position().x(), 3838.0);
        assert_eq!(physical.position().y(), 0.0);
        assert_eq!(physical.size().width(), 2.0);
        assert_eq!(physical.size().height(), 2.0);
    }

    // Regression coverage for the HiDPI secondary-monitor area bug: a selection
    // that spans the entire overlay (== the display's logical size) must map to
    // the entire physical display, with no truncation, at every common scale.
    // These pin the invariant that made "records ~70% of the selection" possible
    // once the overlay is correctly sized to cover the monitor.
    #[test]
    fn full_selection_covers_full_display_at_every_scale() {
        // (logical_size, physical_size) pairs for 100/125/150/175/200% scaling.
        let scales = [
            (
                LogicalSize::new(1920.0, 1080.0),
                PhysicalSize::new(1920.0, 1080.0),
            ), // 100%
            (
                LogicalSize::new(1536.0, 864.0),
                PhysicalSize::new(1920.0, 1080.0),
            ), // 125%
            (
                LogicalSize::new(1280.0, 720.0),
                PhysicalSize::new(1920.0, 1080.0),
            ), // 150%
            (
                LogicalSize::new(1_097.142_857_142_857, 617.142_857_142_857),
                PhysicalSize::new(1920.0, 1080.0),
            ), // 175%
            (
                LogicalSize::new(1280.0, 720.0),
                PhysicalSize::new(2560.0, 1440.0),
            ), // 200%
        ];

        for (logical, physical) in scales {
            let selection = LogicalBounds::new(LogicalPosition::new(0.0, 0.0), logical);
            let crop = logical_area_to_physical_bounds(selection, logical, physical).unwrap();

            assert_eq!(
                crop.position().x(),
                0.0,
                "full selection must start at x=0 (logical {logical:?})"
            );
            assert_eq!(
                crop.position().y(),
                0.0,
                "full selection must start at y=0 (logical {logical:?})"
            );
            assert_eq!(
                crop.size().width(),
                physical.width(),
                "full selection must span full physical width (logical {logical:?})"
            );
            assert_eq!(
                crop.size().height(),
                physical.height(),
                "full selection must span full physical height (logical {logical:?})"
            );
        }
    }

    #[test]
    fn fractional_area_edges_round_to_pixels_and_stay_inside_the_display() {
        for (position, size, expected) in [
            (100.2, 800.4, (150.0, 1201.0)),
            (-0.2, 100.4, (0.0, 150.0)),
            (1279.8, 10.0, (1918.0, 2.0)),
        ] {
            assert_eq!(
                logical_axis_to_physical(position, size, 1280.0, 1920.0),
                Some(expected),
            );
        }
    }

    #[test]
    fn full_overlay_selection_keeps_native_resolution_at_fractional_scales() {
        for scale in [1.25, 1.5, 1.75] {
            let physical = PhysicalSize::new(1920.0, 1080.0);
            let logical = LogicalSize::new(physical.width() / scale, physical.height() / scale);
            let overlay_size = LogicalSize::new(
                f64::from(logical.width() as f32),
                f64::from(logical.height() as f32),
            );
            let selection = LogicalBounds::new(LogicalPosition::new(0.0, 0.0), overlay_size);
            let crop = logical_area_to_physical_bounds(selection, logical, physical).unwrap();
            let output = constrain_capture_size(crop.size(), None);

            assert_eq!(output.width(), physical.width(), "scale {scale}");
            assert_eq!(output.height(), physical.height(), "scale {scale}");
        }
    }

    #[test]
    fn partial_selection_scales_by_display_dpi() {
        // 150% display: logical 1280x720 backed by physical 1920x1080.
        let logical = LogicalSize::new(1280.0, 720.0);
        let physical = PhysicalSize::new(1920.0, 1080.0);
        let selection = LogicalBounds::new(
            LogicalPosition::new(100.0, 100.0),
            LogicalSize::new(500.0, 300.0),
        );

        let crop = logical_area_to_physical_bounds(selection, logical, physical).unwrap();

        // Every axis multiplied by the 1.5 device scale.
        assert_eq!(crop.position().x(), 150.0);
        assert_eq!(crop.position().y(), 150.0);
        assert_eq!(crop.size().width(), 750.0);
        assert_eq!(crop.size().height(), 450.0);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod even_pixel_crop_tests {
    use super::*;

    #[test]
    fn crops_read_whole_even_pixels() {
        let odd = LogicalBounds::new(LogicalPosition::new(8., 8.), LogicalSize::new(1690., 753.));
        let even = even_pixel_crop(odd, 1.0);
        assert_eq!(even.size().width(), 1690.);
        assert_eq!(even.size().height(), 752.);
        assert_eq!(even.position().x(), 8.);
        // At 2x, a half point is a whole pixel: 753.5 pt is 1507 px, read as 1506.
        let retina = even_pixel_crop(
            LogicalBounds::new(LogicalPosition::new(0., 0.), LogicalSize::new(845., 753.5)),
            2.0,
        );
        assert_eq!(retina.size().width() * 2.0, 1690.);
        assert_eq!(retina.size().height() * 2.0, 1506.);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod window_frame_bounds_tests {
    use super::*;

    // A 684x462 pt window recorded into a 1368x924 frame, then resized.
    const FRAME_ASPECT: f64 = 1368. / 924.;

    #[test]
    fn a_window_of_the_frames_shape_fills_the_frame() {
        let window =
            LogicalBounds::new(LogicalPosition::new(88., 71.), LogicalSize::new(684., 462.));
        let frame = window_frame_bounds(window, FRAME_ASPECT);
        assert_eq!(frame.position(), window.position());
        assert!((frame.size().width() - 684.).abs() < 1e-9);
        assert!((frame.size().height() - 462.).abs() < 1e-9);
    }

    #[test]
    fn a_wider_window_leaves_the_frame_reaching_past_its_bottom() {
        let window = LogicalBounds::new(
            LogicalPosition::new(88., 71.),
            LogicalSize::new(1084., 712.),
        );
        let frame = window_frame_bounds(window, FRAME_ASPECT);
        assert_eq!(frame.position(), window.position());
        assert_eq!(frame.size().width(), 1084.);
        // 1084 pt across 1368 px is 1.262 px a point, so 712 pt fill 898.6 of
        // the 924 rows and the last 25 are below the window.
        assert!((frame.size().height() * 1368. / 1084. - 924.).abs() < 1e-9);
    }

    #[test]
    fn a_narrower_window_leaves_the_frame_reaching_past_its_right_edge() {
        let window = LogicalBounds::new(
            LogicalPosition::new(88., 471.),
            LogicalSize::new(434., 312.),
        );
        let frame = window_frame_bounds(window, FRAME_ASPECT);
        assert_eq!(frame.position(), window.position());
        assert_eq!(frame.size().height(), 312.);
        // 312 pt fill the 924 rows, so 434 pt take 1285.3 of the 1368 columns.
        assert!((frame.size().width() * 924. / 312. - 1368.).abs() < 1e-9);
    }
}
