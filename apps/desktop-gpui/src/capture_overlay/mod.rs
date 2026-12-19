//! What the screenshot picker adds on top of the area overlay: the crosshair
//! and its coordinate readout, the magnifier, a frozen screen, the
//! self-timer, capturing the previous area again, and the keys held when a
//! screenshot is taken.
//!
//! The settings live in their own store section ([`STORE`]) so a recording
//! never reads them, and only Screenshot mode draws any of this.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{
    App, Corners, FontWeight, Global, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderImage,
    Styled as _, canvas, div, prelude::FluentBuilder as _, px,
};
use scap_targets::{
    DisplayId,
    bounds::{LogicalBounds, LogicalPosition, LogicalSize},
};
use serde_json::{Map, Value};

use crate::i18n::tr;
use crate::main_window::{Mode, TargetType};

pub mod cursor;
pub mod cursors;
#[cfg(debug_assertions)]
pub mod demo;
#[cfg(test)]
mod tests;

/// The store section the capture settings and the previous area live in.
pub const STORE: &str = "screenshotCapture";

const CROSSHAIR_KEY: &str = "crosshairMode";
const MAGNIFIER_KEY: &str = "showMagnifier";
const FREEZE_KEY: &str = "freezeScreen";
const TIMER_KEY: &str = "selfTimerSeconds";
const CURSOR_KEY: &str = "showCursor";
const COORDINATES_KEY: &str = "showCoordinates";
const PREVIOUS_KEY: &str = "previousArea";
const KEY_HINTS_KEY: &str = "keyHintCaptures";

pub const TIMER_MIN: u32 = 1;
pub const TIMER_MAX: u32 = 99;
pub const TIMER_DEFAULT: u32 = 5;
/// The intervals the setting offers; any whole second from 1 to 99 is kept
/// if one was saved some other way.
pub const TIMER_CHOICES: [u32; 4] = [2, 5, 10, 15];

/// Freezing grabs the display before the picker covers it, which needs a
/// capture the overlay is not in yet: the same capture the picker's glass
/// reads on macOS and Windows, and an X11 grab on Linux. Not on Wayland.
pub fn freeze_supported() -> bool {
    crate::overlay_backdrop::still_supported()
}

