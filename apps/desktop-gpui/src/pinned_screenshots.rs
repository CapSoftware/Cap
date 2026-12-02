//! Pinned screenshots: an image kept on screen in its own borderless,
//! always-on-top window, for use as a reference while working in other apps.
//!
//! Each pin opens at the image's point size (clamped to the display) and can
//! be moved by dragging, resized from a corner or with a pinch or ⌘-scroll
//! (a zoom badge shows the size while it changes), faded with a two-finger
//! scroll, nudged with the arrow keys and closed with Esc, a middle click or
//! its close button. Lock makes a pin click-through until it is unlocked from
//! the menu bar. "Drag me" drags the file out into another app; the pin
//! closes after a drop unless ⌥ is held.
//!
//! Every way in goes through [`pin_screenshot`]: the menu bar's "Pin to the
//! Screen..." and "Pin Last Screenshot", their shortcuts, and any capture flow
//! that wants a pin. Pins need a window manager that lets a window float and
//! move itself, so they run on macOS and Windows only ([`SUPPORTED`]).

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, CursorStyle, FocusHandle, FontWeight,
    Global, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement as _, Pixels, Point, Render,
    StatefulInteractiveElement as _, Styled, StyledImage as _, Task, Window, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, div, img, point, prelude::FluentBuilder as _, px,
    size, svg,
};
use serde::{Deserialize, Serialize};

use crate::{i18n::tr, platform, theme::LocaleFont as _};

#[cfg(target_os = "macos")]
mod mac;
pub mod settings;
#[cfg(test)]
mod tests;
#[cfg(target_os = "windows")]
mod win;

/// Pins float, move and resize their own windows, which Wayland does not
/// allow and the Linux build has not been proven on, so they are macOS and
/// Windows only. Everywhere else the entry points are hidden.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Dragging an image out into another app is an AppKit drag session.
const DRAG_OUT_SUPPORTED: bool = cfg!(target_os = "macos");

pub const PIN_LAST_HOTKEY: &str = "pinLastScreenshot";
pub const PIN_IMAGE_HOTKEY: &str = "pinImage";
pub const TOGGLE_PINS_HOTKEY: &str = "togglePinsVisibility";
pub const CLOSE_ALL_PINS_HOTKEY: &str = "closeAllPins";

/// The four shortcut slots, in the order the Shortcuts page lists them.
pub const HOTKEYS: [&str; 4] = [
    PIN_IMAGE_HOTKEY,
    PIN_LAST_HOTKEY,
    TOGGLE_PINS_HOTKEY,
    CLOSE_ALL_PINS_HOTKEY,
];

pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 5.0;
pub const MIN_OPACITY: f32 = 0.1;
/// The smallest a pin's shorter side gets, so it never becomes too small to
/// grab again.
pub const MIN_SIDE: f32 = 48.;
/// A display keeps this much room around a pin that opens at its full size.
const DISPLAY_MARGIN: f32 = 0.9;
/// Pixels of two-finger scroll for the whole opacity range.
const OPACITY_SCROLL_RANGE: f32 = 400.;
/// Pixels of ⌘-scroll for doubling the size.
const ZOOM_SCROLL_DOUBLING: f32 = 300.;
const KEY_ZOOM_STEP: f32 = 1.1;
const NUDGE: f32 = 1.;
const NUDGE_FAST: f32 = 10.;
const BADGE_LINGER: Duration = Duration::from_millis(900);
const CORNER_RADIUS: f32 = 10.;
const BUTTON_SIZE: f32 = 20.;
const BUTTON_INSET: f32 = 6.;
const CORNER_HIT: f32 = 14.;
/// `NSFloatingWindowLevel`: over every normal window, under menus, the menu
/// bar and Cap's own capture overlays.
#[cfg(target_os = "macos")]
const PIN_LEVEL: isize = 3;
#[cfg(not(target_os = "macos"))]
const PIN_LEVEL: isize = 1;

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// Settings > Screenshots > Pinned screenshots. Kept in `gpui-state.json`
/// under `pinned_screenshots`; a file without it reads as these defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PinSettings {
    pub rounded_corners: bool,
    pub shadow: bool,
    pub border: bool,
}

