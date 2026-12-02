//! All-In-One capture: one shortcut opens the screenshot area picker with a
//! floating mode bar (Area, Fullscreen, Window, Scrolling, Timer, Text,
//! Record) and a size pill (W x H and an aspect ratio) next to the selection.
//!
//! The picker itself is the ordinary Area overlay; the HUD is a layer the
//! overlay draws on top while an All-In-One session is open
//! (`target_overlay/all_in_one_hud.rs`). This module holds what does not need
//! the overlay: the session, the key map, the size and ratio math, the
//! remembered selection and the hooks other capture modes plug into.

use std::time::{Duration, Instant};

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{App, Global};
use serde_json::{Map, Value};

use crate::main_window::{Mode, TargetType};
use crate::target_overlay::{AreaRect, TargetSelect};

/// The hotkey's store name. No default binding.
pub const HOTKEY: &str = "allInOne";

const STORE: &str = "gpui_all_in_one";
const REMEMBER_KEY: &str = "rememberLastSelection";
const SELECTION_KEY: &str = "lastSelection";
const RATIO_KEY: &str = "aspectRatio";

/// The smallest side a typed size may take, in points.
pub const MIN_SIDE: f32 = 1.;
/// Typed sizes stop at five digits.
const MAX_DIGITS: usize = 5;

// ---------------------------------------------------------------------------
// Modes and keys
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudMode {
    Area,
    Fullscreen,
    Window,
    Scrolling,
    Timer,
    Text,
    Record,
}

impl HudMode {
    /// The mode bar, left to right. A divider sits before Text and Record.
    pub const BAR: [Self; 7] = [
        Self::Area,
        Self::Fullscreen,
        Self::Window,
        Self::Scrolling,
        Self::Timer,
        Self::Text,
        Self::Record,
    ];

    /// The single key shown in the button's hint.
    pub fn key_label(self) -> &'static str {
        match self {
            Self::Area => "A",
            Self::Fullscreen => "F",
            Self::Window => "W",
            Self::Scrolling => "S",
            Self::Timer => "T",
            Self::Text => "O",
            Self::Record => "R",
        }
    }

    /// The keys a hint names, which for Window is two.
    pub fn hint_keys(self) -> &'static str {
        match self {
            Self::Window => "Space/W",
            mode => mode.key_label(),
        }
    }

    pub fn divider_before(self) -> bool {
        matches!(self, Self::Text | Self::Record)
    }

    /// Modes another feature provides through [`register_hook`].
    pub fn uses_hook(self) -> bool {
        matches!(self, Self::Scrolling | Self::Timer | Self::Text)
    }
}

/// What a key press in the HUD asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudKey {
    Mode(HudMode),
    /// ⌘C (Ctrl+C off macOS): the selection to the clipboard.
    CopySelection,
    /// Return: capture the selection.
    Capture,
}

