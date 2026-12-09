use std::time::{Duration, Instant};

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{App, Global};
use serde_json::{Map, Value};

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
    Record,
}

impl HudMode {
    pub const BAR: [Self; 7] = [
        Self::Area,
        Self::Fullscreen,
        Self::Window,
        Self::Scrolling,
        Self::Timer,
        Self::Text,
        Self::Record,
    ];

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

    pub fn hint_keys(self) -> &'static str {
        match self {
            Self::Window => "Space/W",
            mode => mode.key_label(),
        }
    }

    pub fn divider_before(self) -> bool {
        matches!(self, Self::Text | Self::Record)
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
        "r" => HudKey::Mode(HudMode::Record),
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

#[derive(Default)]
struct Hooks {
    scrolling: Option<CaptureHook>,
    timer: Option<CaptureHook>,
    text: Option<CaptureHook>,
}

impl Global for Hooks {}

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

/// How long an opening session waits for the overlays before it lapses, so
/// a picker that never opened cannot turn a later Screenshot Area into one.
const OPENING_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Closed,
    Opening(Instant),
    Open,
}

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
}

pub fn help_line(dragging: bool, selected: bool) -> Option<HelpLine> {
    match (dragging, selected) {
        (true, _) => None,
        (false, true) => Some(HelpLine::Selected),
        (false, false) => Some(HelpLine::Start),
    }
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
fn watch_displays(cx: &mut App) {
    let session = cx.global_mut::<Session>();
    session.watch += 1;
    let watch = session.watch;
    let current =
        move |cx: &App| active(cx) && cx.try_global::<Session>().is_some_and(|s| s.watch == watch);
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
    let owner = selection_display(cx);
    let carried = owner.and_then(|owner| {
        overlay_on(&owner, cx)?
            .update(cx, |view, _, cx| view.all_in_one_selection(cx))
            .ok()
            .flatten()
    });
    end(cx);
    crate::app_windows::close_target_overlays(cx);
    cx.global_mut::<Session>().carried = Some(carried);
    start(false, cx);
}

/// The picker's global Escape reaches the HUD first: it closes an open ratio
/// menu or size edit before the picker itself.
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
            window_pending: None,
            window_reveal_at: None,
            help: false,
            owner: None,
            carried: None,
            watch: 0,
            _observer: Some(observer),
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
    start(true, cx);
}

/// `fresh` is a new open, which counts towards the help line's first opens;
/// a reopen after a display change keeps the line as it was.
fn start(fresh: bool, cx: &mut App) {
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
    tracing::info!(fresh, "All-In-One opened");
    crate::app_windows::arm_screenshot_picker(TargetType::Area, cx);
    #[cfg(target_os = "macos")]
    take_keyboard(cx);
    watch_displays(cx);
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

pub fn copy_to_clipboard(target: ScreenCaptureTarget, cx: &mut App) {
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal() {
        wayland_copy_to_clipboard(target, cx);
        return;
    }
    let bar_hold = crate::controls_window::hide_for_capture(cx);
    let settle = crate::app_windows::prepare_for_screenshot_capture(cx)
        | crate::pinned_screenshots::hide_chrome_for_capture(cx)
        | bar_hold.was_up;
    static COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let copy = COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("cap-all-in-one-{}-{copy}.png", std::process::id()));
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
            let file = std::io::BufWriter::new(std::fs::File::create(&written)?);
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
                let copied =
                    cx.update(|cx| crate::platform::copy_image_to_clipboard(path.clone(), cx));
                if let Err(error) = copied.await {
                    tracing::error!("copying the selection to the clipboard failed: {error}");
                }
            }
            Err(error) => tracing::error!("capturing the selection to copy failed: {error:#}"),
        }
        std::fs::remove_file(&path).ok();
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

/// Wayland: Quick Capture's copy as the screenshot flow takes a copied
/// screenshot there. The desktop is asked first, while the picker has the
/// focus; the picker then draws an empty frame and stays up, empty, until the
/// copy is written, because only a focused app may set the clipboard.
#[cfg(target_os = "linux")]
fn wayland_copy_to_clipboard(target: ScreenCaptureTarget, cx: &mut App) {
    if !crate::screenshot::wayland_screenshots_are_allowed() {
        let request = gpui_tokio::Tokio::spawn_result(
            cx,
            cap_recording::screenshot::request_wayland_screenshot_permission(),
        );
        cx.spawn(async move |cx| match request.await {
            Ok(()) => {
                crate::screenshot::wayland_screenshots_allowed();
                tracing::info!("the desktop allows Cap's screenshots");
                cx.update(|cx| wayland_copy_to_clipboard(target, cx));
            }
            // The picker is still up, so the user can try again.
            Err(error) => tracing::error!("capturing the selection to copy failed: {error:#}"),
        })
        .detach();
        return;
    }
    let emptied = crate::app_windows::empty_overlays_for_screenshot(cx);
    cx.spawn(async move |cx| {
        if let Some(emptied) = emptied {
            emptied.await;
        }
        cx.update(|cx| wayland_copy_with_held_picker(target, cx));
    })
    .detach();
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
struct WaylandCopyFile {
    path: std::path::PathBuf,
    file: std::fs::File,
}

#[cfg(target_os = "linux")]
impl WaylandCopyFile {
    fn write(
        path: std::path::PathBuf,
        encode: impl FnOnce(&std::fs::File) -> anyhow::Result<()>,
    ) -> anyhow::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt as _;

        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let owned = Self { path, file };
        encode(&owned.file)?;
        Ok(owned)
    }
}