impl Default for PinSettings {
    fn default() -> Self {
        Self {
            rounded_corners: true,
            shadow: false,
            border: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Geometry (pure, unit tested)
// ---------------------------------------------------------------------------

pub fn clamp_opacity(opacity: f32) -> f32 {
    if opacity.is_nan() {
        return 1.;
    }
    opacity.clamp(MIN_OPACITY, 1.)
}

/// Two-finger scroll fades the pin: up (positive `delta_y`) makes it more
/// solid, down more transparent.
pub fn opacity_after_scroll(opacity: f32, delta_y: f32) -> f32 {
    clamp_opacity(opacity + delta_y / OPACITY_SCROLL_RANGE)
}

/// The zoom range, then the floor that keeps the shorter side grabbable.
pub fn clamp_zoom(zoom: f32, base: (f32, f32)) -> f32 {
    let zoom = if zoom.is_finite() { zoom } else { 1. };
    let shorter = base.0.min(base.1);
    let floor = if shorter > 0. {
        (MIN_SIDE / shorter).max(MIN_ZOOM)
    } else {
        MIN_ZOOM
    };
    zoom.clamp(floor.min(MAX_ZOOM), MAX_ZOOM)
}

pub fn zoom_percent(zoom: f32) -> u32 {
    (zoom * 100.).round().max(0.) as u32
}

pub fn zoom_after_scroll(zoom: f32, delta_y: f32, base: (f32, f32)) -> f32 {
    clamp_zoom(zoom * 2f32.powf(delta_y / ZOOM_SCROLL_DOUBLING), base)
}

pub fn zoom_after_pinch(zoom: f32, delta: f32, base: (f32, f32)) -> f32 {
    clamp_zoom(zoom * (1. + delta), base)
}

pub fn scaled(base: (f32, f32), zoom: f32) -> (f32, f32) {
    ((base.0 * zoom).round(), (base.1 * zoom).round())
}

/// The image's size in points on a display with `scale` pixels per point.
pub fn point_size(pixels: (u32, u32), scale: f32) -> (f32, f32) {
    let scale = if scale.is_finite() && scale > 0. {
        scale
    } else {
        1.
    };
    (pixels.0 as f32 / scale, pixels.1 as f32 / scale)
}

/// The zoom a new pin opens at: 100%, or smaller when the image would not fit
/// the display's work area.
pub fn opening_zoom(base: (f32, f32), area: (f32, f32)) -> f32 {
    if base.0 <= 0. || base.1 <= 0. {
        return 1.;
    }
    let fit = (area.0 * DISPLAY_MARGIN / base.0).min(area.1 * DISPLAY_MARGIN / base.1);
    clamp_zoom(fit.min(1.), base)
}

/// The origin that centres `size` in `area`.
pub fn centred(area: Bounds<Pixels>, size: (f32, f32)) -> (f32, f32) {
    let x = f32::from(area.origin.x) + (f32::from(area.size.width) - size.0) / 2.;
    let y = f32::from(area.origin.y) + (f32::from(area.size.height) - size.1) / 2.;
    (x.round(), y.round())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrow {
    Left,
    Right,
    Up,
    Down,
}

impl Arrow {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }
}

/// Arrow keys move a pin 1 point, or 10 with ⇧.
pub fn nudge(origin: (f32, f32), arrow: Arrow, fast: bool) -> (f32, f32) {
    let step = if fast { NUDGE_FAST } else { NUDGE };
    match arrow {
        Arrow::Left => (origin.0 - step, origin.1),
        Arrow::Right => (origin.0 + step, origin.1),
        Arrow::Up => (origin.0, origin.1 - step),
        Arrow::Down => (origin.0, origin.1 + step),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [
        Corner::TopLeft,
        Corner::TopRight,
        Corner::BottomLeft,
        Corner::BottomRight,
    ];

    fn east(self) -> bool {
        matches!(self, Self::TopRight | Self::BottomRight)
    }

    fn south(self) -> bool {
        matches!(self, Self::BottomLeft | Self::BottomRight)
    }

    fn cursor(self) -> CursorStyle {
        match self {
            Self::TopLeft | Self::BottomRight => CursorStyle::ResizeUpLeftDownRight,
            Self::TopRight | Self::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
        }
    }
}

/// A corner drag: the pointer's outward travel on either axis scales the pin
/// with its aspect kept, the axis that moved further winning.
pub fn zoom_after_corner_drag(
    start_zoom: f32,
    base: (f32, f32),
    corner: Corner,
    delta: (f32, f32),
) -> f32 {
    let outward_x = if corner.east() { delta.0 } else { -delta.0 };
    let outward_y = if corner.south() { delta.1 } else { -delta.1 };
    let start = scaled(base, start_zoom);
    let by_width = if base.0 > 0. {
        (start.0 + outward_x) / base.0
    } else {
        start_zoom
    };
    let by_height = if base.1 > 0. {
        (start.1 + outward_y) / base.1
    } else {
        start_zoom
    };
    clamp_zoom(by_width.max(by_height), base)
}

/// Where the pin's origin goes when it grows from `start` to `next`, with the
/// corner opposite the dragged one held still.
pub fn anchored_origin(
    origin: (f32, f32),
    start: (f32, f32),
    next: (f32, f32),
    corner: Corner,
) -> (f32, f32) {
    let x = if corner.east() {
        origin.0
    } else {
        origin.0 + start.0 - next.0
    };
    let y = if corner.south() {
        origin.1
    } else {
        origin.1 + start.1 - next.1
    };
    (x, y)
}

/// Pinch and ⌘-scroll keep the pin's centre still.
pub fn centred_origin(origin: (f32, f32), start: (f32, f32), next: (f32, f32)) -> (f32, f32) {
    (
        (origin.0 + (start.0 - next.0) / 2.).round(),
        (origin.1 + (start.1 - next.1) / 2.).round(),
    )
}

/// A path the pin can show: a `.cap` screenshot bundle means its PNG.
pub fn image_path(path: &Path) -> PathBuf {
    if path.extension().and_then(|ext| ext.to_str()) == Some("cap") && path.is_dir() {
        let original = path.join("original.png");
        if original.is_file() {
            return original;
        }
        if let Some(png) = std::fs::read_dir(path).ok().and_then(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("png"))
        }) {
            return png;
        }
    }
    path.to_path_buf()
}

/// The `.cap` bundle a pinned PNG came from, if it is a Cap screenshot.
pub fn owning_bundle(png: &Path) -> Option<PathBuf> {
    let parent = png.parent()?;
    (parent.extension().and_then(|ext| ext.to_str()) == Some("cap")).then(|| parent.to_path_buf())
}

/// The newest screenshot in `dir`, by its PNG's modified time.
pub fn latest_screenshot_in(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("cap"))
        .map(|bundle| image_path(&bundle))
        .filter(|png| png.extension().and_then(|ext| ext.to_str()) == Some("png"))
        .filter_map(|png| {
            let modified = png.metadata().and_then(|meta| meta.modified()).ok()?;
            Some((modified, png))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, png)| png)
}

// ---------------------------------------------------------------------------
// Global state and entry points
// ---------------------------------------------------------------------------

struct PinEntry {
    id: u64,
    handle: WindowHandle<PinView>,
    locked: bool,
}

#[derive(Default)]
struct Pins {
    entries: Vec<PinEntry>,
    hidden: bool,
    next_id: u64,
    last_screenshot: Option<PathBuf>,
    settings: Option<PinSettings>,
}

impl Global for Pins {}

fn pins(cx: &mut App) -> &mut Pins {
    cx.default_global::<Pins>()
}

pub fn settings(cx: &mut App) -> PinSettings {
    let pins = pins(cx);
    *pins
        .settings
        .get_or_insert_with(|| crate::store::load().pinned_screenshots.unwrap_or_default())
}

pub fn set_settings(next: PinSettings, cx: &mut App) {
    pins(cx).settings = Some(next);
    cx.background_executor()
        .spawn(async move {
            crate::store::update(|state| state.pinned_screenshots = Some(next));
        })
        .detach();
    let handles: Vec<_> = pins(cx).entries.iter().map(|entry| entry.handle).collect();
    for handle in handles {
        handle
            .update(cx, |view, window, cx| {
                view.settings = next;
                view.apply_shadow(window, cx);
                cx.notify();
            })
            .ok();
    }
}

pub fn has_pins(cx: &App) -> bool {
    cx.try_global::<Pins>()
        .is_some_and(|pins| !pins.entries.is_empty())
}

pub fn any_locked(cx: &App) -> bool {
    cx.try_global::<Pins>()
        .is_some_and(|pins| pins.entries.iter().any(|entry| entry.locked))
}

pub fn pins_hidden(cx: &App) -> bool {
    cx.try_global::<Pins>().is_some_and(|pins| pins.hidden)
}

/// The capture flow reports each finished screenshot here, so "Pin Last
/// Screenshot" pins it without scanning the library.
pub fn remember_screenshot(png: &Path, cx: &mut App) {
    pins(cx).last_screenshot = Some(png.to_path_buf());
}

/// Pin `path`, a PNG or a `.cap` screenshot bundle, centred on the display
/// under the pointer.
pub fn pin_screenshot(path: PathBuf, cx: &mut App) {
    pin_screenshot_at(path, None, cx);
}

/// Pin `path` with its top-left at `origin` (global points, for example the
/// captured area's own position), or centred on the pointer's display.
pub fn pin_screenshot_at(path: PathBuf, origin: Option<Point<Pixels>>, cx: &mut App) {
    if !SUPPORTED {
        tracing::info!("pinned screenshots are not available on this platform");
        return;
    }
    let png = image_path(&path);
    cx.spawn(async move |cx| {
        let probe = png.clone();
        let dimensions = cx
            .background_executor()
            .spawn(async move { image::image_dimensions(&probe) })
            .await;
        match dimensions {
            Ok(pixels) => {
                cx.update(|cx| open_pin(png, pixels, origin, cx));
            }
            Err(error) => {
                tracing::error!(path = %png.display(), "pinning failed to read the image: {error}");
                // A modal alert re-enters gpui, so it runs outside any update.
                platform::alert_dialog(
                    tr::pinned_screenshots::error_title(),
                    tr::pinned_screenshots::error_unreadable(),
                );
            }
        }
    })
    .detach();
}

pub fn pin_last_screenshot(cx: &mut App) {
    if !SUPPORTED {
        return;
    }
    let remembered = pins(cx)
        .last_screenshot
        .clone()
        .filter(|path| path.is_file());
    cx.spawn(async move |cx| {
        let latest = match remembered {
            Some(path) => Some(path),
            None => {
                cx.background_executor()
                    .spawn(async { latest_screenshot_in(&crate::library::screenshots_dir()) })
                    .await
            }
        };
        match latest {
            Some(path) => cx.update(|cx| pin_screenshot(path, cx)),
            None => platform::alert_dialog(
                tr::pinned_screenshots::error_title(),
                tr::pinned_screenshots::error_no_screenshot(),
            ),
        }
    })
    .detach();
}

/// "Pin to the Screen...": choose an image file, then pin it.
pub fn choose_and_pin(cx: &mut App) {
    if !SUPPORTED {
        return;
    }
    cx.spawn(async move |cx| {
        let Some(path) = crate::import::pick_import_file(
            &[(
                tr::import::filter::image(),
                crate::import::IMAGE_IMPORT_EXTENSIONS,
            )],
            cx,
        )
        .await
        else {
            return;
        };
        cx.update(|cx| pin_screenshot(path, cx));
    })
    .detach();
}

pub fn toggle_visibility(cx: &mut App) {
    let pins = pins(cx);
    if pins.entries.is_empty() {
        pins.hidden = false;
        return;
    }
    pins.hidden = !pins.hidden;
    let hidden = pins.hidden;
    let handles: Vec<_> = pins.entries.iter().map(|entry| entry.handle).collect();
    tracing::info!(hidden, pins = handles.len(), "pins visibility toggled");
    for handle in handles {
        set_window_visible(handle, !hidden, cx);
    }
    crate::tray::refresh_menu(cx);
}

pub fn close_all(cx: &mut App) {
    let handles: Vec<_> = pins(cx).entries.drain(..).map(|entry| entry.handle).collect();
    pins(cx).hidden = false;
    for handle in handles {
        handle.update(cx, |_, window, _| window.remove_window()).ok();
    }
    crate::tray::refresh_menu(cx);
}

pub fn unlock_all(cx: &mut App) {
    let handles: Vec<_> = pins(cx)
        .entries
        .iter()
        .filter(|entry| entry.locked)
        .map(|entry| entry.handle)
        .collect();
    for handle in handles {
        handle
            .update(cx, |view, window, cx| view.set_locked(false, window, cx))
            .ok();
    }
}

fn set_window_visible(handle: WindowHandle<PinView>, visible: bool, cx: &mut App) {
    let native = handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    if let Some(native) = native {
        // Ordering re-enters gpui's window callbacks: no borrow may be held.
        cx.spawn(async move |_| {
            if visible {
                platform::show_native_quietly(&native);
            } else {
                platform::hide_native(&native);
            }
        })
        .detach();
    }
}

fn mark_locked(id: u64, locked: bool, cx: &mut App) {
    if let Some(entry) = pins(cx).entries.iter_mut().find(|entry| entry.id == id) {
        entry.locked = locked;
    }
    crate::tray::refresh_menu(cx);
}

fn forget(id: u64, cx: &mut App) {
    let pins = pins(cx);
    pins.entries.retain(|entry| entry.id != id);
    if pins.entries.is_empty() {
        pins.hidden = false;
    }
    crate::tray::refresh_menu(cx);
}

fn open_pin(png: PathBuf, pixels: (u32, u32), origin: Option<Point<Pixels>>, cx: &mut App) {
    let display = scap_targets::Display::get_containing_cursor()
        .or_else(|| Some(scap_targets::Display::primary()));
    let Some(area) = crate::app_windows::display_work_area(display.as_ref(), cx) else {
        tracing::warn!("no display to pin a screenshot on");
        return;
    };
    let scale = display
        .as_ref()
        .and_then(|display| Some((display.physical_size()?, display.logical_size()?)))
        .map(|(physical, logical)| (physical.width() / logical.width().max(1.)) as f32)
        .unwrap_or(1.);
    let base = point_size(pixels, scale);
    let zoom = opening_zoom(
        base,
        (
            f32::from(area.size.width),
            f32::from(area.size.height),
        ),
    );
    let window_size = scaled(base, zoom);
    let (x, y) = match origin {
        Some(origin) => (f32::from(origin.x), f32::from(origin.y)),
        None => centred(area, window_size),
    };
    let settings = settings(cx);
    let id = {
        let pins = pins(cx);
        pins.next_id += 1;
        pins.next_id
    };
    let bounds = Bounds {
        origin: point(px(x), px(y)),
        size: size(px(window_size.0), px(window_size.1)),
    };
    let display_id = crate::app_windows::gpui_display_id(display.as_ref(), cx);
    let view_png = png.clone();
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |window, cx| {
            cx.new(|cx| PinView::new(id, view_png, base, zoom, settings, bounds, window, cx))
        },
    );
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("pinned screenshot window failed to open: {error:#}");
            return;
        }
    };
    let hidden = {
        let pins = pins(cx);
        pins.entries.push(PinEntry {
            id,
            handle,
            locked: false,
        });
        pins.hidden
    };
    tracing::info!(id, path = %png.display(), zoom, "screenshot pinned");
    let native = handle
        .update(cx, |view, window, cx| {
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: PIN_LEVEL,
                    join_all_spaces: true,
                    shadow: view.settings.shadow,
                },
            );
            platform::take_key_only_on_click(window);
            platform::show_window_without_focus(window);
            let _ = cx;
            platform::native_window(window)
        })
        .ok()
        .flatten();
    crate::app_windows::remove_popup_window_chrome(native, cx);
    // A new pin while the others are hidden brings them all back, so nothing
    // stays out of sight by surprise.
    if hidden {
        toggle_visibility(cx);
    }
    crate::tray::refresh_menu(cx);
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// One step of `CAP_GPUI_AUTO_PIN_STEPS`, run against the newest pin.
#[derive(Debug, Clone, PartialEq)]
pub enum HarnessStep {
    Wait(u64),
    Zoom(f32),
    Opacity(f32),
    Nudge(Arrow, bool),
    Lock(bool),
    Toggle,
    CloseAll,
    Log,
}

