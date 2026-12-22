//! Pinned screenshots: an image kept on screen in its own borderless,
//! always-on-top window, for use as a reference while working in other apps.
//!
//! Each pin opens at the image's point size (clamped to the display) and can
//! be moved by dragging, resized from a corner or with a pinch or ⌘-scroll
//! (a zoom badge shows the size while it changes), faded with a two-finger
//! scroll, nudged with the arrow keys and closed with Esc, a middle click or
//! the close button on its hover bar. Click-through lets clicks pass through a
//! pin until it is turned off from that bar or the menu bar. "Drag me" drags the file out into another app; the pin
//! closes after a drop unless ⌥ is held.
//!
//! Every way in goes through [`pin_screenshot`]: the menu bar's "Pin an
//! Image..." and "Pin Last Screenshot", their shortcuts, and any capture flow
//! that wants a pin. Pins need a window manager that lets a window float and
//! move itself: macOS, Windows and X11 ([`available`]), not Wayland.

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

mod bar;
#[cfg(target_os = "linux")]
mod linux_shadow;
#[cfg(target_os = "macos")]
mod mac;
mod save;
pub mod settings;
#[cfg(target_os = "windows")]
mod shadow_windows;
#[cfg(test)]
mod tests;
mod tint;
#[cfg(target_os = "windows")]
mod win;

#[cfg(target_os = "macos")]
use mac::ShadowWindow;
use save::save_pinned_image;
#[cfg(target_os = "windows")]
use shadow_windows::ShadowWindow;

/// Pins float, move and resize their own windows: built for macOS, Windows
/// and Linux. On Wayland a pin floats as a layer-shell overlay where the
/// compositor has one (KDE, wlroots); GNOME has none, so there it is a normal
/// window the desktop moves and stacks.
pub const SUPPORTED: bool = cfg!(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux"
));

pub fn available() -> bool {
    SUPPORTED
}

/// How a pin's window lives on Wayland.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum WaylandPin {
    /// X11, where the pin places its own window.
    #[default]
    No,
    /// A layer-shell overlay, placed by its margins from its display's
    /// top-left corner (in global points; a Wayland window cannot ask).
    Layer { display: (f32, f32) },
    /// A normal window: the desktop places it, and moves it for a drag.
    Window,
}

/// The pin's window on Wayland: a layer-shell overlay on the display, at
/// `bounds` (global points) measured from the display's top-left corner.
#[cfg(target_os = "linux")]
fn wayland_layer_kind(bounds: Bounds<gpui::Pixels>, display: Bounds<gpui::Pixels>) -> WindowKind {
    use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
    WindowKind::LayerShell(LayerShellOptions {
        namespace: "cap-pin".into(),
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::LEFT,
        exclusive_zone: Some(px(-1.)),
        margin: Some((
            bounds.origin.y - display.origin.y,
            px(0.),
            px(0.),
            bounds.origin.x - display.origin.x,
        )),
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        ..Default::default()
    })
}

/// Dragging an image out into another app: an AppKit drag session on macOS,
/// an OLE drag on Windows, a data-device drag on Wayland and XDND on X11.
const DRAG_OUT_SUPPORTED: bool = cfg!(any(target_os = "macos", windows, target_os = "linux"));

/// The shadow is a click-through window under the pin, on macOS and Windows;
/// on Linux the pin draws it in a margin of its own window (`linux_shadow`).
pub const SHADOW_SUPPORTED: bool = cfg!(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux"
));

pub const PIN_LAST_HOTKEY: &str = "pinLastScreenshot";
pub const TOGGLE_PINS_HOTKEY: &str = "togglePinsVisibility";
pub const CLOSE_ALL_PINS_HOTKEY: &str = "closeAllPins";

/// The pin shortcut slots, in the order the Shortcuts page lists them.
/// "Pin to the Screen..." is the screenshot slot `screenshotPinImage`.
pub const HOTKEYS: [&str; 3] = [PIN_LAST_HOTKEY, TOGGLE_PINS_HOTKEY, CLOSE_ALL_PINS_HOTKEY];

/// Upper zoom bound when the display is not known.
pub const MAX_ZOOM: f32 = 5.0;
/// The '2' preset; scrolling never goes below it.
pub const MIN_OPACITY: f32 = 0.2;
/// The smallest a pin gets, in points: zooming out stops once its shorter
/// side reaches it.
pub const MIN_SIDE: f32 = 20.;
/// One zoom-key step.
pub const ZOOM_STEP: f32 = 1.2;
/// One two-finger scroll event's opacity change.
pub const OPACITY_SCROLL_STEP: f32 = 0.05;
/// Dragging the image body moves the pin only past this distance.
const MOVE_THRESHOLD: f32 = 8.;
/// A display keeps this much room around a pin that opens at its full size.
const DISPLAY_MARGIN: f32 = 0.9;
/// Pixels of ⌘-scroll for doubling the size.
const ZOOM_SCROLL_DOUBLING: f32 = 300.;
/// A locked pin under the pointer fades to this and lets clicks through.
const LOCKED_HOVER_OPACITY: f32 = 0.2;
/// How often a locked pin checks where the pointer is: it receives no mouse
/// events of its own while clicks go through it.
const LOCK_POLL: Duration = Duration::from_millis(8);
/// How long the hover controls wait for the pointer crossing from the pin to
/// its bar (or back) before fading.
const LEAVE_GRACE: Duration = Duration::from_millis(150);
const NUDGE: f32 = 1.;
const NUDGE_FAST: f32 = 10.;
const TOOLTIP_DELAY: Duration = Duration::from_millis(2050);

/// Transitions, fitted to the reference at 60 fps.
mod curves {
    use crate::motion::{Curve, Easing};

    const CSS_EASE: Easing = Easing::CubicBezier(0.25, 0.1, 0.25, 1.);
    pub const APPEAR_FROM_SCALE: f32 = 0.7;
    // A new window reaches the screen about two frames after its first draw.
    pub const APPEAR_SCALE: Curve =
        Curve::new(225, Easing::CubicBezier(0., 0.8, 0.05, 0.9)).delayed(30);
    pub const APPEAR_ALPHA: Curve =
        Curve::new(250, Easing::CubicBezier(0., 0.5, 0.07, 0.84)).delayed(30);
    pub const CHROME_IN: Curve = Curve::new(211, CSS_EASE);
    pub const CHROME_OUT: Curve = Curve::new(164, Easing::CubicBezier(0.4, 0.43, 0.29, 0.89));
    pub const LOCKED_FADE: Curve = Curve::new(188, CSS_EASE);
    pub const LOCKED_RESTORE: Curve = Curve::new(205, CSS_EASE);
    pub const CLOSE_TO_SCALE: f32 = 0.4;
    pub const CLOSE_SCALE: Curve =
        Curve::new(155, Easing::CubicBezier(0.82, 0.1, 0.6, 0.2)).delayed(22);
    pub const CLOSE_ALPHA: Curve = Curve::new(170, Easing::CubicBezier(0.91, 0.06, 0.68, 0.2));
}
const CORNER_RADIUS: f32 = 18.;
/// The drawn disc of the ✕ and lock buttons.
const BUTTON_SIZE: f32 = 22.;
const BUTTON_INSET: f32 = 10.;
/// Their clickable area: a 24 pt square 9 pt in, centred on the disc.
const BUTTON_HIT: f32 = 24.;
const BUTTON_HIT_INSET: f32 = 9.;
/// The zoom badge pill around "100%", 12 pt from the top.
const BADGE_SIZE: (f32, f32) = (49., 19.);
const BADGE_TOP: f32 = 12.;
const HANDLE_SIZE: (f32, f32) = (52., 22.);
const HANDLE_INSET: f32 = 10.;
/// The ✕ (8 pt) and padlock (12 pt) glyphs, at the reference's measured size.
const CLOSE_GLYPH: f32 = 8.;
const LOCK_GLYPH_SIZE: f32 = 12.;
const CORNER_HIT: f32 = 14.;
/// Over every app window and the menu bar, one level under Cap's capture
/// overlay so an area can still be selected across a pin.
#[cfg(target_os = "macos")]
fn pin_level() -> isize {
    platform::under_picker_level()
}
#[cfg(not(target_os = "macos"))]
fn pin_level() -> isize {
    1
}

async fn show_save_error() {
    let message = tr::pinned_screenshots::error_save();
    #[cfg(target_os = "macos")]
    platform::alert_above_pins(message, tr::common::ok());
    #[cfg(not(target_os = "macos"))]
    platform::alert_dialog_async(tr::recordings_overlay::progress::save_failed(), message).await;
}

/// Settings > General > Pinned screenshots. Kept in `gpui-state.json`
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
            shadow: true,
            border: true,
        }
    }
}

pub fn clamp_opacity(opacity: f32) -> f32 {
    if opacity.is_nan() {
        return 1.;
    }
    opacity.clamp(MIN_OPACITY, 1.)
}

/// Two-finger scroll fades the pin a step per scroll event: up (positive
/// `delta_y`) more solid, down more transparent.
pub fn opacity_after_scroll(opacity: f32, delta_y: f32) -> f32 {
    if delta_y == 0. {
        return clamp_opacity(opacity);
    }
    clamp_opacity(opacity + OPACITY_SCROLL_STEP * delta_y.signum())
}

/// The largest zoom that keeps the pin's height within `height` points (the
/// display's usable height).
pub fn max_zoom_for(base: (f32, f32), height: f32) -> f32 {
    if base.1 > 0. && height > 0. {
        height / base.1
    } else {
        MAX_ZOOM
    }
}

/// Between the minimum size and `max`.
pub fn clamp_zoom(zoom: f32, base: (f32, f32), max: f32) -> f32 {
    let zoom = if zoom.is_finite() { zoom } else { 1. };
    let floor = if base.0 > 0. && base.1 > 0. {
        MIN_SIDE / base.0.min(base.1)
    } else {
        0.
    };
    zoom.clamp(floor.min(max), max)
}

pub fn zoom_percent(zoom: f32) -> u32 {
    (zoom * 100.).round().max(0.) as u32
}

pub fn zoom_after_scroll(zoom: f32, delta_y: f32, base: (f32, f32), max: f32) -> f32 {
    clamp_zoom(zoom * 2f32.powf(delta_y / ZOOM_SCROLL_DOUBLING), base, max)
}

pub fn zoom_after_pinch(zoom: f32, delta: f32, base: (f32, f32), max: f32) -> f32 {
    clamp_zoom(zoom * (1. + delta), base, max)
}

pub fn scaled(base: (f32, f32), zoom: f32) -> (f32, f32) {
    ((base.0 * zoom).round(), (base.1 * zoom).round())
}

/// A pin's unzoomed size for the image at `png`: an edit that crops it
/// makes the pin the crop's size.
fn image_base(png: &Path, scale: f32) -> Option<(f32, f32)> {
    image::image_dimensions(png)
        .ok()
        .map(|pixels| point_size(pixels, scale))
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
    // The display limit wins over the minimum size: a very long, thin image
    // would otherwise open wider than the screen.
    clamp_zoom(fit.min(1.), base, max_zoom_for(base, area.1)).min(fit.max(f32::MIN_POSITIVE))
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

/// A corner drag scales the pin with its aspect kept, following whichever
/// axis the pointer moved further relative to the image, in or out.
pub fn zoom_after_corner_drag(
    start_zoom: f32,
    base: (f32, f32),
    corner: Corner,
    delta: (f32, f32),
    max: f32,
) -> f32 {
    let outward_x = if corner.east() { delta.0 } else { -delta.0 };
    let outward_y = if corner.south() { delta.1 } else { -delta.1 };
    let change_x = if base.0 > 0. { outward_x / base.0 } else { 0. };
    let change_y = if base.1 > 0. { outward_y / base.1 } else { 0. };
    let change = if change_x.abs() >= change_y.abs() {
        change_x
    } else {
        change_y
    };
    clamp_zoom(start_zoom + change, base, max)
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
    // Unrounded: rounding on every step walks the centre over many zooms.
    (
        origin.0 + (start.0 - next.0) / 2.,
        origin.1 + (start.1 - next.1) / 2.,
    )
}

/// Which hover controls a pin of `size` points has room for. A pin can shrink
/// to 20 pt on its shorter side, smaller than the controls; at that size the right-click menu
/// and the keys still reach every action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlsFit {
    pub buttons: bool,
    pub badge: bool,
    pub handle: bool,
}

pub fn controls_fit(size: (f32, f32)) -> ControlsFit {
    let corner = BUTTON_HIT_INSET + BUTTON_HIT;
    let buttons = size.0 >= 2. * corner && size.1 >= corner + BUTTON_HIT_INSET;
    ControlsFit {
        buttons,
        badge: buttons && size.0 >= 2. * corner + BADGE_SIZE.0,
        handle: buttons
            && size.0 >= HANDLE_SIZE.0 + 2. * HANDLE_INSET
            && size.1 >= corner + HANDLE_SIZE.1 + 2. * HANDLE_INSET,
    }
}

