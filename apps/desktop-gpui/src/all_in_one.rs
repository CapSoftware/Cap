use std::time::{Duration, Instant};

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{App, Global};
use serde_json::{Map, Value};

use crate::i18n::tr;
use crate::main_window::{Mode, TargetType};
use crate::target_overlay::{AreaRect, TargetSelect};
use scap_targets::DisplayId;

pub const HOTKEY: &str = "allInOne";

const STORE: &str = "gpui_all_in_one";
const REMEMBER_KEY: &str = "rememberLastSelection";
const SELECTION_KEY: &str = "lastSelection";
const RATIO_KEY: &str = "aspectRatio";
const HELP_KEY: &str = "helpShown";
const HELP_OPENS: u64 = 3;

pub const MIN_SIDE: f32 = crate::capture_overlay::MIN_CAPTURE_SIZE;
const MAX_DIGITS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudMode {
    Area,
    Fullscreen,
    Window,
    Scrolling,
    Timer,
    Text,
}

pub const CAPTURE_MODES: [Mode; 3] = [Mode::Screenshot, Mode::Studio, Mode::Instant];

impl HudMode {
    pub const BAR: [Self; 6] = [
        Self::Area,
        Self::Fullscreen,
        Self::Window,
        Self::Scrolling,
        Self::Timer,
        Self::Text,
    ];

    pub fn bar(capture: Mode) -> impl Iterator<Item = Self> {
        Self::BAR
            .into_iter()
            .filter(move |mode| mode.shown_in(capture))
    }

    pub fn shown_in(self, capture: Mode) -> bool {
        capture == Mode::Screenshot || !self.uses_hook()
    }