/// `wait:500;zoom:1.5;opacity:0.4;nudge:right;nudge:down:fast;lock;unlock;
/// toggle;close_all;log`. Unknown steps are dropped with a log line.
pub fn parse_steps(spec: &str) -> Vec<HarnessStep> {
    spec.split(';')
        .map(str::trim)
        .filter(|step| !step.is_empty())
        .filter_map(|step| {
            let mut parts = step.split(':');
            let parsed = match (parts.next(), parts.next(), parts.next()) {
                (Some("wait"), Some(ms), None) => ms.parse().ok().map(HarnessStep::Wait),
                (Some("zoom"), Some(zoom), None) => zoom.parse().ok().map(HarnessStep::Zoom),
                (Some("opacity"), Some(value), None) => {
                    value.parse().ok().map(HarnessStep::Opacity)
                }
                (Some("nudge"), Some(key), fast) => Arrow::from_key(key)
                    .map(|arrow| HarnessStep::Nudge(arrow, fast == Some("fast"))),
                (Some("lock"), None, None) => Some(HarnessStep::Lock(true)),
                (Some("unlock"), None, None) => Some(HarnessStep::Lock(false)),
                (Some("toggle"), None, None) => Some(HarnessStep::Toggle),
                (Some("close_all"), None, None) => Some(HarnessStep::CloseAll),
                (Some("log"), None, None) => Some(HarnessStep::Log),
                _ => None,
            };
            if parsed.is_none() {
                tracing::error!(step, "CAP_GPUI_AUTO_PIN_STEPS: unknown step");
            }
            parsed
        })
        .collect()
}