/// A path the pin can show: a `.cap` screenshot bundle means its PNG.
pub fn image_path(path: &Path) -> PathBuf {
    if path.extension().and_then(|ext| ext.to_str()) == Some("cap") && path.is_dir() {
        let original = path.join("original.png");
        if original.is_file() {
            return original;
        }
        if let Some(png) = std::fs::read_dir(path).ok().and_then(|entries| {
            entries.flatten().map(|entry| entry.path()).find(|path| {
                path.extension().and_then(|ext| ext.to_str()) == Some("png")
                    && !path
                        .file_name()
                        .is_some_and(cap_recording::recovery::is_apple_double)
            })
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

struct PinEntry {
    id: u64,
    handle: WindowHandle<PinView>,
    locked: bool,
}

#[derive(Default)]
struct Pins {
    entries: Vec<PinEntry>,
    hidden: bool,
    /// macOS: the task that hands AppKit's pointer enter/exit events to pins.
    hover_events: bool,
    next_id: u64,
    last_screenshot: Option<PathBuf>,
    settings: Option<PinSettings>,
    /// One per capture that has taken the pins' hover controls off screen
    /// and not yet reported back; they return when none is left.
    capture_holds: Vec<ChromeHoldId>,
    next_capture_hold: u64,
    /// The hold a picker's freeze grab took, ended once the picker is up.
    picker_hold: Option<u64>,
}

impl Global for Pins {}

/// Where Save starts and the name it suggests, for a capture's bundle: the
/// output settings' folder and file-name template, as the card's Save As.
#[derive(Clone, Copy)]
struct SaveAsHook(fn(&Path) -> (PathBuf, String));

impl Global for SaveAsHook {}

pub fn register_save_as(hook: fn(&Path) -> (PathBuf, String), cx: &mut App) {
    cx.set_global(SaveAsHook(hook));
}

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
    static LATEST_WRITE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    pins(cx).settings = Some(next);
    let write = LATEST_WRITE.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    cx.background_executor()
        .spawn(async move {
            // Checked under the store's lock, so a write overtaken by a newer
            // change never lands after it.
            crate::store::update(|state| {
                if LATEST_WRITE.load(std::sync::atomic::Ordering::SeqCst) == write {
                    state.pinned_screenshots = Some(next);
                }
            });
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

fn pin_bundle_image(bundle: &Path, alert: impl FnOnce(&str, &str)) -> Option<PathBuf> {
    let image = crate::screenshot_canvas::output::display_image(bundle);
    if image.is_none() {
        alert(
            tr::pinned_screenshots::error_title(),
            tr::pinned_screenshots::edit_not_ready(),
        );
    }
    image
}

/// Pin `path` with its top-left at `origin` (global points, for example the
/// captured area's own position), or centred on the pointer's display.
pub fn pin_screenshot_at(path: PathBuf, origin: Option<Point<Pixels>>, cx: &mut App) {
    if !available() {
        tracing::info!("pinned screenshots are not available on this platform");
        return;
    }
    let png = image_path(&path);
    cx.spawn(async move |cx| {
        // A capture pins as last edited, so a redaction stays on the pin; an
        // older edit is drawn again first.
        let png = match owning_bundle(&png) {
            Some(bundle) => {
                // On failure the person is told why there is no pin.
                if crate::screenshot_canvas::stale_edit::ensure(&bundle, cx)
                    .await
                    .is_err()
                {
                    return;
                }
                let Some(image) = pin_bundle_image(&bundle, platform::alert_dialog) else {
                    return;
                };
                image
            }
            None => png,
        };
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
    if !available() {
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

/// "Pin an Image...": choose an image file, then pin it.
pub fn choose_and_pin(cx: &mut App) {
    if !available() {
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
        #[cfg(target_os = "linux")]
        if hidden {
            crate::linux_menu::close_on(handle.into(), cx);
        }
        handle
            .update(cx, |view, window, cx| {
                view.pins_hidden_changed(hidden, window, cx)
            })
            .ok();
        #[cfg(target_os = "windows")]
        handle
            .update(cx, |view, _, _| {
                if let Some(shadow) = &view.shadow_window {
                    shadow.set_visible(!hidden);
                }
            })
            .ok();
        set_window_visible(handle, !hidden, cx);
    }
    crate::tray::refresh_menu(cx);
}

/// ⌘W with the pointer over a pin closes that pin, even when another window
/// has the keyboard: only a shown, unlocked pin that is the frontmost window
/// under the pointer. Returns whether one was closed.
pub fn close_hovered(cx: &mut App) -> bool {
    if !cx.has_global::<Pins>() || pins(cx).hidden {
        return false;
    }
    let handles: Vec<_> = pins(cx).entries.iter().map(|entry| entry.handle).collect();
    let hovered: Vec<_> = handles
        .into_iter()
        .filter(|handle| {
            handle
                .read(cx)
                .is_ok_and(|view| view.hovered && !view.locked && !view.closing)
        })
        .collect();
    #[cfg(target_os = "macos")]
    let target = {
        let Some(front) = mac::window_number_under_pointer() else {
            return false;
        };
        hovered.into_iter().find(|handle| {
            handle
                .update(cx, |_, window, _| {
                    platform::ns_window(window).map(|native| mac::window_number(&native))
                })
                .ok()
                .flatten()
                == Some(front)
        })
    };
    #[cfg(not(target_os = "macos"))]
    let target = hovered.into_iter().next();
    let Some(target) = target else {
        return false;
    };
    target
        .update(cx, |view, window, cx| view.close(window, cx))
        .is_ok()
}

pub fn close_all(cx: &mut App) {
    let handles: Vec<_> = pins(cx)
        .entries
        .drain(..)
        .map(|entry| entry.handle)
        .collect();
    pins(cx).hidden = false;
    for handle in handles {
        let bar = handle
            .update(cx, |view, _, _| view.take_bar_popup())
            .ok()
            .flatten();
        #[cfg(target_os = "linux")]
        crate::linux_menu::close_on(handle.into(), cx);
        if let Some(bar) = bar {
            bar.update(cx, |_, window, _| window.remove_window()).ok();
        }
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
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
    #[cfg(target_os = "linux")]
    {
        handle
            .update(cx, |view, window, cx| {
                let changed = match view.wayland {
                    WaylandPin::No => platform::set_x11_window_visible(window, visible),
                    // The window stays mapped: the pin draws nothing and lets
                    // every click through. A layer surface cannot be hidden
                    // otherwise, and GNOME maps a normal window again behind
                    // the others.
                    WaylandPin::Layer { .. } | WaylandPin::Window => {
                        view.set_wayland_hidden(!visible, window, cx);
                        Ok(())
                    }
                };
                if let Err(error) = changed {
                    tracing::info!(%error, "pin could not be shown or hidden");
                }
            })
            .ok();
    }
    #[cfg(not(target_os = "linux"))]
    set_native_visible(handle, visible, cx);
}

#[cfg(not(target_os = "linux"))]
fn set_native_visible(handle: WindowHandle<PinView>, visible: bool, cx: &mut App) {
    let native = handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    if let Some(native) = native {
        // Ordering re-enters gpui's window callbacks: no borrow may be held.
        cx.spawn(async move |_| {
            if visible {
                platform::show_native_quietly(&native);
                // Windows' quiet show drops the window out of the topmost band.
                #[cfg(target_os = "windows")]
                platform::raise_panel_native(&native, pin_level());
            } else {
                platform::hide_native(&native);
            }
        })
        .detach();
    }
}

/// The editor's Done wrote `edited` for the capture at `original`: an open
/// pin of that capture shows the edit, the way the card follows it.
pub fn edited(original: &Path, edited: &Path, cx: &mut App) {
    let bundle = owning_bundle(original);
    let same_capture = |png: &Path| {
        png == original || png == edited || (bundle.is_some() && owning_bundle(png) == bundle)
    };
    // Done may have rewritten the file a pin already shows: drop its decode.
    gpui::ImageSource::from(edited.to_path_buf()).remove_asset(cx);
    let handles: Vec<_> = pins(cx).entries.iter().map(|entry| entry.handle).collect();
    for handle in handles {
        handle
            .update(cx, |view, window, cx| {
                if same_capture(&view.png) {
                    view.show_image(edited.to_path_buf(), window, cx);
                }
            })
            .ok();
    }
}

fn same_capture(a: &Path, b: &Path) -> bool {
    a == b || owning_bundle(a).is_some_and(|bundle| owning_bundle(b) == Some(bundle))
}

/// gpui keeps the decode of every image drawn from a path until it is
/// evicted, so a closed pin lets go of what it drew unless another pin draws
/// the same file, or a card or an overlay card shows that capture (they may
/// draw its edit or original). Deferred so the windows it checks are not
/// mid-update.
pub(crate) fn release_images(drawn: Vec<PathBuf>, cx: &mut App) {
    cx.defer(move |cx| {
        let pinned: Vec<PathBuf> = cx
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<PinView>())
            .filter_map(|pin| pin.read(cx).ok().map(|pin| pin.png.clone()))
            .collect();
        let captures: Vec<PathBuf> = crate::screenshot_card::captures(cx)
            .into_iter()
            .chain(crate::recordings_overlay::screenshots(cx))
            .collect();
        for png in drawn {
            let shown =
                pinned.contains(&png) || captures.iter().any(|capture| same_capture(capture, &png));
            if !shown {
                gpui::ImageSource::from(png).evict(None, cx);
            }
        }
    });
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

/// macOS: one task hands AppKit's enter/exit events to the pin they belong
/// to. It waits on a channel, so it costs nothing while the pointer is still.
#[cfg(target_os = "macos")]
fn start_hover_events(cx: &mut App) {
    if std::mem::replace(&mut pins(cx).hover_events, true) {
        return;
    }
    let events = mac::hover_events();
    cx.spawn(async move |cx| {
        while let Ok((number, entered)) = events.recv_async().await {
            cx.update(|cx| {
                let handles: Vec<_> = pins(cx).entries.iter().map(|entry| entry.handle).collect();
                let Some((handle, on_bar)) = handles.into_iter().find_map(|handle| {
                    let view = handle.read(cx).ok()?;
                    if view.window_number == number {
                        Some((handle, false))
                    } else if view.bar_window_number == number {
                        Some((handle, true))
                    } else {
                        None
                    }
                }) else {
                    return;
                };
                handle
                    .update(cx, |view, window, cx| {
                        if on_bar {
                            view.bar_crossed(entered, window, cx)
                        } else {
                            view.pointer_crossed(entered, window, cx)
                        }
                    })
                    .ok();
            });
        }
    })
    .detach();
}

/// The pin's hover bar as a popup of the pin (Wayland), `width` wide. GNOME
/// closes a popup that does not touch its parent, so the bar's gap is inside
/// the popup, which is that much taller, the row centred in it. It is
/// anchored to the image's top edge, inside the shadow's margin.
#[cfg(target_os = "linux")]
fn open_wayland_bar(
    pin: WindowHandle<PinView>,
    entity: &gpui::Entity<PinView>,
    pin_width: f32,
    width: f32,
    cx: &mut App,
) -> Option<WindowHandle<bar::PinBar>> {
    let entity = entity.clone();
    let margin = linux_shadow::margin();
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(width), px(bar::BAR_HEIGHT + bar::BAR_GAP)),
            })),
            app_id: Some(crate::app_windows::app_id().into()),
            titlebar: None,
            kind: WindowKind::AnchoredPopup(gpui::popup::PopupOptions {
                parent: pin.into(),
                anchor_rect: Bounds {
                    origin: point(px(margin), px(margin)),
                    size: size(px(pin_width.max(1.)), px(1.)),
                },
                anchor: gpui::popup::PopupAnchor::Top,
                gravity: gpui::popup::PopupGravity::Top,
                constraint_adjustment: gpui::popup::PopupConstraintAdjustment::FLIP_Y
                    | gpui::popup::PopupConstraintAdjustment::SLIDE_X
                    | gpui::popup::PopupConstraintAdjustment::SLIDE_Y,
                offset: point(px(0.), px(0.)),
                grab: false,
            }),
            focus: false,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |_, cx| cx.new(|cx| bar::PinBar::new(pin, &entity, cx)),
    )
    .inspect_err(|error| tracing::warn!("pin bar popup failed to open: {error:#}"))
    .ok()
}

/// The pin's hover bar window: hidden until the pointer is over the pin.
fn open_bar(pin: WindowHandle<PinView>, cx: &mut App) -> Option<WindowHandle<bar::PinBar>> {
    let entity = pin.update(cx, |_, _, cx| cx.entity()).ok()?;
    let bounds = Bounds {
        origin: point(px(0.), px(0.)),
        size: size(px(bar::BAR_START_WIDTH), px(bar::BAR_HEIGHT)),
    };
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |_, cx| cx.new(|cx| bar::PinBar::new(pin, &entity, cx)),
        )
        .inspect_err(|error| tracing::warn!("pin bar window failed to open: {error:#}"))
        .ok()?;
    let native = handle
        .update(cx, |_, window, _| {
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: pin_level(),
                    join_all_spaces: true,
                    shadow: false,
                },
            );
            platform::native_window(window)
        })
        .ok()
        .flatten();
    #[cfg(target_os = "macos")]
    {
        let tracked = handle
            .update(cx, |_, window, _| {
                (
                    mac::HoverArea::attach(window),
                    platform::ns_window(window).map(|native| mac::window_number(&native)),
                )
            })
            .ok();
        if let Some((area, number)) = tracked {
            pin.update(cx, |view, _, _| {
                view.bar_hover_area = area;
                view.bar_window_number = number.unwrap_or(0);
            })
            .ok();
        }
    }
    if let Some(native) = native.as_ref() {
        // Pin chrome is never part of a capture; the pinned image is.
        platform::set_window_capture_hidden(native, true);
        platform::hide_native(native);
    }
    #[cfg(target_os = "linux")]
    handle
        .update(cx, |_, window, _| {
            if platform::x11_window_id(window).is_some()
                && let Err(error) = platform::set_x11_window_visible(window, false)
            {
                tracing::debug!(%error, "pin bar could not be hidden");
            }
        })
        .ok();
    crate::app_windows::remove_popup_window_chrome(native, cx);
    Some(handle)
}

/// The longest the pins' hover controls stay off screen for a capture: the
/// capture ends the hold itself ([`release_chrome_after_capture`]); this is
/// only for one that never reports back.
const CAPTURE_HOLD: Duration = Duration::from_secs(5);

struct ChromeHoldId {
    id: u64,
    named: bool,
}

#[derive(Default)]
pub(crate) struct ChromeHold {
    id: Option<u64>,
    pub was_up: bool,
}

impl ChromeHold {
    pub(crate) fn release(self, cx: &mut App) {
        if let Some(id) = self.id {
            end_capture_hold(Some(id), cx);
        }
    }
}

/// Before a capture grab. The zoom label, Drag me and the corner marks are
/// drawn in the pin's own window, which captures keep (the image belongs in
/// them), so they leave the screen for the grab. Returns whether any were
/// up: the caller's cue to let a frame land before grabbing.
pub fn hide_chrome_for_capture(cx: &mut App) -> bool {
    begin_chrome_hold(false, cx).was_up
}

pub(crate) fn hold_chrome_for_capture(cx: &mut App) -> ChromeHold {
    begin_chrome_hold(true, cx)
}

fn begin_chrome_hold(named: bool, cx: &mut App) -> ChromeHold {
    if !cx.has_global::<Pins>() {
        return ChromeHold::default();
    }
    let hold = {
        let pins = pins(cx);
        pins.next_capture_hold = pins.next_capture_hold.wrapping_add(1);
        let id = pins.next_capture_hold;
        pins.capture_holds.push(ChromeHoldId { id, named });
        id
    };
    // A capture that never reports back lets go of its own hold, no other.
    cx.spawn(async move |cx| {
        cx.background_executor().timer(CAPTURE_HOLD).await;
        let _ = cx.update(|cx| end_capture_hold(Some(hold), cx));
    })
    .detach();
    let handles: Vec<_> = pins(cx).entries.iter().map(|entry| entry.handle).collect();
    let mut showing = false;
    for handle in handles {
        showing |= handle
            .update(cx, |view, window, cx| {
                view.hold_chrome_for_capture(window, cx)
            })
            .unwrap_or(false);
    }
    ChromeHold {
        id: Some(hold),
        was_up: showing,
    }
}

/// [`hide_chrome_for_capture`] for a picker's freeze grab. Its hold ends
/// with [`release_picker_hold`] once the picker is up (the overlay keeps the
/// controls off from there), not with the capture taken from the picker,
/// which holds them on its own.
pub fn hide_chrome_for_picker(cx: &mut App) -> bool {
    let hold = hold_chrome_for_capture(cx);
    if let Some(id) = hold.id {
        pins(cx).picker_hold = Some(id);
    }
    hold.was_up
}

/// The picker is up, or could not open: its freeze grab is done.
pub fn release_picker_hold(cx: &mut App) {
    if !cx.has_global::<Pins>() {
        return;
    }
    if let Some(hold) = pins(cx).picker_hold.take() {
        end_capture_hold(Some(hold), cx);
    }
}

/// A capture that [`hide_chrome_for_capture`] made room for has its pixels.
/// Only unnamed holds finish in order. A text capture or a picker's freeze
/// grab may finish later, even after the watchdog released its own hold.
pub fn release_chrome_after_capture(cx: &mut App) {
    end_capture_hold(None, cx);
}

fn end_capture_hold(hold: Option<u64>, cx: &mut App) {
    if !cx.has_global::<Pins>() {
        return;
    }
    let pins = pins(cx);
    let Some(index) = pins.capture_holds.iter().position(|held| match hold {
        Some(id) => held.id == id,
        None => !held.named,
    }) else {
        return;
    };
    pins.capture_holds.remove(index);
    if !pins.capture_holds.is_empty() {
        return;
    }
    let handles: Vec<_> = pins.entries.iter().map(|entry| entry.handle).collect();
    for handle in handles {
        handle
            .update(cx, |view, _, cx| {
                view.sync_transitions(cx);
                cx.notify();
            })
            .ok();
    }
}

/// Whether a capture is holding the pins' hover controls off screen.
fn capture_held(cx: &App) -> bool {
    cx.try_global::<Pins>()
        .is_some_and(|pins| !pins.capture_holds.is_empty())
}

fn open_pin(png: PathBuf, pixels: (u32, u32), origin: Option<Point<Pixels>>, cx: &mut App) {
    #[cfg(target_os = "macos")]
    start_hover_events(cx);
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
        (f32::from(area.size.width), f32::from(area.size.height)),
    );
    let max_zoom = max_zoom_for(base, f32::from(area.size.height));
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
    // Linux: the window has room around the image for its shadow; the image
    // stays at `bounds`.
    #[cfg(target_os = "linux")]
    let bounds = linux_shadow::outset(bounds, linux_shadow::margin());
    let display_id = crate::app_windows::gpui_display_id(display.as_ref(), cx);
    // Wayland: a layer-shell overlay, or a normal window where there is none.
    #[cfg(target_os = "linux")]
    let mut wayland = WaylandPin::No;
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal() {
        // gpui has no global display positions on Wayland: the area is the
        // display's own bounds from the compositor's layout.
        let display_bounds = area;
        {
            let view_png = png.clone();
            let layer = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    display_id,
                    titlebar: None,
                    kind: wayland_layer_kind(bounds, display_bounds),
                    focus: true,
                    show: true,
                    is_resizable: false,
                    is_minimizable: false,
                    window_background: gpui::WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                },
                |window, cx| {
                    cx.new(|cx| {
                        PinView::new(
                            id, view_png, base, zoom, max_zoom, settings, bounds, window, cx,
                        )
                    })
                },
            );
            match layer {
                Ok(handle) => {
                    wayland = WaylandPin::Layer {
                        display: (
                            f32::from(display_bounds.origin.x),
                            f32::from(display_bounds.origin.y),
                        ),
                    };
                    return finish_open(id, handle, png, zoom, wayland, cx);
                }
                Err(error) => {
                    tracing::info!("pins open as normal windows here (no layer shell): {error:#}");
                    wayland = WaylandPin::Window;
                }
            }
        }
    }
    let view_png = png.clone();
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            titlebar: None,
            #[cfg(target_os = "linux")]
            kind: if wayland == WaylandPin::Window {
                WindowKind::Normal
            } else {
                WindowKind::PopUp
            },
            #[cfg(not(target_os = "linux"))]
            kind: WindowKind::PopUp,
            // A new pin takes the keyboard (arrows, ⌘=, Esc) without
            // activating Cap: a non-activating panel can be key on its own.
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |window, cx| {
            // A normal Wayland window: the desktop places, moves and keeps on
            // screen the image, not its shadow's margin.
            #[cfg(target_os = "linux")]
            if wayland == WaylandPin::Window && linux_shadow::active() {
                window.set_client_inset(px(linux_shadow::margin()));
            }
            cx.new(|cx| {
                PinView::new(
                    id, view_png, base, zoom, max_zoom, settings, bounds, window, cx,
                )
            })
        },
    );
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("pinned screenshot window failed to open: {error:#}");
            return;
        }
    };
    #[cfg(target_os = "linux")]
    finish_open(id, handle, png, zoom, wayland, cx);
    #[cfg(not(target_os = "linux"))]
    finish_open(id, handle, png, zoom, cx);
}