#[cfg(target_os = "linux")]
impl Drop for WaylandCopyFile {
    fn drop(&mut self) {
        use std::os::unix::fs::MetadataExt as _;

        if let (Ok(owned), Ok(current)) = (self.file.metadata(), self.path.symlink_metadata())
            && owned.dev() == current.dev()
            && owned.ino() == current.ino()
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(target_os = "linux")]
fn wayland_copy_with_held_picker(target: ScreenCaptureTarget, cx: &mut App) {
    let bar_hold = crate::controls_window::hide_for_capture(cx);
    crate::pinned_screenshots::hide_chrome_for_capture(cx);
    let held: Vec<gpui::AnyWindowHandle> = crate::app_windows::hold_picker_for_copy(cx)
        .into_iter()
        .map(Into::into)
        .collect();
    static COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let copy = COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "cap-all-in-one-wayland-{}-{copy}.png",
        std::process::id()
    ));
    let task = gpui_tokio::Tokio::spawn_result(cx, async move {
        // The pause the screenshot flow keeps for what the compositor draws
        // around the windows that just left.
        tokio::time::sleep(Duration::from_millis(150)).await;
        let meta = crate::screenshot_output::target_meta(&target);
        let image = crate::screenshot::capture_screen(target).await?;
        tokio::task::spawn_blocking(move || {
            WaylandCopyFile::write(path, |file| {
                use std::io::Write as _;
                let chunks = cap_gpui_kernels::image_meta::png_chunks(&meta);
                let file = std::io::BufWriter::new(file);
                let mut out = cap_gpui_kernels::image_meta::PngChunkWriter::new(file, chunks);
                image.write_with_encoder(image::codecs::png::PngEncoder::new(&mut out))?;
                out.flush()?;
                Ok(())
            })
        })
        .await?
    });
    cx.spawn(async move |cx| {
        let captured = task.await;
        cx.update(|cx| crate::controls_window::show_after_capture(bar_hold, cx));
        match captured {
            Ok(copy) => {
                crate::app_sounds::AppSound::Notification.play();
                match crate::app_windows::copy_with_held_picker(held, copy.path.clone(), cx).await {
                    Ok(()) => tracing::info!("Quick Capture selection copied"),
                    Err(error) => {
                        tracing::error!("copying the selection to the clipboard failed: {error}")
                    }
                }
            }
            Err(error) => {
                tracing::error!("capturing the selection to copy failed: {error:#}");
                cx.update(|cx| crate::app_windows::release_held_picker_after_copy(held, cx));
            }
        }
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

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_copy_preserves_an_existing_file_on_collision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy.png");
        std::fs::write(&path, b"another copy").unwrap();
        let result = WaylandCopyFile::write(path.clone(), |_| panic!("opened an existing file"));
        let error = result.expect_err("the name is already taken");
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(path).unwrap(), b"another copy");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_copy_removes_partial_output_on_write_failure() {
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy.png");
        let result = WaylandCopyFile::write(path.clone(), |mut file| {
            file.write_all(b"partial")?;
            assert_eq!(std::fs::read(&path)?, b"partial");
            anyhow::bail!("encoding failed")
        });
        assert_eq!(result.unwrap_err().to_string(), "encoding failed");
        assert!(!path.try_exists().unwrap());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_copy_keeps_private_output_until_the_clipboard_is_done() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy.png");
        let copy = WaylandCopyFile::write(path.clone(), |mut file| {
            file.write_all(b"image")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read(&copy.path).unwrap(), b"image");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        drop(copy);
        assert!(!path.try_exists().unwrap());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_copy_leaves_a_replacement_at_the_same_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy.png");
        let copy = WaylandCopyFile::write(path.clone(), |_| Ok(())).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"replacement").unwrap();
        drop(copy);
        assert_eq!(std::fs::read(path).unwrap(), b"replacement");
    }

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
        assert_eq!(HudMode::Record.look(true, false), ModeLook::Ready);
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
            ("r", HudMode::Record),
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
        assert_eq!(help_line(false, false), Some(HelpLine::Start));
        assert_eq!(help_line(false, true), Some(HelpLine::Selected));
        assert_eq!(help_line(true, false), None);
        assert_eq!(help_line(true, true), None);
    }

    #[test]
    fn the_window_outline_clears_while_a_selection_exists() {
        assert!(shows_window_outline(false, false, false, false));
        assert!(!shows_window_outline(false, true, false, false));
        assert!(!shows_window_outline(true, false, false, false));
        assert!(!shows_window_outline(false, false, true, false));
        assert!(!shows_window_outline(false, false, false, true));
    }
}