/// `CAP_GPUI_AUTO_PIN=<image or .cap>` pins it after `CAP_GPUI_AUTO_PIN_DELAY`
/// ms (default 2000); `CAP_GPUI_AUTO_PIN_STEPS` then drives the newest pin
/// through the same handlers its gestures use, and `log` steps append each
/// pin's real window frame and state to `CAP_GPUI_AUTO_PIN_LOG`.
pub fn drive_from_env(cx: &mut App) {
    let path = std::env::var_os("CAP_GPUI_AUTO_PIN").map(PathBuf::from);
    let steps = std::env::var("CAP_GPUI_AUTO_PIN_STEPS")
        .map(|spec| parse_steps(&spec))
        .unwrap_or_default();
    if path.is_none() && steps.is_empty() {
        return;
    }
    let delay = std::env::var("CAP_GPUI_AUTO_PIN_DELAY")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(2000);
    let log = std::env::var_os("CAP_GPUI_AUTO_PIN_LOG").map(PathBuf::from);
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(delay))
            .await;
        if let Some(path) = path {
            cx.update(|cx| pin_screenshot(path, cx));
            cx.background_executor()
                .timer(Duration::from_millis(1000))
                .await;
        }
        for step in steps {
            tracing::info!(?step, "CAP_GPUI_AUTO_PIN_STEPS");
            if let HarnessStep::Wait(ms) = step {
                cx.background_executor()
                    .timer(Duration::from_millis(ms))
                    .await;
                continue;
            }
            let log = log.clone();
            cx.update(|cx| run_harness_step(step, log.as_deref(), cx));
            // Frames land a runloop turn later; let them settle.
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
        }
    })
    .detach();
}