fn finish_open(
    id: u64,
    handle: WindowHandle<PinView>,
    png: PathBuf,
    zoom: f32,
    #[cfg(target_os = "linux")] wayland: WaylandPin,
    cx: &mut App,
) {
    #[cfg(target_os = "linux")]
    {
        tracing::info!(id, ?wayland, margin = linux_shadow::margin(), "pin window");
        handle
            .update(cx, |view, window, _| {
                view.wayland = wayland;
                view.limit_input_to_image(window);
            })
            .ok();
    }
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
    // Wayland places no window where an app asks: the bar opens as a popup of
    // the pin each time it shows (`set_wayland_bar`).
    #[cfg(target_os = "linux")]
    let bar = (wayland == WaylandPin::No)
        .then(|| open_bar(handle, cx))
        .flatten();
    #[cfg(not(target_os = "linux"))]
    let bar = open_bar(handle, cx);
    let native = handle
        .update(cx, |view, window, cx| {
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: pin_level(),
                    join_all_spaces: true,
                    // macOS: drawn by the pin's shadow window instead.
                    shadow: view.settings.shadow && !cfg!(target_os = "macos"),
                },
            );
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                view.shadow_window = ShadowWindow::attach(window);
            }
            #[cfg(target_os = "macos")]
            {
                view.hover_area = mac::HoverArea::attach(window);
                view.window_number = platform::ns_window(window)
                    .map(|native| mac::window_number(&native))
                    .unwrap_or(0);
            }
            view.bar = bar;
            view.handle = Some(handle);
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
            let bounds = global_bounds(window);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Close,
    OpenInEditor,
    Copy,
    Save,
    Lock,
    /// Zoom to a percentage of the image's own size.
    Zoom(u32),
    /// Opacity as a percentage.
    Opacity(u32),
    Shadow,
    RoundedCorners,
    Border,
    /// Upload to Cap, as the card's Upload does.
    Upload,
    /// Text recognition on the pinned image, as Capture Text does.
    ExtractText,
}

pub const ZOOM_PRESETS: [u32; 3] = [50, 100, 200];
pub const OPACITY_PRESETS: [u32; 3] = [20, 50, 100];
const ZOOM_ID_BASE: u32 = 1000;
const OPACITY_ID_BASE: u32 = 2000;

impl MenuAction {
    fn id(self) -> u32 {
        match self {
            Self::Close => 1,
            Self::OpenInEditor => 2,
            Self::Copy => 3,
            Self::Save => 4,
            Self::Lock => 5,
            Self::Shadow => 6,
            Self::RoundedCorners => 7,
            Self::Border => 8,
            Self::Upload => 9,
            Self::ExtractText => 10,
            Self::Zoom(percent) => ZOOM_ID_BASE + percent,
            Self::Opacity(percent) => OPACITY_ID_BASE + percent,
        }
    }

    pub fn from_id(id: u32) -> Option<Self> {
        let fixed = [
            Self::Close,
            Self::OpenInEditor,
            Self::Copy,
            Self::Save,
            Self::Lock,
            Self::Shadow,
            Self::RoundedCorners,
            Self::Border,
            Self::Upload,
            Self::ExtractText,
        ];
        if let Some(action) = fixed.into_iter().find(|action| action.id() == id) {
            return Some(action);
        }
        if let Some(percent) = id.checked_sub(OPACITY_ID_BASE)
            && OPACITY_PRESETS.contains(&percent)
        {
            return Some(Self::Opacity(percent));
        }
        id.checked_sub(ZOOM_ID_BASE)
            .filter(|percent| ZOOM_PRESETS.contains(percent))
            .map(Self::Zoom)
    }
}