/// X11 with no compositing manager cannot see through a picker: over the
/// live screen it would show black. The picker shows the screen as it was
/// grabbed instead, whatever the setting.
pub fn still_required() -> bool {
    #[cfg(target_os = "linux")]
    {
        freeze_supported() && !crate::x11_query::compositing()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// The cursor is drawn into the image from the system's own cursor, which
/// macOS and Windows hand over.
pub const CURSOR_SUPPORTED: bool = cfg!(any(target_os = "macos", windows));

/// Wayland gives an app no pointer image or position, so there the desktop
/// draws it: Plasma through KWin. GNOME only into a screen share, whose
/// indicator would land in the screenshot, and wlroots not at all.
pub fn cursor_supported() -> bool {
    #[cfg(target_os = "linux")]
    let x11 = !cap_recording::screenshot::uses_wayland_portal()
        || cap_recording::screenshot::wayland_cursor_screenshots_supported();
    #[cfg(not(target_os = "linux"))]
    let x11 = false;
    CURSOR_SUPPORTED || x11
}

/// The magnifier reads the same still of the desktop as the picker's glass,
/// or the frozen frame. Linux has no glass: it reads the frozen frame, or
/// the still grabbed as the picker opened.
pub fn magnifier_supported() -> bool {
    crate::overlay_backdrop::still_supported()
}

/// The countdown overlay has to let clicks through so the user can set up
/// the shot: an X11 input shape or an empty Wayland input region on Linux.
pub fn self_timer_supported() -> bool {
    cfg!(any(target_os = "macos", windows, target_os = "linux"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CrosshairMode {
    #[default]
    Disabled,
    Always,
    /// Shown while the hold key (⌘ on macOS, Ctrl on Linux) is held.
    HoldPlatformKey,
}

impl CrosshairMode {
    pub const ALL: [Self; 3] = [Self::Always, Self::HoldPlatformKey, Self::Disabled];

    pub fn key(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Always => "always",
            Self::HoldPlatformKey => "holdPlatformKey",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => tr::capture_overlay::crosshair::disabled(),
            Self::Always => tr::capture_overlay::crosshair::always(),
            Self::HoldPlatformKey => {
                if cfg!(target_os = "macos") {
                    tr::capture_overlay::crosshair::hold_command()
                } else if cfg!(windows) {
                    tr::capture_overlay::crosshair::hold_windows()
                } else {
                    tr::capture_overlay::crosshair::hold_ctrl()
                }
            }
        }
    }

    /// Whether the hairlines (and the magnifier) show with `held` the
    /// hold key's state ([`hold_key_held`]).
    pub fn shows(self, held: bool) -> bool {
        match self {
            Self::Disabled => false,
            Self::Always => true,
            Self::HoldPlatformKey => held,
        }
    }
}

/// Whether the crosshair's hold key is down: ⌘ on macOS and the Windows key
/// on Windows. On Linux Super opens the overview and moves windows on GNOME
/// and KDE, so it is Ctrl, the key Cap already reads as ⌘ there.
pub fn hold_key_held(modifiers: &gpui::Modifiers) -> bool {
    if cfg!(target_os = "linux") {
        modifiers.control
    } else {
        modifiers.platform
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureSettings {
    pub crosshair: CrosshairMode,
    pub magnifier: bool,
    pub freeze: bool,
    pub timer_seconds: u32,
    pub show_cursor: bool,
    /// The pointer's coordinates beside it before a drag starts.
    pub show_coordinates: bool,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            crosshair: CrosshairMode::Disabled,
            // On, but it shows nothing until the crosshair is.
            magnifier: true,
            // Grabbing the screen first is the default the reference ships.
            freeze: true,
            timer_seconds: TIMER_DEFAULT,
            show_cursor: false,
            show_coordinates: false,
        }
    }
}

impl CaptureSettings {
    pub fn load() -> Self {
        Self::from_section(&crate::store::store_section(STORE))
    }

    pub fn from_section(section: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        let flag = |key: &str| section.get(key).and_then(Value::as_bool);
        Self {
            crosshair: section
                .get(CROSSHAIR_KEY)
                .and_then(Value::as_str)
                .and_then(CrosshairMode::from_key)
                .unwrap_or(defaults.crosshair),
            magnifier: flag(MAGNIFIER_KEY).unwrap_or(defaults.magnifier),
            freeze: flag(FREEZE_KEY).unwrap_or(defaults.freeze),
            timer_seconds: section
                .get(TIMER_KEY)
                .and_then(Value::as_u64)
                .map(|seconds| clamp_timer(seconds.min(u32::MAX as u64) as u32))
                .unwrap_or(defaults.timer_seconds),
            show_cursor: flag(CURSOR_KEY).unwrap_or(defaults.show_cursor),
            show_coordinates: flag(COORDINATES_KEY).unwrap_or(defaults.show_coordinates),
        }
    }

    /// The magnifier shows on its own setting: it no longer needs the
    /// crosshair lines.
    pub fn magnifier_enabled(&self) -> bool {
        magnifier_supported() && self.magnifier
    }

    pub fn freeze_enabled(&self) -> bool {
        freeze_supported() && (self.freeze || still_required())
    }

    pub fn cursor_enabled(&self) -> bool {
        cursor_supported() && self.show_cursor
    }
}

const SEEDED_KEY: &str = "defaultsSeeded";

/// What an install from before these settings keeps: the picker exactly as
/// it was, with no frozen screen and no magnifier. New installs get the new
/// defaults. Dropping an entry here gives existing installs that default too.
const EXISTING_INSTALL_DEFAULTS: [(&str, bool); 2] = [(FREEZE_KEY, false), (MAGNIFIER_KEY, false)];

/// An install that has been through first launch before: the same signal
/// the window screenshot defaults use for their existing users.
pub fn existing_install(general: &Map<String, Value>) -> bool {
    crate::store::is_existing_install(general)
}

/// The capture section after its one-time seeding, or `None` when it was
/// seeded already. An existing install gets the old picker's values written
/// out, so a later change of default cannot change its picker; a value
/// already stored is kept.
pub fn seeded_section(
    section: &Map<String, Value>,
    general: &Map<String, Value>,
) -> Option<Map<String, Value>> {
    if section.get(SEEDED_KEY).and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let mut next = section.clone();
    if existing_install(general) {
        for (key, value) in EXISTING_INSTALL_DEFAULTS {
            next.entry(key.to_string()).or_insert(Value::Bool(value));
        }
    }
    next.insert(SEEDED_KEY.into(), Value::Bool(true));
    Some(next)
}

/// Run once at launch, before first-launch flags can be written.
pub fn seed_defaults() {
    let general = crate::store::store_section(crate::store::GENERAL_SETTINGS);
    let written = crate::store::update_store_section(STORE, |section| {
        match seeded_section(section, &general) {
            Some(next) => {
                *section = next;
                true
            }
            None => false,
        }
    });
    if written {
        tracing::info!(
            existing = existing_install(&general),
            "screenshot capture defaults seeded"
        );
    }
}

pub fn clamp_timer(seconds: u32) -> u32 {
    seconds.clamp(TIMER_MIN, TIMER_MAX)
}

fn write(key: &str, value: Value) {
    if !crate::store::update_store_section(STORE, |section| {
        section.insert(key.to_string(), value);
        true
    }) {
        tracing::warn!(key, "could not save a screenshot capture setting");
    }
}

/// The Area picker's key hint strip shows until this many Area captures,
/// then never again.
pub const KEY_HINT_CAPTURES: u64 = 3;

fn key_hint_captures() -> u64 {
    crate::store::store_section(STORE)
        .get(KEY_HINTS_KEY)
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

/// Whether an Area picker opening now shows the key hint strip.
pub fn key_hints_due() -> bool {
    key_hints_due_after(key_hint_captures())
}

fn key_hints_due_after(captures: u64) -> bool {
    captures < KEY_HINT_CAPTURES
}

/// An Area capture was taken: one fewer before the key hints stop.
pub fn key_hint_capture_taken() {
    let taken = key_hint_captures();
    if taken < KEY_HINT_CAPTURES {
        write(KEY_HINTS_KEY, (taken + 1).into());
    }
}

pub fn set_crosshair(mode: CrosshairMode) {
    write(CROSSHAIR_KEY, mode.key().into());
}

pub fn set_magnifier(enabled: bool) {
    write(MAGNIFIER_KEY, enabled.into());
}

pub fn set_freeze(enabled: bool) {
    write(FREEZE_KEY, enabled.into());
}

pub fn set_timer_seconds(seconds: u32) {
    write(TIMER_KEY, clamp_timer(seconds).into());
}

pub fn set_show_cursor(enabled: bool) {
    write(CURSOR_KEY, enabled.into());
}

pub fn set_show_coordinates(enabled: bool) {
    write(COORDINATES_KEY, enabled.into());
}

// -- Per-capture options ------------------------------------------------------

/// What one screenshot does beyond its target. Built from the keys held when
/// it is taken and from where it was taken.
#[derive(Clone, Default)]
pub struct CaptureOptions {
    /// ⌃ held: copy to the clipboard whatever the after-capture setting says.
    /// Same name as the screenshot card's own options, which this replaces
    /// once both are in.
    pub copy_to_clipboard: bool,
    /// ⇧ held: leave the automatic background preset off this capture.
    pub skip_preset: bool,
    /// Draw the cursor in. `None` lets the setting decide by target.
    pub cursor: Option<bool>,
    /// Crop the frozen frame instead of grabbing the screen again.
    pub frozen: Option<FrozenCrop>,
    /// Remember this area for Capture Previous Area.
    pub remember_area: bool,
    /// The desktop clicked in the window picker: placed like a window
    /// screenshot, with its padding, shadow and background.
    pub desktop: bool,
}

impl CaptureOptions {
    pub fn from_modifiers(modifiers: &gpui::Modifiers) -> Self {
        Self {
            copy_to_clipboard: modifiers.control,
            skip_preset: modifiers.shift,
            ..Self::default()
        }
    }

    /// Whether this capture of `target` draws the cursor: only full-display
    /// and self-timer captures can, and never one cut from a frozen frame.
    pub fn draws_cursor(&self, target: &ScreenCaptureTarget, settings: &CaptureSettings) -> bool {
        if self.frozen.is_some() || !settings.cursor_enabled() {
            return false;
        }
        self.cursor
            .unwrap_or(matches!(target, ScreenCaptureTarget::Display { .. }))
    }
}

#[derive(Clone)]
pub struct FrozenCrop {
    pub image: Arc<RenderImage>,
    pub rect: PixelRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// `rect` (logical points on a display `display` points wide and tall) in
/// the pixels of a `image`-sized capture of that display, clipped to it.
pub fn pixel_rect(
    rect: (f32, f32, f32, f32),
    display: (f32, f32),
    image: (u32, u32),
) -> Option<PixelRect> {
    if display.0 <= 0. || display.1 <= 0. || image.0 == 0 || image.1 == 0 {
        return None;
    }
    let scale_x = image.0 as f32 / display.0;
    let scale_y = image.1 as f32 / display.1;
    let left = (rect.0 * scale_x).round().clamp(0., image.0 as f32) as u32;
    let top = (rect.1 * scale_y).round().clamp(0., image.1 as f32) as u32;
    let right = ((rect.0 + rect.2) * scale_x)
        .round()
        .clamp(0., image.0 as f32) as u32;
    let bottom = ((rect.1 + rect.3) * scale_y)
        .round()
        .clamp(0., image.1 as f32) as u32;
    (right > left && bottom > top).then_some(PixelRect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

pub fn crop_frozen(crop: &FrozenCrop) -> Option<image::DynamicImage> {
    let size = crop.image.size(0);
    let rect = crop.rect;
    let out = cap_gpui_kernels::frame::crop_bgra_to_rgb(
        crop.image.as_bytes(0)?,
        (size.width.0 as u32, size.height.0 as u32),
        (rect.x, rect.y, rect.width, rect.height),
    )?;
    image::RgbImage::from_raw(rect.width, rect.height, out).map(image::DynamicImage::ImageRgb8)
}

// -- Frozen frames, the armed timer and the running countdown -----------------

#[derive(Default)]
struct CaptureState {
    /// Display id -> the still the picker shows instead of the live screen.
    frozen: HashMap<String, Arc<RenderImage>>,
    /// Display id -> a still taken as the picker opened with Freeze off: the
    /// glass and magnifier start from it, so the overlay never has to step
    /// out of captures to take its first one.
    backdrop: HashMap<String, Arc<RenderImage>>,
    /// Display id -> the desktop alone (wallpaper and icons), grabbed with the
    /// frozen still when the window picker freezes: a desktop click takes
    /// the desktop as it was frozen.
    frozen_desktop: HashMap<String, Arc<RenderImage>>,
    /// When the screenshot picker was asked for, and which entry steps were
    /// logged since: one timing line per step, per picker.
    entry_started: Option<Instant>,
    entry_marks: Vec<&'static str>,
    /// Display id -> the window picker's windows, front to back, listed as
    /// the picker was asked for rather than once it has drawn.
    window_stacks: HashMap<String, Vec<crate::target_overlay::HoveredWindow>>,
    window_stacks_pending: bool,
    /// Bumped when a picker closes: work started for it is dropped.
    generation: u64,
    freezing: bool,
    /// Set once a freeze was tried for this picker, frames or not: a failed
    /// grab opens the live picker instead of trying again.
    freeze_tried: bool,
    settle_next: bool,
    /// The next screenshot from this picker waits this many seconds.
    timer: Option<u32>,
    countdown: Option<Countdown>,
}

impl Global for CaptureState {}

#[derive(Clone)]
pub struct Countdown {
    pub display: DisplayId,
    /// The display the capture itself reads from; none for a window.
    pub screen: Option<DisplayId>,
    pub region: (f32, f32, f32, f32),
    pub started: Instant,
    pub seconds: u32,
    /// X11 without a compositing manager paints a window's transparent
    /// parts black, so the countdown cannot dim the live screen there: its
    /// overlays show only the ring, beside the area, and nothing else.
    pub ring_only: bool,
    _tick: Arc<gpui::Task<()>>,
    /// GNOME and KDE on Wayland: Escape and Space from the desktop while the
    /// countdown runs. The last copy of the countdown lets them go.
    #[cfg(target_os = "linux")]
    keys: Option<Arc<crate::self_timer_keys::Hold>>,
}

impl Countdown {
    pub fn remaining(&self) -> u32 {
        remaining_seconds(self.seconds, self.started.elapsed())
    }
}

/// Whole seconds left on a `seconds` countdown after `elapsed`, rounded up
/// so it reads 5, 4, 3, 2, 1 and then fires.
pub fn remaining_seconds(seconds: u32, elapsed: Duration) -> u32 {
    let total = Duration::from_secs(seconds as u64);
    let left = total.saturating_sub(elapsed);
    let whole = left.as_secs() as u32;
    if left.subsec_nanos() > 0 {
        whole + 1
    } else {
        whole
    }
}

fn state(cx: &mut App) -> &mut CaptureState {
    if !cx.has_global::<CaptureState>() {
        cx.set_global(CaptureState::default());
    }
    cx.global_mut::<CaptureState>()
}

pub fn frozen_frame(display: &DisplayId, cx: &App) -> Option<Arc<RenderImage>> {
    cx.try_global::<CaptureState>()?
        .frozen
        .get(&display.to_string())
        .cloned()
}

pub fn opening_backdrop(display: &DisplayId, cx: &App) -> Option<Arc<RenderImage>> {
    cx.try_global::<CaptureState>()?
        .backdrop
        .get(&display.to_string())
        .cloned()
}

pub fn armed_timer(cx: &App) -> Option<u32> {
    cx.try_global::<CaptureState>()?.timer
}

pub fn arm_timer(seconds: Option<u32>, cx: &mut App) {
    state(cx).timer = seconds
        .filter(|seconds| self_timer_supported() && *seconds > 0)
        .map(clamp_timer);
}

pub fn countdown(cx: &App) -> Option<Countdown> {
    cx.try_global::<CaptureState>()?.countdown.clone()
}

/// Stop a self-timer countdown with nothing taken, for another capture that
/// was asked for during it: the window numbers of its overlays, which that
/// capture waits on ([`crate::app_windows::overlays_gone`]). `None` when no
/// countdown was running.
pub fn cancel_countdown(cx: &mut App) -> Option<Vec<u32>> {
    countdown(cx)?;
    tracing::info!("self-timer countdown cancelled");
    Some(crate::app_windows::dismiss_target_overlays_for_next_picker(cx))
}

/// The display a capture reads from: a window's capture follows the window
/// to whichever display it is on.
pub fn capture_screen(target: &ScreenCaptureTarget) -> Option<&DisplayId> {
    match target {
        ScreenCaptureTarget::Display { id } => Some(id),
        ScreenCaptureTarget::Area { screen, .. } => Some(screen),
        _ => None,
    }
}

/// The picker displays of `open` that are not in `connected`. An empty
/// `connected` is a display list taken mid-change, not a machine with no
/// displays, and drops nothing.
pub fn unplugged_displays(open: &[DisplayId], connected: &[DisplayId]) -> Vec<DisplayId> {
    if connected.is_empty() {
        return Vec::new();
    }
    open.iter()
        .filter(|id| !connected.contains(id))
        .cloned()
        .collect()
}

pub fn display_unplugged(display: &DisplayId, cx: &mut App) {
    if !cx.has_global::<CaptureState>() {
        return;
    }
    let key = display.to_string();
    let current = state(cx);
    current.frozen.remove(&key);
    current.backdrop.remove(&key);
    current.frozen_desktop.remove(&key);
    current.window_stacks.remove(&key);
}

pub fn countdown_screen(cx: &App) -> Option<DisplayId> {
    countdown(cx)?.screen
}

pub fn cancel_countdown_for_unplugged_display(cx: &mut App) {
    tracing::info!("self-timer cancelled: its display was unplugged");
    crate::app_windows::dismiss_target_overlays(cx);
    crate::text_capture::show_display_disconnected(cx);
}

fn display_connected(display: &DisplayId) -> bool {
    let connected: Vec<DisplayId> = scap_targets::Display::list()
        .iter()
        .map(|display| display.id())
        .collect();
    unplugged_displays(std::slice::from_ref(display), &connected).is_empty()
}

pub fn clear_frozen(cx: &mut App) {
    if !cx.has_global::<CaptureState>() {
        return;
    }
    let current = state(cx);
    let frozen = std::mem::take(&mut current.frozen);
    current.frozen_desktop.clear();
    if stills_under_gnome_picker() {
        if current.backdrop.is_empty() {
            current.backdrop = frozen;
        }
    } else {
        current.backdrop.clear();
    }
    current.freeze_tried = false;
}

pub fn settle_next_freeze(cx: &mut App) {
    state(cx).settle_next = true;
}

pub fn needs_screenshot_reopen(cx: &App) -> bool {
    let settings = CaptureSettings::load();
    let Some(grab) = opening_grab(TargetType::Area, Mode::Screenshot, settings.freeze_enabled())
        .filter(|grab| opening_grab_needed(*grab, settings.magnifier_enabled()))
    else {
        return false;
    };
    let current = cx.try_global::<CaptureState>();
    let have_still = current.is_some_and(|s| !s.frozen.is_empty() || !s.backdrop.is_empty());
    !have_still && (grab == OpeningGrab::Freeze || !crate::overlay_backdrop::SUPPORTED)
}

/// The picker closed (cancelled, or handed its capture off): what it froze,
/// its armed timer and any countdown go with it.
pub fn picker_closed(cx: &mut App) {
    cursors::release();
    if !cx.has_global::<CaptureState>() {
        return;
    }
    let current = state(cx);
    current.frozen.clear();
    current.backdrop.clear();
    current.frozen_desktop.clear();
    current.entry_started = None;
    current.entry_marks.clear();
    current.window_stacks.clear();
    current.window_stacks_pending = false;
    current.generation = current.generation.wrapping_add(1);
    current.freeze_tried = false;
    current.settle_next = false;
    current.timer = None;
    current.countdown = None;
}

/// A screenshot picker was asked for: entry steps are timed from here.
pub fn entry_begin(recording_mode: Mode, cx: &mut App) {
    if recording_mode != Mode::Screenshot {
        return;
    }
    let current = state(cx);
    if current.entry_started.is_none() {
        current.entry_started = Some(Instant::now());
        current.entry_marks.clear();
    }
}

/// Log one step of the screenshot picker's entry, once, with the time since
/// it was asked for.
pub fn entry_mark(step: &'static str, cx: &mut App) {
    if !cx.has_global::<CaptureState>() {
        return;
    }
    let current = state(cx);
    let Some(started) = current.entry_started else {
        return;
    };
    if current.entry_marks.contains(&step) {
        return;
    }
    current.entry_marks.push(step);
    tracing::info!(
        step,
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.,
        "screenshot picker entry"
    );
}

/// List the window picker's windows as soon as it is asked for, alongside
/// the freeze, so its first frame can carry the tint.
pub fn prefetch_window_stacks(mode: TargetType, recording_mode: Mode, cx: &mut App) {
    // The Area picker takes the window under a click too.
    if !cfg!(target_os = "macos")
        || !matches!(mode, TargetType::Window | TargetType::Area)
        || recording_mode != Mode::Screenshot
    {
        return;
    }
    let current = state(cx);
    if current.window_stacks_pending || !current.window_stacks.is_empty() {
        return;
    }
    current.window_stacks_pending = true;
    let generation = current.generation;
    let displays: Vec<DisplayId> = scap_targets::Display::list()
        .into_iter()
        .map(|display| display.id())
        .collect();
    cx.spawn(async move |cx| {
        let stacks = cx
            .background_executor()
            .spawn(async move {
                displays
                    .into_iter()
                    .map(|display| (display.to_string(), window_stack(&display)))
                    .collect::<HashMap<_, _>>()
            })
            .await;
        cx.update(|cx| {
            let current = state(cx);
            if current.generation != generation {
                return;
            }
            current.window_stacks = stacks;
            current.window_stacks_pending = false;
            entry_mark("window list ready", cx);
            crate::app_windows::refresh_target_overlays(cx);
        });
    })
    .detach();
}

pub fn prefetched_window_stack(
    display: &DisplayId,
    cx: &App,
) -> Option<Vec<crate::target_overlay::HoveredWindow>> {
    cx.try_global::<CaptureState>()?
        .window_stacks
        .get(&display.to_string())
        .cloned()
}

pub fn window_stacks_pending(cx: &App) -> bool {
    cx.try_global::<CaptureState>()
        .is_some_and(|state| state.window_stacks_pending)
}

/// What a Screenshot picker grabs of the screen before it opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OpeningGrab {
    /// Freeze on: the still the picker shows.
    Freeze,
    /// Freeze off, Area: the still its glass and magnifier start from.
    Backdrop,
}

pub fn opening_grab(mode: TargetType, recording_mode: Mode, freeze: bool) -> Option<OpeningGrab> {
    if recording_mode != Mode::Screenshot {
        return None;
    }
    match mode {
        TargetType::Area | TargetType::Window if freeze => Some(OpeningGrab::Freeze),
        // The window picker draws only its tint, over the live screen.
        TargetType::Area => Some(OpeningGrab::Backdrop),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn gnome_backdrop(
    mode: TargetType,
    allowed: bool,
    needs_still: impl FnOnce() -> bool,
) -> Option<OpeningGrab> {
    (allowed
        && matches!(
            mode,
            TargetType::Display | TargetType::Area | TargetType::Window
        )
        && needs_still())
    .then_some(OpeningGrab::Backdrop)
}

pub fn opening_grab_needed(grab: OpeningGrab, magnifier: bool) -> bool {
    grab == OpeningGrab::Freeze
        || crate::overlay_backdrop::SUPPORTED
        || magnifier
        || stills_under_gnome_picker()
}

#[cfg(target_os = "linux")]
fn is_gnome_wayland() -> bool {
    static GNOME_WAYLAND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *GNOME_WAYLAND.get_or_init(|| {
        crate::app_windows::uses_wayland() && crate::linux_portal_id::is_gnome_session()
    })
}

#[cfg(target_os = "linux")]
pub fn leave_fullscreen_for_copy() -> bool {
    is_gnome_wayland()
}

// Mutter's `maybe_configure_black_background` inserts an opaque black actor
// behind any transparent fullscreen xdg_toplevel on GNOME 46 through 50+, on
// single-display and multi-display setups alike. Paint an opening still in the
// picker so the desktop stays visible, and leave fullscreen before live crops.
pub fn stills_under_gnome_picker() -> bool {
    #[cfg(target_os = "linux")]
    {
        is_gnome_wayland()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Grab the screen before a Screenshot picker opens over it: to freeze it
/// when the setting asks, and otherwise for the area picker's glass. True
/// when a grab is under way: the picker opens once it is done, through
/// `reopen`. `clear_screen` runs first and hides Cap's own windows; it
/// answers whether any was on screen, which then gets a moment to leave
/// before the grab.
pub fn freeze_first(
    mode: TargetType,
    recording_mode: Mode,
    clear_screen: impl FnOnce(&mut App) -> (bool, Option<flume::Receiver<()>>),
    reopen: impl FnOnce(&mut App) + 'static,
    cx: &mut App,
) -> bool {
    let first = armed_timer(cx).is_none()
        && cx
            .global::<crate::app_windows::AppWindows>()
            .overlays
            .is_empty();
    let settings = CaptureSettings::load();
    let grab = opening_grab(mode, recording_mode, settings.freeze_enabled());
    #[cfg(target_os = "linux")]
    let grab = grab.or_else(|| {
        gnome_backdrop(
            mode,
            crate::screenshot::can_grab_picker_backdrop(),
            stills_under_gnome_picker,
        )
    });
    let Some(grab) = grab
        .filter(|_| first)
        .filter(|grab| opening_grab_needed(*grab, settings.magnifier_enabled()))
    else {
        return false;
    };
    let current = state(cx);
    if current.freezing {
        return true;
    }
    if current.freeze_tried || !current.frozen.is_empty() || !current.backdrop.is_empty() {
        return false;
    }
    current.freezing = true;
    current.freeze_tried = true;
    let settle_next = std::mem::take(&mut current.settle_next);
    // What clears the screen first, and a signal for anything that paints
    // over it (the desktop icon covers) before the grab.
    let (settle, covered) = clear_screen(cx);
    let settle = settle || settle_next;
    entry_mark("grab starting", cx);
    // Waiting for Cap's own windows to leave only pays for a freeze: the
    // glass takes its own capture instead, and the picker opens at once.
    // Linux has no such capture, so its magnifier's still waits too.
    if settle && grab == OpeningGrab::Backdrop && crate::overlay_backdrop::SUPPORTED {
        state(cx).freezing = false;
        return false;
    }
    let displays = scap_targets::Display::list();
    let started = Instant::now();
    cx.spawn(async move |cx| {
        if let Some(covered) = covered {
            let deadline = Instant::now() + crate::desktop_icons::COVER_TIMEOUT;
            while matches!(covered.try_recv(), Err(flume::TryRecvError::Empty))
                && Instant::now() < deadline
            {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
            }
        }
        if settle {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
        }
        // The desktop alone, grabbed alongside the still for a desktop click.
        // The picker does not wait for it: a click before it lands grabs the
        // desktop then.
        #[cfg(target_os = "macos")]
        let desktops: Vec<_> = if grab == OpeningGrab::Freeze && mode == TargetType::Window {
            displays
                .iter()
                .map(|display| {
                    let id = display.id();
                    let task = cx.background_executor().spawn({
                        let id = id.clone();
                        async move { crate::overlay_backdrop::desktop_bgra(&id) }
                    });
                    (id.to_string(), task)
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut frozen = HashMap::new();
        let ids = displays.iter().map(|display| display.id()).collect();
        for (id, image) in crate::overlay_backdrop::capture_displays_bgra(ids, cx).await {
            frozen.insert(id.to_string(), still_image(image));
        }
        let elapsed_ms = started.elapsed().as_millis() as u64;
        cx.update(|cx| entry_mark("still ready", cx));
        match grab {
            OpeningGrab::Freeze => tracing::info!(
                displays = frozen.len(),
                elapsed_ms,
                "screen frozen for the screenshot picker"
            ),
            OpeningGrab::Backdrop => tracing::info!(
                displays = frozen.len(),
                elapsed_ms,
                "screen grabbed for the screenshot picker's glass"
            ),
        }
        #[cfg(target_os = "macos")]
        let shown = frozen.clone();
        #[cfg(target_os = "linux")]
        let grabbed_nothing = frozen.is_empty();
        cx.update(|cx| {
            let current = state(cx);
            current.freezing = false;
            match grab {
                OpeningGrab::Freeze => {
                    current.frozen = frozen;
                    current.frozen_desktop.clear();
                }
                OpeningGrab::Backdrop => current.backdrop = frozen,
            }
            reopen(cx);
            #[cfg(target_os = "linux")]
            if grabbed_nothing && recording_mode == Mode::Screenshot {
                crate::screenshot::ask_for_wayland_screenshots_with_picker(cx);
            }
        });
        // It lands only on the picker that froze it.
        #[cfg(target_os = "macos")]
        for (id, task) in desktops {
            let Some(image) = task.await else {
                continue;
            };
            cx.update(|cx| {
                let current = state(cx);
                if same_frozen_picker(current.frozen.get(&id), shown.get(&id)) {
                    current.frozen_desktop.insert(id, still_image(image));
                }
            });
        }
    })
    .detach();
    true
}

/// Start the self-timer over the picker: the overlays stop taking clicks
/// so the user can set up what they want captured, and the capture runs at
/// zero. Escape still cancels through the picker's global Escape.
pub fn start_countdown(
    target: ScreenCaptureTarget,
    options: CaptureOptions,
    display: DisplayId,
    region: (f32, f32, f32, f32),
    seconds: u32,
    cx: &mut App,
) {
    let seconds = clamp_timer(seconds);
    let started = Instant::now();
    let screen = capture_screen(&target).cloned();
    let watched = screen.clone();
    let tick = cx.spawn(async move |cx| {
        // Space captures now: a fresh press, not one still held from before.
        let mut space_was_down = space_held();
        let mut ticks = 0u32;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(33))
                .await;
            ticks = ticks.wrapping_add(1);
            // Wayland: the overlays' surfaces can be mapped again while the
            // countdown runs, which drops their input region; keep asking.
            #[cfg(target_os = "linux")]
            if ticks % 15 == 0 && cap_recording::screenshot::uses_wayland_portal() {
                cx.update(|cx| set_overlays_click_through(true, cx));
            }
            let space = space_held();
            let now = space && !space_was_down;
            space_was_down = space;
            let unplugged = ticks % DISPLAY_CHECK_TICKS == 0
                && watched
                    .as_ref()
                    .is_some_and(|screen| !display_connected(screen));
            let done = cx.update(|cx| {
                let Some(countdown) = countdown(cx) else {
                    return None;
                };
                if countdown.started != started {
                    return None;
                }
                if escape_held() {
                    tracing::info!("self-timer cancelled");
                    crate::app_windows::dismiss_target_overlays(cx);
                    return None;
                }
                if unplugged {
                    cancel_countdown_for_unplugged_display(cx);
                    return None;
                }
                if now {
                    tracing::info!("self-timer cut short with Space");
                    return Some(true);
                }
                crate::app_windows::refresh_target_overlays(cx);
                Some(countdown.remaining() == 0 && !keys_dialog_open(&countdown))
            });
            match done {
                Some(true) => break,
                Some(false) => continue,
                None => return,
            }
        }
        if watched
            .as_ref()
            .is_some_and(|screen| !display_connected(screen))
        {
            cx.update(cancel_countdown_for_unplugged_display);
            return;
        }
        cx.update(|cx| {
            state(cx).countdown = None;
            tracing::info!(seconds, "self-timer fired");
            crate::screenshot::take_screenshot_with(target, options, cx);
        });
    });
    #[cfg(target_os = "linux")]
    let keys = crate::self_timer_keys::start(seconds, cx).map(Arc::new);
    state(cx).countdown = Some(Countdown {
        display,
        screen,
        region,
        started,
        seconds,
        ring_only: !composited(),
        _tick: Arc::new(tick),
        #[cfg(target_os = "linux")]
        keys,
    });
    set_overlays_click_through(true, cx);
    // Wayland: the pointer is still over the overlay it just selected on, and
    // the desktop goes on sending it there until it looks again.
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal() {
        let overlays: Vec<gpui::AnyWindowHandle> = cx
            .global::<crate::app_windows::AppWindows>()
            .overlays
            .iter()
            .map(|(_, handle)| (*handle).into())
            .collect();
        // After the regions, which `set_overlays_click_through` defers too.
        cx.defer(move |cx| {
            for overlay in overlays {
                crate::linux_input::look_again_under_pointer(overlay, cx);
            }
        });
    }
    crate::app_windows::refresh_target_overlays(cx);
}

/// The first countdown on GNOME or KDE asks the desktop to approve its
/// keys; the shot waits while that dialog may be up, so it is not in it.
#[cfg(target_os = "linux")]
fn keys_dialog_open(countdown: &Countdown) -> bool {
    countdown
        .keys
        .as_ref()
        .is_some_and(|keys| keys.dialog_open())
}

#[cfg(not(target_os = "linux"))]
fn keys_dialog_open(_countdown: &Countdown) -> bool {
    false
}

/// Whether the countdown's transparent parts show what is under them.
#[cfg(target_os = "linux")]
fn composited() -> bool {
    crate::x11_query::compositing()
}

#[cfg(not(target_os = "linux"))]
fn composited() -> bool {
    true
}

/// How many countdown ticks (33 ms) between asks whether the capture's
/// display is still connected: about twice a second.
const DISPLAY_CHECK_TICKS: u32 = 15;

/// Windows has no global Escape while the picker is up, and a click-through
/// countdown leaves the keyboard with whatever app the user clicked into.
#[cfg(windows)]
fn escape_held() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
    (unsafe { GetAsyncKeyState(VK_ESCAPE as i32) } as u16 & 0x8000) != 0
}

/// The same on X11, where the keyboard may be with another app's window.
/// On GNOME and KDE Wayland the desktop delivers it instead.
#[cfg(target_os = "linux")]
fn escape_held() -> bool {
    crate::self_timer_keys::take_cancel() || crate::x11_query::escape_held()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn escape_held() -> bool {
    false
}

/// Whether Space is down, from the window server: the countdown's overlays
/// let clicks through and may not have the keyboard.
#[cfg(target_os = "macos")]
fn space_held() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    }
    // kCGEventSourceStateCombinedSessionState, kVK_Space
    unsafe { CGEventSourceKeyState(0, 49) }
}

#[cfg(windows)]
fn space_held() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SPACE};
    (unsafe { GetAsyncKeyState(VK_SPACE as i32) } as u16 & 0x8000) != 0
}

/// A press the desktop delivered reads as held for one tick.
#[cfg(target_os = "linux")]
fn space_held() -> bool {
    crate::self_timer_keys::take_now() || crate::x11_query::space_held()
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn space_held() -> bool {
    false
}

fn set_overlays_click_through(click_through: bool, cx: &mut App) {
    // The ring's place on its display, while it shows.
    let ring_at = countdown(cx)
        .filter(|countdown| ring_shown(countdown.seconds, countdown.started.elapsed()))
        .map(|countdown| (countdown.display, countdown.region));
    let handles: Vec<_> = cx
        .global::<crate::app_windows::AppWindows>()
        .overlays
        .iter()
        .map(|(display, handle)| {
            let ring_at = ring_at
                .as_ref()
                .filter(|(on, _)| on == display)
                .map(|(_, region)| *region);
            (*handle, ring_at)
        })
        .collect();
    cx.defer(move |cx| {
        for (handle, ring_at) in handles {
            if !set_click_through(handle.into(), click_through, ring_at, cx) {
                tracing::info!("this platform keeps the countdown overlay clickable");
            }
        }
    });
}

/// Wayland has no Escape to read while another app has the keyboard, so the
/// countdown's ring keeps taking clicks there, and a click on it cancels.
#[cfg(target_os = "linux")]
fn set_click_through(
    handle: gpui::AnyWindowHandle,
    click_through: bool,
    ring_at: Option<(f32, f32, f32, f32)>,
    cx: &mut App,
) -> bool {
    handle
        .update(cx, |_, window, _| {
            if click_through
                && let Some(region) = ring_at
                && window.wayland_surface().is_some()
            {
                let display = window.bounds().size;
                let center = ring_center(
                    region,
                    (f32::from(display.width), f32::from(display.height)),
                );
                let ring = [gpui::Bounds {
                    origin: gpui::point(px(center.0 - RING_SIZE / 2.), px(center.1 - RING_SIZE / 2.)),
                    size: gpui::size(px(RING_SIZE), px(RING_SIZE)),
                }];
                window.set_input_region(Some(&ring[..]));
                return true;
            }
            crate::linux_input::set_click_through(window, click_through)
        })
        .unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
fn set_click_through(
    handle: gpui::AnyWindowHandle,
    click_through: bool,
    _ring: Option<(f32, f32, f32, f32)>,
    cx: &mut App,
) -> bool {
    let native = handle
        .update(cx, |_, window, _| crate::platform::native_window(window))
        .ok()
        .flatten();
    // A window gone already has nothing to let through.
    native.is_none_or(|native| crate::platform::set_window_click_through(&native, click_through))
}

// -- Entry points: hotkeys and the tray ---------------------------------------

/// The Self-Timer hotkey and tray item: select an area, then the countdown
/// runs. The interval comes from the setting.
pub fn start_self_timer(cx: &mut App) {
    if !self_timer_supported() {
        tracing::info!("the self-timer is not available on this platform");
        return;
    }
    arm_timer(Some(CaptureSettings::load().timer_seconds), cx);
    crate::app_windows::arm_screenshot_picker(TargetType::Area, cx);
}

// -- Capture Previous Area ----------------------------------------------------

/// The last area screenshot: the display it was on and its bounds, in the
/// coordinates `ScreenCaptureTarget::Area` takes.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviousArea {
    pub screen_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PreviousArea {
    pub fn of(target: &ScreenCaptureTarget) -> Option<Self> {
        let ScreenCaptureTarget::Area { screen, bounds } = target else {
            return None;
        };
        let area = Self {
            screen_id: screen.to_string(),
            x: bounds.position().x(),
            y: bounds.position().y(),
            width: bounds.size().width(),
            height: bounds.size().height(),
        };
        area.is_valid().then_some(area)
    }

    fn is_valid(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite())
            && self.width >= 1.
            && self.height >= 1.
    }

    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "screenId": self.screen_id,
            "x": self.x,
            "y": self.y,
            "width": self.width,
            "height": self.height,
        })
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let number = |key: &str| value.get(key)?.as_f64();
        let area = Self {
            screen_id: value.get("screenId")?.as_str()?.to_string(),
            x: number("x")?,
            y: number("y")?,
            width: number("width")?,
            height: number("height")?,
        };
        area.is_valid().then_some(area)
    }

    pub fn target(&self, displays: &[DisplayId]) -> Option<ScreenCaptureTarget> {
        let screen = displays
            .iter()
            .find(|display| display.to_string() == self.screen_id)?
            .clone();
        Some(ScreenCaptureTarget::Area {
            screen,
            bounds: LogicalBounds::new(
                LogicalPosition::new(self.x, self.y),
                LogicalSize::new(self.width, self.height),
            ),
        })
    }
}

pub fn previous_area() -> Option<PreviousArea> {
    PreviousArea::from_json(crate::store::store_section(STORE).get(PREVIOUS_KEY)?)
}

pub fn remember_previous_area(target: &ScreenCaptureTarget) {
    if let Some(area) = PreviousArea::of(target) {
        write(PREVIOUS_KEY, area.to_json());
    }
}

/// Capture Previous Area: the last area again, at once, with no picker. With
/// none yet (or its display gone) the area picker opens instead.
pub fn capture_previous_area(cx: &mut App) {
    let displays: Vec<DisplayId> = scap_targets::Display::list()
        .iter()
        .map(|display| display.id())
        .collect();
    match previous_area().and_then(|area| area.target(&displays)) {
        Some(target) => crate::screenshot::take_screenshot_with(
            target,
            CaptureOptions {
                remember_area: true,
                ..CaptureOptions::default()
            },
            cx,
        ),
        None => {
            tracing::info!("no previous area to capture; opening the area picker");
            crate::app_windows::arm_screenshot_picker(TargetType::Area, cx);
        }
    }
}

// -- Keys ---------------------------------------------------------------------

/// What a key does in the Screenshot area picker, before Cap's own area keys.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PickerKey {
    WindowMode,
    /// C: copy the colour under the magnifier.
    CopyColor,
    /// An arrow with nothing selected yet, or while drawing: move the
    /// pointer this many points.
    MovePointer(f32, f32),
    Pass,
}

pub fn picker_key(
    key: &str,
    modifiers: &gpui::Modifiers,
    has_selection: bool,
    drawing: bool,
    dragging: bool,
) -> PickerKey {
    if key == "space" && !dragging && !modifiers.modified() {
        return PickerKey::WindowMode;
    }
    if key == "c" && !modifiers.modified() {
        return PickerKey::CopyColor;
    }
    let step = if modifiers.shift { 10. } else { 1. };
    let delta = match key {
        "left" => (-step, 0.),
        "right" => (step, 0.),
        "up" => (0., -step),
        "down" => (0., step),
        _ => return PickerKey::Pass,
    };
    if drawing || (!has_selection && !dragging) {
        PickerKey::MovePointer(delta.0, delta.1)
    } else {
        PickerKey::Pass
    }
}

pub fn move_pointer_by(delta: (f32, f32)) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac_pointer::move_by(delta)
    }
    #[cfg(windows)]
    {
        windows_pointer::move_by(delta)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = delta;
        false
    }
}

#[cfg(target_os = "macos")]
mod mac_pointer {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreate(source: *const c_void) -> *const c_void;
        fn CGEventGetLocation(event: *const c_void) -> CGPoint;
        fn CGWarpMouseCursorPosition(point: CGPoint) -> i32;
        fn CGAssociateMouseAndMouseCursorPosition(connected: u8) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: *const c_void);
    }

    pub fn location() -> Option<(f64, f64)> {
        unsafe {
            let event = CGEventCreate(std::ptr::null());
            if event.is_null() {
                return None;
            }
            let point = CGEventGetLocation(event);
            CFRelease(event);
            Some((point.x, point.y))
        }
    }

    pub fn warp_to(point: (f64, f64)) {
        unsafe {
            CGWarpMouseCursorPosition(CGPoint {
                x: point.0,
                y: point.1,
            });
            CGAssociateMouseAndMouseCursorPosition(1);
        }
    }

    pub fn move_by(delta: (f32, f32)) -> bool {
        let Some((x, y)) = location() else {
            return false;
        };
        unsafe {
            let moved = CGWarpMouseCursorPosition(CGPoint {
                x: x + delta.0 as f64,
                y: y + delta.1 as f64,
            }) == 0;
            // A warp holds the pointer still for a moment unless it is
            // reattached to the mouse straight away.
            CGAssociateMouseAndMouseCursorPosition(1);
            moved
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn pointer_location() -> Option<(f64, f64)> {
    mac_pointer::location()
}

/// Whether the primary button is held, from the window server rather than
/// the app's own events. `None` where it cannot be asked.
pub fn primary_button_down() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
        }
        // kCGEventSourceStateCombinedSessionState, kCGMouseButtonLeft
        Some(unsafe { CGEventSourceButtonState(0, 0) })
    }
    #[cfg(target_os = "linux")]
    {
        crate::x11_query::primary_button_down()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// Whether the secondary button is held, from the window server.
fn secondary_button_down() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
        }
        // kCGEventSourceStateCombinedSessionState, kCGMouseButtonRight
        Some(unsafe { CGEventSourceButtonState(0, 1) })
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The modifier keys held right now, from the window server: the overlay
/// is a panel that never takes key focus, so its own events can miss a key
/// pressed while the pointer is still.
fn held_modifier_flags() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceFlagsState(state: i32) -> u64;
        }
        // kCGEventSourceStateCombinedSessionState and HIDSystemState: a key
        // can show in one before the other.
        Some(unsafe { CGEventSourceFlagsState(0) | CGEventSourceFlagsState(1) })
    }
    #[cfg(target_os = "linux")]
    {
        crate::x11_query::held().map(flags_of)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// X11's held modifiers as the window server flags above.
#[cfg(target_os = "linux")]
fn flags_of(held: crate::x11_query::Held) -> u64 {
    (if held.shift { FLAG_SHIFT } else { 0 })
        | (if held.control { FLAG_CONTROL } else { 0 })
        | (if held.alt { FLAG_ALTERNATE } else { 0 })
}

const FLAG_SHIFT: u64 = 0x0002_0000;
const FLAG_CONTROL: u64 = 0x0004_0000;
const FLAG_ALTERNATE: u64 = 0x0008_0000;

/// An event's keys with the ones the window server says are held added.
pub fn with_held_keys(event: gpui::Modifiers, flags: Option<u64>) -> gpui::Modifiers {
    let Some(flags) = flags else {
        return event;
    };
    gpui::Modifiers {
        control: event.control || flags & FLAG_CONTROL != 0,
        shift: event.shift || flags & FLAG_SHIFT != 0,
        alt: event.alt || flags & FLAG_ALTERNATE != 0,
        ..event
    }
}

/// The keys held as a capture is taken: the event's, and the window
/// server's.
pub fn keys_at_capture(event: gpui::Modifiers) -> gpui::Modifiers {
    with_held_keys(event, held_modifier_flags())
}

/// gpui on macOS turns a press and release of the primary button with ⌃
/// held into a secondary click, with ⌃ cleared. A secondary press with the
/// secondary button itself up, and ⌃ or the primary button held, is one of
/// those.
pub fn is_control_click(
    primary_held: Option<bool>,
    secondary_held: Option<bool>,
    flags: Option<u64>,
) -> bool {
    secondary_held == Some(false)
        && (primary_held == Some(true) || flags.is_some_and(|flags| flags & FLAG_CONTROL != 0))
}

/// Whether the secondary press now arriving is a ⌃-click gpui remapped.
pub fn control_click_now() -> bool {
    is_control_click(
        primary_button_down(),
        secondary_button_down(),
        held_modifier_flags(),
    )
}

/// Modifiers for a remapped ⌃-click: ⌃ put back.
pub fn with_control(modifiers: gpui::Modifiers) -> gpui::Modifiers {
    gpui::Modifiers {
        control: true,
        ..modifiers
    }
}

/// Where the pointer is on a display whose top-left is at `origin`, when it
/// is on it, in the points `size` is in: the crosshair and magnifier show
/// from the moment the picker opens, before the pointer moves.
///
/// `scale` is the display's pixels per point in `origin`'s space: X11 gives
/// the pointer and `origin` in physical pixels (its capture scale), macOS
/// in points (1).
pub fn pointer_on_display(origin: (f64, f64), size: (f32, f32), scale: f64) -> Option<(f32, f32)> {
    #[cfg(target_os = "macos")]
    let global = pointer_location();
    #[cfg(target_os = "linux")]
    let global = crate::x11_query::pointer();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let global: Option<(f64, f64)> = None;
    let (x, y) = global?;
    let scale = if scale.is_finite() && scale > 0. { scale } else { 1. };
    let local = (((x - origin.0) / scale) as f32, ((y - origin.1) / scale) as f32);
    (local.0 >= 0. && local.1 >= 0. && local.0 < size.0 && local.1 < size.1).then_some(local)
}

/// Where a drag that started on a display whose top-left is at `origin`
/// (global points) reaches when the pointer is at `global`, held to that
/// display one axis at a time: past its right edge the corner stops at that
/// edge and keeps following the pointer up and down. `None` while the
/// pointer is still on the display, where its own events say where it is.
pub fn drag_point_off_display(
    origin: (f64, f64),
    size: (f32, f32),
    global: (f64, f64),
) -> Option<(f32, f32)> {
    let (x, y) = ((global.0 - origin.0) as f32, (global.1 - origin.1) as f32);
    let on = x >= 0. && y >= 0. && x < size.0 && y < size.1;
    (!on).then(|| (x.clamp(0., size.0), y.clamp(0., size.1)))
}

/// [`drag_point_off_display`] for where the pointer is now.
/// `scale` as for [`pointer_on_display`]: X11 gives the pointer and
/// `origin` in physical pixels.
pub fn pointer_off_display(origin: (f64, f64), size: (f32, f32), scale: f64) -> Option<(f32, f32)> {
    #[cfg(target_os = "macos")]
    let global = pointer_location();
    #[cfg(target_os = "linux")]
    let global = crate::x11_query::pointer();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let global: Option<(f64, f64)> = None;
    let (x, y) = global?;
    let scale = if scale.is_finite() && scale > 0. { scale } else { 1. };
    drag_point_off_display(
        (0., 0.),
        size,
        ((x - origin.0) / scale, (y - origin.1) / scale),
    )
}

#[cfg(all(target_os = "macos", debug_assertions))]
pub(crate) fn warp_pointer_to(point: (f64, f64)) {
    mac_pointer::warp_to(point);
}

#[cfg(windows)]
mod windows_pointer {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

    pub fn move_by(delta: (f32, f32)) -> bool {
        let mut point = POINT { x: 0, y: 0 };
        unsafe {
            if GetCursorPos(&mut point) == 0 {
                return false;
            }
            SetCursorPos(
                point.x + delta.0.round() as i32,
                point.y + delta.1.round() as i32,
            ) != 0
        }
    }
}

// -- The window picker --------------------------------------------------------

/// The windows on `display` the window picker can take, front to back, the
/// way the picker's own hit test orders them. Taken once when the picker
/// opens, so the tint switches with the pointer instead of a poll behind it.
/// Empty where the window list has no stacking levels.
pub fn window_stack(display: &DisplayId) -> Vec<crate::target_overlay::HoveredWindow> {
    #[cfg(target_os = "macos")]
    {
        let own_pid = std::process::id() as i32;
        let mut windows: Vec<_> = scap_targets::Window::list()
            .into_iter()
            .filter_map(|window| {
                let level = window.raw_handle().level()?;
                if level > 5 || window.raw_handle().owner_pid() == Some(own_pid) {
                    return None;
                }
                let hovered = crate::target_overlay::HoveredWindow::from_window(&window)?;
                (&hovered.display_id == display).then_some((hovered, level))
            })
            .collect();
        windows.sort_by_key(|(_, level)| std::cmp::Reverse(*level));
        windows.into_iter().map(|(window, _)| window).collect()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = display;
        Vec::new()
    }
}

/// A window that is part of the desktop, by its level: the wallpaper and
/// the desktop icons sit below the normal level (0); app windows, the Dock
/// and the menu bar at or above it.
pub fn is_desktop_layer(layer: i64) -> bool {
    layer < 0
}

/// Whether the picker showing `now` is the one that froze `then`: the same
/// still, not merely an equal one, so a later picker never takes an earlier
/// one's grab.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn same_frozen_picker(now: Option<&Arc<RenderImage>>, then: Option<&Arc<RenderImage>>) -> bool {
    now.zip(then).is_some_and(|(now, then)| Arc::ptr_eq(now, then))
}