fn run_harness_step(step: HarnessStep, log: Option<&Path>, cx: &mut App) {
    match step {
        HarnessStep::Toggle => return toggle_visibility(cx),
        HarnessStep::CloseAll => return close_all(cx),
        HarnessStep::Log => return write_harness_log(log, cx),
        HarnessStep::Wait(_) => return,
        _ => {}
    }
    let Some(handle) = pins(cx).entries.last().map(|entry| entry.handle) else {
        tracing::error!("CAP_GPUI_AUTO_PIN_STEPS: no pin to drive");
        return;
    };
    handle
        .update(cx, |view, window, cx| match step {
            HarnessStep::Zoom(zoom) => view.zoom_to(zoom, window, cx),
            HarnessStep::Opacity(opacity) => {
                view.opacity = clamp_opacity(opacity);
                cx.notify();
            }
            HarnessStep::Nudge(arrow, fast) => {
                view.sync_frame(window);
                let origin = nudge(view.origin(), arrow, fast);
                view.set_frame(origin, window, cx);
            }
            HarnessStep::Lock(locked) => view.set_locked(locked, window, cx),
            _ => {}
        })
        .ok();
}

fn write_harness_log(log: Option<&Path>, cx: &mut App) {
    let handles: Vec<_> = pins(cx).entries.iter().map(|entry| entry.handle).collect();
    let hidden = pins(cx).hidden;
    let mut text = String::new();
    for handle in handles {
        if let Ok(line) = handle.update(cx, |view, window, _| {
            let bounds = window.bounds();
            format!(
                "pin={} frame=({:.0},{:.0},{:.0}x{:.0}) zoom={} opacity={:.2} locked={} hidden={} settings={:?}\n",
                view.id,
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
                zoom_percent(view.zoom),
                view.opacity,
                view.locked,
                hidden,
                view.settings,
            )
        }) {
            text.push_str(&line);
        }
    }
    if text.is_empty() {
        text.push_str("pins=0\n");
    }
    tracing::info!(state = %text.trim_end(), "pinned screenshots");
    if let Some(path) = log {
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = file.write_all(text.as_bytes());
        }
    }
}

// ---------------------------------------------------------------------------
// The pin window
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Copy,
    Save,
    OpenInEditor,
    Lock,
    Close,
}

impl MenuAction {
    fn id(self) -> u32 {
        match self {
            Self::Copy => 1,
            Self::Save => 2,
            Self::OpenInEditor => 3,
            Self::Lock => 4,
            Self::Close => 5,
        }
    }

    pub fn from_id(id: u32) -> Option<Self> {
        [
            Self::Copy,
            Self::Save,
            Self::OpenInEditor,
            Self::Lock,
            Self::Close,
        ]
        .into_iter()
        .find(|action| action.id() == id)
    }
}

/// One row of the pin's context menu. `None` is a separator.
pub struct MenuRow {
    pub id: u32,
    /// Read by the native menus, which Linux does not have.
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    pub title: &'static str,
    pub checked: bool,
}

pub fn menu_rows(locked: bool) -> Vec<Option<MenuRow>> {
    let row = |action: MenuAction, title: &'static str, checked: bool| {
        Some(MenuRow {
            id: action.id(),
            title,
            checked,
        })
    };
    vec![
        row(MenuAction::Copy, tr::pinned_screenshots::menu::copy(), false),
        row(MenuAction::Save, tr::pinned_screenshots::menu::save(), false),
        row(
            MenuAction::OpenInEditor,
            tr::pinned_screenshots::menu::open_in_editor(),
            false,
        ),
        None,
        row(MenuAction::Lock, tr::pinned_screenshots::menu::lock(), locked),
        None,
        row(MenuAction::Close, tr::pinned_screenshots::menu::close(), false),
    ]
}

struct CornerDrag {
    corner: Corner,
    start_zoom: f32,
    start_origin: (f32, f32),
    start_pointer: (f32, f32),
}

pub struct PinView {
    id: u64,
    png: PathBuf,
    base: (f32, f32),
    zoom: f32,
    opacity: f32,
    locked: bool,
    hovered: bool,
    settings: PinSettings,
    /// The frame this view last asked for, in global points. The native
    /// frame catches up a runloop turn later, so gestures build on this one.
    frame: Bounds<Pixels>,
    /// Bumped per requested frame; a queued frame that is no longer the
    /// newest is dropped.
    generation: Rc<Cell<u64>>,
    applied: Rc<Cell<u64>>,
    corner_drag: Option<CornerDrag>,
    badge_until: Option<std::time::Instant>,
    badge_task: Option<Task<()>>,
    focus: FocusHandle,
}