/// The key a menu row shows, with ⌘ (Ctrl on Windows and Linux) or bare.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuKey {
    pub key: &'static str,
    pub command: bool,
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
pub enum MenuRow {
    Item {
        id: u32,
        title: String,
        checked: bool,
        key: Option<MenuKey>,
    },
    /// A greyed group label.
    Header(String),
    Separator,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MenuState {
    pub locked: bool,
    pub settings: PinSettings,
    pub shadow_option: bool,
}

/// The rows as the X11 pop-up menu draws them: shortcuts with Ctrl, as on
/// Windows.
#[cfg(target_os = "linux")]
fn linux_menu_entries(rows: &[MenuRow]) -> Vec<crate::linux_menu::Entry> {
    use crate::linux_menu::Entry;
    rows.iter()
        .map(|row| match row {
            MenuRow::Item {
                id,
                title,
                checked,
                key,
            } => Entry::Item {
                label: title.clone().into(),
                // Ctrl+W leaves pins open on Linux (see `on_key`).
                keys: key
                    .filter(|_| MenuAction::from_id(*id) != Some(MenuAction::Close))
                    .map(|key| {
                        let letter = key.key.to_uppercase();
                        if key.command {
                            format!("Ctrl+{letter}").into()
                        } else {
                            letter.into()
                        }
                    }),
                checked: *checked,
            },
            MenuRow::Header(title) => Entry::Header(title.clone().into()),
            MenuRow::Separator => Entry::Separator,
        })
        .collect()
}

pub fn menu_rows(state: MenuState) -> Vec<MenuRow> {
    let item =
        |action: MenuAction, title: String, checked: bool, key: Option<MenuKey>| MenuRow::Item {
            id: action.id(),
            title,
            checked,
            key,
        };
    let command = |key| Some(MenuKey { key, command: true });
    let bare = |key| {
        Some(MenuKey {
            key,
            command: false,
        })
    };
    let mut rows = vec![
        item(
            MenuAction::Close,
            tr::pinned_screenshots::menu::close().into(),
            false,
            command("w"),
        ),
        MenuRow::Separator,
        item(
            MenuAction::OpenInEditor,
            tr::pinned_screenshots::menu::open_annotation_tool().into(),
            false,
            command("e"),
        ),
        item(
            MenuAction::Copy,
            tr::pinned_screenshots::menu::copy().into(),
            false,
            command("c"),
        ),
        item(
            MenuAction::Upload,
            tr::screenshot_canvas::bottom::upload().into(),
            false,
            command("u"),
        ),
    ];
    if crate::text_capture::SUPPORTED {
        rows.push(item(
            MenuAction::ExtractText,
            tr::pinned_screenshots::menu::extract_text().into(),
            false,
            None,
        ));
    }
    rows.extend([
        item(
            MenuAction::Save,
            tr::pinned_screenshots::menu::save().into(),
            false,
            command("s"),
        ),
        MenuRow::Separator,
        item(
            MenuAction::Lock,
            tr::pinned_screenshots::menu::lock().into(),
            state.locked,
            command("l"),
        ),
        MenuRow::Separator,
        MenuRow::Header(tr::pinned_screenshots::menu::zoom().into()),
    ]);
    for percent in ZOOM_PRESETS {
        let key = if percent == 100 { command("0") } else { None };
        rows.push(item(
            MenuAction::Zoom(percent),
            tr::pinned_screenshots::zoom_badge(percent),
            false,
            key,
        ));
    }
    rows.push(MenuRow::Separator);
    rows.push(MenuRow::Header(
        tr::pinned_screenshots::menu::opacity().into(),
    ));
    for (percent, key) in OPACITY_PRESETS.into_iter().zip(["2", "5", "0"]) {
        rows.push(item(
            MenuAction::Opacity(percent),
            tr::pinned_screenshots::zoom_badge(percent),
            false,
            bare(key),
        ));
    }
    rows.push(MenuRow::Separator);
    if state.shadow_option {
        rows.push(item(
            MenuAction::Shadow,
            tr::pinned_screenshots::menu::shadow().into(),
            state.settings.shadow,
            None,
        ));
    }
    rows.push(item(
        MenuAction::RoundedCorners,
        tr::pinned_screenshots::menu::rounded_corners().into(),
        state.settings.rounded_corners,
        None,
    ));
    rows.push(item(
        MenuAction::Border,
        tr::pinned_screenshots::menu::border().into(),
        state.settings.border,
        None,
    ));
    rows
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
    /// Images this pin drew before an edit replaced them, let go of with
    /// `png` when the pin closes.
    shown_before: Vec<PathBuf>,
    base: (f32, f32),
    zoom: f32,
    max_zoom: f32,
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
    /// Where a press on the image started, until it travels far enough to
    /// move the window.
    pending_move: Option<(f32, f32)>,
    /// X11: a move under way, as the pointer's offset from the pin's origin.
    #[cfg(target_os = "linux")]
    moving: Option<(f32, f32)>,
    #[cfg(target_os = "linux")]
    wayland: WaylandPin,
    focus: FocusHandle,
    theme: crate::theme::Theme,
    /// Locked and under the pointer: faded, with clicks going through.
    locked_hover: bool,
    /// A pin locked under the pointer fades only once the pointer has left
    /// it and come back.
    dim_armed: bool,
    /// What the native window was last told about click-through.
    click_through: bool,
    /// Wayland: the size a locked pin's button-only input region was made for.
    #[cfg(target_os = "linux")]
    wayland_lock_size: Option<(f32, f32)>,
    /// The width the bar's popup opened at (Wayland).
    #[cfg(target_os = "linux")]
    wayland_bar_width: f32,
    /// Hide Pins on Wayland: the pin draws nothing and takes no input.
    #[cfg(target_os = "linux")]
    wayland_hidden: bool,
    /// The image size the window's input was last limited to (its shadow's
    /// margin takes none).
    #[cfg(target_os = "linux")]
    input_size: Option<(f32, f32)>,
    lock_poll: Option<Task<()>>,
    /// Follows the pointer while the pin is not the key window, where gpui
    /// reports no hover.
    hover_poll: Option<Task<()>>,
    /// The pin's own window. Polls and the close run through it rather
    /// than through whichever window an event arrived on.
    handle: Option<WindowHandle<PinView>>,
    /// The hover bar above the pin, in its own window.
    bar: Option<WindowHandle<bar::PinBar>>,
    bar_width: f32,
    bar_visible: bool,
    bar_hovered: bool,
    /// The pointer is crossing the gap between the pin and its bar.
    leave_grace: bool,
    leave_task: Option<Task<()>>,
    /// The hover controls' fade, as drawn in the last frame (the bar reads it).
    chrome_now: f32,
    #[cfg(target_os = "macos")]
    bar_window_number: isize,
    #[cfg(target_os = "macos")]
    bar_hover_area: Option<mac::HoverArea>,
    /// macOS: reports the pointer entering and leaving even when the pin is
    /// not the key window, so an idle pin needs no timer.
    #[cfg(target_os = "macos")]
    hover_area: Option<mac::HoverArea>,
    #[cfg(target_os = "macos")]
    window_number: isize,
    hover_polling: bool,
    /// Hover controls, 0 hidden to 1 shown.
    chrome: crate::motion::Tween,
    /// The locked-hover dim, 1 normal to 0.2 under the pointer.
    locked_dim: crate::motion::Tween,
    scale: crate::motion::Tween,
    alpha: crate::motion::Tween,
    closing: bool,
    edit_notice: Option<Task<()>>,
    driver: crate::motion::Driver,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    shadow_window: Option<ShadowWindow>,
    /// What the last frame had room for.
    controls_fit: ControlsFit,
    /// The image, averaged, for the controls' tint; `None` until it is read.
    backdrop: Option<tint::Backdrop>,
    /// The fill of each control in the last frame: close, lock, handle.
    fills: [[f32; 3]; 3],
}

impl PinView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u64,
        png: PathBuf,
        base: (f32, f32),
        zoom: f32,
        max_zoom: f32,
        settings: PinSettings,
        frame: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(move |this: &mut Self, cx| {
            if let Some(bar) = this.bar.take() {
                cx.defer(move |cx| {
                    bar.update(cx, |_, window, _| window.remove_window()).ok();
                });
            }
            forget(id, cx);
            let drawn = std::mem::take(&mut this.shown_before);
            release_images(drawn.into_iter().chain([this.png.clone()]).collect(), cx);
        })
        .detach();
        // The bar follows the pin through drags, zooms and nudges.
        cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
            this.place_bar(window, cx)
        })
        .detach();
        // Cap's capture overlay sits over pins; their controls stay hidden
        // while it is up, so they never end up in a capture.
        cx.observe_global::<crate::app_windows::AppWindows>(|this: &mut Self, cx| {
            this.sync_transitions(cx);
            cx.notify();
        })
        .detach();
        // Another app being clicked leaves the pin unfocused, and gpui then
        // reports no hover: the pin follows the pointer itself until it is
        // the key window again.
        cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            if window.is_window_active() {
                let inside = pointer_inside(window);
                if !this.locked && inside != this.hovered {
                    this.hovered = inside;
                    this.sync_transitions(cx);
                    cx.notify();
                }
            } else {
                this.follow_pointer_while_inactive(window, cx);
            }
        })
        .detach();
        let mut view = Self {
            id,
            png,
            shown_before: Vec::new(),
            base,
            zoom,
            max_zoom,
            opacity: 1.,
            locked: false,
            hovered: false,
            settings,
            frame,
            generation: Rc::new(Cell::new(0)),
            applied: Rc::new(Cell::new(0)),
            corner_drag: None,
            pending_move: None,
            #[cfg(target_os = "linux")]
            moving: None,
            #[cfg(target_os = "linux")]
            wayland: WaylandPin::No,
            focus: {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                focus
            },
            theme: crate::theme::Theme::for_window(window, cx, false),
            locked_hover: false,
            dim_armed: false,
            click_through: false,
            #[cfg(target_os = "linux")]
            wayland_lock_size: None,
            #[cfg(target_os = "linux")]
            wayland_bar_width: 0.,
            #[cfg(target_os = "linux")]
            wayland_hidden: false,
            #[cfg(target_os = "linux")]
            input_size: None,
            lock_poll: None,
            hover_poll: None,
            hover_polling: false,
            handle: None,
            bar: None,
            bar_width: bar::BAR_START_WIDTH,
            bar_visible: false,
            bar_hovered: false,
            leave_grace: false,
            leave_task: None,
            chrome_now: 0.,
            #[cfg(target_os = "macos")]
            bar_window_number: 0,
            #[cfg(target_os = "macos")]
            bar_hover_area: None,
            #[cfg(target_os = "macos")]
            hover_area: None,
            #[cfg(target_os = "macos")]
            window_number: 0,
            chrome: crate::motion::Tween::at(0.),
            locked_dim: crate::motion::Tween::at(1.),
            scale: appear_tween(curves::APPEAR_FROM_SCALE, curves::APPEAR_SCALE),
            alpha: appear_tween(0., curves::APPEAR_ALPHA),
            closing: false,
            edit_notice: None,
            driver: crate::motion::Driver::default(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            shadow_window: None,
            controls_fit: controls_fit((f32::from(frame.size.width), f32::from(frame.size.height))),
            backdrop: None,
            fills: [tint::fill(None); 3],
        };
        // Linux: `frame` is the window, with the shadow's margin; the pin's
        // frame is the image in it.
        #[cfg(target_os = "linux")]
        {
            view.frame = linux_shadow::inset(view.frame, linux_shadow::margin());
            view.controls_fit = controls_fit((
                f32::from(view.frame.size.width),
                f32::from(view.frame.size.height),
            ));
        }
        let source = view.png.clone();
        cx.spawn(async move |this, cx| {
            let backdrop = cx
                .background_executor()
                .spawn(async move { tint::Backdrop::load(&source) })
                .await;
            this.update(cx, |this, cx| {
                this.backdrop = backdrop;
                cx.notify();
            })
            .ok();
        })
        .detach();
        view.drive(cx);
        view
    }

    fn drive(&mut self, cx: &mut Context<Self>) {
        self.driver.follow(
            &[&self.chrome, &self.locked_dim, &self.scale, &self.alpha],
            cx,
        );
    }

    /// Point the hover controls and the locked dim at the current state.
    fn sync_transitions(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        let shown = !self.closing
            && !capture_held(cx)
            && !pins_hidden(cx)
            && !capture_overlay_up(cx)
            && ((!self.locked && self.hovered)
                || (self.locked && self.locked_hover)
                || self.bar_hovered
                || self.leave_grace);
        let chrome_curve = if shown {
            curves::CHROME_IN
        } else {
            curves::CHROME_OUT
        };
        retarget(
            &mut self.chrome,
            if shown { 1. } else { 0. },
            chrome_curve,
            now,
        );
        let dimmed = self.locked && self.locked_hover && self.dim_armed;
        let dim_curve = if dimmed {
            curves::LOCKED_FADE
        } else {
            curves::LOCKED_RESTORE
        };
        retarget(
            &mut self.locked_dim,
            if dimmed { LOCKED_HOVER_OPACITY } else { 1. },
            dim_curve,
            now,
        );
        self.drive(cx);
    }

    /// Start a gesture from where the window really is, unless a frame this
    /// view asked for is still on its way (then that one is newer).
    /// Shows another image of the same capture (the editor's edit), sized
    /// from its pixels at the current zoom.
    fn show_image(&mut self, png: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let previous = std::mem::replace(&mut self.png, png);
        if previous != self.png && !self.shown_before.contains(&previous) {
            self.shown_before.push(previous);
        }
        if let Some(base) = image_base(&self.png, window.scale_factor())
            && base != self.base
        {
            self.sync_frame(window);
            self.base = base;
            let origin = self.origin();
            self.set_frame(origin, window, cx);
        }
        cx.notify();
    }

    fn sync_frame(&mut self, window: &Window) {
        // A Wayland window does not know where it is: the pin keeps its own
        // origin there.
        #[cfg(target_os = "linux")]
        if self.wayland != WaylandPin::No {
            self.frame.size =
                linux_shadow::image_size(window.bounds().size, linux_shadow::margin());
            return;
        }
        if self.applied.get() == self.generation.get() {
            self.frame = global_bounds(window);
        }
    }

    /// Where `position` (in the pin's window) is in global points.
    fn pointer_point(&self, position: Point<Pixels>, window: &Window) -> (f32, f32) {
        #[cfg(target_os = "linux")]
        if self.wayland != WaylandPin::No {
            let origin = self.origin();
            let margin = linux_shadow::margin();
            return (
                f32::from(position.x) - margin + origin.0,
                f32::from(position.y) - margin + origin.1,
            );
        }
        screen_point(position, window)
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
        // X11 moves the window here and now; elsewhere it moves on a fresh
        // turn, below.
        #[cfg(target_os = "linux")]
        let native: Option<platform::NativeWindow> = {
            let outer = linux_shadow::outset(self.frame, linux_shadow::margin());
            let (left, top) = (f32::from(outer.origin.x), f32::from(outer.origin.y));
            let outer_size = outer.size;
            match self.wayland {
                WaylandPin::No => {
                    platform::set_x11_window_frame(
                        window,
                        (
                            left,
                            top,
                            f32::from(outer_size.width),
                            f32::from(outer_size.height),
                        ),
                    );
                }
                WaylandPin::Layer { display } => {
                    let moved = window.set_layer_shell_margin(
                        (top - display.1).round() as i32,
                        0,
                        0,
                        (left - display.0).round() as i32,
                    );
                    if !moved {
                        tracing::warn!("the pin's layer surface did not take its margins");
                    }
                    window.resize(outer_size);
                }
                WaylandPin::Window => window.resize(outer_size),
            }
            self.limit_input_to_image(window);
            cx.notify();
            None
        };
        #[cfg(not(target_os = "linux"))]
        let native = platform::native_window(window);
        let Some(native) = native else {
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

    /// The zoom limit for the display the pin is on now: it may have been
    /// moved since it opened.
    fn current_max_zoom(&mut self, window: &Window, cx: &App) -> f32 {
        if let Some(display) = window.display(cx) {
            self.max_zoom =
                max_zoom_for(self.base, f32::from(display.visible_bounds().size.height));
        }
        self.max_zoom
    }

    fn zoom_to(&mut self, zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        let max = self.current_max_zoom(window, cx);
        let zoom = clamp_zoom(zoom, self.base, max);
        if (zoom - self.zoom).abs() < f32::EPSILON {
            return;
        }
        self.sync_frame(window);
        let start = scaled(self.base, self.zoom);
        let next = scaled(self.base, zoom);
        let origin = centred_origin(self.origin(), start, next);
        self.zoom = zoom;
        self.set_frame(origin, window, cx);
    }

    fn on_scroll(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta_y = match event.delta {
            gpui::ScrollDelta::Pixels(delta) => f32::from(delta.y),
            gpui::ScrollDelta::Lines(delta) => delta.y * 16.,
        };
        if delta_y == 0. {
            return;
        }
        if event.modifiers.secondary() {
            let max = self.current_max_zoom(window, cx);
            let zoom = zoom_after_scroll(self.zoom, delta_y, self.base, max);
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
        let max = self.current_max_zoom(window, cx);
        let zoom = zoom_after_pinch(self.zoom, event.delta, self.base, max);
        self.zoom_to(zoom, window, cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let command = modifiers.secondary();
        let bare = !command && !modifiers.alt && !modifiers.control && !modifiers.platform;
        if let Some(arrow) = Arrow::from_key(&keystroke.key)
            && !command
        {
            self.sync_frame(window);
            let origin = nudge(self.origin(), arrow, modifiers.shift);
            self.set_frame(origin, window, cx);
            cx.stop_propagation();
            return;
        }
        match (keystroke.key.as_str(), command) {
            ("escape", _) => self.close(window, cx),
            // On Linux Ctrl+W leaves pins open: pins sit over other apps,
            // and Ctrl+W is the key that closes those.
            ("w", true) if !cfg!(target_os = "linux") => self.close(window, cx),
            ("c", true) => self.copy(cx),
            ("u", true) => self.upload(cx),
            ("s", true) => self.save(window, cx),
            ("e", true) => self.open_in_editor(cx),
            ("l", true) => self.set_locked(!self.locked, window, cx),
            ("=" | "+", true) => self.zoom_to(self.zoom * ZOOM_STEP, window, cx),
            ("-", true) => self.zoom_to(self.zoom / ZOOM_STEP, window, cx),
            ("0", true) => self.zoom_to(1., window, cx),
            ("2", false) if bare => self.set_opacity(0.2, cx),
            ("5", false) if bare => self.set_opacity(0.5, cx),
            ("0", false) if bare => self.set_opacity(1., cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn set_opacity(&mut self, opacity: f32, cx: &mut Context<Self>) {
        self.opacity = clamp_opacity(opacity);
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = true;
        self.lock_poll = None;
        let id = self.id;
        let bar = self.take_bar_popup();
        // Its menu goes before the pin does.
        #[cfg(target_os = "linux")]
        crate::linux_menu::close_on(window.window_handle(), cx);
        if cx.reduce_motion() {
            if let Some(bar) = bar {
                bar.update(cx, |_, window, _| window.remove_window()).ok();
            }
            window.remove_window();
            cx.defer(move |cx| forget(id, cx));
            return;
        }
        let now = std::time::Instant::now();
        retarget(
            &mut self.scale,
            curves::CLOSE_TO_SCALE,
            curves::CLOSE_SCALE,
            now,
        );
        retarget(&mut self.alpha, 0., curves::CLOSE_ALPHA, now);
        self.sync_transitions(cx);
        // The close starts on its first drawn frame, a few frames from now;
        // the window goes once that last frame has been shown.
        let done = curves::CLOSE_SCALE.total().max(curves::CLOSE_ALPHA.total())
            + Duration::from_millis(60);
        let own = self.handle;
        #[cfg(target_os = "linux")]
        let parent = window.window_handle();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(done).await;
            // A right-click during the fade can open a new menu on the pin.
            #[cfg(target_os = "linux")]
            cx.update(|_, cx| crate::linux_menu::close_on(parent, cx))
                .ok();
            if let Some(bar) = bar {
                bar.update(cx, |_, window, _| window.remove_window()).ok();
            }
            match own {
                Some(own) => own.update(cx, |_, window, _| window.remove_window()).ok(),
                None => this
                    .update_in(cx, |_, window, _| window.remove_window())
                    .ok(),
            };
            cx.update(|_, cx| forget(id, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn action_image(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        let Some(bundle) = owning_bundle(&self.png) else {
            return Some(self.png.clone());
        };
        if crate::capture_history::open_edits_written(&bundle, cx) {
            if let Some(image) = crate::screenshot_canvas::output::display_image(&bundle) {
                if self.edit_notice.take().is_some() {
                    cx.notify();
                }
                return Some(image);
            }
            crate::screenshot_canvas::stale_edit::asked(&bundle);
        }
        self.edit_notice = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            this.update(cx, |this, cx| {
                this.edit_notice = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
        None
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        self.copy_with(cx, platform::copy_image_to_clipboard);
    }

    fn copy_with(
        &mut self,
        cx: &mut Context<Self>,
        copy: impl FnOnce(PathBuf, &App) -> Task<Result<(), String>>,
    ) {
        let Some(image) = self.action_image(cx) else {
            return;
        };
        let copied = copy(image, cx);
        cx.spawn(async move |_, _| {
            if let Err(error) = copied.await {
                tracing::error!("copying a pinned screenshot failed: {error}");
            }
        })
        .detach();
    }

    /// ⌘U and the menu's Upload: the card's upload, private by default,
    /// with the link on the clipboard.
    fn upload(&mut self, cx: &mut Context<Self>) {
        let png = self.png.clone();
        cx.defer(move |cx| crate::screenshot_card::upload_capture(png, cx));
    }

    /// The menu's Extract text: Capture Text's recognition on this image.
    fn extract_text(&mut self, cx: &mut Context<Self>) {
        if let Some(png) = self.action_image(cx) {
            cx.defer(move |cx| crate::text_capture::recognize_file(png, cx));
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.png.clone();
        if let Some(bundle) = owning_bundle(&source)
            && let Some(SaveAsHook(defaults)) = cx.try_global::<SaveAsHook>().copied()
        {
            self.save_capture(bundle, defaults, window, cx);
            return;
        }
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
        #[cfg(target_os = "macos")]
        let pin_windows = self.pin_windows(window, cx);
        cx.spawn_in(window, async move |_, cx| {
            // The save panel opens at the modal panel level, under pins: they
            // step below it while it is up. AppKit calls back into gpui here,
            // so this runs outside any update.
            #[cfg(target_os = "macos")]
            let previous = {
                mac::set_levels(&pin_windows, mac::UNDER_PANEL_LEVEL);
                pin_windows.first().and_then(mac::front_for_panel)
            };
            #[cfg(target_os = "macos")]
            if let Some(pin) = pin_windows.first() {
                for _ in 0..20 {
                    if mac::ready_for_panel(pin) {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                }
                mac::put_next_panel_on_pin_display(pin);
            }
            let chosen = choose_save_path(&suggested, &extension, cx).await;
            #[cfg(target_os = "macos")]
            {
                mac::set_levels(&pin_windows, pin_level());
                mac::hand_back(previous);
            }
            let Some(destination) = chosen else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { save_pinned_image(&source, &destination) })
                .await;
            if let Err(error) = result {
                tracing::error!("saving a pinned screenshot failed: {error}");
                show_save_error().await;
            }
        })
        .detach();
    }

    /// A Cap capture saves as the card's Save As does: the panel starts in
    /// the export folder with the template's name, and the file is written
    /// with the output settings.
    fn save_capture(
        &mut self,
        bundle: PathBuf,
        defaults: fn(&Path) -> (PathBuf, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dir, name) = defaults(&bundle);
        let extension = Path::new(&name)
            .extension()
            .map(|extension| extension.to_string_lossy().into_owned())
            .unwrap_or_else(|| "png".into());
        #[cfg(target_os = "macos")]
        let pin_windows = self.pin_windows(window, cx);
        cx.spawn_in(window, async move |_, cx| {
            #[cfg(target_os = "macos")]
            let previous = {
                mac::set_levels(&pin_windows, mac::UNDER_PANEL_LEVEL);
                pin_windows.first().and_then(mac::front_for_panel)
            };
            #[cfg(target_os = "macos")]
            if let Some(pin) = pin_windows.first() {
                for _ in 0..20 {
                    if mac::ready_for_panel(pin) {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                }
                mac::put_next_panel_on_pin_display(pin);
            }
            let chosen = match std::env::var_os("CAP_GPUI_AUTO_EXPORT") {
                Some(path) => Ok(Some(PathBuf::from(path))),
                None => {
                    crate::screenshot_card::choose_save_path_in(&dir, &name, &extension, cx).await
                }
            };
            #[cfg(target_os = "macos")]
            {
                mac::set_levels(&pin_windows, pin_level());
                mac::hand_back(previous);
            }
            let destination = match chosen {
                Ok(Some(destination)) => destination,
                Ok(None) => return,
                Err(error) => {
                    tracing::warn!("save panel failed: {error}");
                    return;
                }
            };
            let Ok(saved) = cx
                .update(|_, cx| crate::screenshot_output::save_bundle_to(bundle, destination, cx))
            else {
                return;
            };
            if let Err(error) = saved.await {
                tracing::error!("saving a pinned screenshot failed: {error}");
                show_save_error().await;
            }
        })
        .detach();
    }

    fn open_in_editor(&mut self, cx: &mut Context<Self>) {
        let target =
            owning_bundle(&self.png).filter(|bundle| crate::library::is_screenshot_bundle(bundle));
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
        let pointer_on_pin = pointer_inside(window);
        self.hovered = false;
        self.locked_hover = locked && pointer_on_pin;
        self.dim_armed = !pointer_on_pin;
        let id = self.id;
        if locked {
            // The first poll turns click-through on and fades the pin while
            // the pointer is over it.
            let own = self.handle;
            self.lock_poll = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(LOCK_POLL).await;
                    let polling = match own {
                        Some(own) => own
                            .update(cx, |this, window, cx| this.poll_locked_pointer(window, cx))
                            .unwrap_or(false),
                        None => this
                            .update_in(cx, |this, window, cx| this.poll_locked_pointer(window, cx))
                            .unwrap_or(false),
                    };
                    if !polling {
                        break;
                    }
                }
            }));
        } else {
            self.lock_poll = None;
            self.apply_click_through(false, window, cx);
            // gpui reports hover only when it changes, and turning
            // Click-through off can leave the pointer on the pin: show the
            // controls without waiting for it to leave and come back.
            self.hovered = pointer_on_pin;
            self.follow_pointer_while_inactive(window, cx);
        }
        self.sync_transitions(cx);
        cx.defer(move |cx| mark_locked(id, locked, cx));
        tracing::info!(id, locked, "pin lock changed");
        cx.notify();
    }

    /// macOS: the pointer crossed this pin's edge (from its tracking area).
    #[cfg(target_os = "macos")]
    fn pointer_crossed(&mut self, entered: bool, window: &Window, cx: &mut Context<Self>) {
        if self.locked || self.closing {
            return;
        }
        let hovered = entered && !pins(cx).hidden;
        if hovered != self.hovered {
            self.hovered = hovered;
            if !hovered {
                self.pointer_left(window, cx);
            }
            self.sync_transitions(cx);
            cx.notify();
        }
    }

    /// The pointer entered or left the hover bar.
    fn bar_crossed(&mut self, entered: bool, window: &Window, cx: &mut Context<Self>) {
        if self.closing || entered == self.bar_hovered || (entered && pins_hidden(cx)) {
            return;
        }
        self.bar_hovered = entered;
        if !entered {
            self.pointer_left(window, cx);
        }
        self.sync_transitions(cx);
        cx.notify();
    }

    /// See [`hide_chrome_for_capture`]. The controls and a click-through
    /// pin's lock badge go at once, not with their fade, and come back when
    /// the capture is done (at the latest after [`CAPTURE_HOLD`]).
    fn hold_chrome_for_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let showing = self.chrome_now > 0.001
            || self.corner_drag.is_some()
            || (self.locked && self.controls_fit.buttons);
        if showing {
            self.chrome.snap(0.);
            self.chrome_now = 0.;
            self.set_bar_visible(false, window, cx);
        }
        self.sync_transitions(cx);
        cx.notify();
        showing
    }

    /// Hide Pins / Show Pins. The bar is a window of its own, so it hides
    /// with its pin here, and no hover state is kept that could bring it back
    /// while the pins are hidden.
    fn pins_hidden_changed(&mut self, hidden: bool, window: &mut Window, cx: &mut Context<Self>) {
        if hidden {
            self.hovered = false;
            self.locked_hover = false;
            self.bar_hovered = false;
            self.leave_grace = false;
            self.leave_task = None;
            self.set_bar_visible(false, window, cx);
        }
        self.sync_transitions(cx);
        cx.notify();
    }

    /// The pointer left the pin or its bar. If it is in the gap between the
    /// two, the controls wait a moment for it to arrive instead of fading.
    fn pointer_left(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.bar_visible {
            return;
        }
        let Some(pointer) = global_pointer(window) else {
            return;
        };
        let pin = global_bounds(window);
        let (pin_x, pin_y, pin_width, pin_height) = (
            f32::from(pin.origin.x),
            f32::from(pin.origin.y),
            f32::from(pin.size.width),
            f32::from(pin.size.height),
        );
        let (bar_x, bar_y, bar_width, _) = self.bar_frame(window, cx);
        let (low, high) = if bar_y + bar::BAR_HEIGHT <= pin_y {
            (bar_y, pin_y)
        } else if bar_y >= pin_y + pin_height {
            (pin_y + pin_height, bar_y + bar::BAR_HEIGHT)
        } else {
            // Inside the pin's top edge: no gap to cross.
            (bar_y, bar_y + bar::BAR_HEIGHT)
        };
        let across = pointer.0 >= bar_x.min(pin_x) - 4.
            && pointer.0 <= (bar_x + bar_width).max(pin_x + pin_width) + 4.
            && pointer.1 >= low - 4.
            && pointer.1 <= high + 4.;
        if !across {
            return;
        }
        self.leave_grace = true;
        self.leave_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LEAVE_GRACE).await;
            this.update(cx, |this, cx| {
                this.leave_grace = false;
                this.sync_transitions(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    pub(super) fn bar_state(&self) -> bar::BarState {
        bar::BarState {
            chrome: self.chrome_now,
            opacity: self.opacity,
            locked: self.locked,
        }
    }

    /// The bar's frame for the pin's current one, in screen points.
    fn bar_frame(&self, window: &Window, cx: &App) -> (f32, f32, f32, f32) {
        let rect = |bounds: Bounds<Pixels>| {
            (
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
            )
        };
        let pin = rect(global_bounds(window));
        // Every display, in the same global space as the pin, so the bar
        // goes to the one the pin is on now.
        #[cfg(target_os = "macos")]
        let displays: Vec<_> = {
            let _ = cx;
            let primary = primary_height();
            let flip = |(x, y, width, height): (f64, f64, f64, f64)| {
                (
                    x as f32,
                    (primary - (y + height)) as f32,
                    width as f32,
                    height as f32,
                )
            };
            platform::screen_geometries()
                .iter()
                .map(|screen| (flip(screen.frame), flip(screen.visible)))
                .collect()
        };
        #[cfg(not(target_os = "macos"))]
        let displays: Vec<_> = cx
            .displays()
            .iter()
            .map(|display| (rect(display.bounds()), rect(display.visible_bounds())))
            .collect();
        let area = bar::display_area(pin, &displays);
        #[cfg(not(target_os = "macos"))]
        let area = area.or_else(|| {
            window
                .display(cx)
                .map(|display| rect(display.visible_bounds()))
        });
        let area = area.unwrap_or((pin.0 - 1e4, pin.1 - 1e4, 2e4 + pin.2, 2e4 + pin.3));
        // gpui's X11 display is the whole X screen: the room above or below
        // the pin is on the monitor it is on.
        #[cfg(target_os = "linux")]
        let area = crate::app_windows::x11_monitor_at((pin.0 + pin.2 / 2., pin.1 + pin.3 / 2.), cx)
            .unwrap_or(area);
        let (x, y) = bar::bar_origin(pin, self.bar_width, area);
        (x, y, self.bar_width, bar::BAR_HEIGHT)
    }

    /// The bar's row laid out at `width`: size its window to fit.
    fn bar_measured(&mut self, width: f32, window: &mut Window, cx: &mut Context<Self>) {
        let width = width.ceil();
        if (width - self.bar_width).abs() < 0.5 {
            return;
        }
        self.bar_width = width;
        self.place_bar(window, cx);
    }

    fn bar_native(&self, cx: &mut App) -> Option<platform::NativeWindow> {
        self.bar?
            .update(cx, |_, window, _| platform::native_window(window))
            .ok()
            .flatten()
    }

    /// X11: the bar window is moved, shown and hidden through the X server,
    /// here and now, as the pins are. False where it is not an X11 window.
    #[cfg(target_os = "linux")]
    fn set_x11_bar(
        &self,
        frame: (f32, f32, f32, f32),
        visible: Option<bool>,
        cx: &mut App,
    ) -> bool {
        let Some(bar) = self.bar else {
            return false;
        };
        bar.update(cx, |_, window, _| {
            if platform::x11_window_id(window).is_none() {
                return false;
            }
            platform::set_x11_window_frame(window, frame);
            if let Some(visible) = visible {
                tracing::info!(visible, ?frame, "pin bar");
                if let Err(error) = platform::set_x11_window_visible(window, visible) {
                    tracing::debug!(%error, "pin bar could not be shown or hidden");
                }
            }
            true
        })
        .unwrap_or(false)
    }

    /// Wayland: the bar's popup, taken to go before the pin. A desktop drops
    /// the app that destroys a window with a popup still open on it.
    fn take_bar_popup(&mut self) -> Option<WindowHandle<bar::PinBar>> {
        #[cfg(target_os = "linux")]
        if self.wayland != WaylandPin::No {
            return self.bar.take();
        }
        None
    }

    /// Wayland: the bar is a popup of the pin, centred above it (below it, or
    /// slid along, where the display has no room), so it is never a window of
    /// its own in the taskbar and goes wherever the pin goes. It opens when the
    /// bar shows and closes when it hides.
    #[cfg(target_os = "linux")]
    fn set_wayland_bar(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !visible {
            if let Some(bar) = self.bar.take() {
                cx.defer(move |cx| {
                    bar.update(cx, |_, window, _| window.remove_window()).ok();
                });
            }
            return;
        }
        if self.bar.is_some() {
            return;
        }
        let Some(pin) = window.window_handle().downcast::<PinView>() else {
            return;
        };
        let entity = cx.entity();
        let pin_width =
            f32::from(linux_shadow::image_size(window.bounds().size, linux_shadow::margin()).width);
        let width = self.bar_width;
        self.wayland_bar_width = width;
        // The pin's own window is mid-update here; a popup of it opens after.
        cx.spawn(async move |this, cx| {
            let Some(bar) = cx.update(|cx| open_wayland_bar(pin, &entity, pin_width, width, cx))
            else {
                return;
            };
            let kept = this
                .update(cx, |view, _| {
                    if view.bar_visible && view.bar.is_none() {
                        view.bar = Some(bar);
                        tracing::info!(width, "pin bar shown as a popup of the pin");
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !kept {
                bar.update(cx, |_, window, _| window.remove_window()).ok();
            }
        })
        .detach();
    }

    fn place_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.bar_visible {
            return;
        }
        // A popup moves with the pin on its own; a new width resizes it, and
        // the desktop places it again.
        #[cfg(target_os = "linux")]
        if self.wayland != WaylandPin::No {
            if let Some(bar) = self.bar
                && (self.wayland_bar_width - self.bar_width).abs() > 0.5
            {
                let width = self.bar_width;
                self.wayland_bar_width = width;
                cx.defer(move |cx| {
                    bar.update(cx, |_, window, _| {
                        window.resize(size(px(width), px(bar::BAR_HEIGHT + bar::BAR_GAP)))
                    })
                    .ok();
                });
            }
            let _ = window;
            return;
        }
        let (x, y, width, height) = self.bar_frame(window, cx);
        #[cfg(target_os = "linux")]
        if self.set_x11_bar((x, y, width, height), None, cx) {
            return;
        }
        let Some(native) = self.bar_native(cx) else {
            return;
        };
        // `setFrame:` re-enters gpui's window callbacks: no borrow held.
        cx.spawn(async move |_, _| {
            apply_native_frame(
                &native,
                f64::from(x),
                f64::from(y),
                f64::from(width),
                f64::from(height),
            );
        })
        .detach();
    }

    fn set_bar_visible(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.bar_visible == visible {
            return;
        }
        self.bar_visible = visible;
        if !visible {
            self.bar_hovered = false;
        }
        #[cfg(target_os = "linux")]
        if self.wayland != WaylandPin::No {
            self.set_wayland_bar(visible, window, cx);
            return;
        }
        let (x, y, width, height) = self.bar_frame(window, cx);
        #[cfg(target_os = "linux")]
        if self.set_x11_bar((x, y, width, height), Some(visible), cx) {
            return;
        }
        let Some(native) = self.bar_native(cx) else {
            return;
        };
        #[cfg(target_os = "macos")]
        let family = (
            platform::ns_window(window),
            self.bar.and_then(|bar| {
                bar.update(cx, |_, window, _| platform::ns_window(window))
                    .ok()
                    .flatten()
            }),
        );
        // Ordering and `setFrame:` re-enter gpui's window callbacks.
        cx.spawn(async move |_, _| {
            if visible {
                apply_native_frame(
                    &native,
                    f64::from(x),
                    f64::from(y),
                    f64::from(width),
                    f64::from(height),
                );
                // A child window moves with the pin and stays above it.
                #[cfg(target_os = "macos")]
                if let (Some(pin), Some(bar)) = &family {
                    mac::attach_child(pin, bar);
                }
                platform::show_native_quietly(&native);
                #[cfg(target_os = "windows")]
                platform::raise_panel_native(&native, pin_level());
            } else {
                #[cfg(target_os = "macos")]
                if let (Some(pin), Some(bar)) = &family {
                    mac::detach_child(pin, bar);
                }
                platform::hide_native(&native);
            }
        })
        .detach();
    }

    fn follow_pointer_while_inactive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // macOS has the tracking area: no polling while the pin sits idle.
        if cfg!(target_os = "macos") && self.hover_area_attached() {
            return;
        }
        if self.hover_polling || self.locked || self.closing || window.is_window_active() {
            return;
        }
        self.hover_polling = true;
        let own = self.handle;
        self.hover_poll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(LOCK_POLL).await;
                let polling = match own {
                    Some(own) => own
                        .update(cx, |this, window, cx| this.poll_hover(window, cx))
                        .unwrap_or(false),
                    None => this
                        .update_in(cx, |this, window, cx| this.poll_hover(window, cx))
                        .unwrap_or(false),
                };
                if !polling {
                    break;
                }
            }
        }));
    }

    fn hover_area_attached(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.hover_area.is_some()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn poll_hover(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.locked || self.closing || window.is_window_active() {
            self.hover_polling = false;
            return false;
        }
        let inside = !pins(cx).hidden && pointer_inside(window);
        if inside != self.hovered {
            self.hovered = inside;
            if !inside {
                self.pointer_left(window, cx);
            }
            self.sync_transitions(cx);
            cx.notify();
        }
        true
    }

    /// A locked pin under the pointer fades and lets every click through.
    fn poll_locked_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.locked {
            return false;
        }
        #[cfg(target_os = "linux")]
        if window.wayland_surface().is_some() {
            self.poll_locked_wayland(window, cx);
            return true;
        }
        let Some(pointer) = global_pointer(window) else {
            return true;
        };
        let bounds = global_bounds(window);
        let local = (
            pointer.0 - f32::from(bounds.origin.x),
            pointer.1 - f32::from(bounds.origin.y),
        );
        let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let inside = !pins_hidden(cx)
            && local.0 >= 0.
            && local.1 >= 0.
            && local.0 < size.0
            && local.1 < size.1;
        if inside != self.locked_hover {
            self.locked_hover = inside;
            if !inside {
                self.dim_armed = true;
                self.pointer_left(window, cx);
            }
            self.sync_transitions(cx);
            cx.notify();
        }
        // The pin itself has no buttons: its bar, outside it, turns
        // Click-through off again.
        self.apply_click_through(true, window, cx);
        true
    }

    #[cfg(target_os = "linux")]
    fn set_wayland_hidden(&mut self, hidden: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.wayland_hidden = hidden;
        if hidden {
            crate::linux_input::set_click_through(window, true);
        } else if self.locked {
            // The next poll gives the buttons their input again.
            self.wayland_lock_size = None;
        } else {
            self.click_through = false;
            crate::linux_input::set_click_through(window, false);
            self.input_size = None;
            self.limit_input_to_image(window);
        }
        cx.notify();
    }

    /// Linux: only the image takes the pointer, not the shadow's margin
    /// around it. Kept while the pin takes input as a whole: a locked or
    /// hidden pin's input is set by its own code. Redone when the image's
    /// size changes.
    #[cfg(target_os = "linux")]
    fn limit_input_to_image(&mut self, window: &mut Window) {
        let margin = linux_shadow::margin();
        if margin <= 0. || self.click_through || self.wayland_hidden {
            return;
        }
        let image = self.frame.size;
        let key = (f32::from(image.width), f32::from(image.height));
        if self.input_size == Some(key) {
            return;
        }
        self.input_size = Some(key);
        let rect = linux_shadow::image_rect(image, margin);
        if window.wayland_surface().is_some() {
            window.set_input_region(Some(&[rect]));
        } else if !linux_shadow::set_x11_input(window, rect) {
            self.input_size = None;
        }
    }

    /// Wayland tells a window nothing of a pointer outside its input region:
    /// the locked pin takes input on its two buttons only, where it shows them
    /// while the pointer is on one; every other click goes through it.
    #[cfg(target_os = "linux")]
    fn poll_locked_wayland(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The image, inside its shadow's margin.
        let margin = linux_shadow::margin();
        let image = linux_shadow::image_size(window.bounds().size, margin);
        let size = (f32::from(image.width), f32::from(image.height));
        if !self.wayland_hidden && self.wayland_lock_size != Some(size) {
            self.wayland_lock_size = Some(size);
            self.click_through = true;
            let buttons = controls_fit(size).buttons.then(|| {
                let square = gpui::size(px(BUTTON_HIT), px(BUTTON_HIT));
                [
                    gpui::Bounds {
                        origin: gpui::point(
                            px(margin + BUTTON_HIT_INSET),
                            px(margin + BUTTON_HIT_INSET),
                        ),
                        size: square,
                    },
                    gpui::Bounds {
                        origin: gpui::point(
                            px(margin + size.0 - BUTTON_HIT_INSET - BUTTON_HIT),
                            px(margin + BUTTON_HIT_INSET),
                        ),
                        size: square,
                    },
                ]
            });
            match buttons {
                Some(buttons) => window.set_input_region(Some(&buttons[..])),
                None => {
                    crate::linux_input::set_click_through(window, true);
                }
            }
            // A pointer resting where the pin no longer takes input gets no
            // leave until it moves: have the desktop look again under it.
            let own = window.window_handle();
            cx.defer(move |cx| crate::linux_input::look_again_under_pointer(own, cx));
        }
        let inside = window.is_window_hovered();
        if inside != self.locked_hover {
            self.locked_hover = inside;
            if !inside {
                self.dim_armed = true;
            }
            self.sync_transitions(cx);
            cx.notify();
        }
    }

    fn apply_click_through(&mut self, through: bool, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        {
            // A hidden Wayland pin lets every click through until Show Pins,
            // which gives it the input its lock state wants.
            if self.wayland_hidden {
                return;
            }
            if !through {
                self.wayland_lock_size = None;
            }
        }
        if self.click_through == through {
            return;
        }
        self.click_through = through;
        #[cfg(target_os = "linux")]
        {
            let _ = cx;
            crate::linux_input::set_click_through(window, through);
            // Giving the input back gives the whole window: limit it to the
            // image again.
            self.input_size = None;
            if !through {
                self.limit_input_to_image(window);
            }
        }
        #[cfg(not(target_os = "linux"))]
        if let Some(native) = platform::native_window(window) {
            // Restyling re-enters gpui's window callbacks: no borrow held.
            cx.spawn(async move |_, _| {
                platform::set_window_click_through(&native, through);
            })
            .detach();
        }
    }

    fn apply_shadow(&self, window: &Window, _cx: &mut Context<Self>) {
        // macOS draws it with the shadow window, which follows the setting on
        // the next frame.
        if !cfg!(target_os = "macos") {
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: pin_level(),
                    join_all_spaces: true,
                    shadow: self.settings.shadow,
                },
            );
        }
    }

    fn run_menu_action(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        tracing::info!(id = self.id, ?action, "pin menu");
        match action {
            MenuAction::Close => self.close(window, cx),
            MenuAction::OpenInEditor => self.open_in_editor(cx),
            MenuAction::Copy => self.copy(cx),
            MenuAction::Upload => self.upload(cx),
            MenuAction::ExtractText => self.extract_text(cx),
            MenuAction::Save => self.save(window, cx),
            MenuAction::Lock => self.set_locked(!self.locked, window, cx),
            MenuAction::Zoom(percent) => self.zoom_to(percent as f32 / 100., window, cx),
            MenuAction::Opacity(percent) => self.set_opacity(percent as f32 / 100., cx),
            MenuAction::Shadow => {
                self.settings.shadow = !self.settings.shadow;
                self.apply_shadow(window, cx);
                cx.notify();
            }
            MenuAction::RoundedCorners => {
                self.settings.rounded_corners = !self.settings.rounded_corners;
                cx.notify();
            }
            MenuAction::Border => {
                self.settings.border = !self.settings.border;
                cx.notify();
            }
        }
    }

    /// Every open pin's window, this one first.
    #[cfg(target_os = "macos")]
    fn pin_windows(&self, window: &Window, cx: &mut App) -> Vec<mac::PinWindow> {
        let others: Vec<_> = pins(cx)
            .entries
            .iter()
            .filter(|entry| entry.id != self.id)
            .map(|entry| entry.handle)
            .collect();
        let mut windows: Vec<_> = platform::ns_window(window).into_iter().collect();
        for handle in others {
            if let Ok(Some(native)) = handle.update(cx, |_, window, _| platform::ns_window(window))
            {
                windows.push(native);
            }
        }
        windows
    }

    fn open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = menu_rows(MenuState {
            locked: self.locked,
            settings: self.settings,
            shadow_option: SHADOW_SUPPORTED,
        });
        // X11 with no compositing manager: the pin has no margin to draw a
        // shadow in.
        #[cfg(target_os = "linux")]
        let rows = if linux_shadow::active() {
            rows
        } else {
            menu_rows(MenuState {
                locked: self.locked,
                settings: self.settings,
                shadow_option: false,
            })
        };
        #[cfg(target_os = "windows")]
        let hwnd = platform::window_number(window);
        #[cfg(target_os = "linux")]
        let place = crate::linux_menu::place(window);
        // The menu tracks the mouse modally, which runs gpui's own callbacks,
        // so it opens on a fresh runloop turn with no borrow held.
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "macos")]
            let chosen = mac::show_menu(&rows);
            #[cfg(target_os = "windows")]
            let chosen = hwnd.and_then(|hwnd| win::show_menu(hwnd, &rows));
            #[cfg(target_os = "linux")]
            let chosen = match place {
                Some(place) => crate::linux_menu::choose(linux_menu_entries(&rows), place, cx)
                    .await
                    .and_then(|index| match rows.get(index) {
                        Some(MenuRow::Item { id, .. }) => Some(*id),
                        _ => None,
                    }),
                None => None,
            };
            #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
            let chosen: Option<u32> = {
                let _ = rows;
                None
            };
            let Some(action) = chosen.and_then(MenuAction::from_id) else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.run_menu_action(action, window, cx)
            })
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
        window.focus(&self.focus, cx);
        self.current_max_zoom(window, cx);
        self.sync_frame(window);
        let screen = self.pointer_point(event.position, window);
        self.corner_drag = Some(CornerDrag {
            corner,
            start_zoom: self.zoom,
            start_origin: self.origin(),
            start_pointer: screen,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn corner_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = &self.corner_drag else {
            return;
        };
        if !event.dragging() {
            self.end_corner_drag(cx);
            return;
        }
        let screen = self.pointer_point(event.position, window);
        let delta = (
            screen.0 - drag.start_pointer.0,
            screen.1 - drag.start_pointer.1,
        );
        let zoom = zoom_after_corner_drag(
            drag.start_zoom,
            self.base,
            drag.corner,
            delta,
            self.max_zoom,
        );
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

    /// A held pointer moving: resize from a corner, or move the window once
    /// a press on the image has travelled past the threshold.
    fn pointer_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "linux")]
        if self.follow_pointer(event, window, cx) {
            return;
        }
        if self.corner_drag.is_some() {
            self.corner_drag_move(event, window, cx);
            return;
        }
        let Some(start) = self.pending_move else {
            return;
        };
        if !event.dragging() {
            self.pending_move = None;
            cx.notify();
            return;
        }
        let now = self.pointer_point(event.position, window);
        if (now.0 - start.0).hypot(now.1 - start.1) > MOVE_THRESHOLD {
            self.pending_move = None;
            // A normal Wayland window is moved by the desktop.
            #[cfg(target_os = "linux")]
            if self.wayland == WaylandPin::Window {
                window.start_window_move();
            } else {
                let origin = self.origin();
                self.moving = Some((start.0 - origin.0, start.1 - origin.1));
            }
            #[cfg(not(target_os = "linux"))]
            window.start_window_move();
            cx.notify();
        }
    }

    /// X11: the pin follows the pointer, held where it was grabbed. The
    /// pointer comes from the X server: the window's own origin trails it
    /// while the window moves.
    #[cfg(target_os = "linux")]
    fn follow_pointer(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(grab) = self.moving else {
            return false;
        };
        if !event.dragging() {
            self.end_move(cx);
            return false;
        }
        let now =
            global_pointer(window).unwrap_or_else(|| self.pointer_point(event.position, window));
        self.set_frame((now.0 - grab.0, now.1 - grab.1), window, cx);
        true
    }

    fn moving_itself(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.moving.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn end_move(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if self.moving.take().is_some() {
            cx.notify();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = cx;
    }

    fn end_corner_drag(&mut self, cx: &mut Context<Self>) {
        if self.corner_drag.take().is_some() {
            cx.notify();
        }
    }

    #[cfg(any(target_os = "macos", windows, target_os = "linux", test))]
    fn drag_out_file(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        let image = self.action_image(cx)?;
        match owning_bundle(&image) {
            Some(bundle) => {
                crate::capture_history::named_drag_copy(&bundle, &image).or(Some(image))
            }
            None => Some(image),
        }
    }

    fn begin_drag_out(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        let Some(file) = self.drag_out_file(cx) else {
            return;
        };
        #[cfg(target_os = "macos")]
        {
            let Some(ended) = mac::begin_image_drag(_window, &file) else {
                return;
            };
            cx.spawn_in(_window, async move |this, cx| {
                let Ok(end) = ended.recv_async().await else {
                    return;
                };
                tracing::info!(
                    dropped = end.dropped,
                    keep = end.option_held,
                    "pin dragged out"
                );
                if end.dropped && !end.option_held {
                    this.update_in(cx, |this, window, cx| this.close(window, cx))
                        .ok();
                }
            })
            .detach();
        }
        // The drag starts once the pointer leaves the system drag rectangle,
        // so a click on the handle does not drop the file onto the pin.
        #[cfg(windows)]
        {
            let Some(hwnd) = crate::platform::window_hwnd(_window) else {
                return;
            };
            let (ended_tx, ended) = flume::bounded(1);
            let started = crate::platform::file_drag::begin(hwnd, &file, None, true, move |end| {
                let _ = ended_tx.send(end);
            });
            if !started {
                return;
            }
            cx.spawn_in(_window, async move |this, cx| {
                let Ok(end) = ended.recv_async().await else {
                    return;
                };
                tracing::info!(dropped = end.dropped, keep = end.alt, "pin dragged out");
                if end.dropped && !end.alt {
                    this.update_in(cx, |this, window, cx| this.close(window, cx))
                        .ok();
                }
            })
            .detach();
        }
        #[cfg(target_os = "linux")]
        {
            let (ended_tx, ended) = flume::bounded(1);
            let started =
                crate::wayland_drag::begin(_window, &file, Some((&file, None)), move |end| {
                    let _ = ended_tx.send(end);
                });
            if !started {
                return;
            }
            cx.spawn_in(_window, async move |this, cx| {
                let Ok(end) = ended.recv_async().await else {
                    return;
                };
                tracing::info!(dropped = end.dropped, keep = end.keep, "pin dragged out");
                if end.dropped && !end.keep {
                    this.update_in(cx, |this, window, cx| this.close(window, cx))
                        .ok();
                }
            })
            .detach();
        }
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

fn appear_tween(from: f32, curve: crate::motion::Curve) -> crate::motion::Tween {
    let mut tween = crate::motion::Tween::at(from);
    retarget(&mut tween, 1., curve, std::time::Instant::now());
    tween
}

/// Head for `target`, with the clock starting on the first frame drawn after
/// the change, as the reference's animations do.
fn retarget(
    tween: &mut crate::motion::Tween,
    target: f32,
    curve: crate::motion::Curve,
    now: std::time::Instant,
) {
    let before = tween.target();
    tween.set(target, curve, now);
    if tween.target() != before {
        tween.start_on_next_frame();
    }
}

/// The pointer in gpui's global space, for a window that gets no mouse
/// events while clicks go through it.
fn global_pointer(window: &Window) -> Option<(f32, f32)> {
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        mac::pointer()
    }
    #[cfg(target_os = "windows")]
    {
        win::pointer(window.scale_factor())
    }
    #[cfg(target_os = "linux")]
    {
        let scale = window.scale_factor();
        crate::x11_query::pointer().map(|(x, y)| (x as f32 / scale, y as f32 / scale))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = window;
        None
    }
}

fn capture_overlay_up(cx: &App) -> bool {
    cx.try_global::<crate::app_windows::AppWindows>()
        .is_some_and(|windows| !windows.overlays.is_empty())
}

fn pointer_inside(window: &Window) -> bool {
    global_pointer(window).is_some_and(|pointer| {
        let bounds = global_bounds(window);
        let local = (
            pointer.0 - f32::from(bounds.origin.x),
            pointer.1 - f32::from(bounds.origin.y),
        );
        local.0 >= 0.
            && local.1 >= 0.
            && local.0 < f32::from(bounds.size.width)
            && local.1 < f32::from(bounds.size.height)
    })
}

fn screen_point(position: Point<Pixels>, window: &Window) -> (f32, f32) {
    let origin = global_bounds(window).origin;
    // Linux: `position` is in the window, around the image by the margin.
    #[cfg(target_os = "linux")]
    let origin = origin - point(px(linux_shadow::margin()), px(linux_shadow::margin()));
    (
        f32::from(position.x + origin.x),
        f32::from(position.y + origin.y),
    )
}

/// The primary display's height in points: AppKit's frames start at its
/// bottom-left, y up; the pin's at its top-left, y down.
#[cfg(target_os = "macos")]
fn primary_height() -> f64 {
    scap_targets::Display::primary()
        .logical_size()
        .map(|size| size.height())
        .unwrap_or(0.)
}

/// The pin window's frame in the global space its frame is set in (the
/// primary display's top-left, y down). On macOS gpui's `window.bounds()`
/// is relative to the display the window is on, which is not that space
/// once a pin is dragged onto another display.
fn global_bounds(window: &Window) -> Bounds<Pixels> {
    #[cfg(target_os = "macos")]
    if let Some(native) = platform::native_window(window) {
        let (x, y, width, height) = platform::window_frame(&native);
        return Bounds {
            origin: point(px(x as f32), px((primary_height() - (y + height)) as f32)),
            size: size(px(width as f32), px(height as f32)),
        };
    }
    // Linux: the image, inside the window's shadow margin.
    #[cfg(target_os = "linux")]
    if linux_shadow::active() {
        return linux_shadow::inset(window.bounds(), linux_shadow::margin());
    }
    window.bounds()
}

/// Place the window at a global top-left frame in points.
fn apply_native_frame(native: &platform::NativeWindow, x: f64, y: f64, width: f64, height: f64) {
    #[cfg(target_os = "macos")]
    platform::set_window_frame(native, x, primary_height() - (y + height), width, height);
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let radius = if self.settings.rounded_corners {
            px(CORNER_RADIUS)
        } else {
            px(0.)
        };
        let chrome = self.driver.frame_value(&mut self.chrome, cx);
        let dim = self.driver.frame_value(&mut self.locked_dim, cx);
        let scale = self.driver.frame_value(&mut self.scale, cx);
        let alpha = self.driver.frame_value(&mut self.alpha, cx);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(shadow) = &mut self.shadow_window {
            let radius = if self.settings.rounded_corners {
                f64::from(CORNER_RADIUS)
            } else {
                0.
            };
            shadow.update(
                f64::from(scale),
                radius,
                alpha * self.opacity.min(dim),
                self.settings.shadow,
                self.settings.border,
            );
        }
        self.chrome_now = chrome;
        let bar_shown = chrome > 0.001 && !pins_hidden(cx);
        if bar_shown != self.bar_visible {
            self.set_bar_visible(bar_shown, window, cx);
        }
        let fit = controls_fit((
            f32::from(window.viewport_size().width),
            f32::from(window.viewport_size().height),
        ));
        // Linux: the image is the window less its shadow's margin (with no
        // margin, the window).
        #[cfg(target_os = "linux")]
        let margin = linux_shadow::margin();
        #[cfg(target_os = "linux")]
        let image_size = linux_shadow::image_size(window.viewport_size(), margin);
        #[cfg(target_os = "linux")]
        let fit = if margin > 0. {
            controls_fit((f32::from(image_size.width), f32::from(image_size.height)))
        } else {
            fit
        };
        self.controls_fit = fit;
        let pin = (
            f32::from(window.viewport_size().width),
            f32::from(window.viewport_size().height),
        );
        #[cfg(target_os = "linux")]
        let pin = if margin > 0. {
            (f32::from(image_size.width), f32::from(image_size.height))
        } else {
            pin
        };
        let button_centre = BUTTON_INSET + BUTTON_SIZE / 2.;
        self.fills = [
            (button_centre, button_centre),
            (pin.0 - button_centre, button_centre),
            (pin.0 / 2., pin.1 - HANDLE_INSET - HANDLE_SIZE.1 / 2.),
        ]
        .map(|centre| {
            tint::fill(
                self.backdrop
                    .as_ref()
                    .map(|backdrop| backdrop.mean(centre, pin)),
            )
        });
        let locked = self.locked;
        let chrome_visible = chrome > 0.001;
        let show_controls = !locked && chrome_visible;
        let held = capture_held(cx);
        let show_notice = self.edit_notice.is_some() && !held;
        let badge = if !fit.badge || held || show_notice {
            None
        } else if show_controls {
            Some((zoom_percent(self.zoom), chrome))
        } else {
            self.corner_drag
                .is_some()
                .then(|| (zoom_percent(self.zoom), 1.))
        };
        let dragging_corner = self.corner_drag.is_some();
        let opacity = self.opacity.min(dim);
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        #[cfg(target_os = "linux")]
        let (width, height) = if margin > 0. { pin } else { (width, height) };
        let stage = (
            width * (1. - scale) / 2.,
            height * (1. - scale) / 2.,
            width * scale,
            height * scale,
        );
        // A locked pin closing under the pointer shrinks away from it, and
        // stops dimming once it no longer covers it.
        if self.closing && self.locked_dim.target() < 1. {
            let bounds = global_bounds(window);
            let covered = global_pointer(window).is_some_and(|pointer| {
                let x = pointer.0 - f32::from(bounds.origin.x) - stage.0;
                let y = pointer.1 - f32::from(bounds.origin.y) - stage.1;
                x >= 0. && y >= 0. && x < stage.2 && y < stage.3
            });
            if !covered {
                retarget(
                    &mut self.locked_dim,
                    1.,
                    curves::LOCKED_RESTORE,
                    std::time::Instant::now(),
                );
                self.drive(cx);
            }
        }
        #[cfg(target_os = "linux")]
        let stage = (stage.0 + margin, stage.1 + margin, stage.2, stage.3);
        let theme = self.theme;
        let ink = gpui::rgb(0x151616);

        let image = div()
            .absolute()
            .inset_0()
            .opacity(opacity)
            .child(
                img(self.png.clone())
                    .size_full()
                    .rounded(radius)
                    .object_fit(ObjectFit::Fill),
            )
            // macOS draws the border outside the pin with its shadow window.
            .when(self.settings.border && !cfg!(target_os = "macos"), |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(radius)
                        .border_1()
                        .border_color(gpui::hsla(0., 0., 0., 0.1)),
                )
            });
        // Linux: the pin's shadow, in the window's margin around the image and
        // never under it. It fades with the pin, as the macOS one does.
        #[cfg(target_os = "linux")]
        let image = image.when(self.settings.shadow && margin > 0., |this| {
            this.child(linux_shadow::halo(radius))
        });

        #[cfg(target_os = "linux")]
        let alpha = if self.wayland_hidden { 0. } else { alpha };
        div()
            .id("pinned-screenshot")
            .opacity(alpha)
            .track_focus(&self.focus)
            .key_context("PinnedScreenshot")
            .relative()
            .size_full()
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                if this.hovered != *hovered {
                    this.hovered = *hovered;
                    if !*hovered {
                        this.pointer_left(window, cx);
                    }
                    this.sync_transitions(cx);
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::on_key))
            // ⌘W is the app's Close Window binding, which matches before the
            // key handler: take the action here so it closes this pin.
            .on_action(
                cx.listener(|this, _: &crate::menus::CloseWindow, window, cx| {
                    this.close(window, cx)
                }),
            )
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_pinch(cx.listener(Self::on_pinch))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // On Wayland the desktop leaves the pin's menu up for a
                    // press on the pin; it closes here instead.
                    #[cfg(target_os = "linux")]
                    crate::linux_menu::close_open(cx);
                    window.focus(&this.focus, cx);
                    if this.corner_drag.is_none() && !this.locked {
                        this.pending_move = Some(this.pointer_point(event.position, window));
                        cx.notify();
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
            .child(
                div()
                    .absolute()
                    .left(px(stage.0))
                    .top(px(stage.1))
                    .w(px(stage.2))
                    .h(px(stage.3))
                    .child(image)
                    .when(
                        dragging_corner || self.pending_move.is_some() || self.moving_itself(),
                        |this| {
                            let move_view = cx.entity().downgrade();
                            let up_view = cx.entity().downgrade();
                            this.child(gpui::canvas(
                                |_, _, _| (),
                                move |_, (), window, _| {
                                    let view = move_view.clone();
                                    window.on_mouse_event(
                                        move |event: &MouseMoveEvent, phase, window, cx| {
                                            if phase != gpui::DispatchPhase::Bubble {
                                                return;
                                            }
                                            view.update(cx, |this, cx| {
                                                this.pointer_drag(event, window, cx)
                                            })
                                            .ok();
                                        },
                                    );
                                    let view = up_view.clone();
                                    window.on_mouse_event(
                                        move |event: &MouseUpEvent, phase, _, cx| {
                                            if phase != gpui::DispatchPhase::Bubble
                                                || event.button != MouseButton::Left
                                            {
                                                return;
                                            }
                                            view.update(cx, |this, cx| {
                                                this.pending_move = None;
                                                this.end_move(cx);
                                                this.end_corner_drag(cx);
                                            })
                                            .ok();
                                        },
                                    );
                                },
                            ))
                        },
                    )
                    // The controls' glyphs and badge text are drawn invisibly while
                    // the controls are hidden, so the first hover does not pay for
                    // rasterizing and shaping them inside its first frame.
                    .when(!chrome_visible, |this| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .flex()
                                .opacity(0.002)
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .children(
                                    [
                                        ("icons/pin-x.svg", CLOSE_GLYPH),
                                        ("icons/pin-lock-open.svg", LOCK_GLYPH_SIZE),
                                        ("icons/pin-lock.svg", LOCK_GLYPH_SIZE),
                                        ("icons/pin-grip.svg", 10.),
                                        ("icons/pin-doc.svg", 12.),
                                    ]
                                    .map(|(icon, size)| {
                                        svg().path(icon).size(px(size)).text_color(ink)
                                    }),
                                )
                                .child(tr::pinned_screenshots::zoom_badge(zoom_percent(self.zoom))),
                        )
                    })
                    .when(locked && chrome < 0.999 && fit.buttons && !held, |this| {
                        this.child(
                            div()
                                .absolute()
                                .opacity(1. - chrome)
                                .top(px(BUTTON_INSET))
                                .right(px(BUTTON_INSET))
                                .size(px(BUTTON_SIZE))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(tint::rgba(self.fills[1]))
                                .child(
                                    svg()
                                        .path("icons/pin-lock.svg")
                                        .size(px(LOCK_GLYPH_SIZE))
                                        .text_color(ink),
                                ),
                        )
                    })
                    .when(show_controls, |this| {
                        this.children(Corner::ALL.map(|corner| self.render_corner(corner, cx)))
                            .child(div().absolute().inset_0().opacity(chrome).when(
                                DRAG_OUT_SUPPORTED && fit.handle,
                                |this| {
                                    this.child(
                                        div()
                                            .absolute()
                                            .bottom(px(HANDLE_INSET))
                                            .left_0()
                                            .right_0()
                                            .flex()
                                            .justify_center()
                                            .child(
                                                div()
                                                    .id("pin-drag-out")
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .gap(px(5.))
                                                    .w(px(HANDLE_SIZE.0))
                                                    .h(px(HANDLE_SIZE.1))
                                                    .rounded(px(6.))
                                                    .bg(tint::rgba(self.fills[2]))
                                                    .tooltip(move |_, cx| {
                                                        crate::ui::Tooltip::new(
                                                            &theme,
                                                            tr::pinned_screenshots::drag_me(),
                                                        )
                                                        .view(cx)
                                                    })
                                                    .tooltip_show_delay(TOOLTIP_DELAY)
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, window, cx| {
                                                            this.begin_drag_out(window, cx)
                                                        }),
                                                    )
                                                    // Grip, document, grip, placed on whole
                                                    // points so the 1 pt grip lines stay crisp.
                                                    .children([7., 40.].map(|left| {
                                                        svg()
                                                            .path("icons/pin-grip.svg")
                                                            .absolute()
                                                            .left(px(left))
                                                            .top(px(6.))
                                                            .w(px(6.))
                                                            .h(px(10.))
                                                            .text_color(tint::shade(
                                                                self.fills[2],
                                                                0.72,
                                                            ))
                                                    }))
                                                    .child(
                                                        svg()
                                                            .path("icons/pin-doc.svg")
                                                            .absolute()
                                                            .left(px(22.))
                                                            .top(px(5.))
                                                            .w(px(9.))
                                                            .h(px(12.))
                                                            .text_color(tint::shade(
                                                                self.fills[2],
                                                                0.297,
                                                            )),
                                                    ),
                                            ),
                                    )
                                },
                            ))
                    })
                    .when(show_notice, |this| {
                        this.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .px(px(6.))
                                .child(
                                    div()
                                        .px(px(9.))
                                        .py(px(5.))
                                        .rounded(px(8.))
                                        .bg(gpui::hsla(0., 0., 0., 0.82))
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(gpui::white())
                                        .text_center()
                                        .child(tr::pinned_screenshots::edit_not_ready()),
                                ),
                        )
                    })
                    .when_some(badge, |this, (percent, badge_alpha)| {
                        this.child(
                            div()
                                .absolute()
                                .opacity(badge_alpha)
                                .top(px(BADGE_TOP))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .min_w(px(BADGE_SIZE.0))
                                        .h(px(BADGE_SIZE.1))
                                        .px(px(9.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        // A white lift over the image, not the
                                        // buttons' material; the text lets a little of
                                        // the image through too.
                                        .bg(gpui::hsla(0., 0., 1., 0.12))
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(gpui::hsla(0., 0., 1., 0.875))
                                        .child(tr::pinned_screenshots::zoom_badge(percent)),
                                ),
                        )
                    }),
            )
    }
}