fn still_image(image: image::RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        image
    )]))
}

#[cfg(any(windows, test))]
pub(crate) fn frozen_desktop_area(
    plan: &cap_recording::sources::screen_capture::DesktopAreaPlan,
    frame: impl Fn(&DisplayId) -> Option<Arc<RenderImage>>,
) -> Option<FrozenCrop> {
    let mut canvas = image::RgbaImage::new(plan.canvas_width, plan.canvas_height);
    let stride = plan.canvas_width as usize * 4;
    for region in &plan.regions {
        let image = frame(&region.display_id)?;
        let size = image.size(0);
        let width = size.width.0 as u32;
        if region.source_left + region.source_width > width
            || region.source_top + region.source_height > size.height.0 as u32
        {
            return None;
        }
        let pixels = image.as_bytes(0)?;
        let len = region.source_width as usize * 4;
        for row in 0..region.source_height {
            let src = ((region.source_top + row) as usize * width as usize
                + region.source_left as usize)
                * 4;
            let dst = (region.dest_y + row) as usize * stride + region.dest_x as usize * 4;
            canvas
                .as_mut()
                .get_mut(dst..dst + len)?
                .copy_from_slice(pixels.get(src..src + len)?);
        }
    }
    Some(whole_image(still_image(canvas)))
}