impl PinView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u64,
        png: PathBuf,
        base: (f32, f32),
        zoom: f32,
        settings: PinSettings,
        frame: Bounds<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(move |_, cx| forget(id, cx)).detach();
        Self {
            id,
            png,
            base,
            zoom,
            opacity: 1.,
            locked: false,
            hovered: false,
            settings,
            frame,
            generation: Rc::new(Cell::new(0)),
            applied: Rc::new(Cell::new(0)),
            corner_drag: None,
            badge_until: None,
            badge_task: None,
            focus: cx.focus_handle(),
        }
    }

    /// Start a gesture from where the window really is, unless a frame this
    /// view asked for is still on its way (then that one is newer).
    fn sync_frame(&mut self, window: &Window) {
        if self.applied.get() == self.generation.get() {
            self.frame = window.bounds();
        }
    }

    fn origin(&self) -> (f32, f32) {
        (
            f32::from(self.frame.origin.x),
            f32::from(self.frame.origin.y),
        )
    }

    fn set_frame(&mut self, origin: (f32, f32), window: &mut Window, cx: &mut Context<Self>) {
        let (width, height) = scaled(self.base, self.zoom);
        self.frame = Bounds {
            origin: point(px(origin.0), px(origin.1)),
            size: size(px(width), px(height)),
        };
        let Some(native) = platform::native_window(window) else {
            return;
        };
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let generations = self.generation.clone();
        let applied = self.applied.clone();
        let (x, y, width, height) = (
            f64::from(origin.0),
            f64::from(origin.1),
            f64::from(width),
            f64::from(height),
        );
        // `setFrame:` re-enters gpui's window callbacks, so it runs on a
        // fresh runloop turn with no borrow held.
        cx.spawn(async move |_, _| {
            if generations.get() == generation {
                apply_native_frame(&native, x, y, width, height);
            }
            applied.set(applied.get().max(generation));
        })
        .detach();
        cx.notify();
    }

    fn show_badge(&mut self, cx: &mut Context<Self>) {
        self.badge_until = Some(std::time::Instant::now() + BADGE_LINGER);
        self.badge_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BADGE_LINGER).await;
            this.update(cx, |this, cx| {
                this.badge_until = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn badge_visible(&self) -> bool {
        self.corner_drag.is_some()
            || self
                .badge_until
                .is_some_and(|until| until > std::time::Instant::now())
    }

    fn zoom_to(&mut self, zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        let zoom = clamp_zoom(zoom, self.base);
        if (zoom - self.zoom).abs() < f32::EPSILON {
            self.show_badge(cx);
            return;
        }
        self.sync_frame(window);
        let start = scaled(self.base, self.zoom);
        let next = scaled(self.base, zoom);
        let origin = centred_origin(self.origin(), start, next);
        self.zoom = zoom;
        self.set_frame(origin, window, cx);
        self.show_badge(cx);
    }

    fn on_scroll(&mut self, event: &gpui::ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta_y = match event.delta {
            gpui::ScrollDelta::Pixels(delta) => f32::from(delta.y),
            gpui::ScrollDelta::Lines(delta) => delta.y * 16.,
        };
        if delta_y == 0. {
            return;
        }
        if event.modifiers.secondary() {
            let zoom = zoom_after_scroll(self.zoom, delta_y, self.base);
            self.zoom_to(zoom, window, cx);
            return;
        }
        let opacity = opacity_after_scroll(self.opacity, delta_y);
        if opacity != self.opacity {
            self.opacity = opacity;
            cx.notify();
        }
    }

    fn on_pinch(&mut self, event: &gpui::PinchEvent, window: &mut Window, cx: &mut Context<Self>) {
        let zoom = zoom_after_pinch(self.zoom, event.delta, self.base);
        self.zoom_to(zoom, window, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if let Some(arrow) = Arrow::from_key(&keystroke.key)
            && !modifiers.secondary()
        {
            self.sync_frame(window);
            let origin = nudge(self.origin(), arrow, modifiers.shift);
            self.set_frame(origin, window, cx);
            cx.stop_propagation();
            return;
        }
        match (keystroke.key.as_str(), modifiers.secondary()) {
            ("escape", _) | ("w", true) => self.close(window, cx),
            ("c", true) => self.copy(cx),
            ("s", true) => self.save(window, cx),
            ("=" | "+", true) => self.zoom_to(self.zoom * KEY_ZOOM_STEP, window, cx),
            ("-", true) => self.zoom_to(self.zoom / KEY_ZOOM_STEP, window, cx),
            ("0", true) => self.zoom_to(1., window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.id;
        window.remove_window();
        cx.defer(move |cx| forget(id, cx));
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let copied = platform::copy_image_to_clipboard(self.png.clone(), cx);
        cx.spawn(async move |_, _| {
            if let Err(error) = copied.await {
                tracing::error!("copying a pinned screenshot failed: {error}");
            }
        })
        .detach();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.png.clone();
        let stem = owning_bundle(&source)
            .and_then(|bundle| cap_project::RecordingMeta::load_for_project(&bundle).ok())
            .map(|meta| meta.pretty_name)
            .or_else(|| {
                source
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        let extension = source
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();
        let suggested = crate::editor_export::export_file_name(&stem, &extension);
        cx.spawn_in(window, async move |_, cx| {
            let Some(destination) = choose_save_path(&suggested, &extension, cx).await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::copy(&source, &destination).map(|_| ()) })
                .await;
            if let Err(error) = result {
                tracing::error!("saving a pinned screenshot failed: {error}");
                platform::alert_dialog(
                    tr::pinned_screenshots::error_title(),
                    tr::pinned_screenshots::error_save(),
                );
            }
        })
        .detach();
    }

    fn open_in_editor(&mut self, cx: &mut Context<Self>) {
        let target = owning_bundle(&self.png).filter(|bundle| crate::library::is_screenshot_bundle(bundle));
        let png = self.png.clone();
        cx.defer(move |cx| {
            match target {
                Some(bundle) => crate::app_windows::open_screenshot_editor(bundle, cx),
                // An image from elsewhere joins the library first, as Import
                // does, and opens from there.
                None => crate::import::import_image_from_path(png, cx),
            }
            cx.activate(true);
        });
    }

    fn set_locked(&mut self, locked: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked == locked {
            return;
        }
        self.locked = locked;
        self.hovered = false;
        let id = self.id;
        if let Some(native) = platform::native_window(window) {
            cx.spawn(async move |_, _| {
                platform::set_window_click_through(&native, locked);
            })
            .detach();
        }
        cx.defer(move |cx| mark_locked(id, locked, cx));
        tracing::info!(id, locked, "pin lock changed");
        cx.notify();
    }

    fn apply_shadow(&self, window: &Window, _cx: &mut Context<Self>) {
        platform::apply_panel_behavior(
            window,
            platform::PanelBehavior {
                level: PIN_LEVEL,
                join_all_spaces: true,
                shadow: self.settings.shadow,
            },
        );
    }

    fn run_menu_action(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        tracing::info!(id = self.id, ?action, "pin menu");
        match action {
            MenuAction::Copy => self.copy(cx),
            MenuAction::Save => self.save(window, cx),
            MenuAction::OpenInEditor => self.open_in_editor(cx),
            MenuAction::Lock => self.set_locked(!self.locked, window, cx),
            MenuAction::Close => self.close(window, cx),
        }
    }

    fn open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = menu_rows(self.locked);
        #[cfg(target_os = "windows")]
        let hwnd = platform::window_number(window);
        // The menu tracks the mouse modally, which runs gpui's own callbacks,
        // so it opens on a fresh runloop turn with no borrow held.
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "macos")]
            let chosen = mac::show_menu(&rows);
            #[cfg(target_os = "windows")]
            let chosen = hwnd.and_then(|hwnd| win::show_menu(hwnd, &rows));
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let chosen: Option<u32> = {
                let _ = rows;
                None
            };
            let Some(action) = chosen.and_then(MenuAction::from_id) else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.run_menu_action(action, window, cx))
                .ok();
        })
        .detach();
    }

    fn begin_corner_drag(
        &mut self,
        corner: Corner,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_frame(window);
        let screen = screen_point(event.position, window);
        self.corner_drag = Some(CornerDrag {
            corner,
            start_zoom: self.zoom,
            start_origin: self.origin(),
            start_pointer: screen,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn corner_drag_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = &self.corner_drag else {
            return;
        };
        if !event.dragging() {
            self.end_corner_drag(cx);
            return;
        }
        let screen = screen_point(event.position, window);
        let delta = (screen.0 - drag.start_pointer.0, screen.1 - drag.start_pointer.1);
        let zoom = zoom_after_corner_drag(drag.start_zoom, self.base, drag.corner, delta);
        if (zoom - self.zoom).abs() < 0.0005 {
            return;
        }
        let origin = anchored_origin(
            drag.start_origin,
            scaled(self.base, drag.start_zoom),
            scaled(self.base, zoom),
            drag.corner,
        );
        self.zoom = zoom;
        self.set_frame(origin, window, cx);
    }

    fn end_corner_drag(&mut self, cx: &mut Context<Self>) {
        if self.corner_drag.take().is_some() {
            self.show_badge(cx);
        }
    }

    fn begin_drag_out(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        #[cfg(target_os = "macos")]
        {
            let Some(ended) = mac::begin_image_drag(_window, &self.png) else {
                return;
            };
            cx.spawn_in(_window, async move |this, cx| {
                let Ok(end) = ended.recv_async().await else {
                    return;
                };
                tracing::info!(dropped = end.dropped, keep = end.option_held, "pin dragged out");
                if end.dropped && !end.option_held {
                    this.update_in(cx, |this, window, cx| this.close(window, cx)).ok();
                }
            })
            .detach();
        }
    }

    fn render_button(
        &self,
        id: &'static str,
        icon: &'static str,
        left: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .absolute()
            .top(px(BUTTON_INSET))
            .when(left, |this| this.left(px(BUTTON_INSET)))
            .when(!left, |this| this.right(px(BUTTON_INSET)))
            .size(px(BUTTON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(gpui::hsla(0., 0., 1., 0.92))
            .shadow(control_shadow())
            .cursor_pointer()
            .hover(|this| this.bg(gpui::white()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
            .child(
                svg()
                    .path(icon)
                    .size(px(11.))
                    .text_color(gpui::hsla(0., 0., 0.12, 1.)),
            )
            .into_any_element()
    }

    fn render_corner(&self, corner: Corner, cx: &mut Context<Self>) -> AnyElement {
        let (id, top, left) = match corner {
            Corner::TopLeft => ("pin-corner-tl", true, true),
            Corner::TopRight => ("pin-corner-tr", true, false),
            Corner::BottomLeft => ("pin-corner-bl", false, true),
            Corner::BottomRight => ("pin-corner-br", false, false),
        };
        div()
            .id(id)
            .absolute()
            .size(px(CORNER_HIT))
            .when(top, |this| this.top_0())
            .when(!top, |this| this.bottom_0())
            .when(left, |this| this.left_0())
            .when(!left, |this| this.right_0())
            .cursor(corner.cursor())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.begin_corner_drag(corner, event, window, cx)
                }),
            )
            .into_any_element()
    }
}

fn control_shadow() -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: gpui::hsla(0., 0., 0., 0.25),
        offset: point(px(0.), px(1.)),
        blur_radius: px(3.),
        spread_radius: px(0.),
        inset: false,
    }]
}