    pub fn key_label(self) -> &'static str {
        match self {
            Self::Area => "A",
            Self::Fullscreen => "F",
            Self::Window => "W",
            Self::Scrolling => "S",
            Self::Timer => "T",
            Self::Text => "O",
        }
    }

    pub fn hint_keys(self) -> &'static str {
        match self {
            Self::Window => "Space/W",
            mode => mode.key_label(),
        }
    }

    pub fn divider_before(self) -> bool {
        self == Self::Text
    }

    pub fn needs_area(self) -> bool {
        matches!(self, Self::Area | Self::Scrolling)
    }

    pub fn uses_hook(self) -> bool {
        matches!(self, Self::Scrolling | Self::Timer | Self::Text)
    }

    pub fn look(self, enabled: bool, has_area: bool) -> ModeLook {
        if self == Self::Area {
            return ModeLook::Current;
        }
        if enabled && (!self.needs_area() || has_area) {
            ModeLook::Ready
        } else {
            ModeLook::Unavailable
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Screenshot,
    Record,
    WindowPicker,
    HandOff,
}

pub fn pick(mode: HudMode, capture: Mode) -> Option<Pick> {
    if !mode.shown_in(capture) {
        return None;
    }
    Some(match mode {
        HudMode::Window => Pick::WindowPicker,
        HudMode::Scrolling | HudMode::Timer | HudMode::Text => Pick::HandOff,
        HudMode::Area | HudMode::Fullscreen => window_click(capture),
    })
}

pub fn window_click(capture: Mode) -> Pick {
    if capture == Mode::Screenshot {
        Pick::Screenshot
    } else {
        Pick::Record
    }
}

pub fn record_target_available(
    target: &ScreenCaptureTarget,
    window_exists: impl FnOnce(&scap_targets::WindowId) -> bool,
) -> bool {
    match target {
        ScreenCaptureTarget::Window { id } => window_exists(id),
        _ => true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudDevice {
    Camera,
    Microphone,
}

impl HudDevice {
    pub const ALL: [Self; 2] = [Self::Camera, Self::Microphone];

    pub fn bar(capture: Mode) -> &'static [Self] {
        if capture == Mode::Screenshot {
            &[]
        } else {
            &Self::ALL
        }
    }

    pub fn is_camera(self) -> bool {
        self == Self::Camera
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudEscape {
    DeviceMenu,
    RatioMenu,
    SizeEdit,
    Picker,
}

pub fn hud_escape(device_menu: bool, ratio_menu: bool, editing: bool) -> HudEscape {
    if device_menu {
        HudEscape::DeviceMenu
    } else if ratio_menu {
        HudEscape::RatioMenu
    } else if editing {
        HudEscape::SizeEdit
    } else {
        HudEscape::Picker
    }
}

pub fn too_small_to_record(capture: Mode, selection: Option<(f32, f32)>, min: f32) -> bool {
    capture != Mode::Screenshot
        && selection.is_some_and(|(width, height)| width < min || height < min)
}

pub const BUTTON_WIDTH: f32 = 64.;
pub const DIVIDER_WIDTH: f32 = 2.;
pub const PILL_PADDING: f32 = 3.;
pub const MODE_SEGMENT_WIDTH: f32 = 72.;
pub const MODE_PICKER_INSET: f32 = 2.;
pub const MODE_PICKER_WIDTH: f32 =
    MODE_SEGMENT_WIDTH * CAPTURE_MODES.len() as f32 + MODE_PICKER_INSET * 2.;
pub const SIZE_SECTION_WIDTH: f32 = 212.;
const CAPTURE_WIDTH: f32 = 108.;
const RECORD_WIDTH: f32 = 140.;

pub fn modes_width(capture: Mode) -> f32 {
    let devices = HudDevice::bar(capture).len();
    let buttons = HudMode::bar(capture).count() + devices;
    let dividers = HudMode::bar(capture)
        .filter(|mode| mode.divider_before())
        .count();
    let dividers = dividers + usize::from(devices > 0) + 1;
    let fixed = PILL_PADDING * 2. + MODE_PICKER_WIDTH;
    fixed + DIVIDER_WIDTH * dividers as f32 + BUTTON_WIDTH * buttons as f32
}

pub fn primary_width(capture: Mode) -> f32 {
    if capture == Mode::Screenshot {
        CAPTURE_WIDTH
    } else {
        RECORD_WIDTH
    }
}

pub fn controls_width(capture: Mode) -> f32 {
    DIVIDER_WIDTH + SIZE_SECTION_WIDTH + DIVIDER_WIDTH + primary_width(capture)
}

pub fn full_width(capture: Mode) -> f32 {
    modes_width(capture) + controls_width(capture)
}

pub fn controls_pill_width(capture: Mode) -> f32 {
    controls_width(capture) - DIVIDER_WIDTH + PILL_PADDING * 2.
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudLayout {
    pub stacked: bool,
    pub size: (f32, f32),
    /// Placed as the widest mode's box and drawn from its left edge, so
    /// switching modes leaves the mode picker under the pointer.
    pub frame: (f32, f32),
}

fn stacked_width(capture: Mode) -> f32 {
    modes_width(capture).max(controls_pill_width(capture))
}

fn widest(width: fn(Mode) -> f32) -> f32 {
    CAPTURE_MODES.into_iter().map(width).fold(0., f32::max)
}

pub fn hud_layout(
    capture: Mode,
    selected: bool,
    work_width: f32,
    pill_height: f32,
    pill_gap: f32,
) -> HudLayout {
    let stacked = hud_stacks(work_width, widest(full_width));
    let (width, height): (fn(Mode) -> f32, f32) = match (stacked, selected) {
        (true, true) => (stacked_width, pill_height * 2. + pill_gap),
        (false, true) => (full_width, pill_height),
        (_, false) => (modes_width, pill_height),
    };
    HudLayout {
        stacked,
        size: (width(capture), height),
        frame: (widest(width), height),
    }
}

/// How a mode button draws. The bar only shows while the area picker runs,
/// so Area is the current mode whether or not an area is drawn yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeLook {
    Current,
    Ready,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudKey {
    Mode(HudMode),
    CopySelection,
    Capture,
}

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
        _ => return None,
    })
}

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

pub fn apply_ratio(rect: AreaRect, ratio: (u32, u32), display: (f32, f32)) -> AreaRect {
    let value = ratio_value(ratio);
    let (center_x, center_y) = (rect.x + rect.width / 2., rect.y + rect.height / 2.);
    let (mut width, mut height) = at_least_min(
        rect.height.min(display.1) * value,
        rect.height.min(display.1),
    );
    if width > display.0 {
        width = display.0;
        height = width / value;
    }
    let (width, height) = (width.round().max(MIN_SIDE), height.round().max(MIN_SIDE));
    let fitted = fit(
        AreaRect {
            x: center_x - width / 2.,
            y: center_y - height / 2.,
            width,
            height,
        },
        display,
    );
    AreaRect {
        x: fitted.x.round(),
        y: fitted.y.round(),
        ..fitted
    }
}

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

pub fn clamp_side(value: f32, max: f32) -> f32 {
    if !value.is_finite() {
        return MIN_SIDE;
    }
    value.round().clamp(MIN_SIDE, max.max(MIN_SIDE))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SizeEdit {
    pub field: SizeField,
    pub text: String,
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
        (width, height) = at_least_min(width, height);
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

fn at_least_min(width: f32, height: f32) -> (f32, f32) {
    let grow = (MIN_SIDE / width.min(height).max(f32::EPSILON)).max(1.);
    (width * grow, height * grow)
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

pub const HANDLE_ARM: f32 = 20.;
pub const HANDLE_THICKNESS: f32 = 6.;

/// The selection's handle bars as (x, y, width, height), outline included:
/// an L of two arms at each corner and a bar at each edge's middle, all
/// centred on the edge. Edge bars need room clear of the corner arms.
pub fn handle_bars(rect: AreaRect) -> Vec<(f32, f32, f32, f32)> {
    let half = HANDLE_THICKNESS / 2.;
    let (left, top) = (rect.x - half, rect.y - half);
    let (right, bottom) = (rect.x + rect.width - half, rect.y + rect.height - half);
    let mut bars = Vec::with_capacity(12);
    for (corner_x, corner_y, east, south) in [
        (left, top, false, false),
        (right, top, true, false),
        (left, bottom, false, true),
        (right, bottom, true, true),
    ] {
        let arm_x = if east {
            right + HANDLE_THICKNESS - HANDLE_ARM
        } else {
            left
        };
        let arm_y = if south {
            bottom + HANDLE_THICKNESS - HANDLE_ARM
        } else {
            top
        };
        bars.push((arm_x, corner_y, HANDLE_ARM, HANDLE_THICKNESS));
        bars.push((corner_x, arm_y, HANDLE_THICKNESS, HANDLE_ARM));
    }
    let mid_x = rect.x + (rect.width - HANDLE_ARM) / 2.;
    let mid_y = rect.y + (rect.height - HANDLE_ARM) / 2.;
    if rect.width >= HANDLE_ARM * 3. {
        bars.push((mid_x, top, HANDLE_ARM, HANDLE_THICKNESS));
        bars.push((mid_x, bottom, HANDLE_ARM, HANDLE_THICKNESS));
    }
    if rect.height >= HANDLE_ARM * 3. {
        bars.push((left, mid_y, HANDLE_THICKNESS, HANDLE_ARM));
        bars.push((right, mid_y, HANDLE_THICKNESS, HANDLE_ARM));
    }
    bars
}

pub const EDGE_MARGIN: f32 = 14.;
/// Cap's area picker bar sits this far below the top of the display.
pub const BAR_TOP: f32 = 48.;

/// The bar's top-left before there is a selection: top centre of the work
/// area. `modes` is the bar's width and `full` the widest it may grow to in
/// place; the modes keep their place unless the full bar would then run off
/// the work area, when the full bar is centred from the start instead.
pub fn bar_origin(work: AreaRect, modes: f32, full: f32) -> (f32, f32) {
    let left = work.x + EDGE_MARGIN;
    let right = work.x + work.width - EDGE_MARGIN;
    let centre = work.x + work.width / 2.;
    let x = if centre - modes / 2. + full <= right {
        centre - modes / 2.
    } else {
        (centre - full / 2.).max(left)
    };
    (x.round(), (work.y + EDGE_MARGIN).max(BAR_TOP))
}

/// How far the bar sits from the selection it follows.
pub const BAR_GAP: f32 = 30.;
/// Room a hint under the bar needs before it goes above instead.
const HINT_ROOM: f32 = 44.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarSide {
    Below,
    Above,
    Inside,
}

/// The bar's top-left for a `size` bar following `selection`: centred under
/// it, else above it, else just inside its bottom edge, and always on the
/// work area: clear of the menu bar, Dock and taskbar on macOS and Windows,
/// and of the panels on X11; Wayland gives the whole monitor. `scale` snaps it
/// to the display's pixels so it moves with the selection without shimmer.
pub fn follow_origin(
    selection: AreaRect,
    (width, height): (f32, f32),
    work: AreaRect,
    scale: f32,
) -> ((f32, f32), BarSide) {
    let left = work.x + EDGE_MARGIN;
    let right = work.x + work.width - EDGE_MARGIN;
    let top = work.y + EDGE_MARGIN;
    let bottom = work.y + work.height - EDGE_MARGIN;
    let x = (selection.x + (selection.width - width) / 2.).clamp(left, (right - width).max(left));
    let selection_bottom = selection.y + selection.height;
    let below = selection_bottom + BAR_GAP;
    let above = selection.y - BAR_GAP - height;
    let (y, side) = if below + height <= bottom {
        (below.max(top), BarSide::Below)
    } else if above >= top {
        (above.min(bottom - height), BarSide::Above)
    } else {
        let inside = (selection_bottom - BAR_GAP - height).min(bottom - height);
        (inside.max(top), BarSide::Inside)
    };
    ((snap(x, scale), snap(y, scale)), side)
}

/// Whether the bar's hints go above it: under it they would leave the work
/// area.
pub fn hints_above(bar: AreaRect, work: AreaRect) -> bool {
    bar.y + bar.height + HINT_ROOM > work.y + work.height
}

fn snap(value: f32, scale: f32) -> f32 {
    if scale > 0. && scale.is_finite() {
        (value * scale).round() / scale
    } else {
        value.round()
    }
}

fn overlaps(a: AreaRect, b: AreaRect, slack: f32) -> bool {
    a.x < b.x + b.width + slack
        && b.x < a.x + a.width + slack
        && a.y < b.y + b.height + slack
        && b.y < a.y + a.height + slack
}

/// The help line's top: at the foot of the work area, or at its head when
/// the bar is down there, or nowhere when the bar takes both.
pub fn help_top(work: AreaRect, height: f32, foot: f32, bar: Option<AreaRect>) -> Option<f32> {
    let line = |y: f32| AreaRect {
        x: work.x,
        y,
        width: work.width,
        height,
    };
    // The top slot keeps to the bar's own top line: on Linux the work area
    // can include a top panel.
    [
        work.y + work.height - foot - height,
        (work.y + foot).max(BAR_TOP),
    ]
    .into_iter()
    .find(|y| bar.is_none_or(|bar| !overlaps(line(*y), bar, 0.)))
}

pub fn usable_selection(rect: AreaRect) -> Option<AreaRect> {
    crate::capture_overlay::big_enough_to_capture(rect.width, rect.height).then_some(rect)
}

/// The measured reference: hints after about 1.5 s, shown in one frame.
pub const HINT_DELAY: Duration = Duration::from_millis(1490);
/// Measured against the reference at 60 fps: the menu holds for about 25 ms,
/// then fades on the fitted curve. gpui fades the menu's layers one by one,
/// which reads about a frame faster than a single layer, so the time base is
/// 15% longer than the reference fit's 614 ms.
pub const MENU_FADE_HOLD: Duration = Duration::from_millis(25);
pub const MENU_FADE: Duration = Duration::from_millis(706);
const MENU_FADE_CURVE: (f32, f32, f32, f32) = (0.07, 1.42, 0.41, 0.78);

pub fn cubic_bezier((x1, y1, x2, y2): (f32, f32, f32, f32), t: f32) -> f32 {
    if t <= 0. {
        return 0.;
    }
    if t >= 1. {
        return 1.;
    }
    let axis = |a: f32, b: f32, s: f32| {
        let u = 1. - s;
        3. * u * u * s * a + 3. * u * s * s * b + s * s * s
    };
    let (mut low, mut high) = (0f32, 1f32);
    for _ in 0..40 {
        let mid = (low + high) / 2.;
        if axis(x1, x2, mid) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    axis(y1, y2, (low + high) / 2.)
}

pub fn menu_fade_opacity(elapsed: Duration) -> f32 {
    let t = elapsed.saturating_sub(MENU_FADE_HOLD).as_secs_f32() / MENU_FADE.as_secs_f32();
    (1. - cubic_bezier(MENU_FADE_CURVE, t)).clamp(0., 1.)
}

pub fn hud_stacks(work_width: f32, row_width: f32) -> bool {
    work_width < row_width + EDGE_MARGIN * 2.
}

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

fn count_help_open(section: &mut Map<String, Value>) -> bool {
    let shown = section.get(HELP_KEY).and_then(Value::as_u64).unwrap_or(0);
    if shown >= HELP_OPENS {
        return false;
    }
    section.insert(HELP_KEY.into(), (shown + 1).into());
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

pub fn remember_last_selection() -> bool {
    remember_in(&crate::store::store_section(STORE))
}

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

/// Runs with the picker overlays still up and the HUD already hidden, so the
/// dim and selection stay until the hook closes them the way its capture
/// needs. Measured on the reference: Scrolling starts capturing the selection
/// at once (no Start step, dim kept); Text takes the overlay down in one frame
/// and puts the text on the clipboard with no toast.
pub type CaptureHook = fn(ScreenCaptureTarget, &mut App);
pub type TextHook = fn(ScreenCaptureTarget, Option<crate::capture_overlay::FrozenCrop>, &mut App);

#[derive(Default)]
struct Hooks {
    scrolling: Option<CaptureHook>,
    timer: Option<CaptureHook>,
    text: Option<TextHook>,
}

impl Global for Hooks {}

#[allow(dead_code)]
pub fn register_hook(mode: HudMode, hook: CaptureHook, cx: &mut App) {
    let hooks = cx.default_global::<Hooks>();
    match mode {
        HudMode::Scrolling => hooks.scrolling = Some(hook),
        HudMode::Timer => hooks.timer = Some(hook),
        _ => tracing::warn!(?mode, "All-In-One mode has no hook slot"),
    }
}

pub fn hook(mode: HudMode, cx: &App) -> Option<CaptureHook> {
    let hooks = cx.try_global::<Hooks>()?;
    match mode {
        HudMode::Scrolling => hooks.scrolling,
        HudMode::Timer => hooks.timer,
        _ => None,
    }
}

pub fn register_text_hook(hook: TextHook, cx: &mut App) {
    cx.default_global::<Hooks>().text = Some(hook);
}

pub fn text_hook(cx: &App) -> Option<TextHook> {
    cx.try_global::<Hooks>()?.text
}

/// How long an opening session waits for the overlays before it lapses, so
/// a picker that never opened cannot turn a later Screenshot Area into one.
const OPENING_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Closed,
    Opening(Instant),
    Open,
}

#[derive(Default)]
struct Session {
    phase: Phase,
    /// A window picker waiting out its pause after the Window button.
    window_pending: Option<u64>,
    /// Until when that picker holds its tint back, and for which handoff.
    window_reveal_at: Option<(u64, Instant)>,
    help: bool,
    /// The display whose overlay holds the selection, and with it the bar.
    owner: Option<DisplayId>,
    /// Set while a reopen after a display change seeds the overlays: the
    /// selection it carries over, which every display seeds from instead of
    /// the saved one.
    carried: Option<Option<RememberedArea>>,
    /// Which open the display watch belongs to; an older watch stops.
    watch: u64,
    _observer: Option<gpui::Subscription>,
}

impl Global for Session {}

impl Session {
    fn picker_changed(&mut self, area: bool, now: Instant) -> Option<u64> {
        let previous = self.phase;
        self.phase = next_phase(previous, area, now);
        if matches!((previous, self.phase), (Phase::Opening(_), Phase::Open)) {
            self.watch += 1;
            Some(self.watch)
        } else {
            None
        }
    }

    fn watching(&self, watch: u64) -> bool {
        self.phase == Phase::Open && self.watch == watch
    }
}

fn next_phase(phase: Phase, area: bool, now: Instant) -> Phase {
    match phase {
        Phase::Opening(_) if area => Phase::Open,
        Phase::Opening(at) if now.duration_since(at) > OPENING_GRACE => Phase::Closed,
        Phase::Open if !area => Phase::Closed,
        phase => phase,
    }
}

/// The bar switches modes in place, so the session lasts while the area
/// picker is up in any of them.
fn picker_shows_area(cx: &App) -> bool {
    TargetSelect::global(cx).read(cx).mode == Some(TargetType::Area)
}

pub fn active(cx: &App) -> bool {
    cx.try_global::<Session>()
        .is_some_and(|session| match session.phase {
            Phase::Open => true,
            Phase::Opening(at) => at.elapsed() <= OPENING_GRACE,
            Phase::Closed => false,
        })
}

pub fn help_shown(cx: &App) -> bool {
    cx.try_global::<Session>()
        .is_some_and(|session| session.help)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpLine {
    Start,
    Selected,
    TooSmall,
}

pub fn help_line(dragging: bool, selected: bool, too_small: bool) -> Option<HelpLine> {
    match (dragging, selected, too_small) {
        (true, _, _) => None,
        (false, true, true) => Some(HelpLine::TooSmall),
        (false, true, false) => Some(HelpLine::Selected),
        (false, false, _) => Some(HelpLine::Start),
    }
}

pub fn help_visible(line: HelpLine, first_opens: bool) -> bool {
    first_opens || line == HelpLine::TooSmall
}

pub fn help_text(line: HelpLine, capture: Mode) -> Option<&'static str> {
    Some(match (line, capture) {
        (HelpLine::Start, Mode::Screenshot) => tr::all_in_one::help(),
        (HelpLine::Start, Mode::Studio) => tr::all_in_one::help_studio(),
        (HelpLine::Start, Mode::Instant) => tr::all_in_one::help_instant(),
        (HelpLine::Selected, Mode::Screenshot) => tr::all_in_one::help_selected(),
        (HelpLine::Selected, Mode::Studio | Mode::Instant) => {
            tr::all_in_one::help_selected_record()
        }
        (HelpLine::TooSmall, _) => return None,
    })
}

pub fn shows_window_outline(
    dragging: bool,
    selected: bool,
    over_controls: bool,
    handed_off: bool,
) -> bool {
    !(dragging || selected || over_controls || handed_off)
}

/// The picker follows the window under the pointer while the bar is up, for
/// the highlight and click-to-capture.
pub fn wants_window_hover(mode: Option<TargetType>, cx: &App) -> bool {
    mode == Some(TargetType::Area) && active(cx)
}

pub fn end(cx: &mut App) {
    if cx.has_global::<Session>() {
        let session = cx.global_mut::<Session>();
        session.phase = Phase::Closed;
        session.owner = None;
        session.carried = None;
    }
}

pub fn selection_display(cx: &App) -> Option<DisplayId> {
    cx.try_global::<Session>()
        .filter(|_| active(cx))
        .and_then(|session| session.owner.clone())
}

/// `display` now holds the selection: any other overlay lets its own go,
/// so there is one selection and one bar across the displays.
pub fn claim_selection(display: &DisplayId, cx: &mut App) {
    if !cx.has_global::<Session>() || selection_display(cx).as_ref() == Some(display) {
        return;
    }
    cx.global_mut::<Session>().owner = Some(display.clone());
    crate::app_windows::refresh_target_overlays(cx);
}

/// `display` no longer has a selection: the bar goes back to the display
/// under the pointer.
pub fn release_selection(display: &DisplayId, cx: &mut App) {
    if selection_display(cx).as_ref() != Some(display) {
        return;
    }
    cx.global_mut::<Session>().owner = None;
    crate::app_windows::refresh_target_overlays(cx);
}

/// What a display's overlay does with the selection it has, given which
/// display holds the session's selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ownership {
    Keep,
    Claim,
    Yield,
    Release,
}

pub fn ownership(mine: &DisplayId, owner: Option<&DisplayId>, selected: bool) -> Ownership {
    match (owner, selected) {
        (None, true) => Ownership::Claim,
        (Some(owner), true) if owner != mine => Ownership::Yield,
        (Some(owner), false) if owner == mine => Ownership::Release,
        _ => Ownership::Keep,
    }
}

/// The selection a display's overlay opens with: the one a reopen carried
/// over (or none, when it had none), else the saved one.
pub fn seed_selection(cx: &App) -> Option<RememberedArea> {
    match cx.try_global::<Session>().and_then(|s| s.carried.clone()) {
        Some(carried) => carried,
        None => last_selection(),
    }
}

/// A capture handed off from the bar (Timer, Scrolling, Text) owns the
/// screen now: a display change must not reopen the picker under it.
pub fn stop_display_watch(cx: &mut App) {
    if cx.has_global::<Session>() {
        cx.global_mut::<Session>().watch += 1;
    }
}

/// What tells one display layout from another: each display's id, place,
/// size and pixels. A display plugged in or out, moved or rescaled changes it.
type DisplayLayout = Vec<(String, (i64, i64, i64, i64), Option<(u64, u64)>)>;

fn display_layout() -> DisplayLayout {
    let mut layout: DisplayLayout = scap_targets::Display::list()
        .iter()
        .map(|display| {
            let bounds = display
                .raw_handle()
                .logical_bounds()
                .map_or((0, 0, 0, 0), |b| {
                    (
                        b.position().x().round() as i64,
                        b.position().y().round() as i64,
                        b.size().width().round() as i64,
                        b.size().height().round() as i64,
                    )
                });
            let pixels = display
                .physical_size()
                .map(|size| (size.width().round() as u64, size.height().round() as u64));
            (display.id().to_string(), bounds, pixels)
        })
        .collect();
    layout.sort();
    layout
}

const DISPLAY_WATCH: Duration = Duration::from_millis(500);

/// While the bar is up, a display plugged in or out (or moved, or rescaled)
/// reopens it on the new layout, with the selection it had.
fn watch_displays(watch: u64, cx: &mut App) {
    let current = move |cx: &App| {
        cx.try_global::<Session>()
            .is_some_and(|s| s.watching(watch))
    };
    cx.spawn(async move |cx| {
        let layout =
            |cx: &gpui::AsyncApp| cx.background_executor().spawn(async { display_layout() });
        let before = layout(cx).await;
        let mut changed: Option<DisplayLayout> = None;
        loop {
            cx.background_executor().timer(DISPLAY_WATCH).await;
            if !cx.update(|cx| current(cx)) {
                return;
            }
            let now = layout(cx).await;
            // An empty list is a failed query, not every display gone. A new
            // layout has to hold for two looks: displays settle in steps.
            if now.is_empty() || now == before {
                changed = None;
                continue;
            }
            if changed.as_ref() != Some(&now) {
                changed = Some(now);
                continue;
            }
            cx.update(|cx| {
                if current(cx) {
                    tracing::info!("Quick Capture reopens on the new display layout");
                    reopen(cx);
                }
            });
            return;
        }
    })
    .detach();
}

pub fn overlay_on(
    display: &DisplayId,
    cx: &App,
) -> Option<gpui::WindowHandle<crate::target_overlay::OverlayWindow>> {
    cx.global::<crate::app_windows::AppWindows>()
        .overlays
        .iter()
        .find(|(id, _)| id == display)
        .map(|(_, handle)| *handle)
}

fn reopen(cx: &mut App) {
    let mode = TargetSelect::global(cx).read(cx).recording_mode;
    let owner = selection_display(cx);
    let carried = owner.and_then(|owner| {
        overlay_on(&owner, cx)?
            .update(cx, |view, _, cx| view.all_in_one_selection(cx))
            .ok()
            .flatten()
    });
    end(cx);
    crate::app_windows::close_target_overlays(cx);
    crate::capture_overlay::settle_next_freeze(cx);
    cx.global_mut::<Session>().carried = Some(carried);
    start(Some(mode), cx);
}

/// The picker's global Escape reaches the HUD first: it closes an open device
/// or ratio menu or size edit before the picker itself.
pub fn escape(cx: &mut App) -> bool {
    if cx.has_global::<Session>() {
        cx.global_mut::<Session>().window_reveal_at = None;
    }
    if cx.has_global::<Session>() && cx.global_mut::<Session>().window_pending.take().is_some() {
        crate::app_windows::dismiss_target_overlays(cx);
        return true;
    }
    if !active(cx) {
        return false;
    }
    let overlays = cx
        .global::<crate::app_windows::AppWindows>()
        .overlays
        .clone();
    let mut handled = false;
    for (_, overlay) in overlays {
        handled |= overlay
            .update(cx, |view, _, cx| view.all_in_one_escape(cx))
            .unwrap_or(false);
    }
    handled
}

/// Measured on the reference: the HUD and dim go in one frame, and the window
/// highlight lands about 216 ms later. The picker opens well before that,
/// once the HUD is off the screen it may grab, and holds its tint until then.
pub const WINDOW_TINT_DELAY: Duration = Duration::from_millis(216);
const WINDOW_PICKER_SETTLE: Duration = Duration::from_millis(80);

pub fn window_tint_held(cx: &App) -> bool {
    cx.try_global::<Session>()
        .and_then(|session| session.window_reveal_at)
        .is_some_and(|(_, at)| Instant::now() < at)
}

pub fn open_window_picker(cx: &mut App) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    end(cx);
    crate::app_windows::close_target_overlays(cx);
    if !cx.has_global::<Session>() {
        crate::app_windows::arm_screenshot_picker(TargetType::Window, cx);
        return;
    }
    // Escape still cancels during the pause, as it would with the overlays up.
    crate::platform::register_escape_hotkey();
    let token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let session = cx.global_mut::<Session>();
    session.window_pending = Some(token);
    session.window_reveal_at = Some((token, Instant::now() + WINDOW_TINT_DELAY));
    cx.spawn(async move |cx| {
        cx.background_executor().timer(WINDOW_PICKER_SETTLE).await;
        let armed = cx.update(|cx| {
            // A picker another request opened during the pause wins.
            let taken = TargetSelect::global(cx).read(cx).mode.is_some();
            let session = cx.global_mut::<Session>();
            if session.window_pending != Some(token) {
                return false;
            }
            session.window_pending = None;
            if taken {
                session.window_reveal_at = None;
                return false;
            }
            crate::app_windows::arm_screenshot_picker(TargetType::Window, cx);
            true
        });
        if !armed {
            return;
        }
        cx.background_executor()
            .timer(WINDOW_TINT_DELAY.saturating_sub(WINDOW_PICKER_SETTLE))
            .await;
        cx.update(|cx| {
            let session = cx.global_mut::<Session>();
            if session
                .window_reveal_at
                .is_some_and(|(held, _)| held == token)
            {
                session.window_reveal_at = None;
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

pub fn open(cx: &mut App) {
    if crate::session::RecordingSession::global(cx).read(cx).phase != crate::session::Phase::Idle {
        tracing::info!("All-In-One ignored while a recording runs");
        return;
    }
    if active(cx) && picker_shows_area(cx) {
        crate::app_windows::dismiss_target_overlays(cx);
        return;
    }
    if cx.try_global::<Session>().is_none() {
        let select = TargetSelect::global(cx);
        let observer = cx.observe(&select, |_, cx| {
            let area = picker_shows_area(cx);
            let session = cx.global_mut::<Session>();
            if let Some(watch) = session.picker_changed(area, Instant::now()) {
                watch_displays(watch, cx);
            }
        });
        cx.set_global(Session {
            _observer: Some(observer),
            ..Session::default()
        });
    }
    // Timing harness: the glass backdrop's capture leaves the overlay out of
    // screen recordings for a moment, which a 60 fps measurement reads as a
    // blink that is not on screen.
    #[cfg(debug_assertions)]
    if std::env::var_os("CAP_GPUI_NO_OVERLAY_BACKDROP").is_some() {
        crate::overlay_backdrop::set_disabled(true);
    }
    cx.global_mut::<Session>().carried = None;
    start(None, cx);
}

fn start(resume_mode: Option<Mode>, cx: &mut App) {
    let fresh = resume_mode.is_none();
    let session = cx.global_mut::<Session>();
    session.window_pending = None;
    session.window_reveal_at = None;
    session.owner = None;
    if fresh {
        let mut help = false;
        crate::store::update_store_section(STORE, |section| {
            help = count_help_open(section);
            help
        });
        cx.global_mut::<Session>().help = help;
    }
    cx.global_mut::<Session>().phase = Phase::Opening(Instant::now());
    let mode = opening_mode(resume_mode, cx);
    tracing::info!(fresh, mode = mode.panel_title(), "All-In-One opened");
    crate::app_windows::arm_picker(TargetType::Area, mode, cx);
    #[cfg(target_os = "macos")]
    take_keyboard(cx);
}

fn opening_mode(resume_mode: Option<Mode>, cx: &App) -> Mode {
    if let Some(mode) = resume_mode {
        return mode;
    }
    cx.try_global::<crate::app_windows::AppWindows>()
        .and_then(|windows| windows.main.read(cx).ok())
        .map_or_else(Mode::from_store, |main| main.mode())
}

pub fn switch_mode(mode: Mode, cx: &mut App) {
    let before = TargetSelect::global(cx).read(cx).recording_mode;
    if before == mode || !active(cx) {
        return;
    }
    if !crate::app_windows::try_set_recording_mode(mode, cx) {
        return;
    }
    if mode == Mode::Screenshot && crate::capture_overlay::needs_screenshot_reopen(cx) {
        reopen(cx);
        return;
    }
    crate::app_windows::area_picker_mode_changed(before, cx);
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
                // The display with the selection takes the keys, since its
                // overlay has the bar; else the one under the pointer.
                let owner = cx.try_global::<Session>().and_then(|s| s.owner.clone());
                let cursor = owner
                    .or_else(|| scap_targets::Display::get_containing_cursor().map(|d| d.id()));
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

/// The Wayland portal captures only through the screenshot flow's permission
/// step, so a copy-only capture is not offered there.
pub fn copy_to_clipboard(target: ScreenCaptureTarget, cx: &mut App) {
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal() {
        tracing::info!("All-In-One copy is not available on Wayland");
        return;
    }
    #[cfg(target_os = "linux")]
    let (path, file) = match crate::linux_private_temp::create_file("Cap.png") {
        Ok(created) => created,
        Err(error) => {
            tracing::error!(%error, "no private folder for the copied capture");
            return;
        }
    };
    let bar_hold = crate::controls_window::hide_for_capture(cx);
    let settle = crate::app_windows::prepare_for_screenshot_capture(cx)
        | crate::pinned_screenshots::hide_chrome_for_capture(cx)
        | bar_hold.was_up;
    let copy = crate::screenshot_output::clipboard::begin_copy();
    #[cfg(not(target_os = "linux"))]
    let path =
        std::env::temp_dir().join(format!("cap-all-in-one-{}-{copy}.png", std::process::id()));
    #[cfg(not(target_os = "linux"))]
    let written = path.clone();
    let task = gpui_tokio::Tokio::spawn_result(cx, async move {
        if settle {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let meta = crate::screenshot_output::target_meta(&target);
        let image = crate::screenshot::capture_screen(target).await?;
        tokio::task::spawn_blocking(move || {
            use std::io::Write as _;
            let chunks = cap_gpui_kernels::image_meta::png_chunks(&meta);
            #[cfg(not(target_os = "linux"))]
            let file = std::io::BufWriter::new(std::fs::File::create(&written)?);
            #[cfg(target_os = "linux")]
            let file = std::io::BufWriter::new(file);
            let mut out = cap_gpui_kernels::image_meta::PngChunkWriter::new(file, chunks);
            image.write_with_encoder(image::codecs::png::PngEncoder::new(&mut out))?;
            out.flush()?;
            anyhow::Ok(())
        })
        .await??;
        anyhow::Ok(())
    });
    cx.spawn(async move |cx| {
        let copied = task.await;
        cx.update(|cx| crate::controls_window::show_after_capture(bar_hold, cx));
        match copied {
            Ok(()) => {
                crate::app_sounds::AppSound::Notification.play();
                let copied = cx.update(|cx| {
                    crate::platform::copy_claimed_image_to_clipboard(path.clone(), copy, cx)
                });
                if let Err(error) = copied.await {
                    tracing::error!("copying the selection to the clipboard failed: {error}");
                }
            }
            Err(error) => tracing::error!("capturing the selection to copy failed: {error:#}"),
        }
        #[cfg(not(target_os = "linux"))]
        std::fs::remove_file(&path).ok();
        #[cfg(target_os = "linux")]
        crate::linux_private_temp::remove(&path);
        cx.update(|cx| {
            crate::pinned_screenshots::release_chrome_after_capture(cx);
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
    use std::str::FromStr as _;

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
    fn area_reads_as_the_current_mode_before_a_drag() {
        assert_eq!(HudMode::Area.look(true, false), ModeLook::Current);
        assert_eq!(HudMode::Area.look(true, true), ModeLook::Current);
        for mode in HudMode::BAR.into_iter().filter(|m| *m != HudMode::Area) {
            assert_ne!(mode.look(true, true), ModeLook::Current, "{mode:?}");
        }
    }

    #[test]
    fn unavailable_modes_are_the_only_dimmed_ones() {
        assert_eq!(HudMode::Scrolling.look(true, false), ModeLook::Unavailable);
        assert_eq!(HudMode::Scrolling.look(false, true), ModeLook::Unavailable);
        assert_eq!(HudMode::Scrolling.look(true, true), ModeLook::Ready);
        assert_eq!(HudMode::Timer.look(false, false), ModeLook::Unavailable);
        assert_eq!(HudMode::Fullscreen.look(true, false), ModeLook::Ready);
        assert_eq!(HudMode::Window.look(true, false), ModeLook::Ready);
    }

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
            ("A", HudMode::Area),
        ];
        for (key, mode) in cases {
            assert_eq!(
                key_action(key, false, false),
                Some(HudKey::Mode(mode)),
                "{key}"
            );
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
        assert_eq!(key_action("r", false, false), None);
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
    fn the_pills_stack_only_when_the_row_does_not_fit() {
        assert!(!hud_stacks(1440., 716.));
        assert!(!hud_stacks(744., 716.));
        assert!(hud_stacks(743., 716.));
        assert!(hud_stacks(720., 716.));
    }

    #[test]
    fn cubic_bezier_matches_its_endpoints_and_named_curves() {
        let linear = (0.0, 0.0, 1.0, 1.0);
        for t in [0., 0.25, 0.5, 0.9, 1.] {
            assert!((cubic_bezier(linear, t) - t).abs() < 1e-3);
        }
        let ease = (0.25, 0.1, 0.25, 1.0);
        assert!((cubic_bezier(ease, 0.5) - 0.8024).abs() < 2e-3);
        assert!(cubic_bezier(ease, 0.).abs() < 1e-4);
        assert!((cubic_bezier(ease, 1.) - 1.).abs() < 1e-4);
    }

    #[test]
    fn the_ratio_menu_is_nearly_gone_by_200_ms() {
        assert_eq!(menu_fade_opacity(Duration::ZERO), 1.);
        assert_eq!(menu_fade_opacity(MENU_FADE_HOLD), 1.);
        assert_eq!(menu_fade_opacity(MENU_FADE_HOLD + MENU_FADE), 0.);
        assert!(menu_fade_opacity(Duration::from_millis(250)) < 0.07);
        let early = menu_fade_opacity(MENU_FADE_HOLD + Duration::from_millis(33));
        assert!(early > 0.4 && early < 0.6);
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
        assert_eq!(toggle_fullscreen(Some(full), None, DISPLAY), (full, None));
        assert_eq!(toggle_fullscreen(None, None, DISPLAY), (full, None));
    }

    #[test]
    fn a_ratio_keeps_the_height_and_the_centre() {
        // The reference: 730 x 280 picked at 16:9 becomes 498 x 280.
        let shaped = apply_ratio(rect(640., 150., 730., 280.), (16, 9), DISPLAY);
        assert_eq!(shaped, rect(756., 150., 498., 280.));
        let shaped = apply_ratio(rect(100., 100., 640., 300.), (16, 9), DISPLAY);
        assert_eq!((shaped.width, shaped.height), (533., 300.));
        assert!((shaped.x + shaped.width / 2. - 420.).abs() <= 0.5);
    }

    #[test]
    fn a_ratio_lands_on_whole_points() {
        let shaped = apply_ratio(rect(560., 300., 800., 455.), (16, 9), DISPLAY);
        assert_eq!(shaped, rect(556., 300., 809., 455.));
    }

    #[test]
    fn a_wide_ratio_that_would_leave_the_display_shrinks_to_fit() {
        let shaped = apply_ratio(rect(0., 0., 1200., 800.), (235, 100), DISPLAY);
        assert_eq!(shaped.width, 1440.);
        assert_eq!(shaped.height, 613.);
        assert!(shaped.y >= 0. && shaped.y + shaped.height <= DISPLAY.1);
        assert_eq!(shaped.x, 0.);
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
        assert_eq!(clamp_side(0., 1440.), 5.);
        assert_eq!(clamp_side(1., 1440.), 5.);
        assert_eq!(clamp_side(-20., 1440.), 5.);
        assert_eq!(clamp_side(99999., 1440.), 1440.);
        assert_eq!(clamp_side(607.6, 1440.), 608.);
        assert_eq!(clamp_side(f32::NAN, 1440.), 5.);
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
    fn handles_match_the_measured_reference_selection() {
        let bars = handle_bars(rect(340., 70., 730., 280.));
        assert_eq!(bars.len(), 12);
        assert!(bars.contains(&(337., 67., 20., 6.)));
        assert!(bars.contains(&(337., 67., 6., 20.)));
        assert!(bars.contains(&(1053., 347., 20., 6.)));
        assert!(bars.contains(&(1067., 333., 6., 20.)));
        assert!(bars.contains(&(695., 67., 20., 6.)));
        assert!(bars.contains(&(337., 200., 6., 20.)));
    }

    #[test]
    fn a_small_selection_keeps_its_corners_but_drops_the_edge_bars() {
        assert_eq!(handle_bars(rect(100., 100., 59., 200.)).len(), 10);
        assert_eq!(handle_bars(rect(100., 100., 40., 40.)).len(), 8);
    }

    #[test]
    fn the_bar_sits_top_centre_and_the_modes_keep_their_place() {
        let work = rect(0., 25., 1440., 800.);
        assert_eq!(bar_origin(work, 458., 688.), (491., 48.));
        let wide = rect(0., 0., 5120., 1415.);
        assert_eq!(bar_origin(wide, 458., 688.), (2331., 48.));
        let tall_bar = rect(0., 60., 1440., 800.);
        assert_eq!(bar_origin(tall_bar, 458., 688.).1, 74.);
        let offset = rect(-1512., 0., 1512., 982.);
        assert_eq!(bar_origin(offset, 458., 688.).0, -985.);
    }

    #[test]
    fn a_bar_that_would_run_off_is_centred_whole_from_the_start() {
        let narrow = rect(0., 0., 900., 700.);
        let (x, _) = bar_origin(narrow, 458., 688.);
        assert_eq!(x, 106.);
        assert!(x + 688. <= 900. - EDGE_MARGIN);
        let tiny = rect(0., 0., 600., 700.);
        assert_eq!(bar_origin(tiny, 458., 688.).0, EDGE_MARGIN);
    }

    #[test]
    fn a_locked_ratio_grows_both_sides_to_the_minimum() {
        let typed = resize(
            rect(0., 0., 400., 225.),
            SizeField::Width,
            6.,
            Some((16, 9)),
            DISPLAY,
        );
        assert_eq!((typed.width, typed.height), (9., 5.));
        let shaped = apply_ratio(rect(100., 100., 5., 5.), (9, 16), DISPLAY);
        assert_eq!((shaped.width, shaped.height), (5., 9.));
    }

    #[test]
    fn a_collapsed_selection_is_never_kept() {
        assert_eq!(usable_selection(rect(10., 10., 0., 300.)), None);
        assert_eq!(usable_selection(rect(10., 10., 600., 0.)), None);
        assert_eq!(usable_selection(rect(10., 10., 4.4, 300.)), None);
        assert_eq!(
            usable_selection(rect(10., 10., 5., 5.)),
            Some(rect(10., 10., 5., 5.))
        );
        assert_eq!(
            usable_selection(rect(0., 30., 600., 300.)),
            Some(rect(0., 30., 600., 300.))
        );
    }

    #[test]
    fn a_zero_size_remembered_selection_restores_as_none() {
        let mut section = Map::new();
        write_remembered(
            &mut section,
            &RememberedArea {
                screen_id: "1".into(),
                screen_uuid: None,
                bounds: rect(300., 300., 3., 300.),
            },
        );
        assert_eq!(remembered_in(&section), None);
    }

    const WORK: AreaRect = AreaRect {
        x: 0.,
        y: 25.,
        width: 1440.,
        height: 875.,
    };
    const BAR: (f32, f32) = (1048., 54.);

    #[test]
    fn the_bar_sits_centred_under_the_selection() {
        let (origin, side) = follow_origin(rect(400., 200., 640., 300.), BAR, WORK, 1.);
        assert_eq!(side, BarSide::Below);
        assert_eq!(origin, (196., 530.));
    }

    #[test]
    fn the_bar_follows_every_move_point_for_point() {
        let mut last = None;
        for step in 0..40 {
            let x = 300. + step as f32 * 7.;
            let y = 150. + step as f32 * 3.;
            let ((bar_x, bar_y), _) = follow_origin(rect(x, y, 600., 300.), BAR, WORK, 1.);
            assert_eq!(bar_x, (x + 300. - BAR.0 / 2.).round(), "step {step}");
            assert_eq!(bar_y, y + 300. + BAR_GAP, "step {step}");
            if let Some((last_x, last_y)) = last {
                assert!(bar_x >= last_x && bar_y > last_y);
            }
            last = Some((bar_x, bar_y));
        }
    }

    #[test]
    fn the_bar_goes_above_then_inside_when_there_is_no_room_below() {
        let low = rect(400., 700., 600., 150.);
        let ((_, y), side) = follow_origin(low, BAR, WORK, 1.);
        assert_eq!(side, BarSide::Above);
        assert_eq!(y, 700. - BAR_GAP - BAR.1);
        let full = rect(0., 0., 1440., 900.);
        let ((_, y), side) = follow_origin(full, BAR, WORK, 1.);
        assert_eq!(side, BarSide::Inside);
        assert_eq!(y, 900. - BAR_GAP - BAR.1);
        let tall = rect(400., 40., 600., 820.);
        let ((_, y), side) = follow_origin(tall, BAR, WORK, 1.);
        assert_eq!(side, BarSide::Inside);
        assert_eq!(y, 860. - BAR_GAP - BAR.1);
    }

    #[test]
    fn the_bar_never_leaves_the_work_area() {
        let displays = [
            WORK,
            rect(0., 0., 1024., 768.),
            rect(0., 38., 5120., 1402.),
            rect(0., 0., 1920., 1040.),
            rect(0., 0., 800., 600.),
        ];
        for work in displays {
            let display = (work.x + work.width, work.y + work.height);
            for selection in [
                rect(0., 0., 20., 20.),
                rect(display.0 - 20., 0., 20., 20.),
                rect(0., display.1 - 20., 20., 20.),
                rect(display.0 - 20., display.1 - 20., 20., 20.),
                rect(0., 0., display.0, display.1),
                rect(display.0 / 2., display.1 / 2., 5., 5.),
                rect(0., work.y, display.0, 40.),
            ] {
                for scale in [1., 1.5, 2.] {
                    let ((x, y), _) = follow_origin(selection, BAR, work, scale);
                    let fits = BAR.0 + EDGE_MARGIN * 2. <= work.width;
                    if fits {
                        assert!(x >= work.x + EDGE_MARGIN - 0.5, "{work:?} {selection:?}");
                        assert!(x + BAR.0 <= work.x + work.width - EDGE_MARGIN + 0.5);
                    }
                    assert!(y >= work.y + EDGE_MARGIN - 0.5, "{work:?} {selection:?}");
                    assert!(y + BAR.1 <= work.y + work.height - EDGE_MARGIN + 0.5);
                }
            }
        }
    }

    #[test]
    fn the_bar_lands_on_device_pixels() {
        let selection = rect(100.3, 100.2, 600.25, 300.1);
        for scale in [1., 1.25, 1.5, 2., 3.] {
            let ((x, y), _) = follow_origin(selection, BAR, WORK, scale);
            assert!(
                (x * scale - (x * scale).round()).abs() < 1e-3,
                "{scale} {x}"
            );
            assert!(
                (y * scale - (y * scale).round()).abs() < 1e-3,
                "{scale} {y}"
            );
        }
    }

    #[test]
    fn hints_go_above_a_bar_at_the_foot_of_the_screen() {
        let bar = |y: f32| rect(200., y, BAR.0, BAR.1);
        assert!(!hints_above(bar(530.), WORK));
        assert!(hints_above(bar(900. - EDGE_MARGIN - BAR.1), WORK));
    }

    #[test]
    fn the_help_line_steps_out_of_the_bars_way() {
        let foot = 900. - 24. - 30.;
        assert_eq!(help_top(WORK, 30., 24., None), Some(foot));
        assert_eq!(
            help_top(WORK, 30., 24., Some(rect(200., 48., BAR.0, BAR.1))),
            Some(foot)
        );
        let low = rect(200., foot - 10., BAR.0, BAR.1);
        assert_eq!(help_top(WORK, 30., 24., Some(low)), Some(25. + 24.));
        let panel_unknown = rect(0., 0., 1920., 1080.);
        let low = rect(400., 1000., BAR.0, BAR.1);
        assert_eq!(help_top(panel_unknown, 30., 24., Some(low)), Some(BAR_TOP));
        let everywhere = rect(0., 0., 1440., 900.);
        assert_eq!(help_top(WORK, 30., 24., Some(everywhere)), None);
    }

    #[test]
    fn one_display_holds_the_selection() {
        let (a, b) = (
            DisplayId::from_str("1").unwrap(),
            DisplayId::from_str("2").unwrap(),
        );
        assert_eq!(ownership(&a, None, true), Ownership::Claim);
        assert_eq!(ownership(&a, None, false), Ownership::Keep);
        assert_eq!(ownership(&a, Some(&a), true), Ownership::Keep);
        assert_eq!(ownership(&a, Some(&a), false), Ownership::Release);
        assert_eq!(ownership(&a, Some(&b), true), Ownership::Yield);
        assert_eq!(ownership(&a, Some(&b), false), Ownership::Keep);
    }

    #[test]
    fn the_help_line_shows_on_the_first_three_opens() {
        let mut section = Map::new();
        assert!(count_help_open(&mut section));
        assert!(count_help_open(&mut section));
        assert!(count_help_open(&mut section));
        assert!(!count_help_open(&mut section));
        assert!(!count_help_open(&mut section));
        assert_eq!(section.get(HELP_KEY).and_then(Value::as_u64), Some(3));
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

    #[gpui::test]
    fn a_display_change_keeps_the_picker_mode_until_a_fresh_open(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        crate::store::set_test_tauri_store_path(Some(dir.path().join("store")));
        cx.update(|cx| {
            for preferred in CAPTURE_MODES {
                assert!(preferred.save_for_onboarding());
                for active in CAPTURE_MODES {
                    assert_eq!(opening_mode(Some(active), cx), active);
                }
                assert_eq!(opening_mode(None, cx), preferred);
            }
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn cancelling_permission_does_not_adopt_the_next_area_picker(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let start = Instant::now();
            cx.set_global(Session {
                phase: Phase::Opening(start),
                ..Session::default()
            });
            end(cx);
            let session = cx.global_mut::<Session>();
            assert_eq!(session.picker_changed(false, start), None);
            assert_eq!(
                session.picker_changed(true, start + OPENING_GRACE * 2),
                None
            );
            assert_eq!(session.phase, Phase::Closed);
        });
    }

    #[test]
    fn display_watching_waits_for_the_picker_even_after_a_slow_permission_prompt() {
        let start = Instant::now();
        let mut session = Session {
            phase: Phase::Opening(start),
            ..Session::default()
        };
        assert_eq!(session.picker_changed(false, start), None);
        assert!(!session.watching(session.watch));

        let ready = start + OPENING_GRACE * 2;
        let watch = session.picker_changed(true, ready).unwrap();
        assert!(session.watching(watch));
        assert_eq!(session.picker_changed(true, ready), None);

        session.phase = Phase::Opening(ready);
        assert!(!session.watching(watch));
        let next = session.picker_changed(true, ready).unwrap();
        assert!(!session.watching(watch));
        assert!(session.watching(next));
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

    #[test]
    fn the_help_line_switches_once_a_selection_exists() {
        assert_eq!(help_line(false, false, false), Some(HelpLine::Start));
        assert_eq!(help_line(false, true, false), Some(HelpLine::Selected));
        assert_eq!(help_line(true, false, false), None);
        assert_eq!(help_line(true, true, false), None);
    }

    #[test]
    fn a_selection_too_small_to_record_says_so_on_every_open() {
        assert_eq!(help_line(false, true, true), Some(HelpLine::TooSmall));
        assert_eq!(help_line(false, false, true), Some(HelpLine::Start));
        assert_eq!(help_line(true, true, true), None);
        assert!(help_visible(HelpLine::TooSmall, false));
        assert!(!help_visible(HelpLine::Start, false));
        assert!(!help_visible(HelpLine::Selected, false));
        assert!(help_visible(HelpLine::Start, true));
    }

    #[test]
    fn the_help_line_explains_what_a_click_does_in_each_mode() {
        assert_eq!(
            help_text(HelpLine::Start, Mode::Screenshot),
            Some(tr::all_in_one::help())
        );
        assert_eq!(
            help_text(HelpLine::Start, Mode::Studio),
            Some(tr::all_in_one::help_studio())
        );
        assert_eq!(
            help_text(HelpLine::Start, Mode::Instant),
            Some(tr::all_in_one::help_instant())
        );
        assert_eq!(
            help_text(HelpLine::Selected, Mode::Screenshot),
            Some(tr::all_in_one::help_selected())
        );
        for capture in [Mode::Studio, Mode::Instant] {
            assert_eq!(
                help_text(HelpLine::Selected, capture),
                Some(tr::all_in_one::help_selected_record())
            );
        }
        for capture in CAPTURE_MODES {
            assert_eq!(help_text(HelpLine::TooSmall, capture), None);
        }
        let starts: Vec<_> = CAPTURE_MODES
            .into_iter()
            .map(|capture| help_text(HelpLine::Start, capture))
            .collect();
        assert_ne!(starts[0], starts[1]);
        assert_ne!(starts[1], starts[2]);
        assert_ne!(starts[0], starts[2]);
    }

    #[test]
    fn switching_modes_keeps_the_session_open() {
        let now = Instant::now();
        let mut phase = next_phase(Phase::Opening(now), true, now);
        assert_eq!(phase, Phase::Open);
        for _ in CAPTURE_MODES {
            phase = next_phase(phase, true, now + OPENING_GRACE * 2);
            assert_eq!(phase, Phase::Open);
        }
        assert_eq!(next_phase(phase, false, now), Phase::Closed);
    }

    #[test]
    fn the_mode_picker_lists_every_mode_once_screenshot_first() {
        assert_eq!(
            CAPTURE_MODES,
            [Mode::Screenshot, Mode::Studio, Mode::Instant]
        );
    }

    #[test]
    fn screenshot_tools_show_only_in_screenshot_mode() {
        let shown = |capture| HudMode::bar(capture).collect::<Vec<_>>();
        assert_eq!(shown(Mode::Screenshot), HudMode::BAR);
        for capture in [Mode::Studio, Mode::Instant] {
            assert_eq!(
                shown(capture),
                [HudMode::Area, HudMode::Fullscreen, HudMode::Window]
            );
            for tool in [HudMode::Scrolling, HudMode::Timer, HudMode::Text] {
                assert!(!tool.shown_in(capture), "{tool:?} {capture:?}");
                assert_eq!(pick(tool, capture), None);
            }
        }
    }

    #[test]
    fn each_mode_takes_what_is_picked_its_own_way() {
        assert_eq!(
            pick(HudMode::Area, Mode::Screenshot),
            Some(Pick::Screenshot)
        );
        assert_eq!(
            pick(HudMode::Fullscreen, Mode::Screenshot),
            Some(Pick::Screenshot)
        );
        assert_eq!(
            pick(HudMode::Window, Mode::Screenshot),
            Some(Pick::WindowPicker)
        );
        for tool in [HudMode::Scrolling, HudMode::Timer, HudMode::Text] {
            assert_eq!(pick(tool, Mode::Screenshot), Some(Pick::HandOff));
        }
        for capture in [Mode::Studio, Mode::Instant] {
            assert_eq!(pick(HudMode::Area, capture), Some(Pick::Record));
            assert_eq!(pick(HudMode::Fullscreen, capture), Some(Pick::Record));
            assert_eq!(pick(HudMode::Window, capture), Some(Pick::WindowPicker));
        }
        assert_eq!(window_click(Mode::Screenshot), Pick::Screenshot);
        assert_eq!(window_click(Mode::Studio), Pick::Record);
        assert_eq!(window_click(Mode::Instant), Pick::Record);
    }

    #[test]
    fn a_recording_needs_the_minimum_area_and_a_screenshot_does_not() {
        let min = 150.;
        for capture in [Mode::Studio, Mode::Instant] {
            assert!(too_small_to_record(capture, Some((149., 400.)), min));
            assert!(too_small_to_record(capture, Some((400., 149.)), min));
            assert!(!too_small_to_record(capture, Some((150., 150.)), min));
            assert!(!too_small_to_record(capture, None, min));
        }
        let tiny = Some((10., 10.));
        assert!(!too_small_to_record(Mode::Screenshot, tiny, min));
    }

    #[test]
    fn the_bar_is_as_wide_as_the_buttons_its_mode_shows() {
        let picker = PILL_PADDING * 2. + MODE_PICKER_WIDTH + DIVIDER_WIDTH;
        assert_eq!(MODE_PICKER_WIDTH, 220.);
        assert_eq!(modes_width(Mode::Screenshot), picker + 6. * 64. + 2.);
        assert_eq!(modes_width(Mode::Screenshot), 614.);
        assert_eq!(modes_width(Mode::Studio), picker + 5. * 64. + 2.);
        assert_eq!(modes_width(Mode::Studio), 550.);
        assert_eq!(modes_width(Mode::Instant), modes_width(Mode::Studio));
        assert_eq!(full_width(Mode::Screenshot), 614. + 2. + 212. + 2. + 108.);
        assert_eq!(full_width(Mode::Studio), 550. + 2. + 212. + 2. + 140.);
        for capture in CAPTURE_MODES {
            assert_eq!(
                controls_pill_width(capture),
                212. + 2. + primary_width(capture) + PILL_PADDING * 2.
            );
        }
    }

    #[test]
    fn every_mode_places_the_bar_from_the_same_left_edge() {
        let work = rect(0., 25., 1440., 800.);
        let selection = rect(400., 200., 640., 300.);
        for selected in [false, true] {
            let origins: Vec<_> = CAPTURE_MODES
                .into_iter()
                .map(|capture| {
                    let layout = hud_layout(capture, selected, work.width, 54., 12.);
                    assert!(layout.size.0 <= layout.frame.0, "{capture:?}");
                    assert_eq!(layout.size.1, layout.frame.1);
                    if selected {
                        follow_origin(selection, layout.frame, work, 2.).0
                    } else {
                        bar_origin(work, layout.frame.0, layout.frame.0)
                    }
                })
                .collect();
            assert_eq!(origins[0], origins[1]);
            assert_eq!(origins[1], origins[2]);
        }
        let idle = hud_layout(Mode::Studio, false, work.width, 54., 12.);
        assert_eq!(idle.frame, (614., 54.));
        assert_eq!(bar_origin(work, idle.frame.0, idle.frame.0), (413., 48.));
    }

    #[test]
    fn the_bar_stacks_in_every_mode_once_the_widest_row_does_not_fit() {
        let row = full_width(Mode::Screenshot) + EDGE_MARGIN * 2.;
        for capture in CAPTURE_MODES {
            assert!(!hud_layout(capture, true, row, 54., 12.).stacked);
            let stacked = hud_layout(capture, true, row - 1., 54., 12.);
            assert!(stacked.stacked, "{capture:?}");
            assert_eq!(stacked.size.1, 54. * 2. + 12.);
            assert_eq!(
                stacked.size.0,
                modes_width(capture).max(controls_pill_width(capture))
            );
            assert_eq!(hud_layout(capture, false, row - 1., 54., 12.).size.1, 54.);
        }
    }

    #[test]
    fn the_bar_stays_on_the_work_area_in_every_mode() {
        for work in [
            rect(0., 25., 1440., 875.),
            rect(0., 0., 1024., 768.),
            rect(0., 0., 800., 600.),
            rect(-1512., 0., 1512., 982.),
        ] {
            let (right, bottom) = (work.x + work.width, work.y + work.height);
            for capture in CAPTURE_MODES {
                for selection in [
                    rect(work.x, work.y, 20., 20.),
                    rect(right - 20., bottom - 20., 20., 20.),
                    rect(work.x, work.y, work.width, work.height),
                ] {
                    let layout = hud_layout(capture, true, work.width, 54., 12.);
                    let ((x, y), _) = follow_origin(selection, layout.frame, work, 2.);
                    if layout.frame.0 + EDGE_MARGIN * 2. <= work.width {
                        assert!(x >= work.x + EDGE_MARGIN - 0.5, "{capture:?} {work:?}");
                        assert!(x + layout.size.0 <= right - EDGE_MARGIN + 0.5);
                    }
                    assert!(y >= work.y + EDGE_MARGIN - 0.5);
                    assert!(y + layout.size.1 <= bottom - EDGE_MARGIN + 0.5);
                }
            }
        }
    }

    #[test]
    fn camera_and_microphone_show_only_while_recording() {
        assert!(HudDevice::bar(Mode::Screenshot).is_empty());
        for capture in [Mode::Studio, Mode::Instant] {
            assert_eq!(
                HudDevice::bar(capture),
                [HudDevice::Camera, HudDevice::Microphone]
            );
        }
        assert!(HudDevice::Camera.is_camera());
        assert!(!HudDevice::Microphone.is_camera());
    }

    #[test]
    fn the_devices_fit_inside_the_screenshot_bar() {
        for capture in [Mode::Studio, Mode::Instant] {
            assert!(modes_width(capture) < modes_width(Mode::Screenshot));
            assert!(full_width(capture) < full_width(Mode::Screenshot));
            assert!(stacked_width(capture) <= stacked_width(Mode::Screenshot));
        }
        assert_eq!(widest(modes_width), modes_width(Mode::Screenshot));
        assert_eq!(widest(full_width), full_width(Mode::Screenshot));
    }

    #[test]
    fn a_recording_bar_with_its_devices_stays_whole_on_a_1280_display() {
        let work = rect(0., 25., 1280., 775.);
        for capture in [Mode::Studio, Mode::Instant] {
            for selected in [false, true] {
                let layout = hud_layout(capture, selected, work.width, 54., 12.);
                assert!(!layout.stacked, "{capture:?}");
                let (x, y) = if selected {
                    let selection = rect(900., 500., 300., 200.);
                    follow_origin(selection, layout.frame, work, 2.).0
                } else {
                    bar_origin(work, layout.frame.0, layout.frame.0)
                };
                assert!(x >= work.x + EDGE_MARGIN, "{capture:?} {selected}");
                assert!(x + layout.frame.0 <= work.x + work.width - EDGE_MARGIN);
                assert!(y + layout.size.1 <= work.y + work.height - EDGE_MARGIN);
            }
        }
    }

    #[test]
    fn escape_closes_a_device_menu_before_anything_else() {
        assert_eq!(hud_escape(true, true, true), HudEscape::DeviceMenu);
        assert_eq!(hud_escape(true, false, false), HudEscape::DeviceMenu);
        assert_eq!(hud_escape(false, true, true), HudEscape::RatioMenu);
        assert_eq!(hud_escape(false, false, true), HudEscape::SizeEdit);
        assert_eq!(hud_escape(false, false, false), HudEscape::Picker);
    }

    #[test]
    fn the_window_outline_clears_while_a_selection_exists() {
        assert!(shows_window_outline(false, false, false, false));
        assert!(!shows_window_outline(false, true, false, false));
        assert!(!shows_window_outline(true, false, false, false));
        assert!(!shows_window_outline(false, false, true, false));
        assert!(!shows_window_outline(false, false, false, true));
    }

    #[test]
    fn record_target_available_checks_windows_only() {
        let id = scap_targets::WindowId::from_str("42").unwrap();
        let window = ScreenCaptureTarget::Window { id: id.clone() };
        assert!(!record_target_available(&window, |_| false));
        assert!(record_target_available(&window, |candidate| *candidate == id));

        let display = ScreenCaptureTarget::Display {
            id: DisplayId::from_str("1").unwrap(),
        };
        assert!(record_target_available(&display, |_| false));
    }
}