/// The whole of `image`, as a capture's pixels.
fn whole_image(image: Arc<RenderImage>) -> FrozenCrop {
    let size = image.size(0);
    FrozenCrop {
        image,
        rect: PixelRect {
            x: 0,
            y: 0,
            width: size.width.0 as u32,
            height: size.height.0 as u32,
        },
    }
}

/// Take the desktop the window picker was clicked on: the wallpaper and the
/// icons, no app windows, through the usual output. A frozen picker takes
/// the desktop grabbed when it froze; otherwise it is grabbed now. Where it
/// cannot be grabbed on its own, the whole display.
pub fn capture_desktop(display: DisplayId, mut options: CaptureOptions, cx: &mut App) {
    let target = ScreenCaptureTarget::Display {
        id: display.clone(),
    };
    options.desktop = true;
    if let Some(frozen) = cx
        .try_global::<CaptureState>()
        .and_then(|state| state.frozen_desktop.get(&display.to_string()).cloned())
    {
        tracing::info!("taking the desktop alone, as frozen");
        options.frozen = Some(whole_image(frozen));
        crate::screenshot::take_screenshot_with(target, options, cx);
        return;
    }
    #[cfg(target_os = "macos")]
    {
        tracing::info!("taking the desktop alone, no windows");
        cx.spawn(async move |cx| {
            let grabbed = cx
                .background_executor()
                .spawn(async move { crate::overlay_backdrop::desktop_bgra(&display) })
                .await;
            cx.update(|cx| {
                match grabbed {
                    Some(image) => options.frozen = Some(whole_image(still_image(image))),
                    None => tracing::warn!("desktop grab failed; taking the whole display"),
                }
                crate::screenshot::take_screenshot_with(target, options, cx);
            });
        })
        .detach();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = display;
        crate::screenshot::take_screenshot_with(target, options, cx);
    }
}