/// The HUD's key map. `secondary` is ⌘ on macOS and Ctrl elsewhere; `other`
/// is any other modifier held. Escape is left to the picker, which cancels a
/// drag first and then closes.
pub fn key_action(key: &str, secondary: bool, other: bool) -> Option<HudKey> {
    let key = key.to_ascii_lowercase();
    if secondary {
        return (!other && key == "c").then_some(HudKey::CopySelection);
    }
    if other {
        return None;
    }
    Some(match key.as_str() {
        "enter" => HudKey::Capture,
        "a" => HudKey::Mode(HudMode::Area),
        "f" => HudKey::Mode(HudMode::Fullscreen),
        "w" | "space" => HudKey::Mode(HudMode::Window),
        "s" => HudKey::Mode(HudMode::Scrolling),
        "t" => HudKey::Mode(HudMode::Timer),
        "o" => HudKey::Mode(HudMode::Text),
        "r" => HudKey::Mode(HudMode::Record),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Aspect ratios
// ---------------------------------------------------------------------------

/// The ratio menu, `None` first for a free selection, then the landscape
/// ratios from square up, then the portrait ones. 1.85 : 1 and 2.35 : 1 are
/// kept as hundredths.
pub const RATIOS: [Option<(u32, u32)>; 14] = [
    None,
    Some((1, 1)),
    Some((5, 4)),
    Some((4, 3)),
    Some((7, 5)),
    Some((3, 2)),
    Some((16, 10)),
    Some((16, 9)),
    Some((185, 100)),
    Some((235, 100)),
    Some((4, 5)),
    Some((3, 4)),
    Some((2, 3)),
    Some((9, 16)),
];

/// A ratio as the menu writes it: `16 : 9`, `1.85 : 1`, and the 1 : 1, 5 : 4
/// and 3 : 2 rows with their other name. `square` is the translated word.
pub fn ratio_text((width, height): (u32, u32), square: &str) -> String {
    let side = |value: u32| {
        if height == 100 {
            let text = format!("{:.2}", value as f32 / 100.);
            text.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            value.to_string()
        }
    };
    let base = format!("{} : {}", side(width), side(height));
    match (width, height) {
        (1, 1) => format!("{base} ({square})"),
        (5, 4) => format!("{base} (10 : 8)"),
        (3, 2) => format!("{base} (6 : 4)"),
        _ => base,
    }
}

pub fn ratio_value((width, height): (u32, u32)) -> f32 {
    width as f32 / height.max(1) as f32
}

/// `rect` brought to `ratio` around its centre: the width stays unless the
/// height would then leave the display, and the result is moved back onto
/// the display.
pub fn apply_ratio(rect: AreaRect, ratio: (u32, u32), display: (f32, f32)) -> AreaRect {
    let value = ratio_value(ratio);
    let (center_x, center_y) = (rect.x + rect.width / 2., rect.y + rect.height / 2.);
    let mut width = rect.width.min(display.0).max(MIN_SIDE);
    let mut height = width / value;
    if height > display.1 {
        height = display.1;
        width = height * value;
    }
    let (width, height) = (width.round().max(MIN_SIDE), height.round().max(MIN_SIDE));
    fit(
        AreaRect {
            x: center_x - width / 2.,
            y: center_y - height / 2.,
            width,
            height,
        },
        display,
    )
}

// ---------------------------------------------------------------------------
// Size fields
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeField {
    Width,
    Height,
}

impl SizeField {
    pub fn other(self) -> Self {
        match self {
            Self::Width => Self::Height,
            Self::Height => Self::Width,
        }
    }
}

/// A size typed into a field: whole points between [`MIN_SIDE`] and `max`.
pub fn clamp_side(value: f32, max: f32) -> f32 {
    if !value.is_finite() {
        return MIN_SIDE;
    }
    value.round().clamp(MIN_SIDE, max.max(MIN_SIDE))
}

/// The field being typed into, and what has been typed so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SizeEdit {
    pub field: SizeField,
    pub text: String,
    /// The first digit replaces the shown value, as a selected field would.
    pub replace: bool,
}

impl SizeEdit {
    pub fn new(field: SizeField, current: f32) -> Self {
        Self {
            field,
            text: format!("{}", current.round().max(0.) as u32),
            replace: true,
        }
    }

    pub fn push(&mut self, digit: char) {
        if !digit.is_ascii_digit() {
            return;
        }
        if self.replace {
            self.text.clear();
            self.replace = false;
        }
        if self.text.len() < MAX_DIGITS {
            self.text.push(digit);
        }
    }

    pub fn backspace(&mut self) {
        if self.replace {
            self.text.clear();
            self.replace = false;
        } else {
            self.text.pop();
        }
    }

    pub fn value(&self) -> Option<f32> {
        self.text
            .parse::<u32>()
            .ok()
            .filter(|value| *value > 0)
            .map(|value| value as f32)
    }
}

/// `rect` with one side set to `value`. A locked ratio moves the other side
/// with it; both sides stay on the display (a ratio shrinks both together),
/// the top-left corner stays put when it can, and the area is moved back onto
/// the display when it cannot.
pub fn resize(
    rect: AreaRect,
    field: SizeField,
    value: f32,
    ratio: Option<(u32, u32)>,
    display: (f32, f32),
) -> AreaRect {
    let (mut width, mut height) = (rect.width, rect.height);
    match field {
        SizeField::Width => width = clamp_side(value, display.0),
        SizeField::Height => height = clamp_side(value, display.1),
    }
    if let Some(ratio) = ratio {
        let value = ratio_value(ratio);
        match field {
            SizeField::Width => height = width / value,
            SizeField::Height => width = height * value,
        }
        let scale = (display.0 / width).min(display.1 / height).min(1.);
        width *= scale;
        height *= scale;
    }
    fit(
        AreaRect {
            x: rect.x,
            y: rect.y,
            width: clamp_side(width, display.0),
            height: clamp_side(height, display.1),
        },
        display,
    )
}

fn fit(rect: AreaRect, display: (f32, f32)) -> AreaRect {
    let width = rect.width.min(display.0);
    let height = rect.height.min(display.1);
    AreaRect {
        x: rect.x.clamp(0., (display.0 - width).max(0.)),
        y: rect.y.clamp(0., (display.1 - height).max(0.)),
        width,
        height,
    }
}

// ---------------------------------------------------------------------------
// Placement
// ---------------------------------------------------------------------------

/// Space between the selection and the HUD.
pub const SELECTION_GAP: f32 = 30.;
/// Space kept between the HUD and the edge of the work area.
pub const EDGE_MARGIN: f32 = 14.;

/// Where the HUD's top-left goes. 30 pt below the selection when there is room,
/// above it when not, inside its bottom edge when neither fits; centred on
/// the selection and kept inside the work area. With no selection it sits
/// centred near the bottom of the work area.
pub fn hud_position(selection: Option<AreaRect>, hud: (f32, f32), work: AreaRect) -> (f32, f32) {
    let left = work.x + EDGE_MARGIN;
    let right = (work.x + work.width - hud.0 - EDGE_MARGIN).max(left);
    let clamp_x = |x: f32| x.clamp(left, right);
    let bottom = work.y + work.height;
    let Some(selection) = selection else {
        return (
            clamp_x(work.x + (work.width - hud.0) / 2.),
            (bottom - hud.1 - EDGE_MARGIN * 4.).max(work.y),
        );
    };
    let x = clamp_x(selection.x + (selection.width - hud.0) / 2.);
    let below = selection.y + selection.height + SELECTION_GAP;
    let above = selection.y - SELECTION_GAP - hud.1;
    let y = if below + hud.1 <= bottom - EDGE_MARGIN {
        below
    } else if above >= work.y + EDGE_MARGIN {
        above
    } else {
        (selection.y + selection.height - hud.1 - EDGE_MARGIN)
            .min(bottom - hud.1 - EDGE_MARGIN)
            .max(work.y)
    };
    (x, y)
}

/// The size pill's fullscreen toggle: a selection that is not the whole
/// display grows to it, remembering where it was; the whole display goes
/// back to that. Returns the new selection and what to remember.
pub fn toggle_fullscreen(
    selection: Option<AreaRect>,
    before: Option<AreaRect>,
    display: (f32, f32),
) -> (AreaRect, Option<AreaRect>) {
    let full = AreaRect {
        x: 0.,
        y: 0.,
        width: display.0,
        height: display.1,
    };
    match (selection, before) {
        (Some(selection), Some(before)) if selection == full => (before, None),
        (selection, _) => (full, selection.filter(|selection| *selection != full)),
    }
}

// ---------------------------------------------------------------------------
// Remembered selection and ratio
// ---------------------------------------------------------------------------

/// The last selection All-In-One acted on, and the display it was on.
#[derive(Clone, Debug, PartialEq)]
pub struct RememberedArea {
    pub screen_id: String,
    pub screen_uuid: Option<String>,
    pub bounds: AreaRect,
}

fn remember_in(section: &Map<String, Value>) -> bool {
    section
        .get(REMEMBER_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn remembered_in(section: &Map<String, Value>) -> Option<RememberedArea> {
    if !remember_in(section) {
        return None;
    }
    let saved = section.get(SELECTION_KEY)?.as_object()?;
    let number = |key: &str| {
        saved
            .get(key)?
            .as_f64()
            .map(|value| value as f32)
            .filter(|value| value.is_finite())
    };
    let bounds = AreaRect {
        x: number("x")?,
        y: number("y")?,
        width: number("width")?,
        height: number("height")?,
    };
    (bounds.width >= MIN_SIDE && bounds.height >= MIN_SIDE).then(|| RememberedArea {
        screen_id: saved
            .get("screenId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        screen_uuid: saved
            .get("screenUuid")
            .and_then(Value::as_str)
            .map(str::to_string),
        bounds,
    })
}

fn write_remembered(section: &mut Map<String, Value>, area: &RememberedArea) -> bool {
    if !remember_in(section) {
        return false;
    }
    let mut saved = serde_json::json!({
        "screenId": area.screen_id,
        "x": area.bounds.x,
        "y": area.bounds.y,
        "width": area.bounds.width,
        "height": area.bounds.height,
    });
    if let Some(uuid) = &area.screen_uuid {
        saved["screenUuid"] = uuid.clone().into();
    }
    section.insert(SELECTION_KEY.into(), saved);
    true
}

fn write_remember(section: &mut Map<String, Value>, enabled: bool) -> bool {
    section.insert(REMEMBER_KEY.into(), enabled.into());
    if !enabled {
        section.remove(SELECTION_KEY);
    }
    true
}

fn ratio_in(section: &Map<String, Value>) -> Option<(u32, u32)> {
    let [width, height] = section.get(RATIO_KEY)?.as_array()?.as_slice() else {
        return None;
    };
    let ratio = (width.as_u64()? as u32, height.as_u64()? as u32);
    RATIOS.contains(&Some(ratio)).then_some(ratio)
}

fn write_ratio(section: &mut Map<String, Value>, ratio: Option<(u32, u32)>) -> bool {
    section.insert(
        RATIO_KEY.into(),
        ratio.map_or(Value::Null, |(width, height)| {
            serde_json::json!([width, height])
        }),
    );
    true
}

/// Settings > Shortcuts > All-In-One > "Remember last selection". On unless
/// turned off.
pub fn remember_last_selection() -> bool {
    remember_in(&crate::store::store_section(STORE))
}

/// Turning it off forgets the saved selection too.
pub fn set_remember_last_selection(enabled: bool) {
    crate::store::update_store_section(STORE, |section| write_remember(section, enabled));
}

pub fn last_selection() -> Option<RememberedArea> {
    remembered_in(&crate::store::store_section(STORE))
}

pub fn save_selection(area: &RememberedArea) {
    crate::store::update_store_section(STORE, |section| write_remembered(section, area));
}

pub fn stored_ratio() -> Option<(u32, u32)> {
    ratio_in(&crate::store::store_section(STORE))
}

pub fn store_ratio(ratio: Option<(u32, u32)>) {
    crate::store::update_store_section(STORE, |section| write_ratio(section, ratio));
}

// ---------------------------------------------------------------------------
// Hooks for the modes other features provide
// ---------------------------------------------------------------------------

/// Starts a capture mode on `target`: the selected area when there is one,
/// otherwise the display the HUD is on. The picker overlays are still up when
/// it runs; the hook closes them the way its capture needs (taking a
/// screenshot closes them itself).
pub type CaptureHook = fn(ScreenCaptureTarget, &mut App);

#[derive(Default)]
struct Hooks {
    scrolling: Option<CaptureHook>,
    timer: Option<CaptureHook>,
    text: Option<CaptureHook>,
}

impl Global for Hooks {}

/// Scrolling capture, the self-timer and text capture register their entry
/// point here. Until one does, its button shows as not available yet.
#[allow(dead_code)]
pub fn register_hook(mode: HudMode, hook: CaptureHook, cx: &mut App) {
    let hooks = cx.default_global::<Hooks>();
    match mode {
        HudMode::Scrolling => hooks.scrolling = Some(hook),
        HudMode::Timer => hooks.timer = Some(hook),
        HudMode::Text => hooks.text = Some(hook),
        _ => tracing::warn!(?mode, "All-In-One mode has no hook slot"),
    }
}

pub fn hook(mode: HudMode, cx: &App) -> Option<CaptureHook> {
    let hooks = cx.try_global::<Hooks>()?;
    match mode {
        HudMode::Scrolling => hooks.scrolling,
        HudMode::Timer => hooks.timer,
        HudMode::Text => hooks.text,
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------------

/// How long an opening session waits for the overlays before it lapses, so
/// a picker that never opened cannot turn a later Screenshot Area into one.
const OPENING_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Closed,
    Opening(Instant),
    Open,
}

/// Whether the picker is showing the HUD.
struct Session {
    phase: Phase,
    _observer: Option<gpui::Subscription>,
}

impl Global for Session {}

/// Where the session goes when the picker changes: it opens once the picker
/// shows a screenshot area, and ends when the picker closes or moves to
/// anything else.
fn next_phase(phase: Phase, area_screenshot: bool, now: Instant) -> Phase {
    match phase {
        Phase::Opening(_) if area_screenshot => Phase::Open,
        Phase::Opening(at) if now.duration_since(at) > OPENING_GRACE => Phase::Closed,
        Phase::Open if !area_screenshot => Phase::Closed,
        phase => phase,
    }
}

fn picker_shows_area_screenshot(cx: &App) -> bool {
    let select = TargetSelect::global(cx).read(cx);
    select.mode == Some(TargetType::Area) && select.recording_mode == Mode::Screenshot
}

/// True while the picker's area overlays should draw the HUD.
pub fn active(cx: &App) -> bool {
    cx.try_global::<Session>().is_some_and(|session| match session.phase {
        Phase::Open => true,
        Phase::Opening(at) => at.elapsed() <= OPENING_GRACE,
        Phase::Closed => false,
    })
}

/// End the session without touching the picker: a mode handed off to
/// another picker or capture.
pub fn end(cx: &mut App) {
    if cx.has_global::<Session>() {
        cx.global_mut::<Session>().phase = Phase::Closed;
    }
}

/// The All-In-One shortcut and tray item: open the screenshot area picker
/// with the HUD. Pressed again while the HUD is up, it closes it.
pub fn open(cx: &mut App) {
    if crate::session::RecordingSession::global(cx).read(cx).phase
        != crate::session::Phase::Idle
    {
        tracing::info!("All-In-One ignored while a recording runs");
        return;
    }
    if active(cx) && picker_shows_area_screenshot(cx) {
        crate::app_windows::dismiss_target_overlays(cx);
        return;
    }
    if cx.try_global::<Session>().is_none() {
        let select = TargetSelect::global(cx);
        let observer = cx.observe(&select, |_, cx| {
            let area_screenshot = picker_shows_area_screenshot(cx);
            let session = cx.global_mut::<Session>();
            session.phase = next_phase(session.phase, area_screenshot, Instant::now());
        });
        cx.set_global(Session {
            phase: Phase::Closed,
            _observer: Some(observer),
        });
    }
    cx.global_mut::<Session>().phase = Phase::Opening(Instant::now());
    tracing::info!("All-In-One opened");
    crate::app_windows::arm_screenshot_picker(TargetType::Area, cx);
    #[cfg(target_os = "macos")]
    take_keyboard(cx);
}

/// The single keys need the keyboard as soon as the HUD shows. A macOS picker
/// overlay is a non-activating panel that only becomes key when clicked, so
/// the one on the cursor's display is made key once it is on screen. The app
/// in front stays active. Windows and Linux already activate that overlay.
#[cfg(target_os = "macos")]
fn take_keyboard(cx: &mut App) {
    cx.spawn(async move |cx| {
        for _ in 0..40 {
            cx.background_executor()
                .timer(Duration::from_millis(25))
                .await;
            let native = cx.update(|cx| {
                if !active(cx) {
                    return Err(());
                }
                let cursor = scap_targets::Display::get_containing_cursor().map(|d| d.id());
                let overlays = &cx.global::<crate::app_windows::AppWindows>().overlays;
                let handle = overlays
                    .iter()
                    .find(|(id, _)| Some(id) == cursor.as_ref())
                    .or_else(|| overlays.first())
                    .map(|(_, handle)| *handle);
                Ok(handle.and_then(|handle| {
                    handle
                        .update(cx, |_, window, _| {
                            crate::platform::window_is_visible(window)
                                .then(|| crate::platform::native_window(window))
                                .flatten()
                        })
                        .ok()
                        .flatten()
                }))
            });
            match native {
                Err(()) => return,
                Ok(Some(native)) => {
                    // Outside any gpui borrow: ordering a window re-enters
                    // gpui's window callbacks.
                    crate::platform::show_native(&native);
                    return;
                }
                Ok(None) => {}
            }
        }
        tracing::warn!("All-In-One overlay never came on screen to take the keyboard");
    })
    .detach();
}

/// ⌘C in the HUD: the selection goes to the clipboard and nowhere else, so
/// it skips the library and the after-capture choice. The Wayland portal
/// captures only through the screenshot flow's permission step, so there it
/// does nothing.
pub fn copy_to_clipboard(target: ScreenCaptureTarget, cx: &mut App) {
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal() {
        tracing::info!("All-In-One copy is not available on Wayland");
        return;
    }
    let settle = crate::app_windows::prepare_for_screenshot_capture(cx);
    let path = std::env::temp_dir().join(format!("cap-all-in-one-{}.png", std::process::id()));
    let written = path.clone();
    let task = gpui_tokio::Tokio::spawn_result(cx, async move {
        if settle {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let image = cap_recording::screenshot::capture_screenshot(target).await?;
        tokio::task::spawn_blocking(move || {
            image
                .save_with_format(&written, image::ImageFormat::Png)
                .map_err(anyhow::Error::from)
        })
        .await??;
        anyhow::Ok(())
    });
    cx.spawn(async move |cx| {
        match task.await {
            Ok(()) => {
                crate::app_sounds::AppSound::Notification.play();
                let copied = cx.update(|cx| crate::platform::copy_image_to_clipboard(path.clone(), cx));
                if let Err(error) = copied.await {
                    tracing::error!("copying the selection to the clipboard failed: {error}");
                }
            }
            Err(error) => tracing::error!("capturing the selection to copy failed: {error:#}"),
        }
        std::fs::remove_file(&path).ok();
        cx.update(|cx| {
            // As a copy-only screenshot does: the main window comes back only
            // if it was on screen before the picker hid it.
            let windows = cx.global_mut::<crate::app_windows::AppWindows>();
            let hidden = std::mem::take(&mut windows.main_hidden_for_picker);
            let was_visible = std::mem::take(&mut windows.main_visible_before_picker);
            let idle = crate::session::RecordingSession::global(cx).read(cx).phase
                == crate::session::Phase::Idle;
            if hidden && was_visible && idle {
                crate::app_windows::show_main_window(cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> AreaRect {
        AreaRect {
            x,
            y,
            width,
            height,
        }
    }

    const DISPLAY: (f32, f32) = (1440., 900.);

    #[test]
    fn single_keys_pick_their_modes() {
        let cases = [
            ("a", HudMode::Area),
            ("f", HudMode::Fullscreen),
            ("w", HudMode::Window),
            ("space", HudMode::Window),
            ("s", HudMode::Scrolling),
            ("t", HudMode::Timer),
            ("o", HudMode::Text),
            ("r", HudMode::Record),
            ("A", HudMode::Area),
        ];
        for (key, mode) in cases {
            assert_eq!(key_action(key, false, false), Some(HudKey::Mode(mode)), "{key}");
        }
        assert_eq!(key_action("enter", false, false), Some(HudKey::Capture));
        assert_eq!(key_action("c", true, false), Some(HudKey::CopySelection));
    }

    #[test]
    fn modified_and_unknown_keys_do_nothing() {
        assert_eq!(key_action("a", true, false), None);
        assert_eq!(key_action("a", false, true), None);
        assert_eq!(key_action("c", true, true), None);
        assert_eq!(key_action("c", false, false), None);
        assert_eq!(key_action("escape", false, false), None);
        assert_eq!(key_action("1", false, false), None);
        assert_eq!(key_action("left", false, false), None);
    }

    #[test]
    fn every_bar_key_maps_back_to_its_button() {
        for mode in HudMode::BAR {
            let key = mode.key_label().to_ascii_lowercase();
            assert_eq!(key_action(&key, false, false), Some(HudKey::Mode(mode)));
        }
    }

    #[test]
    fn ratio_menu_lists_freeform_and_the_presets_once() {
        assert_eq!(RATIOS[0], None);
        let labels: Vec<String> = RATIOS
            .iter()
            .flatten()
            .map(|ratio| ratio_text(*ratio, "Square"))
            .collect();
        assert_eq!(
            labels,
            [
                "1 : 1 (Square)",
                "5 : 4 (10 : 8)",
                "4 : 3",
                "7 : 5",
                "3 : 2 (6 : 4)",
                "16 : 10",
                "16 : 9",
                "1.85 : 1",
                "2.35 : 1",
                "4 : 5",
                "3 : 4",
                "2 : 3",
                "9 : 16",
            ]
        );
        for ratio in RATIOS.iter().flatten() {
            assert_eq!(RATIOS.iter().filter(|r| **r == Some(*ratio)).count(), 1);
        }
        assert!((ratio_value((185, 100)) - 1.85).abs() < 1e-6);
    }

    #[test]
    fn window_hints_name_both_keys() {
        assert_eq!(HudMode::Window.hint_keys(), "Space/W");
        assert_eq!(HudMode::Timer.hint_keys(), "T");
    }

    #[test]
    fn the_fullscreen_toggle_grows_then_goes_back() {
        let area = rect(100., 100., 600., 400.);
        let (full, before) = toggle_fullscreen(Some(area), None, DISPLAY);
        assert_eq!(full, rect(0., 0., 1440., 900.));
        assert_eq!(before, Some(area));
        let (back, before) = toggle_fullscreen(Some(full), before, DISPLAY);
        assert_eq!((back, before), (area, None));
        // Already whole, with nothing to go back to: it stays whole.
        assert_eq!(toggle_fullscreen(Some(full), None, DISPLAY), (full, None));
        assert_eq!(toggle_fullscreen(None, None, DISPLAY), (full, None));
    }

    #[test]
    fn a_ratio_keeps_the_width_and_the_centre() {
        let area = rect(100., 100., 640., 300.);
        let shaped = apply_ratio(area, (16, 9), DISPLAY);
        assert_eq!(shaped.width, 640.);
        assert_eq!(shaped.height, 360.);
        assert_eq!(shaped.x + shaped.width / 2., 420.);
        assert_eq!(shaped.y + shaped.height / 2., 250.);
    }

    #[test]
    fn a_tall_ratio_that_would_leave_the_display_shrinks_to_fit() {
        let shaped = apply_ratio(rect(0., 0., 1200., 200.), (9, 16), DISPLAY);
        assert_eq!(shaped.height, 900.);
        assert!((shaped.width - 506.).abs() <= 1.);
        assert!(shaped.x >= 0. && shaped.x + shaped.width <= DISPLAY.0);
        assert_eq!(shaped.y, 0.);
    }

    #[test]
    fn every_ratio_lands_on_the_display_at_its_ratio() {
        for ratio in RATIOS.iter().flatten() {
            for area in [
                rect(0., 0., 100., 100.),
                rect(1300., 800., 140., 100.),
                rect(0., 0., 1440., 900.),
            ] {
                let shaped = apply_ratio(area, *ratio, DISPLAY);
                assert!(shaped.x >= 0. && shaped.y >= 0.);
                assert!(shaped.x + shaped.width <= DISPLAY.0 + 0.01);
                assert!(shaped.y + shaped.height <= DISPLAY.1 + 0.01);
                let got = shaped.width / shaped.height;
                assert!(
                    (got - ratio_value(*ratio)).abs() / ratio_value(*ratio) < 0.02,
                    "{ratio:?} {area:?} -> {shaped:?}"
                );
            }
        }
    }

    #[test]
    fn typed_sizes_clamp_to_the_display_and_one_point() {
        assert_eq!(clamp_side(0., 1440.), 1.);
        assert_eq!(clamp_side(-20., 1440.), 1.);
        assert_eq!(clamp_side(99999., 1440.), 1440.);
        assert_eq!(clamp_side(607.6, 1440.), 608.);
        assert_eq!(clamp_side(f32::NAN, 1440.), 1.);
    }

    #[test]
    fn a_typed_width_keeps_the_corner_and_moves_back_on_screen() {
        let area = rect(1000., 100., 200., 200.);
        let wider = resize(area, SizeField::Width, 608., None, DISPLAY);
        assert_eq!(wider, rect(832., 100., 608., 200.));
        let narrower = resize(area, SizeField::Width, 100., None, DISPLAY);
        assert_eq!(narrower, rect(1000., 100., 100., 200.));
        let huge = resize(area, SizeField::Height, 5000., None, DISPLAY);
        assert_eq!(huge, rect(1000., 0., 200., 900.));
    }

    #[test]
    fn a_locked_ratio_moves_the_other_side() {
        let area = rect(0., 0., 400., 300.);
        assert_eq!(
            resize(area, SizeField::Width, 800., Some((4, 3)), DISPLAY),
            rect(0., 0., 800., 600.)
        );
        assert_eq!(
            resize(area, SizeField::Height, 90., Some((16, 9)), DISPLAY),
            rect(0., 0., 160., 90.)
        );
        // 2000 wide at 16:9 is too tall and too wide: both shrink together.
        let fitted = resize(area, SizeField::Width, 2000., Some((16, 9)), DISPLAY);
        assert_eq!(fitted.width, 1440.);
        assert_eq!(fitted.height, 810.);
    }

    #[test]
    fn size_edits_replace_then_append_and_stop_at_five_digits() {
        let mut edit = SizeEdit::new(SizeField::Width, 608.4);
        assert_eq!(edit.text, "608");
        edit.push('1');
        assert_eq!(edit.text, "1");
        for digit in "234567".chars() {
            edit.push(digit);
        }
        assert_eq!(edit.text, "12345");
        edit.push('x');
        edit.backspace();
        assert_eq!(edit.value(), Some(1234.));
        let mut cleared = SizeEdit::new(SizeField::Height, 10.);
        cleared.backspace();
        assert_eq!(cleared.value(), None);
        cleared.push('0');
        assert_eq!(cleared.value(), None);
    }

    #[test]
    fn the_hud_goes_below_then_above_then_inside_the_selection() {
        let work = rect(0., 25., 1440., 800.);
        let hud = (800., 64.);
        let (x, y) = hud_position(Some(rect(320., 100., 800., 300.)), hud, work);
        assert_eq!((x, y), (320., 430.));
        let (_, y) = hud_position(Some(rect(320., 500., 800., 300.)), hud, work);
        assert_eq!(y, 500. - 30. - 64.);
        let (_, y) = hud_position(Some(rect(0., 25., 1440., 800.)), hud, work);
        assert_eq!(y, 825. - 64. - EDGE_MARGIN);
    }

    #[test]
    fn the_hud_stays_inside_the_work_area_horizontally() {
        let work = rect(0., 0., 1440., 900.);
        let (x, _) = hud_position(Some(rect(0., 100., 40., 40.)), (800., 64.), work);
        assert_eq!(x, EDGE_MARGIN);
        let (x, _) = hud_position(Some(rect(1400., 100., 40., 40.)), (800., 64.), work);
        assert_eq!(x, 1440. - 800. - EDGE_MARGIN);
        let (x, y) = hud_position(None, (800., 64.), work);
        assert_eq!(x, 320.);
        assert!(y + 64. <= 900. && y > 700.);
    }

    #[test]
    fn the_last_selection_round_trips_and_is_on_by_default() {
        let mut section = Map::new();
        assert!(remember_in(&section));
        assert_eq!(remembered_in(&section), None);
        let area = RememberedArea {
            screen_id: "1".into(),
            screen_uuid: Some("ABC".into()),
            bounds: rect(10., 20., 608., 455.),
        };
        assert!(write_remembered(&mut section, &area));
        assert_eq!(remembered_in(&section), Some(area.clone()));
        let without_uuid = RememberedArea {
            screen_uuid: None,
            ..area
        };
        write_remembered(&mut section, &without_uuid);
        assert_eq!(remembered_in(&section), Some(without_uuid));
    }

    #[test]
    fn turning_remember_off_forgets_and_stops_saving() {
        let mut section = Map::new();
        let area = RememberedArea {
            screen_id: "1".into(),
            screen_uuid: None,
            bounds: rect(0., 0., 100., 100.),
        };
        write_remembered(&mut section, &area);
        write_remember(&mut section, false);
        assert!(!section.contains_key(SELECTION_KEY));
        assert!(!write_remembered(&mut section, &area));
        assert_eq!(remembered_in(&section), None);
        write_remember(&mut section, true);
        write_remembered(&mut section, &area);
        assert_eq!(remembered_in(&section), Some(area));
    }

    #[test]
    fn a_damaged_saved_selection_is_ignored() {
        for saved in [
            serde_json::json!({ "screenId": "1", "x": 0, "y": 0, "width": 0, "height": 10 }),
            serde_json::json!({ "screenId": "1", "x": 0, "y": 0, "width": 10 }),
            serde_json::json!("nope"),
        ] {
            let mut section = Map::new();
            section.insert(SELECTION_KEY.into(), saved);
            assert_eq!(remembered_in(&section), None);
        }
    }

    #[test]
    fn the_ratio_round_trips_and_unknown_ratios_read_as_freeform() {
        let mut section = Map::new();
        assert_eq!(ratio_in(&section), None);
        write_ratio(&mut section, Some((5, 4)));
        assert_eq!(ratio_in(&section), Some((5, 4)));
        write_ratio(&mut section, None);
        assert_eq!(ratio_in(&section), None);
        section.insert(RATIO_KEY.into(), serde_json::json!([7, 3]));
        assert_eq!(ratio_in(&section), None);
    }

    #[test]
    fn a_session_opens_on_the_area_picker_and_ends_when_it_leaves() {
        let start = Instant::now();
        let opening = Phase::Opening(start);
        assert_eq!(next_phase(opening, false, start), opening);
        assert_eq!(next_phase(opening, true, start), Phase::Open);
        assert_eq!(next_phase(Phase::Open, true, start), Phase::Open);
        assert_eq!(next_phase(Phase::Open, false, start), Phase::Closed);
        assert_eq!(next_phase(Phase::Closed, true, start), Phase::Closed);
        let late = start + OPENING_GRACE + Duration::from_millis(1);
        assert_eq!(next_phase(opening, false, late), Phase::Closed);
    }
}
