use cap_recording::screen_capture::ScreenCaptureTarget;
use clap::Args;
use scap_targets::{
    DisplayId, WindowId,
    bounds::{LogicalBounds, LogicalPosition, LogicalSize},
};
use serde::Serialize;

use crate::{OutputFormat, write_json};

#[derive(Clone, Copy, Debug, PartialEq)]
struct ScreenArea([u32; 4]);

impl std::str::FromStr for ScreenArea {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut parts = value.split(',');
        let mut coordinates = [0; 4];
        let usage = "expected x,y,width,height in non-negative logical screen coordinates";
        for coordinate in &mut coordinates {
            *coordinate = parts
                .next()
                .ok_or(usage)?
                .trim()
                .parse()
                .map_err(|_| usage)?;
        }
        if parts.next().is_some() {
            return Err(usage);
        }
        if coordinates[2] < 2 || coordinates[3] < 2 {
            return Err("area width and height must each be at least 2");
        }
        Ok(Self(coordinates))
    }
}

impl ScreenArea {
    fn bounds(self, display: LogicalSize) -> Result<LogicalBounds, String> {
        let [x, y, width, height] = self.0.map(f64::from);
        if !display.width().is_finite()
            || !display.height().is_finite()
            || x + width > display.width()
            || y + height > display.height()
        {
            return Err(format!(
                "--area {x},{y},{width},{height} is outside the screen's logical size {}x{}",
                display.width(),
                display.height()
            ));
        }
        Ok(LogicalBounds::new(
            LogicalPosition::new(x, y),
            LogicalSize::new(width, height),
        ))
    }
}

#[derive(Args, Clone, Default)]
pub struct CaptureTargetArgs {
    #[arg(long, group = "target", help = "Screen ID from `cap targets screens`")]
    screen: Option<DisplayId>,
    #[arg(long, group = "target", help = "Window ID from `cap targets windows`")]
    window: Option<WindowId>,
    #[arg(
        long,
        requires = "screen",
        conflicts_with = "window",
        value_name = "X,Y,WIDTH,HEIGHT",
        help = "Capture a rectangle relative to the screen's top left in logical units (see logicalSize)"
    )]
    area: Option<ScreenArea>,
}

impl CaptureTargetArgs {
    pub fn resolve(&self) -> Result<ScreenCaptureTarget, String> {
        if let Some(id) = &self.screen {
            let display = scap_targets::Display::from_id(id).ok_or_else(|| {
                format!(
                    "Screen with id '{id}' not found. Run `cap targets screens` to list screen ids"
                )
            })?;
            return match self.area {
                Some(area) => Ok(ScreenCaptureTarget::Area {
                    screen: id.clone(),
                    bounds: area.bounds(display.logical_size().ok_or_else(|| {
                        format!("Could not read the logical size of screen '{id}'")
                    })?)?,
                }),
                None => Ok(ScreenCaptureTarget::Display { id: id.clone() }),
            };
        }
        if let Some(id) = &self.window {
            return cap_recording::screen_capture::list_windows()
                .into_iter()
                .find(|(window, _)| &window.id == id)
                .map(|(window, _)| ScreenCaptureTarget::Window { id: window.id })
                .ok_or_else(|| {
                    format!(
                        "Window with id '{id}' not found. Keep it open and unminimized. Run `cap targets windows` to list window ids"
                    )
                });
        }
        Err(
            "No target specified. Pass --screen <id> or --window <id> (see `cap targets`)"
                .to_string(),
        )
    }

    pub fn to_cli_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(id) = &self.screen {
            args.extend(["--screen".to_string(), id.to_string()]);
        }
        if let Some(id) = &self.window {
            args.extend(["--window".to_string(), id.to_string()]);
        }
        if let Some(ScreenArea([x, y, width, height])) = self.area {
            args.extend(["--area".to_string(), format!("{x},{y},{width},{height}")]);
        }
        args
    }
}