/// `rect` less every rectangle in `cut`, as non-overlapping rectangles
/// (x, y, width, height): the part of a window the windows in front of it
/// leave visible, which is all the tint covers.
pub fn visible_parts(
    rect: (f32, f32, f32, f32),
    cut: &[(f32, f32, f32, f32)],
) -> Vec<(f32, f32, f32, f32)> {
    let mut parts = vec![rect];
    for &(cx, cy, cw, ch) in cut {
        let mut next = Vec::with_capacity(parts.len() + 3);
        for (x, y, w, h) in parts {
            let (left, top, right, bottom) = (x.max(cx), y.max(cy), (x + w).min(cx + cw), (y + h).min(cy + ch));
            if left >= right || top >= bottom {
                next.push((x, y, w, h));
                continue;
            }
            if top > y {
                next.push((x, y, w, top - y));
            }
            if bottom < y + h {
                next.push((x, bottom, w, y + h - bottom));
            }
            if left > x {
                next.push((x, top, left - x, bottom - top));
            }
            if right < x + w {
                next.push((right, top, x + w - right, bottom - top));
            }
        }
        parts = next;
    }
    parts
}

/// The window picker's tint. One blend reproduces every reference sample
/// (page, white, the desktop wallpaper) within ΔE 2.
pub fn window_tint() -> Hsla {
    Hsla::from(gpui::Rgba {
        r: 160. / 255.,
        g: 210. / 255.,
        b: 252. / 255.,
        a: 0.46,
    })
}