fn screen_point(position: Point<Pixels>, window: &Window) -> (f32, f32) {
    let origin = window.bounds().origin;
    (
        f32::from(position.x + origin.x),
        f32::from(position.y + origin.y),
    )
}

/// Place the window at a global top-left frame in points.
fn apply_native_frame(native: &platform::NativeWindow, x: f64, y: f64, width: f64, height: f64) {
    #[cfg(target_os = "macos")]
    {
        // gpui's global space is the primary display's top-left, y down;
        // AppKit's is its bottom-left, y up.
        let primary_height = scap_targets::Display::primary()
            .logical_size()
            .map(|size| size.height())
            .unwrap_or(0.);
        platform::set_window_frame(native, x, primary_height - (y + height), width, height);
    }
    #[cfg(target_os = "windows")]
    platform::set_window_logical_frame(native, x, y, width, height);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (native, x, y, width, height);
}

async fn choose_save_path(
    suggested: &str,
    extension: &str,
    cx: &mut gpui::AsyncWindowContext,
) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("CAP_GPUI_AUTO_EXPORT") {
        return Some(PathBuf::from(path));
    }
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        platform::try_save_file_panel(suggested, &[extension])
            .inspect_err(|error| tracing::warn!(%error, "save panel unavailable"))
            .ok()
            .flatten()
    }
    #[cfg(target_os = "linux")]
    {
        platform::save_file_panel_async_unowned(suggested, &[extension], cx)
            .await
            .ok()
            .flatten()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        platform::save_file_panel_async(suggested, &[extension], cx).await
    }
}