pub fn check_window_only_support() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal() {
        return Err("The Wayland portal requires manual window selection and cannot guarantee a window ID for --window-only".to_string());
    }
    #[cfg(target_os = "linux")]
    cap_recording::screen_capture::check_x11_window_capture()
        .map_err(|error| format!("Cannot isolate an X11 window: {error:#}"))?;
    #[cfg(windows)]
    if !cap_recording::screen_capture::supports_isolated_window_capture() {
        return Err(
            "--window-only needs Windows Graphics Capture with cursor hiding support".to_string(),
        );
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenTarget {
    pub index: usize,
    pub id: DisplayId,
    pub name: String,
    pub fps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_rate: Option<f64>,
    pub primary: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub physical_size: Option<Size>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logical_size: Option<Size>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowTarget {
    pub index: usize,
    pub id: WindowId,
    pub name: String,
    pub owner_name: String,
    pub supports_window_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen_id: Option<DisplayId>,
    pub fps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraTarget {
    pub index: usize,
    pub device_id: String,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicTarget {
    pub index: usize,
    /// Device name; this is the value `cap record --mic <name>` expects.
    pub name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AllTargets {
    pub screens: Vec<ScreenTarget>,
    pub windows: Vec<WindowTarget>,
    pub cameras: Vec<CameraTarget>,
    pub mics: Vec<MicTarget>,
}

pub fn screens() -> Vec<ScreenTarget> {
    let primary_id = scap_targets::Display::primary().id();

    cap_recording::screen_capture::list_displays()
        .into_iter()
        .enumerate()
        .map(|(index, (screen, handle))| ScreenTarget {
            index,
            primary: screen.id == primary_id,
            id: screen.id,
            name: screen.name,
            fps: screen.refresh_rate,
            refresh_rate: Some(handle.refresh_rate()).filter(|v| v.is_finite() && *v > 0.0),
            physical_size: handle.physical_size().map(|s| Size {
                width: s.width(),
                height: s.height(),
            }),
            logical_size: handle.logical_size().map(|s| Size {
                width: s.width(),
                height: s.height(),
            }),
        })
        .collect()
}

pub fn windows() -> Vec<WindowTarget> {
    let supports_window_only = check_window_only_support().is_ok();
    cap_recording::screen_capture::list_windows()
        .into_iter()
        .enumerate()
        .map(|(index, (window, handle))| {
            let position = window.bounds.position();
            let size = window.bounds.size();
            WindowTarget {
                index,
                id: window.id,
                name: window.name,
                owner_name: window.owner_name,
                supports_window_only,
                screen_id: handle.display().map(|display| display.id()),
                fps: window.refresh_rate,
                bundle_identifier: window.bundle_identifier,
                bounds: Some(Bounds {
                    x: position.x(),
                    y: position.y(),
                    width: size.width(),
                    height: size.height(),
                }),
            }
        })
        .collect()
}

pub fn cameras() -> Vec<CameraTarget> {
    cap_camera::list_cameras()
        .enumerate()
        .map(|(index, camera)| CameraTarget {
            index,
            device_id: camera.device_id().to_string(),
            display_name: camera.display_name().to_string(),
            model_id: camera.model_id().map(ToString::to_string),
        })
        .collect()
}

pub fn mics() -> Vec<MicTarget> {
    cap_recording::MicrophoneFeed::list_names()
        .into_iter()
        .enumerate()
        .map(|(index, name)| MicTarget { index, name })
        .collect()
}

pub fn all() -> AllTargets {
    AllTargets {
        screens: screens(),
        windows: windows(),
        cameras: cameras(),
        mics: mics(),
    }
}

pub fn print_all(format: OutputFormat) -> Result<(), String> {
    let targets = all();
    match format {
        OutputFormat::Text => {
            print_screen_table(&targets.screens);
            print_window_table(&targets.windows);
            print_camera_table(&targets.cameras);
            print_mic_table(&targets.mics);
            Ok(())
        }
        OutputFormat::Json => write_json(&targets),
    }
}

pub fn print_screens(format: OutputFormat) -> Result<(), String> {
    let screens = screens();
    match format {
        OutputFormat::Text => {
            print_screen_table(&screens);
            Ok(())
        }
        OutputFormat::Json => write_json(&screens),
    }
}

pub fn print_windows(format: OutputFormat) -> Result<(), String> {
    let windows = windows();
    match format {
        OutputFormat::Text => {
            print_window_table(&windows);
            Ok(())
        }
        OutputFormat::Json => write_json(&windows),
    }
}

pub fn print_cameras(format: OutputFormat) -> Result<(), String> {
    let cameras = cameras();
    match format {
        OutputFormat::Text => {
            print_camera_table(&cameras);
            Ok(())
        }
        OutputFormat::Json => write_json(&cameras),
    }
}

pub fn print_mics(format: OutputFormat) -> Result<(), String> {
    let mics = mics();
    match format {
        OutputFormat::Text => {
            print_mic_table(&mics);
            Ok(())
        }
        OutputFormat::Json => write_json(&mics),
    }
}

fn print_screen_table(screens: &[ScreenTarget]) {
    for screen in screens {
        let primary = if screen.primary { " (primary)" } else { "" };
        println!(
            "screen {}:{}\n  id: {}\n  name: {}\n  fps: {}",
            screen.index, primary, screen.id, screen.name, screen.fps
        );
        if let Some(size) = &screen.physical_size {
            println!("  size: {}x{}", size.width as u64, size.height as u64);
        }
    }
}

fn print_window_table(windows: &[WindowTarget]) {
    for window in windows {
        println!(
            "window {}:\n  id: {}\n  name: {}\n  owner: {}\n  fps: {}",
            window.index, window.id, window.name, window.owner_name, window.fps
        );
        if let Some(bundle) = &window.bundle_identifier {
            println!("  bundle: {bundle}");
        }
        if let Some(id) = &window.screen_id {
            println!("  screen: {id}");
        }
        println!("  supports --window-only: {}", window.supports_window_only);
        if let Some(bounds) = &window.bounds {
            println!(
                "  bounds: {}x{} at ({}, {})",
                bounds.width as i64, bounds.height as i64, bounds.x as i64, bounds.y as i64
            );
        }
    }
}

fn print_camera_table(cameras: &[CameraTarget]) {
    for camera in cameras {
        println!(
            "camera {}:\n  device_id: {}\n  name: {}",
            camera.index, camera.device_id, camera.display_name
        );
        if let Some(model_id) = &camera.model_id {
            println!("  model_id: {model_id}");
        }
    }
}

fn print_mic_table(mics: &[MicTarget]) {
    for mic in mics {
        println!("mic {}:\n  name: {}", mic.index, mic.name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn screenshot_area_requires_the_exact_screen_target() {
        for target in [&[][..], &["--window", "1"]] {
            let args = [
                "cap",
                "screenshot",
                "--path",
                "out.png",
                "--area",
                "1,2,3,4",
            ];
            assert!(
                crate::Cli::try_parse_from(args.into_iter().chain(target.iter().copied())).is_err()
            );
        }
    }

    #[test]
    fn area_uses_logical_screen_coordinates_without_clipping_or_wrapping() {
        let screen = LogicalSize::new(1440.0, 900.0);
        let bounds = "20,10,1420,890"
            .parse::<ScreenArea>()
            .unwrap()
            .bounds(screen)
            .unwrap();
        assert_eq!(bounds.position(), LogicalPosition::new(20.0, 10.0));
        assert_eq!(bounds.size(), LogicalSize::new(1420.0, 890.0));
        for value in ["1,0,1440,900", "0,1,1440,900", "4294967295,0,12,25"] {
            assert!(value.parse::<ScreenArea>().unwrap().bounds(screen).is_err());
        }
        for value in [
            "",
            "-1,0,3,4",
            "1,2,3",
            "1,2,3,4,5",
            "0,0,0,4",
            "0,0,4,1",
            "1.4,2,3,4",
        ] {
            assert!(value.parse::<ScreenArea>().is_err(), "{value}");
        }
    }
}