/// How far the pointer may move between press and release, in points on
/// either axis, and still be a click. Quick Capture uses it too, so both
/// pickers tell a click from a drag alike.
pub const CLICK_SLOP: f32 = 4.;

/// Whether a press at `anchor` released at `point` is a click, not a drag.
pub fn is_click(anchor: (f32, f32), point: (f32, f32)) -> bool {
    (point.0 - anchor.0).abs() <= CLICK_SLOP && (point.1 - anchor.1).abs() <= CLICK_SLOP
}

/// The frontmost window in `stack` under `point` (overlay points), with
/// window bounds in capture coordinates `scale` times the overlay's.
pub fn window_at<'a>(
    stack: &'a [crate::target_overlay::HoveredWindow],
    point: (f32, f32),
    scale: f32,
) -> Option<&'a crate::target_overlay::HoveredWindow> {
    let scale = if scale > 0. { scale } else { 1. };
    stack.iter().find(|window| {
        let b = window.bounds;
        let (x, y) = (point.0 * scale, point.1 * scale);
        x >= b.x && y >= b.y && x < b.x + b.width && y < b.y + b.height
    })
}

// -- Geometry for the readout and the magnifier -------------------------------

/// A number of points as the readout shows it: whole points, thousands
/// split by a narrow space (`1 044`).
pub fn format_points(value: f32) -> String {
    let rounded = value.round().max(0.) as u64;
    let digits = rounded.to_string();
    let mut out = String::with_capacity(digits.len() + 4);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push('\u{202F}');
        }
        out.push(digit);
    }
    out
}

pub fn readout_label(
    pointer: (f32, f32),
    drawn: Option<(f32, f32)>,
    show_coordinates: bool,
) -> Option<String> {
    match drawn {
        Some((width, height)) => Some(format!(
            "{} \u{00D7} {}",
            format_points(width),
            format_points(height)
        )),
        None => show_coordinates
            .then(|| format!("{}, {}", format_points(pointer.0), format_points(pointer.1))),
    }
}

pub const READOUT_OFFSET: (f32, f32) = (7., 7.);
pub const READOUT_HEIGHT: f32 = 16.;
const READOUT_PADDING: f32 = 5.;
const READOUT_CHAR: f32 = 6.;

pub fn readout_width(label: &str) -> f32 {
    READOUT_PADDING * 2. + label.chars().count() as f32 * READOUT_CHAR
}

/// Where the pill's top-left goes: below right of the pointer, flipped to
/// the other side at the display's right or bottom edge.
pub fn readout_origin(pointer: (f32, f32), width: f32, display: (f32, f32)) -> (f32, f32) {
    flip_beside(pointer, READOUT_OFFSET, (width, READOUT_HEIGHT), display)
}

/// Outside size, the 2 pt border included.
pub const LOUPE_SIZE: f32 = 146.;
const LOUPE_BORDER: f32 = 2.;
pub const LOUPE_INNER: f32 = LOUPE_SIZE - LOUPE_BORDER * 2.;
/// Points per pixel: 8x, as the reference shows it.
pub const LOUPE_CELL: f32 = 8.;
/// Enough pixels to fill the inside, the centre one centred; the outer
/// ones are cut by the edge.
pub const LOUPE_CELLS: u32 = 19;
/// Where the first cell starts, so the centre cell sits in the middle.
pub const LOUPE_GRID_ORIGIN: f32 =
    LOUPE_INNER / 2. - LOUPE_CELL / 2. - (LOUPE_CELLS / 2) as f32 * LOUPE_CELL;
pub const LOUPE_OFFSET: (f32, f32) = (7., 7.);

/// Where the magnifier's top-left goes: below right of the pointer, flipped
/// at the display's edges. The pill moves inside it.
pub fn loupe_origin(pointer: (f32, f32), display: (f32, f32)) -> (f32, f32) {
    flip_beside(pointer, LOUPE_OFFSET, (LOUPE_SIZE, LOUPE_SIZE), display)
}

fn flip_beside(
    pointer: (f32, f32),
    offset: (f32, f32),
    size: (f32, f32),
    display: (f32, f32),
) -> (f32, f32) {
    let x = if pointer.0 + offset.0 + size.0 <= display.0 {
        pointer.0 + offset.0
    } else {
        pointer.0 - offset.0 - size.0
    };
    let y = if pointer.1 + offset.1 + size.1 <= display.1 {
        pointer.1 + offset.1
    } else {
        pointer.1 - offset.1 - size.1
    };
    (x.max(0.), y.max(0.))
}

pub fn loupe_pixels(center: (i64, i64), image: (u32, u32), cells: u32) -> Vec<Option<(u32, u32)>> {
    let half = (cells / 2) as i64;
    let mut out = Vec::with_capacity((cells * cells) as usize);
    for row in 0..cells as i64 {
        for column in 0..cells as i64 {
            let x = center.0 - half + column;
            let y = center.1 - half + row;
            out.push(
                (x >= 0 && y >= 0 && x < image.0 as i64 && y < image.1 as i64)
                    .then_some((x as u32, y as u32)),
            );
        }
    }
    out
}

pub fn pixel_under(pointer: (f32, f32), display: (f32, f32), image: (u32, u32)) -> (i64, i64) {
    let scale_x = if display.0 > 0. {
        image.0 as f32 / display.0
    } else {
        1.
    };
    let scale_y = if display.1 > 0. {
        image.1 as f32 / display.1
    } else {
        1.
    };
    (
        (pointer.0 * scale_x).floor() as i64,
        (pointer.1 * scale_y).floor() as i64,
    )
}

// -- Rendering ----------------------------------------------------------------

pub fn frozen_layer(image: Arc<RenderImage>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let _ = window.paint_image(bounds, Corners::default(), image.clone(), 0, false);
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Measured on the reference: the page's 243 reads 181 under a hairline.
const HAIRLINE: Hsla = Hsla {
    h: 0.,
    s: 0.,
    l: 0.,
    a: 0.255,
};

/// The magnifier's centre lines: 243 -> 207 in the reference.
const LOUPE_LINE: Hsla = Hsla {
    h: 0.,
    s: 0.,
    l: 0.,
    a: 0.148,
};

pub fn crosshair(pointer: (f32, f32), display: (f32, f32)) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .left(px(pointer.0.floor()))
                .top_0()
                .w(px(1.))
                .h(px(display.1))
                .bg(HAIRLINE),
        )
        .child(
            div()
                .absolute()
                .top(px(pointer.1.floor()))
                .left_0()
                .h(px(1.))
                .w(px(display.0))
                .bg(HAIRLINE),
        )
}

pub fn readout(pointer: (f32, f32), display: (f32, f32), label: String) -> impl IntoElement {
    let width = readout_width(&label);
    let (x, y) = readout_origin(pointer, width, display);
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .child(pill(label))
}

/// Translucent: the reference reads (94,94,95) over a light page and
/// (53,54,57) over a dark window.
const PILL_FILL: gpui::Rgba = gpui::Rgba {
    r: 58. / 255.,
    g: 59. / 255.,
    b: 62. / 255.,
    a: 0.81,
};

fn pill(label: String) -> gpui::Div {
    div()
        .h(px(READOUT_HEIGHT))
        .px(px(READOUT_PADDING))
        .flex()
        .items_center()
        .rounded(px(READOUT_HEIGHT / 2.))
        .bg(PILL_FILL)
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(gpui::white())
        .whitespace_nowrap()
        .child(label)
}

pub(crate) fn picker_fill(dark: bool) -> gpui::Rgba {
    gpui::rgba(if dark { 0x202126fa } else { 0xfffffffa })
}

pub fn picker_surface(dark: bool) -> gpui::Div {
    let border = if dark { 0xffffff26 } else { 0x15151b20 };
    div()
        .rounded(px(14.))
        .border_1()
        .border_color(gpui::rgba(border))
        .bg(picker_fill(dark))
        .shadow_md()
}