impl Render for PinView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let radius = if self.settings.rounded_corners {
            px(CORNER_RADIUS)
        } else {
            px(0.)
        };
        let show_controls = self.hovered && !self.locked;
        let badge = self.badge_visible().then(|| zoom_percent(self.zoom));
        let dragging_corner = self.corner_drag.is_some();

        let image = div()
            .absolute()
            .inset_0()
            .opacity(self.opacity)
            .child(
                img(self.png.clone())
                    .size_full()
                    .rounded(radius)
                    .object_fit(ObjectFit::Fill),
            )
            .when(self.settings.border, |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(radius)
                        .border_1()
                        .border_color(gpui::hsla(0., 0., 0.5, 0.6)),
                )
            });

        div()
            .id("pinned-screenshot")
            .track_focus(&self.focus)
            .key_context("PinnedScreenshot")
            .relative()
            .size_full()
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.hovered != *hovered {
                    this.hovered = *hovered;
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::on_key))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_pinch(cx.listener(Self::on_pinch))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    if this.corner_drag.is_none() {
                        window.start_window_move();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.open_menu(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _, window, cx| this.close(window, cx)),
            )
            .child(image)
            .when(dragging_corner, |this| {
                let move_view = cx.entity().downgrade();
                let up_view = cx.entity().downgrade();
                this.child(gpui::canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        let view = move_view.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase != gpui::DispatchPhase::Bubble {
                                return;
                            }
                            view.update(cx, |this, cx| this.corner_drag_move(event, window, cx))
                                .ok();
                        });
                        let view = up_view.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase != gpui::DispatchPhase::Bubble
                                || event.button != MouseButton::Left
                            {
                                return;
                            }
                            view.update(cx, |this, cx| this.end_corner_drag(cx)).ok();
                        });
                    },
                ))
            })
            .when(show_controls, |this| {
                this.children(Corner::ALL.map(|corner| self.render_corner(corner, cx)))
                    .child(self.render_button(
                        "pin-close",
                        "icons/x.svg",
                        true,
                        cx,
                        |this, window, cx| this.close(window, cx),
                    ))
                    .child(self.render_button(
                        "pin-lock",
                        "icons/lock.svg",
                        false,
                        cx,
                        |this, window, cx| this.set_locked(true, window, cx),
                    ))
                    .when(DRAG_OUT_SUPPORTED, |this| {
                        this.child(
                            div()
                                .absolute()
                                .bottom(px(BUTTON_INSET))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .id("pin-drag-out")
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .h(px(BUTTON_SIZE))
                                        .px(px(8.))
                                        .rounded_full()
                                        .bg(gpui::hsla(0., 0., 1., 0.92))
                                        .shadow(control_shadow())
                                        .cursor(CursorStyle::OpenHand)
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(gpui::hsla(0., 0., 0.12, 1.))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                this.begin_drag_out(window, cx)
                                            }),
                                        )
                                        .child(
                                            svg()
                                                .path("icons/grip.svg")
                                                .size(px(10.))
                                                .text_color(gpui::hsla(0., 0., 0.12, 1.)),
                                        )
                                        .child(tr::pinned_screenshots::drag_me()),
                                ),
                        )
                    })
            })
            .when_some(badge, |this, percent| {
                this.child(
                    div()
                        .absolute()
                        .top(px(BUTTON_INSET))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .h(px(BUTTON_SIZE))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .rounded_full()
                                .bg(gpui::hsla(0., 0., 0.1, 0.72))
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(gpui::white())
                                .child(tr::pinned_screenshots::zoom_badge(percent)),
                        ),
                )
            })
    }
}