pub fn picker_tip(
    dark: bool,
    width: f32,
    icon: &'static str,
    label: impl IntoElement,
) -> gpui::Div {
    let ink = if dark { 0xf4f4f5 } else { 0x27272a };
    picker_surface(dark)
        .max_w(px((width - 24.).max(0.)))
        .min_h(px(32.))
        .px(px(12.))
        .py(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.))
        .line_height(px(18.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(gpui::rgb(ink))
        .child(
            gpui::svg()
                .path(icon)
                .size(px(15.))
                .flex_shrink_0()
                .text_color(gpui::rgb(ink)),
        )
        .child(div().min_w_0().child(label))
}

/// How far above the display's bottom edge the key hint strip sits: just
/// clear of whatever covers the bottom (the Dock, a taskbar), given as the
/// bottom of the usable area `usable_bottom`.
pub fn key_hint_bottom(display_height: f32, usable_bottom: f32) -> f32 {
    let covered = (display_height - usable_bottom).clamp(0., display_height);
    covered + 16.
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerMode {
    Area,
    Timer(u32),
    Text,
}

impl PickerMode {
    pub fn current(cx: &App) -> Self {
        Self::of(crate::text_capture::is_pending(), armed_timer(cx))
    }

    /// Text wins over an armed timer: the countdown still runs, but what
    /// comes out is the text.
    pub fn of(text_pending: bool, timer: Option<u32>) -> Self {
        match (text_pending, timer) {
            (true, _) => Self::Text,
            (false, Some(seconds)) => Self::Timer(seconds),
            (false, None) => Self::Area,
        }
    }

    pub fn help(self) -> String {
        match self {
            Self::Area => tr::capture_overlay::picker::idle().to_string(),
            Self::Timer(seconds) => tr::capture_overlay::mode::timer_help(seconds),
            Self::Text => tr::capture_overlay::mode::text_help().to_string(),
        }
    }

    /// Text recognition takes no screenshot options, so ⌃ and ⇧ do nothing
    /// there.
    pub fn keys(self, mac: bool) -> &'static str {
        match (self, mac) {
            (Self::Text, _) => tr::capture_overlay::mode::text_keys(),
            (_, true) => tr::capture_overlay::hints::keys_mac(),
            (_, false) => tr::capture_overlay::hints::keys(),
        }
    }

    pub fn badge(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Area => None,
            Self::Timer(_) => Some(("icons/timer.svg", tr::capture_overlay::mode::timer_label())),
            Self::Text => Some((
                "icons/scan-text.svg",
                tr::capture_overlay::mode::text_label(),
            )),
        }
    }
}

pub fn key_hint_strip(
    display: (f32, f32),
    usable_bottom: f32,
    mode: PickerMode,
    dark: bool,
) -> impl IntoElement {
    let keys = mode.keys(cfg!(target_os = "macos"));
    div()
        .absolute()
        .left_0()
        .w(px(display.0))
        .bottom(px(key_hint_bottom(display.1, usable_bottom)))
        .flex()
        .justify_center()
        .child(picker_tip(dark, display.0, "icons/keyboard.svg", keys))
}

/// A selection being drawn: a light wash over it and nothing around it, so
/// the screen being captured stays as it is.
pub fn drawn_selection(rect: (f32, f32, f32, f32)) -> impl IntoElement {
    div()
        .absolute()
        .left(px(rect.0))
        .top(px(rect.1))
        .w(px(rect.2))
        .h(px(rect.3))
        .bg(gpui::hsla(0., 0., 0.5, 0.22))
}

/// The smallest selection, in points each way, that takes a screenshot; a
/// smaller one closes the picker with nothing taken.
pub const MIN_CAPTURE_SIZE: f32 = 5.;

/// Measured in whole points, as the selection is drawn: a pointer that
/// lands a hair short of a point (event positions are not always whole)
/// still makes a 5 × 5 selection.
pub fn big_enough_to_capture(width: f32, height: f32) -> bool {
    width.round() >= MIN_CAPTURE_SIZE && height.round() >= MIN_CAPTURE_SIZE
}

/// Whether letting go at `release` takes the screenshot, for a selection
/// pressed at `anchor`: the size as drawn (the moving corner held on one
/// axis by ⇧ since `lock`, doubled about the anchor by ⌥), in whole points.
pub fn release_takes_capture(
    anchor: (f32, f32),
    release: (f32, f32),
    lock: Option<(f32, f32)>,
    alt: bool,
    display: (f32, f32),
) -> bool {
    let point = (release.0.clamp(0., display.0), release.1.clamp(0., display.1));
    let (x, y) = match lock {
        Some(from) => axis_locked(from, point),
        None => point,
    };
    let grow = if alt { 2. } else { 1. };
    big_enough_to_capture((x - anchor.0).abs() * grow, (y - anchor.1).abs() * grow)
}

/// The selection's moving corner with ⇧ held since `from`: whichever axis
/// has moved further since then moves, the other stays where it was.
pub fn axis_locked(from: (f32, f32), point: (f32, f32)) -> (f32, f32) {
    if (point.0 - from.0).abs() >= (point.1 - from.1).abs() {
        (point.0, from.1)
    } else {
        (from.0, point.1)
    }
}

/// A selection drawn with ⌥ held: centred on where the drag started,
/// reaching as far as the pointer on each side, kept on the display.
pub fn centred_rect(
    anchor: (f32, f32),
    point: (f32, f32),
    display: (f32, f32),
) -> (f32, f32, f32, f32) {
    let reach_x = (point.0 - anchor.0)
        .abs()
        .min(anchor.0)
        .min(display.0 - anchor.0)
        .max(0.);
    let reach_y = (point.1 - anchor.1)
        .abs()
        .min(anchor.1)
        .min(display.1 - anchor.1)
        .max(0.);
    (
        anchor.0 - reach_x,
        anchor.1 - reach_y,
        reach_x * 2.,
        reach_y * 2.,
    )
}

/// The inside's corner radius: the outside's 22 less the 2 pt border.
pub const LOUPE_INNER_RADIUS: f32 = 22. - LOUPE_BORDER;

/// The inside of the magnifier as a convex polygon (clockwise from the top
/// edge), its corners rounded with `steps` segments each.
pub fn rounded_square(size: f32, radius: f32, steps: u32) -> Vec<(f32, f32)> {
    let centres = [
        (size - radius, radius, -90f32),
        (size - radius, size - radius, 0.),
        (radius, size - radius, 90.),
        (radius, radius, 180.),
    ];
    let mut points = Vec::with_capacity(centres.len() * (steps as usize + 1));
    for (cx, cy, start) in centres {
        for step in 0..=steps {
            let angle = (start + 90. * step as f32 / steps as f32).to_radians();
            points.push((cx + radius * angle.cos(), cy + radius * angle.sin()));
        }
    }
    points
}

/// `subject` cut to the convex, clockwise `clip` polygon
/// (Sutherland-Hodgman).
pub fn clip_to_convex(subject: &[(f32, f32)], clip: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut out = subject.to_vec();
    for (index, &a) in clip.iter().enumerate() {
        let b = clip[(index + 1) % clip.len()];
        // In screen coordinates (y down) a clockwise polygon keeps its
        // inside where the cross product is positive.
        let inside = |p: (f32, f32)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) >= 0.;
        let input = std::mem::take(&mut out);
        for (i, &current) in input.iter().enumerate() {
            let previous = input[(i + input.len() - 1) % input.len()];
            let crossing = || {
                let (dx, dy) = (current.0 - previous.0, current.1 - previous.1);
                let (ex, ey) = (b.0 - a.0, b.1 - a.1);
                let denominator = dx * ey - dy * ex;
                let t = ((a.0 - previous.0) * ey - (a.1 - previous.1) * ex) / denominator;
                (previous.0 + t * dx, previous.1 + t * dy)
            };
            match (inside(previous), inside(current)) {
                (true, true) => out.push(current),
                (true, false) => out.push(crossing()),
                (false, true) => {
                    out.push(crossing());
                    out.push(current);
                }
                (false, false) => {}
            }
        }
        if out.is_empty() {
            break;
        }
    }
    out
}

/// Where a cell meets the magnifier's rounded inside.
#[derive(Debug, PartialEq)]
pub enum CellFit {
    Inside,
    Cut(Vec<(f32, f32)>),
    Outside,
}

pub fn cell_fit(origin: (f32, f32), shape: &[(f32, f32)]) -> CellFit {
    let square = [
        origin,
        (origin.0 + LOUPE_CELL, origin.1),
        (origin.0 + LOUPE_CELL, origin.1 + LOUPE_CELL),
        (origin.0, origin.1 + LOUPE_CELL),
    ];
    let cut = clip_to_convex(&square, shape);
    if cut.len() < 3 {
        return CellFit::Outside;
    }
    let area = polygon_area(&cut);
    if area >= LOUPE_CELL * LOUPE_CELL - 0.01 {
        CellFit::Inside
    } else {
        CellFit::Cut(cut)
    }
}

fn polygon_area(points: &[(f32, f32)]) -> f32 {
    let mut twice = 0.;
    for (i, a) in points.iter().enumerate() {
        let b = points[(i + 1) % points.len()];
        twice += a.0 * b.1 - b.0 * a.1;
    }
    (twice / 2.).abs()
}

/// The magnified pixels, cut to the rounded inside so none shows past the
/// border's corners, with a faint grid between them.
fn paint_loupe_cells(
    origin: gpui::Point<gpui::Pixels>,
    cells: &[((f32, f32), Hsla)],
    window: &mut gpui::Window,
) {
    let shape = rounded_square(LOUPE_INNER, LOUPE_INNER_RADIUS, 8);
    let at = |(x, y): (f32, f32)| gpui::point(origin.x + px(x), origin.y + px(y));
    for &(cell, color) in cells {
        match cell_fit(cell, &shape) {
            CellFit::Inside => window.paint_quad(gpui::quad(
                gpui::Bounds::new(
                    at(cell),
                    gpui::size(px(LOUPE_CELL + 0.5), px(LOUPE_CELL + 0.5)),
                ),
                px(0.),
                color,
                gpui::Edges {
                    right: px(1.),
                    bottom: px(1.),
                    ..Default::default()
                },
                gpui::hsla(0., 0., 0., 0.04),
                gpui::BorderStyle::Solid,
            )),
            CellFit::Cut(points) => {
                let mut path = gpui::PathBuilder::fill();
                path.move_to(at(points[0]));
                for &point in &points[1..] {
                    path.line_to(at(point));
                }
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
            CellFit::Outside => {}
        }
    }
}

/// The magnifier: the pixels of `image` around the one under the pointer at
/// 8x, with a darker cross through the middle.
pub fn loupe(
    pointer: (f32, f32),
    display: (f32, f32),
    image: &RenderImage,
    label: Option<String>,
) -> Option<gpui::Div> {
    let size = image.size(0);
    let frame = (size.width.0 as u32, size.height.0 as u32);
    let bytes = image.as_bytes(0)?;
    let center = pixel_under(pointer, display, frame);
    let (x, y) = loupe_origin(pointer, display);
    let cells: Vec<((f32, f32), Hsla)> = loupe_pixels(center, frame, LOUPE_CELLS)
        .into_iter()
        .enumerate()
        .map(|(index, pixel)| {
            let (column, row) = (index as u32 % LOUPE_CELLS, index as u32 / LOUPE_CELLS);
            // Beyond the screen's edge is black.
            let color = pixel
                .and_then(|(px_x, px_y)| {
                    let at = (px_y as usize * frame.0 as usize + px_x as usize) * 4;
                    let bgra = bytes.get(at..at + 4)?;
                    Some(Hsla::from(gpui::Rgba {
                        r: bgra[2] as f32 / 255.,
                        g: bgra[1] as f32 / 255.,
                        b: bgra[0] as f32 / 255.,
                        a: 1.,
                    }))
                })
                .unwrap_or_else(gpui::black);
            (
                (
                    LOUPE_GRID_ORIGIN + column as f32 * LOUPE_CELL,
                    LOUPE_GRID_ORIGIN + row as f32 * LOUPE_CELL,
                ),
                color,
            )
        })
        .collect();
    let grid = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_loupe_cells(bounds.origin, &cells, window),
    )
    .absolute()
    .left_0()
    .top_0()
    .size(px(LOUPE_INNER));
    let centre = LOUPE_INNER / 2.;
    let line = LOUPE_LINE;
    Some(
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .size(px(LOUPE_SIZE))
            .rounded(px(22.))
            .border_2()
            .border_color(gpui::black())
            .bg(gpui::hsla(0., 0., 0., 0.85))
            .overflow_hidden()
            .child(
                div()
                    .relative()
                    .size(px(LOUPE_INNER))
                    .overflow_hidden()
                    .child(grid)
                    // The vertical line stops at the horizontal one: where they
                    // cross the reference is only a shade darker than either.
                    .child(
                        div()
                            .absolute()
                            .left(px(centre))
                            .top_0()
                            .w(px(1.))
                            .h(px(centre))
                            .bg(line),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(centre))
                            .top(px(centre + 1.))
                            .w(px(1.))
                            .h(px(LOUPE_INNER - centre - 1.))
                            .bg(line),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(centre))
                            .top(px(centre))
                            .size(px(1.))
                            // Where the lines cross: 243 -> 195.
                            .bg(gpui::hsla(0., 0., 0., 0.058)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(centre))
                            .left_0()
                            .h(px(1.))
                            .w_full()
                            .bg(line),
                    )
                    .when_some(label, |inner, label| {
                        inner.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom(px(8.))
                                .flex()
                                .justify_center()
                                .child(pill(label)),
                        )
                    }),
            ),
    )
}

/// The colour of the pixel under `pointer` in `image` (a BGRA frame of the
/// display), as `#RRGGBB`.
pub fn pixel_hex(image: &RenderImage, pointer: (f32, f32), display: (f32, f32)) -> Option<String> {
    let size = image.size(0);
    let frame = (size.width.0 as u32, size.height.0 as u32);
    let (x, y) = pixel_under(pointer, display, frame);
    if x < 0 || y < 0 || x >= frame.0 as i64 || y >= frame.1 as i64 {
        return None;
    }
    let at = (y as usize * frame.0 as usize + x as usize) * 4;
    let bgra = image.as_bytes(0)?.get(at..at + 4)?;
    Some(format!("#{:02X}{:02X}{:02X}", bgra[2], bgra[1], bgra[0]))
}

/// The colour readout under the magnifier, or above it where the magnifier
/// sits at the bottom of the display.
pub fn loupe_hex(pointer: (f32, f32), display: (f32, f32), text: String) -> impl IntoElement {
    const GAP: f32 = 6.;
    let (x, y) = loupe_origin(pointer, display);
    let below = y + LOUPE_SIZE + GAP;
    let top = if below + READOUT_HEIGHT <= display.1 {
        below
    } else {
        (y - GAP - READOUT_HEIGHT).max(0.)
    };
    div()
        .absolute()
        .left(px(x))
        .top(px(top))
        .w(px(LOUPE_SIZE))
        .flex()
        .justify_center()
        .child(pill(text))
}

/// Outside the selection the screen goes to half brightness (243 -> 119 in
/// the reference). The countdown draws over the live screen, which the
/// system blends exactly as the reference: half black reads half.
pub fn countdown_dim() -> Hsla {
    gpui::hsla(0., 0., 0., 0.5)
}

/// Cap's countdown ring, centred in the area: a dark disc, a white arc that
/// empties as the timer runs, and the seconds left in the middle.
pub const RING_SIZE: f32 = 120.;
const RING_STROKE: f32 = 6.;
const RING_FILL: gpui::Rgba = gpui::Rgba {
    r: 20. / 255.,
    g: 20. / 255.,
    b: 24. / 255.,
    a: 0.78,
};
/// Between the ring and the key line under it.
const RING_KEYS_GAP: f32 = 14.;
/// The key line's height.
const RING_KEYS_HEIGHT: f32 = 28.;

/// Where the key line goes: under the ring, or above it where the ring sits
/// at the bottom of the display.
pub fn ring_keys_top(ring_top: f32, display_height: f32) -> f32 {
    let below = ring_top + RING_SIZE + RING_KEYS_GAP;
    if below + RING_KEYS_HEIGHT <= display_height {
        below
    } else {
        (ring_top - RING_KEYS_GAP - RING_KEYS_HEIGHT).max(0.)
    }
}

/// The ring's centre: the middle of the area, kept whole on the display.
pub fn ring_center(region: (f32, f32, f32, f32), display: (f32, f32)) -> (f32, f32) {
    let (x, y, width, height) = region;
    let half = RING_SIZE / 2.;
    (
        (x + width / 2.).clamp(half, (display.0 - half).max(half)),
        (y + height / 2.).clamp(half, (display.1 - half).max(half)),
    )
}

/// Between the area and a ring placed beside it.
const RING_BESIDE_GAP: f32 = 16.;

/// The ring's centre when it must leave the area clear: under the area,
/// else above it, right of it, left of it, whichever fits whole on the
/// display first. In the middle of the area when none does.
pub fn ring_center_beside(region: (f32, f32, f32, f32), display: (f32, f32)) -> (f32, f32) {
    let (x, y, width, height) = region;
    let half = RING_SIZE / 2.;
    let reach = RING_BESIDE_GAP + half;
    let middle = ring_center(region, display);
    let fits = |(cx, cy): &(f32, f32)| {
        *cx - half >= 0. && *cy - half >= 0. && *cx + half <= display.0 && *cy + half <= display.1
    };
    [
        (middle.0, y + height + reach),
        (middle.0, y - reach),
        (x + width + reach, middle.1),
        (x - reach, middle.1),
    ]
    .into_iter()
    .find(fits)
    .unwrap_or(middle)
}

/// How much of the countdown is left, from 1 at the start to 0 at the end:
/// the ring empties in one linear sweep.
pub fn countdown_left(seconds: u32, elapsed: Duration) -> f32 {
    let total = seconds.max(1) as f32;
    (1. - elapsed.as_secs_f32() / total).clamp(0., 1.)
}

/// The ring and its key line leave half a second before the capture, so
/// neither is in it.
pub fn ring_shown(seconds: u32, elapsed: Duration) -> bool {
    elapsed.as_secs_f32() < seconds as f32 - 0.5
}

/// Points on a circle about `center`, from twelve o'clock clockwise, as far
/// as `fraction` of the way round.
pub fn ring_arc(center: (f32, f32), radius: f32, fraction: f32) -> Vec<(f32, f32)> {
    let steps = 96;
    let sweep = std::f32::consts::TAU * fraction.clamp(0., 1.);
    (0..=steps)
        .map(|step| -std::f32::consts::FRAC_PI_2 + sweep * step as f32 / steps as f32)
        .map(|angle| (center.0 + radius * angle.cos(), center.1 + radius * angle.sin()))
        .collect()
}

fn stroke_points(
    points: &[(f32, f32)],
    color: impl Into<gpui::Background>,
    window: &mut gpui::Window,
) {
    if points.len() < 2 {
        return;
    }
    let mut builder = gpui::PathBuilder::stroke(px(RING_STROKE));
    builder.move_to(gpui::point(px(points[0].0), px(points[0].1)));
    for (x, y) in &points[1..] {
        builder.line_to(gpui::point(px(*x), px(*y)));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// The timer: everything outside the selection dimmed by half, Cap's
/// countdown ring in the middle of the area, and the keys under it.
pub fn countdown_view(
    region: (f32, f32, f32, f32),
    display: (f32, f32),
    seconds: u32,
    elapsed: Duration,
) -> impl IntoElement {
    let (x, y, width, height) = region;
    let dim = countdown_dim();
    let shown = ring_shown(seconds, elapsed);
    let center = ring_center(region, display);
    let top = center.1 - RING_SIZE / 2.;
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(display.0))
                .h(px(y.max(0.)))
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(y + height))
                .w(px(display.0))
                .h(px((display.1 - y - height).max(0.)))
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(y))
                .w(px(x.max(0.)))
                .h(px(height))
                .bg(dim),
        )
        .child(
            div()
                .absolute()
                .left(px(x + width))
                .top(px(y))
                .w(px((display.0 - x - width).max(0.)))
                .h(px(height))
                .bg(dim),
        )
        .when(shown, |view| {
            view.children(ring(center, seconds, elapsed)).child(
                div()
                    .absolute()
                    .left_0()
                    .w(px(display.0))
                    .top(px(ring_keys_top(top, display.1)))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .h(px(RING_KEYS_HEIGHT))
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .rounded(px(RING_KEYS_HEIGHT / 2.))
                            .bg(gpui::rgba(0x141416d1))
                            .text_size(px(12.))
                            .text_color(gpui::rgb(0xe4e4e7))
                            .whitespace_nowrap()
                            .child(tr::capture_overlay::timer::keys()),
                    ),
            )
        })
}

/// The ring alone, about `center`: the timer where nothing around it can be
/// see-through ([`Countdown::ring_only`]).
pub fn countdown_ring_view(
    center: (f32, f32),
    seconds: u32,
    elapsed: Duration,
) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .children(ring(center, seconds, elapsed))
}

/// The dark disc with the seconds left, and the arc that empties around it.
fn ring(center: (f32, f32), seconds: u32, elapsed: Duration) -> [gpui::AnyElement; 2] {
    let fraction = countdown_left(seconds, elapsed);
    let remaining = remaining_seconds(seconds, elapsed);
    let radius = RING_SIZE / 2. - RING_STROKE / 2. - 4.;
    [
        div()
            .absolute()
            .left(px(center.0 - RING_SIZE / 2.))
            .top(px(center.1 - RING_SIZE / 2.))
            .size(px(RING_SIZE))
            // Reached only where the overlay keeps taking clicks on its ring
            // (Wayland); elsewhere clicks go through it.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
                tracing::info!("self-timer cancelled from its ring");
                crate::app_windows::dismiss_target_overlays(cx);
            })
            .rounded_full()
            .bg(RING_FILL)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(46.))
            .font_weight(FontWeight::BOLD)
            .text_color(gpui::white())
            .child(remaining.max(1).to_string())
            .into_any_element(),
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                stroke_points(
                    &ring_arc(center, radius, 1.),
                    gpui::hsla(0., 0., 1., 0.25),
                    window,
                );
                if fraction > 0. {
                    stroke_points(&ring_arc(center, radius, fraction), gpui::white(), window);
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element(),
    ]
}
