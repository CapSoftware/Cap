use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use cap_project::{
    Annotation, AnnotationKind, AnnotationStyle, AnnotationType, ArrowStyle, CounterStyle,
    MaskType, RedactStyle, SpotlightShape, TextStyle,
};
use serde_json::{Map, Value};

use crate::screenshot_annotations::{
    Rect, Tool, draw_points, normalized_rect, parse_css_rgba, smooth_path,
    PathSegment,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    Color,
    Size,
    ArrowStyle,
    TextSize,
    TextStyle,
    RedactStyle,
    Intensity,
    SpotlightShape,
    Dim,
    CounterStyle,
    Opacity,
    Lock,
}

pub fn controls(tool: Tool) -> &'static [Control] {
    use Control::*;
    match tool {
        Tool::Select => &[],
        Tool::Rectangle | Tool::Circle | Tool::Line => &[Color, Size],
        Tool::FilledRectangle => &[Color],
        Tool::Arrow => &[Color, Size, ArrowStyle],
        Tool::Text => &[Color, TextSize, TextStyle],
        Tool::Mask => &[RedactStyle, Intensity],
        Tool::Spotlight => &[SpotlightShape, Dim],
        Tool::Counter => &[Color, Size, CounterStyle],
        Tool::Draw => &[Color, Size, Lock],
        // No opacity control: the reference highlighter has none; it keeps the default alpha.
        Tool::Highlighter => &[Color, Size, Lock],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolGroup {
    Shapes,
    Pens,
    Redaction,
}

impl ToolGroup {
    pub const ALL: [ToolGroup; 3] = [ToolGroup::Shapes, ToolGroup::Pens, ToolGroup::Redaction];

    pub fn tools(self) -> &'static [Tool] {
        match self {
            ToolGroup::Shapes => &[
                Tool::Rectangle,
                Tool::FilledRectangle,
                Tool::Circle,
                Tool::Line,
                Tool::Arrow,
            ],
            ToolGroup::Pens => &[Tool::Draw, Tool::Highlighter],
            ToolGroup::Redaction => &[Tool::Mask, Tool::Spotlight],
        }
    }

    pub fn of(tool: Tool) -> Option<ToolGroup> {
        ToolGroup::ALL
            .into_iter()
            .find(|group| group.tools().contains(&tool))
    }

    pub fn id(self) -> &'static str {
        match self {
            ToolGroup::Shapes => "shapes",
            ToolGroup::Pens => "pens",
            ToolGroup::Redaction => "redaction",
        }
    }

    fn key(self) -> &'static str {
        match self {
            ToolGroup::Shapes => keys::LAST_SHAPE,
            ToolGroup::Pens => keys::LAST_PEN,
            ToolGroup::Redaction => keys::LAST_REDACTION,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSlot {
    Single(Tool),
    Group(ToolGroup),
}

pub const TOOL_SLOTS: [ToolSlot; 6] = [
    ToolSlot::Single(Tool::Select),
    ToolSlot::Group(ToolGroup::Shapes),
    ToolSlot::Single(Tool::Text),
    ToolSlot::Single(Tool::Counter),
    ToolSlot::Group(ToolGroup::Pens),
    ToolSlot::Group(ToolGroup::Redaction),
];

pub fn slot_of(tool: Tool) -> ToolSlot {
    ToolGroup::of(tool).map_or(ToolSlot::Single(tool), ToolSlot::Group)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySlot {
    SizeUp,
    SizeDown,
    Tool(Tool),
}

impl KeySlot {
    pub const ALL: [KeySlot; 14] = [
        KeySlot::SizeUp,
        KeySlot::SizeDown,
        KeySlot::Tool(Tool::Select),
        KeySlot::Tool(Tool::Draw),
        KeySlot::Tool(Tool::Highlighter),
        KeySlot::Tool(Tool::Line),
        KeySlot::Tool(Tool::Text),
        KeySlot::Tool(Tool::Arrow),
        KeySlot::Tool(Tool::Counter),
        KeySlot::Tool(Tool::Circle),
        KeySlot::Tool(Tool::Mask),
        KeySlot::Tool(Tool::Spotlight),
        KeySlot::Tool(Tool::Rectangle),
        KeySlot::Tool(Tool::FilledRectangle),
    ];

    pub fn id(self) -> &'static str {
        match self {
            KeySlot::SizeUp => "sizeUp",
            KeySlot::SizeDown => "sizeDown",
            KeySlot::Tool(tool) => tool.id(),
        }
    }

    pub fn default_key(self) -> String {
        match self {
            KeySlot::SizeUp => "=".into(),
            KeySlot::SizeDown => "-".into(),
            KeySlot::Tool(tool) => tool.shortcut().to_ascii_lowercase(),
        }
    }

    pub fn label(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            KeySlot::SizeUp => tr::screenshot_tools::keys::increase_size(),
            KeySlot::SizeDown => tr::screenshot_tools::keys::decrease_size(),
            KeySlot::Tool(Tool::Select) => tr::screenshot_tools::keys::move_tool(),
            KeySlot::Tool(Tool::Rectangle) => tr::screenshot_tools::keys::rectangle(),
            KeySlot::Tool(Tool::FilledRectangle) => tr::screenshot_tools::keys::filled_rectangle(),
            KeySlot::Tool(Tool::Circle) => tr::screenshot_tools::keys::ellipse(),
            KeySlot::Tool(Tool::Line) => tr::screenshot_tools::keys::line(),
            KeySlot::Tool(Tool::Arrow) => tr::screenshot_tools::keys::arrow(),
            KeySlot::Tool(Tool::Text) => tr::screenshot_tools::keys::text_tool(),
            KeySlot::Tool(Tool::Mask) => tr::screenshot_tools::keys::redact(),
            KeySlot::Tool(Tool::Spotlight) => tr::screenshot_tools::keys::spotlight(),
            KeySlot::Tool(Tool::Counter) => tr::screenshot_tools::keys::counter(),
            KeySlot::Tool(Tool::Draw) => tr::screenshot_tools::keys::draw(),
            KeySlot::Tool(Tool::Highlighter) => tr::screenshot_tools::keys::highlighter(),
        }
    }
}

/// One plain key the editor does not keep for itself: the size presets 1-6,
/// Background (B), Crop (K) and the editing keys stay fixed.
pub fn bindable_key(key: &str) -> bool {
    let mut chars = key.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return false;
    };
    !ch.is_whitespace() && !ch.is_control() && !matches!(ch, '1'..='6' | 'b' | 'k')
}

pub fn stored_tool_keys() -> Map<String, Value> {
    if cfg!(test) {
        return Map::new();
    }
    crate::store::store_section(SECTION)
        .get(keys::TOOL_KEYS)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

pub fn key_for(stored: &Map<String, Value>, slot: KeySlot) -> String {
    stored
        .get(slot.id())
        .and_then(Value::as_str)
        .filter(|key| bindable_key(key))
        .map(str::to_string)
        .unwrap_or_else(|| slot.default_key())
}

pub fn slot_for_key(stored: &Map<String, Value>, key: &str) -> Option<KeySlot> {
    let key = key.to_lowercase();
    KeySlot::ALL
        .into_iter()
        .find(|slot| key_for(stored, *slot) == key)
}

pub fn rebind_key(stored: &Map<String, Value>, slot: KeySlot, key: &str) -> Map<String, Value> {
    let key = key.to_lowercase();
    let previous = key_for(stored, slot);
    let mut next = Map::new();
    for other in KeySlot::ALL {
        let current = key_for(stored, other);
        let value = if other == slot {
            key.clone()
        } else if current == key {
            previous.clone()
        } else {
            current
        };
        if value != other.default_key() {
            next.insert(other.id().into(), Value::from(value));
        }
    }
    next
}

pub fn size_index_for_key(key: &str) -> Option<usize> {
    match key {
        "1" => Some(0),
        "2" => Some(1),
        "3" => Some(2),
        "4" => Some(3),
        "5" => Some(4),
        "6" => Some(5),
        _ => None,
    }
}

pub fn tool_for_annotation(annotation: &Annotation) -> Tool {
    match kind_of(annotation) {
        Some(AnnotationKind::Line) => return Tool::Line,
        Some(AnnotationKind::FilledRectangle) => return Tool::FilledRectangle,
        Some(AnnotationKind::Highlighter) => return Tool::Highlighter,
        Some(AnnotationKind::Spotlight) => return Tool::Spotlight,
        Some(AnnotationKind::Counter) => return Tool::Counter,
        None => {}
    }
    match annotation.annotation_type {
        AnnotationType::Arrow => Tool::Arrow,
        AnnotationType::Circle => Tool::Circle,
        AnnotationType::Rectangle => Tool::Rectangle,
        AnnotationType::Text => Tool::Text,
        AnnotationType::Mask => Tool::Mask,
        AnnotationType::Draw => Tool::Draw,
    }
}

pub fn kind_of(annotation: &Annotation) -> Option<AnnotationKind> {
    annotation.style.as_ref().and_then(|style| style.kind)
}

pub fn is_kind(annotation: &Annotation, kind: AnnotationKind) -> bool {
    kind_of(annotation) == Some(kind)
}

pub const STROKE_WIDTHS: [f64; 6] = [1., 3., 7., 10., 15., 25.];
pub const COUNTER_SIZES: [f64; 6] = [11., 14., 20., 24., 31., 45.];
pub const DEFAULT_COUNTER_SIZE: f64 = 20.;
pub const COUNTER_DIAMETER_PER_SIZE: f64 = 1.4;
pub const TEXT_SIZES: [f64; 13] = [
    10., 13., 16., 20., 24., 30., 36., 48., 72., 96., 144., 216., 288.,
];
pub const TEXT_KEY_SIZES: [f64; 6] = [13., 20., 30., 48., 72., 144.];
pub const REDACT_LEVELS: [f64; 6] = [6., 10., 16., 24., 34., 46.];
pub const DEFAULT_STROKE_INDEX: usize = 2;
pub const DEFAULT_TEXT_SIZE: f64 = 30.;
pub const DEFAULT_REDACT_LEVEL: f64 = 17.4;
pub const REDACT_RANGE: (f64, f64) = (4., 50.);
pub const DEFAULT_SPOTLIGHT_DIM: f64 = 0.45;
pub const DEFAULT_HIGHLIGHTER_OPACITY: f64 = 0.3;
pub const DEFAULT_BEND: f64 = -0.22;
pub const DUPLICATE_OFFSET: f64 = 20.;

// The reference draws a 14 pt band at width 7.
pub fn highlighter_band(width: f64) -> f64 {
    width * 2.
}

pub fn highlighter_width(band: f64) -> f64 {
    (band / 2.).max(1.)
}

pub fn pen_cursor_size(tool: Tool, width: f64, zoom: f64) -> Option<(f64, f64)> {
    let across = width * zoom + 2.;
    match tool {
        Tool::Draw => Some((across, across)),
        Tool::Highlighter => Some((across, (width * 2. + 2.) * zoom)),
        _ => None,
    }
}

pub fn counter_diameter(size: f64) -> f64 {
    size * COUNTER_DIAMETER_PER_SIZE
}
pub const FAVORITES_LIMIT: usize = 10;

pub fn nearest_index(values: &[f64], value: f64) -> usize {
    values
        .iter()
        .enumerate()
        .min_by(|a, b| {
            (a.1 - value)
                .abs()
                .partial_cmp(&(b.1 - value).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map_or(0, |(index, _)| index)
}

pub fn step_size(values: &[f64], value: f64, up: bool) -> f64 {
    let index = nearest_index(values, value);
    let next = if up {
        (index + 1).min(values.len() - 1)
    } else {
        index.saturating_sub(1)
    };
    values[next]
}

pub const PALETTE: [(&str, fn() -> &'static str); 10] = [
    ("#000000", crate::i18n::tr::screenshot_tools::color::black),
    ("#F93442", crate::i18n::tr::screenshot_tools::color::red),
    ("#FF8C00", crate::i18n::tr::screenshot_tools::color::orange),
    ("#FFE100", crate::i18n::tr::screenshot_tools::color::yellow),
    ("#40D652", crate::i18n::tr::screenshot_tools::color::green),
    ("#2ECFC2", crate::i18n::tr::screenshot_tools::color::teal),
    ("#007AFF", crate::i18n::tr::screenshot_tools::color::blue),
    ("#8A52FF", crate::i18n::tr::screenshot_tools::color::purple),
    ("#FF2E6B", crate::i18n::tr::screenshot_tools::color::pink),
    ("#FFFFFF", crate::i18n::tr::screenshot_tools::color::white),
];
pub const DEFAULT_COLOR: &str = "#F93442";

pub fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

pub fn normalize_hex(value: &str) -> Option<String> {
    let digits = value.trim().trim_start_matches('#');
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", digits.to_ascii_uppercase()))
}

pub fn add_favorite(favorites: &mut Vec<String>, color: &str) -> Result<(), ()> {
    let Some(color) = normalize_hex(color) else {
        return Ok(());
    };
    if favorites.iter().any(|existing| *existing == color) {
        return Ok(());
    }
    if favorites.len() >= FAVORITES_LIMIT {
        return Err(());
    }
    favorites.insert(0, color);
    Ok(())
}

pub fn contrast(rgb: [u8; 3]) -> [u8; 3] {
    let luma = 0.299 * f64::from(rgb[0]) + 0.587 * f64::from(rgb[1]) + 0.114 * f64::from(rgb[2]);
    if luma > 170. { [0, 0, 0] } else { [255, 255, 255] }
}

pub fn color_of(annotation: &Annotation) -> String {
    if matches!(
        kind_of(annotation),
        Some(AnnotationKind::FilledRectangle | AnnotationKind::Counter)
    ) {
        annotation.fill_color.clone()
    } else {
        annotation.stroke_color.clone()
    }
}

pub fn apply_color(annotation: &mut Annotation, color: &str) -> bool {
    let tool = tool_for_annotation(annotation);
    if !controls(tool).contains(&Control::Color) {
        return false;
    }
    let field = if matches!(tool, Tool::FilledRectangle | Tool::Counter) {
        &mut annotation.fill_color
    } else {
        &mut annotation.stroke_color
    };
    if field == color {
        return false;
    }
    *field = color.to_string();
    true
}

pub const SECTION: &str = "screenshot_annotate";

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSettings {
    pub tool: Tool,
    pub color: String,
    pub stroke_width: f64,
    pub counter_size: f64,
    pub text_size: f64,
    pub arrow_style: ArrowStyle,
    pub text_style: TextStyle,
    pub redact_style: RedactStyle,
    pub redact_level: f64,
    pub spotlight_shape: SpotlightShape,
    pub spotlight_dim: f64,
    pub counter_style: CounterStyle,
    pub counter_start: i64,
    pub highlighter_opacity: f64,
    pub lock_canvas: bool,
    pub favorites: Vec<String>,
    pub inverse_arrow: bool,
    pub smooth_drawing: bool,
    pub draw_shadow: bool,
    pub show_color_names: bool,
    /// Indexed by `ToolGroup as usize`.
    pub group_last: [Tool; 3],
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            tool: Tool::Rectangle,
            color: DEFAULT_COLOR.to_string(),
            stroke_width: STROKE_WIDTHS[DEFAULT_STROKE_INDEX],
            counter_size: DEFAULT_COUNTER_SIZE,
            text_size: DEFAULT_TEXT_SIZE,
            arrow_style: ArrowStyle::Standard,
            text_style: TextStyle::Standard,
            redact_style: RedactStyle::Pixelate,
            redact_level: DEFAULT_REDACT_LEVEL,
            spotlight_shape: SpotlightShape::RoundedRectangle,
            spotlight_dim: DEFAULT_SPOTLIGHT_DIM,
            counter_style: CounterStyle::Numbers,
            counter_start: 1,
            highlighter_opacity: DEFAULT_HIGHLIGHTER_OPACITY,
            lock_canvas: false,
            favorites: Vec::new(),
            inverse_arrow: false,
            smooth_drawing: true,
            draw_shadow: true,
            show_color_names: false,
            group_last: [Tool::Rectangle, Tool::Draw, Tool::Mask],
        }
    }
}

pub mod keys {
    pub const TOOL: &str = "tool";
    pub const COLOR: &str = "color";
    pub const STROKE_WIDTH: &str = "strokeWidth";
    pub const COUNTER_SIZE: &str = "counterSize";
    pub const TEXT_SIZE: &str = "textSize";
    pub const ARROW_STYLE: &str = "arrowStyle";
    pub const TEXT_STYLE: &str = "textStyle";
    pub const REDACT_STYLE: &str = "redactStyle";
    pub const REDACT_LEVEL: &str = "redactLevel";
    pub const SPOTLIGHT_SHAPE: &str = "spotlightShape";
    pub const SPOTLIGHT_DIM: &str = "spotlightDim";
    pub const COUNTER_STYLE: &str = "counterStyle";
    pub const COUNTER_START: &str = "counterStart";
    pub const HIGHLIGHTER_OPACITY: &str = "highlighterOpacity";
    pub const LOCK_CANVAS: &str = "lockCanvas";
    pub const FAVORITES: &str = "favoriteColors";
    pub const LAST_SHAPE: &str = "lastShapeTool";
    pub const LAST_PEN: &str = "lastPenTool";
    pub const LAST_REDACTION: &str = "lastRedactionTool";
    pub const TOOL_KEYS: &str = "toolKeys";
    pub const INVERSE_ARROW: &str = "inverseArrowDirection";
    pub const SMOOTH_DRAWING: &str = "smoothDrawing";
    pub const DRAW_SHADOW: &str = "drawShadow";
    pub const SHOW_COLOR_NAMES: &str = "showColorNames";
}

type PendingSave = (Map<String, Value>, Vec<FavoriteOp>);
static SAVE_PENDING: Mutex<Option<PendingSave>> = Mutex::new(None);
// The saved colours once every queued change is written. Reads come from here: replaying queued
// changes over a file the writer has already updated can swap colours (two chained replacements).
static FAVORITES_AFTER_SAVES: Mutex<Option<Vec<String>>> = Mutex::new(None);

fn record_favorite_ops(
    favorites: &mut Option<Vec<String>>,
    stored: impl FnOnce() -> Vec<String>,
    ops: &[FavoriteOp],
) {
    apply_favorite_ops(favorites.get_or_insert_with(stored), ops);
}

#[derive(Debug, Clone, PartialEq)]
pub enum FavoriteOp {
    Add(String),
    Remove(String),
    Replace(String, String),
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

pub fn favorite_ops(before: &[String], after: &[String]) -> Vec<FavoriteOp> {
    // A colour swapped in place keeps its slot.
    let replaced = |index: usize| {
        let (old, new) = (before.get(index)?, after.get(index)?);
        (!after.contains(old) && !before.contains(new)).then(|| (old.clone(), new.clone()))
    };
    let mut ops: Vec<FavoriteOp> = (0..before.len().min(after.len()))
        .filter_map(replaced)
        .map(|(old, new)| FavoriteOp::Replace(old, new))
        .collect();
    let swapped = |color: &String| {
        ops.iter()
            .any(|op| matches!(op, FavoriteOp::Replace(old, new) if old == color || new == color))
    };
    let mut rest: Vec<FavoriteOp> = before
        .iter()
        .filter(|color| !after.contains(color) && !swapped(color))
        .map(|color| FavoriteOp::Remove(color.clone()))
        .collect();
    rest.extend(
        after
            .iter()
            .rev()
            .filter(|color| !before.contains(color) && !swapped(color))
            .map(|color| FavoriteOp::Add(color.clone())),
    );
    ops.extend(rest);
    ops
}

pub fn apply_favorite_ops(list: &mut Vec<String>, ops: &[FavoriteOp]) {
    for op in ops {
        match op {
            FavoriteOp::Remove(color) => list.retain(|entry| entry != color),
            FavoriteOp::Add(color) => {
                if !list.contains(color) && list.len() < FAVORITES_LIMIT {
                    list.insert(0, color.clone());
                }
            }
            FavoriteOp::Replace(old, new) => match list.iter().position(|entry| entry == old) {
                Some(index) if !list.contains(new) => list[index] = new.clone(),
                Some(index) => {
                    list.remove(index);
                }
                None => apply_favorite_ops(list, &[FavoriteOp::Add(new.clone())]),
            },
        }
    }
}
static SAVE_WRITER_RUNNING: AtomicBool = AtomicBool::new(false);

/// Quitting does not wait for the writer thread, so queued tool choices are written here.
pub fn flush_saves() {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    loop {
        let queued = SAVE_PENDING.lock().is_ok_and(|pending| pending.is_some());
        let running = SAVE_WRITER_RUNNING.load(Ordering::SeqCst);
        if (!queued && !running) || std::time::Instant::now() > deadline {
            return;
        }
        if !SAVE_WRITER_RUNNING.swap(true, Ordering::SeqCst) {
            drain_saves();
        } else {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

fn drain_saves() {
    loop {
        let Some((map, ops)) = SAVE_PENDING.lock().ok().and_then(|mut pending| {
            let Some(taken) = pending.take() else {
                SAVE_WRITER_RUNNING.store(false, Ordering::SeqCst);
                return None;
            };
            Some(taken)
        }) else {
            return;
        };
        let written = crate::store::update_store_section(SECTION, |section| {
            for (key, value) in &map {
                section.insert(key.clone(), value.clone());
            }
            if !ops.is_empty() {
                let mut list = string_list(section.get(keys::FAVORITES));
                apply_favorite_ops(&mut list, &ops);
                section.insert(keys::FAVORITES.into(), Value::from(list));
            }
            true
        });
        let Ok(mut pending) = SAVE_PENDING.lock() else {
            SAVE_WRITER_RUNNING.store(false, Ordering::SeqCst);
            return;
        };
        // A failed write goes back ahead of newer changes; the next save retries it.
        if !written {
            let (mut map, mut ops) = (map, ops);
            if let Some((newer, newer_ops)) = pending.take() {
                map.extend(newer);
                ops.extend(newer_ops);
            }
            *pending = Some((map, ops));
            SAVE_WRITER_RUNNING.store(false, Ordering::SeqCst);
            return;
        }
    }
}

pub const SETTINGS_KEYS: [&str; 4] = [
    keys::INVERSE_ARROW,
    keys::SMOOTH_DRAWING,
    keys::DRAW_SHADOW,
    keys::SHOW_COLOR_NAMES,
];

fn enum_value<T: serde::Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn enum_from<T: serde::de::DeserializeOwned>(map: &Map<String, Value>, key: &str) -> Option<T> {
    map.get(key)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

fn number_in(map: &Map<String, Value>, key: &str, min: f64, max: f64) -> Option<f64> {
    map.get(key)
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(min, max))
}

impl ToolSettings {
    pub fn load() -> Self {
        if cfg!(test) {
            return Self::default();
        }
        Self::from_map(&crate::store::store_section(SECTION))
    }

    pub fn from_map(map: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        let flag = |key: &str, fallback: bool| map.get(key).and_then(Value::as_bool).unwrap_or(fallback);
        let mut settings = Self {
            tool: map
                .get(keys::TOOL)
                .and_then(Value::as_str)
                .and_then(|id| Tool::ALL.into_iter().find(|tool| tool.id() == id))
                .unwrap_or(defaults.tool),
            color: map
                .get(keys::COLOR)
                .and_then(Value::as_str)
                .and_then(normalize_hex)
                .unwrap_or(defaults.color),
            stroke_width: number_in(map, keys::STROKE_WIDTH, 1., 64.).unwrap_or(defaults.stroke_width),
            counter_size: number_in(map, keys::COUNTER_SIZE, 6., 120.)
                .unwrap_or(defaults.counter_size),
            text_size: number_in(map, keys::TEXT_SIZE, 6., 400.).unwrap_or(defaults.text_size),
            arrow_style: enum_from(map, keys::ARROW_STYLE).unwrap_or(defaults.arrow_style),
            text_style: enum_from(map, keys::TEXT_STYLE).unwrap_or(defaults.text_style),
            redact_style: enum_from(map, keys::REDACT_STYLE).unwrap_or(defaults.redact_style),
            redact_level: number_in(map, keys::REDACT_LEVEL, REDACT_RANGE.0, REDACT_RANGE.1)
                .unwrap_or(defaults.redact_level),
            spotlight_shape: enum_from(map, keys::SPOTLIGHT_SHAPE).unwrap_or(defaults.spotlight_shape),
            spotlight_dim: number_in(map, keys::SPOTLIGHT_DIM, 0., 0.95)
                .unwrap_or(defaults.spotlight_dim),
            counter_style: enum_from(map, keys::COUNTER_STYLE).unwrap_or(defaults.counter_style),
            counter_start: map
                .get(keys::COUNTER_START)
                .and_then(Value::as_i64)
                .map(|start| start.clamp(0, 9999))
                .unwrap_or(defaults.counter_start),
            highlighter_opacity: number_in(map, keys::HIGHLIGHTER_OPACITY, 0.1, 1.)
                .unwrap_or(defaults.highlighter_opacity),
            lock_canvas: flag(keys::LOCK_CANVAS, defaults.lock_canvas),
            favorites: map
                .get(keys::FAVORITES)
                .and_then(Value::as_array)
                .map(|items| {
                    let mut favorites: Vec<String> = Vec::new();
                    for color in items.iter().filter_map(Value::as_str).filter_map(normalize_hex) {
                        if favorites.len() < FAVORITES_LIMIT && !favorites.contains(&color) {
                            favorites.push(color);
                        }
                    }
                    favorites
                })
                .unwrap_or_default(),
            inverse_arrow: flag(keys::INVERSE_ARROW, defaults.inverse_arrow),
            smooth_drawing: flag(keys::SMOOTH_DRAWING, defaults.smooth_drawing),
            draw_shadow: flag(keys::DRAW_SHADOW, defaults.draw_shadow),
            show_color_names: flag(keys::SHOW_COLOR_NAMES, defaults.show_color_names),
            group_last: ToolGroup::ALL.map(|group| {
                map.get(group.key())
                    .and_then(Value::as_str)
                    .and_then(|id| group.tools().iter().copied().find(|tool| tool.id() == id))
                    .unwrap_or(defaults.group_last[group as usize])
            }),
        };
        settings.remember_tool(settings.tool);
        settings
    }

    pub fn last_in(&self, group: ToolGroup) -> Tool {
        self.group_last[group as usize]
    }

    pub fn shown_in(&self, group: ToolGroup) -> Tool {
        if ToolGroup::of(self.tool) == Some(group) {
            self.tool
        } else {
            self.last_in(group)
        }
    }

    pub fn remember_tool(&mut self, tool: Tool) {
        if let Some(group) = ToolGroup::of(tool) {
            self.group_last[group as usize] = tool;
        }
    }

    pub fn to_map(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert(keys::TOOL.into(), Value::from(self.tool.id()));
        for group in ToolGroup::ALL {
            map.insert(group.key().into(), Value::from(self.last_in(group).id()));
        }
        map.insert(keys::COLOR.into(), Value::from(self.color.clone()));
        map.insert(keys::STROKE_WIDTH.into(), Value::from(self.stroke_width));
        map.insert(keys::COUNTER_SIZE.into(), Value::from(self.counter_size));
        map.insert(keys::TEXT_SIZE.into(), Value::from(self.text_size));
        map.insert(keys::ARROW_STYLE.into(), enum_value(self.arrow_style));
        map.insert(keys::TEXT_STYLE.into(), enum_value(self.text_style));
        map.insert(keys::REDACT_STYLE.into(), enum_value(self.redact_style));
        map.insert(keys::REDACT_LEVEL.into(), Value::from(self.redact_level));
        map.insert(keys::SPOTLIGHT_SHAPE.into(), enum_value(self.spotlight_shape));
        map.insert(keys::SPOTLIGHT_DIM.into(), Value::from(self.spotlight_dim));
        map.insert(keys::COUNTER_STYLE.into(), enum_value(self.counter_style));
        map.insert(keys::COUNTER_START.into(), Value::from(self.counter_start));
        map.insert(keys::HIGHLIGHTER_OPACITY.into(), Value::from(self.highlighter_opacity));
        map.insert(keys::LOCK_CANVAS.into(), Value::from(self.lock_canvas));
        map.insert(
            keys::FAVORITES.into(),
            Value::Array(self.favorites.iter().cloned().map(Value::from).collect()),
        );
        map.insert(keys::INVERSE_ARROW.into(), Value::from(self.inverse_arrow));
        map.insert(keys::SMOOTH_DRAWING.into(), Value::from(self.smooth_drawing));
        map.insert(keys::DRAW_SHADOW.into(), Value::from(self.draw_shadow));
        map.insert(keys::SHOW_COLOR_NAMES.into(), Value::from(self.show_color_names));
        map
    }

    /// Writes only what changed since `saved` (this editor's last load or
    /// save), so two open editors do not overwrite each other's choices.
    pub fn save_changes(&self, saved: &mut Map<String, Value>) -> Vec<String> {
        let mut map = self.to_map();
        for key in SETTINGS_KEYS {
            map.remove(key);
        }
        // Saved colours go out as additions and removals against the stored
        // list, so two open editors cannot drop each other's colours.
        map.remove(keys::FAVORITES);
        let before = string_list(saved.get(keys::FAVORITES));
        let ops = favorite_ops(&before, &self.favorites);
        map.retain(|key, value| saved.get(key) != Some(value));
        let mut written: Vec<String> = map.keys().cloned().collect();
        if !ops.is_empty() {
            written.push(keys::FAVORITES.to_string());
            saved.insert(keys::FAVORITES.into(), Value::from(self.favorites.clone()));
        }
        // A write that failed earlier is still queued; any save retries it.
        let retry = SAVE_PENDING.lock().is_ok_and(|pending| pending.is_some());
        if written.is_empty() && !retry {
            return written;
        }
        for (key, value) in &map {
            saved.insert(key.clone(), value.clone());
        }
        // Editor unit tests reach this; they must never write the real store.
        if cfg!(test) {
            return written;
        }
        // Changes queue in order and the writer drains the queue, so a slow
        // write never puts an older value back over a newer one.
        if let Ok(mut pending) = SAVE_PENDING.lock() {
            let (queued, queued_ops) = pending.get_or_insert_with(Default::default);
            for (key, value) in map {
                queued.insert(key, value);
            }
            if !ops.is_empty()
                && let Ok(mut favorites) = FAVORITES_AFTER_SAVES.lock()
            {
                record_favorite_ops(&mut favorites, || Self::load().favorites, &ops);
            }
            queued_ops.extend(ops);
            // Under the queue lock, so the writer cannot stop between this and its last look.
            if !SAVE_WRITER_RUNNING.swap(true, Ordering::SeqCst) {
                std::thread::spawn(drain_saves);
            }
        }
        written
    }

    /// The stored saved colours with this app's unwritten changes on top, so a
    /// reload never undoes a change still on its way to disk.
    pub fn stored_favorites() -> Vec<String> {
        if let Ok(favorites) = FAVORITES_AFTER_SAVES.lock()
            && let Some(list) = favorites.as_ref()
        {
            return list.clone();
        }
        Self::load().favorites
    }

    pub fn refresh_settings(&mut self) {
        let stored = Self::load();
        self.inverse_arrow = stored.inverse_arrow;
        self.smooth_drawing = stored.smooth_drawing;
        self.draw_shadow = stored.draw_shadow;
        self.show_color_names = stored.show_color_names;
    }

    pub fn size_for(&self, tool: Tool) -> f64 {
        match tool {
            Tool::Counter => self.counter_size,
            Tool::Text => self.text_size,
            Tool::Mask => self.redact_level,
            _ => self.stroke_width,
        }
    }

    pub fn key_sizes(tool: Tool) -> &'static [f64] {
        match tool {
            Tool::Counter => &COUNTER_SIZES,
            Tool::Text => &TEXT_KEY_SIZES,
            Tool::Mask => &REDACT_LEVELS,
            _ => &STROKE_WIDTHS,
        }
    }

    pub fn step_sizes(tool: Tool) -> &'static [f64] {
        match tool {
            Tool::Text => &TEXT_SIZES,
            other => Self::key_sizes(other),
        }
    }

    pub fn set_size_for(&mut self, tool: Tool, value: f64) {
        match tool {
            Tool::Counter => self.counter_size = value,
            Tool::Text => self.text_size = value,
            Tool::Mask => self.redact_level = value,
            _ => self.stroke_width = value,
        }
    }
}

pub fn size_of(annotation: &Annotation) -> Option<f64> {
    match tool_for_annotation(annotation) {
        Tool::Select | Tool::FilledRectangle | Tool::Spotlight => None,
        Tool::Counter => Some(annotation.width.abs() / COUNTER_DIAMETER_PER_SIZE),
        Tool::Highlighter => Some(highlighter_width(annotation.stroke_width)),
        Tool::Text => Some(annotation.height),
        Tool::Mask => annotation.mask_level,
        _ => Some(annotation.stroke_width),
    }
}

// The reference flattens a −27° leg, so only legs near a diagonal stay diagonal.
pub fn snap_angle(dx: f64, dy: f64) -> (f64, f64) {
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};
    let raw = dy.atan2(dx);
    let diagonal = ((raw - FRAC_PI_4) / FRAC_PI_2).round() * FRAC_PI_2 + FRAC_PI_4;
    let angle = if (raw - diagonal).abs() <= 15f64.to_radians() {
        diagonal
    } else {
        (raw / FRAC_PI_2).round() * FRAC_PI_2
    };
    let length = dx.hypot(dy);
    (angle.cos() * length, angle.sin() * length)
}

pub fn square_from_drag(width: f64, height: f64) -> (f64, f64) {
    let side = width.hypot(height) / std::f64::consts::SQRT_2;
    (side.copysign(width), side.copysign(height))
}

pub fn restyle_redactions(annotations: &mut [Annotation], style: RedactStyle) -> bool {
    let mut changed = false;
    for annotation in annotations
        .iter_mut()
        .filter(|annotation| annotation.annotation_type == AnnotationType::Mask)
    {
        let entry = annotation.style.get_or_insert_with(Default::default);
        if entry.redact_style == Some(style) {
            continue;
        }
        entry.redact_style = Some(style);
        annotation.mask_type = Some(legacy_mask_type(style));
        changed = true;
    }
    changed
}

pub fn apply_counter_size(annotation: &mut Annotation, size: f64) -> bool {
    let diameter = counter_diameter(size);
    if annotation.width == diameter && annotation.height == diameter {
        return false;
    }
    let center = (
        annotation.x + annotation.width / 2.,
        annotation.y + annotation.height / 2.,
    );
    annotation.x = center.0 - diameter / 2.;
    annotation.y = center.1 - diameter / 2.;
    annotation.width = diameter;
    annotation.height = diameter;
    true
}

pub fn apply_size(annotation: &mut Annotation, value: f64) -> bool {
    match tool_for_annotation(annotation) {
        Tool::Select | Tool::FilledRectangle | Tool::Spotlight => false,
        Tool::Counter => apply_counter_size(annotation, value),
        Tool::Highlighter => {
            let band = highlighter_band(value);
            if annotation.stroke_width == band {
                return false;
            }
            annotation.stroke_width = band;
            true
        }
        Tool::Text => {
            if annotation.height == value || annotation.height <= 0. {
                return false;
            }
            let factor = value / annotation.height;
            annotation.y += annotation.height - value;
            annotation.width *= factor;
            annotation.height = value;
            true
        }
        Tool::Mask => {
            if annotation.mask_level == Some(value) {
                return false;
            }
            annotation.mask_level = Some(value);
            true
        }
        _ => {
            if annotation.stroke_width == value {
                return false;
            }
            annotation.stroke_width = value;
            true
        }
    }
}

pub fn new_annotation(
    tool: Tool,
    settings: &ToolSettings,
    point: (f64, f64),
    id: String,
) -> Option<Annotation> {
    let annotation_type = tool.annotation_type()?;
    let transparent = "transparent".to_string();
    let mut style = AnnotationStyle {
        kind: tool.kind(),
        shadow: (settings.draw_shadow && casts_shadow(tool)).then_some(true),
        ..AnnotationStyle::default()
    };
    let mut annotation = Annotation {
        id,
        annotation_type,
        x: point.0,
        y: point.1,
        width: 0.,
        height: 0.,
        stroke_color: settings.color.clone(),
        stroke_width: settings.size_for(tool),
        fill_color: transparent.clone(),
        opacity: 1.,
        rotation: 0.,
        text: None,
        mask_type: None,
        mask_level: None,
        points: None,
        style: None,
    };
    match tool {
        Tool::Select => return None,
        Tool::Rectangle | Tool::Circle | Tool::Line => {}
        Tool::FilledRectangle => {
            annotation.fill_color = settings.color.clone();
            annotation.stroke_color = transparent;
            annotation.stroke_width = 0.;
        }
        Tool::Arrow => {
            style.arrow_style = Some(settings.arrow_style);
            if matches!(settings.arrow_style, ArrowStyle::Curved | ArrowStyle::Double) {
                style.bend = Some(0.);
            }
        }
        Tool::Text => {
            style.text_style = Some(settings.text_style);
            annotation.height = settings.text_size;
            annotation.y = point.1 - settings.text_size * 0.75;
            annotation.width = empty_text_width(settings.text_size);
            annotation.stroke_width = 0.;
            annotation.text = Some(String::new());
        }
        Tool::Mask => {
            style.redact_style = Some(settings.redact_style);
            annotation.stroke_color = transparent;
            annotation.stroke_width = 0.;
            annotation.mask_type = Some(legacy_mask_type(settings.redact_style));
            annotation.mask_level = Some(settings.redact_level);
        }
        Tool::Spotlight => {
            style.spotlight_shape = Some(settings.spotlight_shape);
            annotation.stroke_color = transparent;
            annotation.stroke_width = 0.;
            annotation.opacity = settings.spotlight_dim;
        }
        Tool::Counter => {
            style.counter_style = Some(settings.counter_style);
            style.counter_start = Some(settings.counter_start);
            let diameter = counter_diameter(settings.counter_size);
            annotation.x = point.0 - diameter / 2.;
            annotation.y = point.1 - diameter / 2.;
            annotation.width = diameter;
            annotation.height = diameter;
            annotation.fill_color = settings.color.clone();
            annotation.stroke_color = transparent;
            annotation.stroke_width = 0.;
        }
        Tool::Draw => {
            annotation.points = Some(vec![[point.0, point.1]]);
        }
        Tool::Highlighter => {
            annotation.points = Some(vec![[point.0, point.1]]);
            annotation.stroke_width = highlighter_band(settings.stroke_width);
            annotation.opacity = settings.highlighter_opacity;
        }
    }
    annotation.style = Some(style);
    Some(annotation)
}

fn casts_shadow(tool: Tool) -> bool {
    !matches!(
        tool,
        Tool::Select | Tool::Mask | Tool::Spotlight | Tool::Highlighter
    )
}

pub fn legacy_mask_type(style: RedactStyle) -> MaskType {
    match style {
        RedactStyle::SmoothBlur => MaskType::Blur,
        RedactStyle::Pixelate | RedactStyle::SecureBlur | RedactStyle::BlackOut => {
            MaskType::Pixelate
        }
    }
}

pub fn redact_style_of(annotation: &Annotation) -> Option<RedactStyle> {
    annotation.style.as_ref().and_then(|style| style.redact_style)
}

pub fn kernel_redaction(
    annotation: &Annotation,
) -> Option<cap_gpui_kernels::screenshot::Redaction> {
    use cap_gpui_kernels::screenshot::Redaction;
    match redact_style_of(annotation) {
        None | Some(RedactStyle::SmoothBlur) => Some(Redaction::Legacy),
        Some(RedactStyle::Pixelate) => Some(Redaction::NoisyPixelate),
        Some(RedactStyle::SecureBlur) => Some(Redaction::SecureBlur),
        Some(RedactStyle::BlackOut) => None,
    }
}

pub fn redact_seed(id: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

pub fn counter_label(style: CounterStyle, number: i64) -> String {
    match style {
        CounterStyle::Numbers => number.to_string(),
        CounterStyle::UpperLetters if number >= 1 => letters(number, b'A'),
        CounterStyle::LowerLetters if number >= 1 => letters(number, b'a'),
        CounterStyle::Roman if (1..4000).contains(&number) => roman(number),
        _ => number.to_string(),
    }
}

fn letters(mut number: i64, base: u8) -> String {
    let mut out = Vec::new();
    while number > 0 {
        number -= 1;
        out.push(base + (number % 26) as u8);
        number /= 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn roman(mut number: i64) -> String {
    const TABLE: [(i64, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (value, glyphs) in TABLE {
        while number >= value {
            out.push_str(glyphs);
            number -= value;
        }
    }
    out
}

pub fn counter_labels(annotations: &[Annotation]) -> HashMap<String, String> {
    let mut labels = HashMap::new();
    let mut index = 0i64;
    for annotation in annotations {
        if !is_kind(annotation, AnnotationKind::Counter) {
            continue;
        }
        let style = annotation.style.as_ref();
        let start = style.and_then(|style| style.counter_start).unwrap_or(1);
        let counter_style = style
            .and_then(|style| style.counter_style)
            .unwrap_or(CounterStyle::Numbers);
        labels.insert(
            annotation.id.clone(),
            counter_label(counter_style, start.saturating_add(index)),
        );
        index += 1;
    }
    labels
}

/// A new badge continues the sequence already on the canvas; undo can leave the
/// saved counter choices out of step with it.
pub fn counter_sequence(annotations: &[Annotation]) -> Option<(CounterStyle, i64)> {
    let style = annotations
        .iter()
        .rev()
        .find(|annotation| is_kind(annotation, AnnotationKind::Counter))?
        .style
        .as_ref()?;
    Some((
        style.counter_style.unwrap_or(CounterStyle::Numbers),
        style.counter_start.unwrap_or(1),
    ))
}

pub fn continue_counters(counter: &mut Annotation, existing: &[Annotation]) {
    let Some(last) = existing
        .iter()
        .rev()
        .find(|annotation| is_kind(annotation, AnnotationKind::Counter))
        .and_then(|annotation| annotation.style.as_ref())
    else {
        return;
    };
    let (style, start) = (last.counter_style, last.counter_start);
    let entry = counter.style.get_or_insert_with(AnnotationStyle::default);
    entry.counter_style = style.or(entry.counter_style);
    entry.counter_start = start.or(entry.counter_start);
}

pub fn restyle_counters(annotations: &mut [Annotation], style: CounterStyle, start: i64) -> bool {
    let mut changed = false;
    for annotation in annotations {
        if !is_kind(annotation, AnnotationKind::Counter) {
            continue;
        }
        let entry = annotation.style.get_or_insert_with(AnnotationStyle::default);
        if entry.counter_style != Some(style) || entry.counter_start != Some(start) {
            entry.counter_style = Some(style);
            entry.counter_start = Some(start);
            changed = true;
        }
    }
    changed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    At(usize),
    Spotlight,
}

pub fn paint_layers(annotations: &[Annotation]) -> Vec<Layer> {
    let kinds: Vec<Option<AnnotationKind>> = annotations.iter().map(kind_of).collect();
    let mut layers = Vec::with_capacity(annotations.len() + 1);
    for (index, kind) in kinds.iter().enumerate() {
        if *kind == Some(AnnotationKind::Highlighter) {
            layers.push(Layer::At(index));
        }
    }
    for (index, kind) in kinds.iter().enumerate() {
        if !matches!(
            kind,
            Some(AnnotationKind::Highlighter | AnnotationKind::Counter | AnnotationKind::Spotlight)
        ) {
            layers.push(Layer::At(index));
        }
    }
    if kinds.contains(&Some(AnnotationKind::Spotlight)) {
        layers.push(Layer::Spotlight);
    }
    for (index, kind) in kinds.iter().enumerate() {
        if *kind == Some(AnnotationKind::Counter) {
            layers.push(Layer::At(index));
        }
    }
    layers
}

pub fn hit_order(annotations: &[Annotation]) -> Vec<usize> {
    let mut order: Vec<usize> = paint_layers(annotations)
        .into_iter()
        .filter_map(|layer| match layer {
            Layer::At(index) => Some(index),
            Layer::Spotlight => None,
        })
        .collect();
    let spotlights: Vec<usize> = annotations
        .iter()
        .enumerate()
        .filter(|(_, annotation)| is_kind(annotation, AnnotationKind::Spotlight))
        .map(|(index, _)| index)
        .collect();
    let counters = annotations
        .iter()
        .filter(|annotation| is_kind(annotation, AnnotationKind::Counter))
        .count();
    let at = order.len() - counters;
    for (offset, index) in spotlights.into_iter().enumerate() {
        order.insert(at + offset, index);
    }
    order.reverse();
    order
}

pub type Rgba = ([u8; 3], f32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmd {
    Move(f64, f64),
    Line(f64, f64),
    Quad(f64, f64, f64, f64),
    Cubic(f64, f64, f64, f64, f64, f64),
    Close,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Fill {
        path: Vec<Cmd>,
        color: Rgba,
    },
    Stroke {
        path: Vec<Cmd>,
        color: Rgba,
        width: f64,
        round: bool,
    },
}

impl Op {
    pub fn path(&self) -> &[Cmd] {
        match self {
            Op::Fill { path, .. } | Op::Stroke { path, .. } => path,
        }
    }

    fn translated(&self, dx: f64, dy: f64, color: Rgba) -> Op {
        let path = self.path().iter().map(|cmd| translate(*cmd, dx, dy)).collect();
        match self {
            Op::Fill { .. } => Op::Fill { path, color },
            Op::Stroke { width, round, .. } => Op::Stroke {
                path,
                color,
                width: *width,
                round: *round,
            },
        }
    }
}

fn translate(cmd: Cmd, dx: f64, dy: f64) -> Cmd {
    match cmd {
        Cmd::Move(x, y) => Cmd::Move(x + dx, y + dy),
        Cmd::Line(x, y) => Cmd::Line(x + dx, y + dy),
        Cmd::Quad(cx, cy, x, y) => Cmd::Quad(cx + dx, cy + dy, x + dx, y + dy),
        Cmd::Cubic(ax, ay, bx, by, x, y) => {
            Cmd::Cubic(ax + dx, ay + dy, bx + dx, by + dy, x + dx, y + dy)
        }
        Cmd::Close => Cmd::Close,
    }
}

pub fn rect_path(rect: Rect) -> Vec<Cmd> {
    let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
    vec![
        Cmd::Move(rect.x, rect.y),
        Cmd::Line(right, rect.y),
        Cmd::Line(right, bottom),
        Cmd::Line(rect.x, bottom),
        Cmd::Close,
    ]
}

const KAPPA: f64 = 0.552_284_8;

pub fn rounded_rect_path(rect: Rect, radius: f64) -> Vec<Cmd> {
    let radius = radius.min(rect.width / 2.).min(rect.height / 2.).max(0.);
    if radius <= 0. {
        return rect_path(rect);
    }
    let (left, top) = (rect.x, rect.y);
    let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
    let k = radius * (1. - KAPPA);
    vec![
        Cmd::Move(left + radius, top),
        Cmd::Line(right - radius, top),
        Cmd::Cubic(right - k, top, right, top + k, right, top + radius),
        Cmd::Line(right, bottom - radius),
        Cmd::Cubic(right, bottom - k, right - k, bottom, right - radius, bottom),
        Cmd::Line(left + radius, bottom),
        Cmd::Cubic(left + k, bottom, left, bottom - k, left, bottom - radius),
        Cmd::Line(left, top + radius),
        Cmd::Cubic(left, top + k, left + k, top, left + radius, top),
        Cmd::Close,
    ]
}

pub fn ellipse_path(rect: Rect) -> Vec<Cmd> {
    let (rx, ry) = (rect.width / 2., rect.height / 2.);
    let (cx, cy) = (rect.x + rx, rect.y + ry);
    let (ox, oy) = (rx * KAPPA, ry * KAPPA);
    vec![
        Cmd::Move(cx + rx, cy),
        Cmd::Cubic(cx + rx, cy + oy, cx + ox, cy + ry, cx, cy + ry),
        Cmd::Cubic(cx - ox, cy + ry, cx - rx, cy + oy, cx - rx, cy),
        Cmd::Cubic(cx - rx, cy - oy, cx - ox, cy - ry, cx, cy - ry),
        Cmd::Cubic(cx + ox, cy - ry, cx + rx, cy - oy, cx + rx, cy),
        Cmd::Close,
    ]
}

fn polygon_path(points: &[(f64, f64)]) -> Vec<Cmd> {
    let mut path = Vec::with_capacity(points.len() + 1);
    for (index, (x, y)) in points.iter().enumerate() {
        path.push(if index == 0 {
            Cmd::Move(*x, *y)
        } else {
            Cmd::Line(*x, *y)
        });
    }
    path.push(Cmd::Close);
    path
}

pub const FILLED_RECT_RADIUS: f64 = 4.;

pub fn shape_ops(annotation: &Annotation, unit: f64) -> Vec<Op> {
    let opacity = annotation.opacity;
    let stroke = parse_css_rgba(&annotation.stroke_color, opacity).filter(|(_, a)| *a > 0.);
    let fill = parse_css_rgba(&annotation.fill_color, opacity).filter(|(_, a)| *a > 0.);
    let width = annotation.stroke_width.max(0.);
    let rect = normalized_rect(annotation);
    let mut ops = Vec::new();
    let kind = kind_of(annotation);

    match annotation.annotation_type {
        AnnotationType::Rectangle => match kind {
            Some(AnnotationKind::Spotlight) => {}
            Some(AnnotationKind::FilledRectangle) => {
                if let Some(color) = fill {
                    ops.push(Op::Fill {
                        path: rounded_rect_path(rect, FILLED_RECT_RADIUS * unit),
                        color,
                    });
                }
            }
            _ => {
                if let Some(color) = fill {
                    ops.push(Op::Fill {
                        path: rect_path(rect),
                        color,
                    });
                }
                if let Some(color) = stroke
                    && width > 0.
                {
                    ops.push(Op::Stroke {
                        path: rect_path(rect),
                        color,
                        width,
                        round: false,
                    });
                }
            }
        },
        AnnotationType::Circle => {
            if rect.width <= 0. || rect.height <= 0. {
                return ops;
            }
            if let Some(color) = fill {
                ops.push(Op::Fill {
                    path: ellipse_path(rect),
                    color,
                });
            }
            if kind != Some(AnnotationKind::Counter)
                && let Some(color) = stroke
                && width > 0.
            {
                ops.push(Op::Stroke {
                    path: ellipse_path(rect),
                    color,
                    width,
                    round: false,
                });
            }
        }
        AnnotationType::Arrow => {
            let Some(color) = stroke else {
                return ops;
            };
            ops.extend(arrow_ops(annotation, color, unit));
        }
        AnnotationType::Draw => {
            let Some(color) = stroke else {
                return ops;
            };
            if width <= 0. {
                return ops;
            }
            let points = draw_points(annotation);
            if points.len() < 2 {
                return ops;
            }
            let highlighter = kind == Some(AnnotationKind::Highlighter);
            ops.push(Op::Stroke {
                path: smooth_cmds(&points),
                color,
                width,
                round: !highlighter,
            });
        }
        AnnotationType::Mask => {
            if redact_style_of(annotation) == Some(RedactStyle::BlackOut) {
                ops.push(Op::Fill {
                    path: rect_path(rect),
                    color: ([0, 0, 0], 1.),
                });
            }
        }
        AnnotationType::Text => {}
    }
    ops
}

fn smooth_cmds(points: &[[f64; 2]]) -> Vec<Cmd> {
    smooth_path(points)
        .into_iter()
        .map(|segment| match segment {
            PathSegment::Move { x, y } => Cmd::Move(x, y),
            PathSegment::Line { x, y } => Cmd::Line(x, y),
            PathSegment::Quad { cx, cy, x, y } => Cmd::Quad(cx, cy, x, y),
        })
        .collect()
}

// A soft drop under each object: 2 pt down, blurred over about 4.5 pt, about 6 % at its darkest.
const SHADOW_DROP: f64 = 2.;
const SHADOW_BLUR: f64 = 4.5;
const SHADOW_LAYERS: usize = 4;
const SHADOW_LAYER_ALPHA: f32 = 0.016;

pub fn shadow_ops(annotation: &Annotation, ops: &[Op], unit: f64) -> Vec<Op> {
    if annotation.style.as_ref().and_then(|style| style.shadow) != Some(true) {
        return Vec::new();
    }
    let alpha = annotation.opacity.clamp(0., 1.) as f32;
    let color = ([0, 0, 0], SHADOW_LAYER_ALPHA * alpha);
    let mut out = Vec::with_capacity(ops.len() * SHADOW_LAYERS * 2);
    for layer in 0..SHADOW_LAYERS {
        let spread = SHADOW_BLUR * unit * layer as f64 / (SHADOW_LAYERS - 1) as f64;
        for op in ops {
            match op.translated(0., SHADOW_DROP * unit, color) {
                Op::Stroke { path, width, .. } => out.push(Op::Stroke {
                    path,
                    color,
                    width: width + spread * 2.,
                    round: true,
                }),
                Op::Fill { path, .. } => {
                    if spread > 0. {
                        out.push(Op::Stroke {
                            path: path.clone(),
                            color,
                            width: spread * 2.,
                            round: true,
                        });
                    }
                    out.push(Op::Fill { path, color });
                }
            }
        }
    }
    out
}

pub fn shadow_offset(annotation: &Annotation, unit: f64) -> f64 {
    match tool_for_annotation(annotation) {
        Tool::Text => (annotation.height * 0.04).clamp(unit, 4. * unit),
        Tool::Counter | Tool::FilledRectangle => 2. * unit,
        _ => (annotation.stroke_width * 0.3).clamp(unit, 4. * unit),
    }
}

pub fn arrow_style_of(annotation: &Annotation) -> ArrowStyle {
    annotation
        .style
        .as_ref()
        .and_then(|style| style.arrow_style)
        .unwrap_or(ArrowStyle::Standard)
}

pub fn arrow_ends(annotation: &Annotation) -> ((f64, f64), (f64, f64)) {
    (
        (annotation.x, annotation.y),
        (annotation.x + annotation.width, annotation.y + annotation.height),
    )
}

pub fn is_curved(annotation: &Annotation) -> bool {
    annotation.annotation_type == AnnotationType::Arrow
        && !is_kind(annotation, AnnotationKind::Line)
        && matches!(arrow_style_of(annotation), ArrowStyle::Curved | ArrowStyle::Double)
}

pub fn bend_of(annotation: &Annotation) -> f64 {
    annotation
        .style
        .as_ref()
        .and_then(|style| style.bend)
        .unwrap_or(DEFAULT_BEND)
}

pub fn curve_control(start: (f64, f64), end: (f64, f64), bend: f64) -> (f64, f64) {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let mid = ((start.0 + end.0) / 2., (start.1 + end.1) / 2.);
    (mid.0 - dy * bend, mid.1 + dx * bend)
}

pub fn curve_midpoint(start: (f64, f64), end: (f64, f64), bend: f64) -> (f64, f64) {
    quad_point(start, curve_control(start, end, bend), end, 0.5)
}

pub fn bend_from_point(start: (f64, f64), end: (f64, f64), point: (f64, f64)) -> f64 {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length_squared = dx * dx + dy * dy;
    if length_squared <= f64::EPSILON {
        return 0.;
    }
    let mid = ((start.0 + end.0) / 2., (start.1 + end.1) / 2.);
    let along = (point.0 - mid.0) * -dy + (point.1 - mid.1) * dx;
    (2. * along / length_squared).clamp(-1.5, 1.5)
}

pub fn quad_point(p0: (f64, f64), control: (f64, f64), p2: (f64, f64), t: f64) -> (f64, f64) {
    let u = 1. - t;
    (
        u * u * p0.0 + 2. * u * t * control.0 + t * t * p2.0,
        u * u * p0.1 + 2. * u * t * control.1 + t * t * p2.1,
    )
}

pub fn arrow_polygon(
    start: (f64, f64),
    end: (f64, f64),
    stroke: f64,
    tapered: bool,
    unit: f64,
) -> Vec<(f64, f64)> {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length = dx.hypot(dy);
    if length <= f64::EPSILON {
        return Vec::new();
    }
    let (ux, uy) = (dx / length, dy / length);
    let (px, py) = (-uy, ux);
    let stroke = stroke.max(unit);
    let head = (stroke * 5.7).max(18. * unit).min(length * 0.7);
    let half = (stroke * 2.6).max(8. * unit);
    let notch = head * 0.3;
    let (tail_half, neck_half) = if tapered {
        ((stroke * 0.2).max(0.75 * unit), (stroke * 0.65).max(2. * unit))
    } else {
        ((stroke * 0.5).max(unit), (stroke * 0.5).max(unit))
    };
    let along = |distance: f64| (end.0 - ux * distance, end.1 - uy * distance);
    let at = |point: (f64, f64), offset: f64| (point.0 + px * offset, point.1 + py * offset);
    let neck = along(head - notch);
    let base = along(head);
    vec![
        at(start, tail_half),
        at(neck, neck_half),
        at(base, half),
        end,
        at(base, -half),
        at(neck, -neck_half),
        at(start, -tail_half),
    ]
}

pub fn chevron(end: (f64, f64), angle: f64, stroke: f64, unit: f64) -> Vec<Cmd> {
    let reach = (stroke * 3.2).max(12. * unit);
    let spread = 0.55_f64;
    let wing = |turn: f64| {
        let a = angle + std::f64::consts::PI + turn;
        (end.0 + a.cos() * reach, end.1 + a.sin() * reach)
    };
    let (left, right) = (wing(spread), wing(-spread));
    vec![
        Cmd::Move(left.0, left.1),
        Cmd::Line(end.0, end.1),
        Cmd::Line(right.0, right.1),
    ]
}

fn arrow_ops(annotation: &Annotation, color: Rgba, unit: f64) -> Vec<Op> {
    let (start, end) = arrow_ends(annotation);
    let width = annotation.stroke_width.max(0.);
    if is_kind(annotation, AnnotationKind::Line) {
        if width <= 0. {
            return Vec::new();
        }
        return vec![Op::Stroke {
            path: vec![Cmd::Move(start.0, start.1), Cmd::Line(end.0, end.1)],
            color,
            width,
            round: true,
        }];
    }
    let mut ops = Vec::new();
    match arrow_style_of(annotation) {
        style @ (ArrowStyle::Standard | ArrowStyle::Fancy) => {
            let polygon = arrow_polygon(start, end, width, style == ArrowStyle::Standard, unit);
            if !polygon.is_empty() {
                ops.push(Op::Fill {
                    path: polygon_path(&polygon),
                    color,
                });
            }
        }
        style @ (ArrowStyle::Curved | ArrowStyle::Double) => {
            let control = curve_control(start, end, bend_of(annotation));
            if width > 0. {
                ops.push(Op::Stroke {
                    path: vec![
                        Cmd::Move(start.0, start.1),
                        Cmd::Quad(control.0, control.1, end.0, end.1),
                    ],
                    color,
                    width,
                    round: true,
                });
            }
            let end_angle = (end.1 - control.1).atan2(end.0 - control.0);
            ops.push(Op::Stroke {
                path: chevron(end, end_angle, width, unit),
                color,
                width,
                round: true,
            });
            if style == ArrowStyle::Double {
                let start_angle = (start.1 - control.1).atan2(start.0 - control.0);
                ops.push(Op::Stroke {
                    path: chevron(start, start_angle, width, unit),
                    color,
                    width,
                    round: true,
                });
            }
        }
    }
    ops
}

pub fn invert_arrow(annotation: &mut Annotation) {
    annotation.x += annotation.width;
    annotation.y += annotation.height;
    annotation.width = -annotation.width;
    annotation.height = -annotation.height;
    if let Some(style) = annotation.style.as_mut()
        && let Some(bend) = style.bend
    {
        style.bend = Some(-bend);
    }
}

pub fn arrow_inverted(setting: bool, option_held: bool) -> bool {
    setting != option_held
}

/// Screen pixels.
pub const GRAB_SLOP: f64 = 6.;

/// `handle_size` is in frame units at the zoom in force, which keeps the reach
/// the same on screen at every zoom.
pub fn grab_reach(handle_size: f64) -> f64 {
    handle_size / crate::screenshot_annotations::HANDLE_SCREEN_SIZE * GRAB_SLOP
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grab {
    Body,
    Edge,
    Never,
}

/// Only the outline is taken elsewhere so new annotations still draw inside
/// boxes and spotlights (#4952).
pub fn grab_for(tool: Tool, annotation: &Annotation) -> Grab {
    let kind = kind_of(annotation);
    if annotation.annotation_type == AnnotationType::Text || kind == Some(AnnotationKind::Counter) {
        return Grab::Body;
    }
    if tool.annotation_type() == Some(annotation.annotation_type)
        && tool.kind() == kind
        && matches!(tool, Tool::Mask | Tool::FilledRectangle | Tool::Spotlight)
    {
        return Grab::Body;
    }
    match kind {
        Some(AnnotationKind::Spotlight | AnnotationKind::Highlighter) => Grab::Never,
        _ => Grab::Edge,
    }
}

fn hit_smooth_path(points: &[[f64; 2]], point: (f64, f64), reach: f64) -> bool {
    use crate::screenshot_annotations::{PathSegment, smooth_path};
    let mut at = (0., 0.);
    for segment in smooth_path(points) {
        match segment {
            PathSegment::Move { x, y } => at = (x, y),
            PathSegment::Line { x, y } => {
                if distance_to_segment(point, at, (x, y)) <= reach {
                    return true;
                }
                at = (x, y);
            }
            PathSegment::Quad { cx, cy, x, y } => {
                // A quadratic stays within its control triangle. Keep the same
                // eight chords as the painted hit area near the pointer.
                let within = |v: f64, a: f64, b: f64, c: f64| {
                    let slack =
                        reach + 8. * f64::EPSILON * (1. + a.abs().max(b.abs()).max(c.abs()));
                    v >= a.min(b).min(c) - slack && v <= a.max(b).max(c) + slack
                };
                if within(point.0, at.0, cx, x) && within(point.1, at.1, cy, y) {
                    let mut previous = at;
                    for step in 1..=8 {
                        let next = quad_point(at, (cx, cy), (x, y), f64::from(step) / 8.);
                        if distance_to_segment(point, previous, next) <= reach {
                            return true;
                        }
                        previous = next;
                    }
                }
                at = (x, y);
            }
        }
    }
    false
}

pub fn edge_hit(annotation: &Annotation, point: (f64, f64), handle_size: f64) -> bool {
    if matches!(
        kind_of(annotation),
        Some(AnnotationKind::Spotlight | AnnotationKind::Highlighter)
    ) {
        return false;
    }
    let reach = (annotation.stroke_width / 2.).max(0.) + grab_reach(handle_size);
    match annotation.annotation_type {
        AnnotationType::Rectangle | AnnotationType::Circle | AnnotationType::Mask => {
            outline_distance(annotation, point) <= reach
        }
        AnnotationType::Text => false,
        AnnotationType::Draw => {
            // The painted curve stays inside its samples' box, so a press
            // outside it never needs the curve built.
            let rect = normalized_rect(annotation);
            if point.0 < rect.x - reach
                || point.0 > rect.x + rect.width + reach
                || point.1 < rect.y - reach
                || point.1 > rect.y + rect.height + reach
            {
                return false;
            }
            hit_smooth_path(&draw_points(annotation), point, reach)
        }
        AnnotationType::Arrow => {
            crate::screenshot_annotations::hit_annotation(annotation, point, handle_size)
        }
    }
}

pub fn hit_styled(annotation: &Annotation, point: (f64, f64), tolerance: f64) -> Option<bool> {
    annotation.style.as_ref()?;
    let outline_only = kind_of(annotation).is_none()
        && matches!(
            annotation.annotation_type,
            AnnotationType::Rectangle | AnnotationType::Circle
        );
    if outline_only {
        // An unfilled shape is hit on its stroke; a press inside draws.
        return Some(outline_distance(annotation, point) <= tolerance);
    }
    if annotation.annotation_type != AnnotationType::Arrow {
        return None;
    }
    let (start, end) = arrow_ends(annotation);
    if is_kind(annotation, AnnotationKind::Line) {
        return Some(distance_to_segment(point, start, end) <= tolerance);
    }
    match arrow_style_of(annotation) {
        style @ (ArrowStyle::Standard | ArrowStyle::Fancy) => {
            let polygon =
                arrow_polygon(start, end, annotation.stroke_width, style == ArrowStyle::Standard, 1.);
            Some(
                point_in_polygon(point, &polygon)
                    || distance_to_segment(point, start, end) <= tolerance,
            )
        }
        ArrowStyle::Curved | ArrowStyle::Double => {
            let control = curve_control(start, end, bend_of(annotation));
            let reach = tolerance.max(annotation.stroke_width * 2.);
            let samples: Vec<(f64, f64)> = (0..=24)
                .map(|step| quad_point(start, control, end, f64::from(step) / 24.))
                .collect();
            let on_shaft = samples
                .windows(2)
                .any(|pair| distance_to_segment(point, pair[0], pair[1]) <= reach);
            Some(on_shaft || near_stroke_paths(&shape_ops(annotation, 1.), point, tolerance))
        }
    }
}

fn near_stroke_paths(ops: &[Op], point: (f64, f64), tolerance: f64) -> bool {
    ops.iter().any(|op| {
        let Op::Stroke { path, width, .. } = op else {
            return false;
        };
        let reach = tolerance.max(width / 2.);
        let mut at = (0., 0.);
        path.iter().any(|cmd| match *cmd {
            Cmd::Move(x, y) => {
                at = (x, y);
                false
            }
            Cmd::Line(x, y) => {
                let hit = distance_to_segment(point, at, (x, y)) <= reach;
                at = (x, y);
                hit
            }
            // Curves are the shaft, which the caller already checks along the curve.
            Cmd::Quad(_, _, x, y) | Cmd::Cubic(_, _, _, _, x, y) => {
                at = (x, y);
                false
            }
            Cmd::Close => false,
        })
    })
}

fn outline_distance(annotation: &Annotation, point: (f64, f64)) -> f64 {
    let rect = normalized_rect(annotation);
    if annotation.annotation_type == AnnotationType::Circle {
        let (rx, ry) = (rect.width / 2., rect.height / 2.);
        if rx <= 0. || ry <= 0. {
            return f64::INFINITY;
        }
        let (dx, dy) = (point.0 - (rect.x + rx), point.1 - (rect.y + ry));
        let normalized = (dx / rx).hypot(dy / ry);
        if normalized <= f64::EPSILON {
            return rx.min(ry);
        }
        // Distance along the ray from the centre: exact for circles, close for ellipses.
        let along = dx.hypot(dy);
        return (along - along / normalized).abs();
    }
    let (left, top) = (rect.x, rect.y);
    let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
    let corners = [(left, top), (right, top), (right, bottom), (left, bottom), (left, top)];
    corners
        .windows(2)
        .map(|edge| distance_to_segment(point, edge[0], edge[1]))
        .fold(f64::INFINITY, f64::min)
}

fn distance_to_segment(point: (f64, f64), start: (f64, f64), end: (f64, f64)) -> f64 {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length_squared = dx * dx + dy * dy;
    let t = if length_squared <= f64::EPSILON {
        0.
    } else {
        (((point.0 - start.0) * dx + (point.1 - start.1) * dy) / length_squared).clamp(0., 1.)
    };
    let closest = (start.0 + t * dx, start.1 + t * dy);
    (point.0 - closest.0).hypot(point.1 - closest.1)
}

fn point_in_polygon(point: (f64, f64), polygon: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let mut j = polygon.len().wrapping_sub(1);
    for i in 0..polygon.len() {
        let (a, b) = (polygon[i], polygon[j]);
        if (a.1 > point.1) != (b.1 > point.1)
            && point.0 < (b.0 - a.0) * (point.1 - a.1) / (b.1 - a.1) + a.0
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub fn ops_bounds(ops: &[Op]) -> Option<Rect> {
    let mut bounds: Option<(f64, f64, f64, f64)> = None;
    for op in ops {
        let pad = match op {
            Op::Stroke { width, .. } => width / 2.,
            Op::Fill { .. } => 0.,
        };
        for cmd in op.path() {
            let points: &[(f64, f64)] = &match *cmd {
                Cmd::Move(x, y) | Cmd::Line(x, y) => [(x, y), (x, y), (x, y)],
                Cmd::Quad(cx, cy, x, y) => [(cx, cy), (x, y), (x, y)],
                Cmd::Cubic(ax, ay, bx, by, x, y) => [(ax, ay), (bx, by), (x, y)],
                Cmd::Close => continue,
            };
            for (x, y) in points {
                let entry = bounds.get_or_insert((*x, *y, *x, *y));
                entry.0 = entry.0.min(x - pad);
                entry.1 = entry.1.min(y - pad);
                entry.2 = entry.2.max(x + pad);
                entry.3 = entry.3.max(y + pad);
            }
        }
    }
    bounds.map(|(left, top, right, bottom)| Rect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

pub fn spotlight_shape_of(annotation: &Annotation) -> SpotlightShape {
    annotation
        .style
        .as_ref()
        .and_then(|style| style.spotlight_shape)
        .unwrap_or(SpotlightShape::RoundedRectangle)
}

pub fn spotlight_hole(annotation: &Annotation, unit: f64) -> Vec<Cmd> {
    let rect = normalized_rect(annotation);
    match spotlight_shape_of(annotation) {
        SpotlightShape::Rectangle => rect_path(rect),
        SpotlightShape::RoundedRectangle => {
            rounded_rect_path(rect, (rect.width.min(rect.height) * 0.12).clamp(4. * unit, 24. * unit))
        }
        SpotlightShape::Ellipse => ellipse_path(rect),
    }
}

pub fn spotlights(annotations: &[Annotation]) -> (Vec<&Annotation>, f64) {
    let spotlights: Vec<&Annotation> = annotations
        .iter()
        .filter(|annotation| is_kind(annotation, AnnotationKind::Spotlight))
        .filter(|annotation| {
            let rect = normalized_rect(annotation);
            rect.width > 0. && rect.height > 0.
        })
        .collect();
    let dim = spotlights
        .iter()
        .map(|annotation| annotation.opacity)
        .fold(0., f64::max)
        .clamp(0., 1.);
    (spotlights, dim)
}

#[cfg(target_os = "macos")]
pub const MONO_FONT: &str = "Menlo";
#[cfg(target_os = "windows")]
pub const MONO_FONT: &str = "Consolas";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const MONO_FONT: &str = "DejaVu Sans Mono";

pub const ROUNDED_FONT: &str = "Arial Rounded MT Bold";

pub fn text_style_of(annotation: &Annotation) -> Option<TextStyle> {
    annotation.style.as_ref().and_then(|style| style.text_style)
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextLook {
    pub family: &'static str,
    pub bold: bool,
    pub color: Rgba,
    pub outline: Option<(Rgba, f64)>,
    pub boxed: Option<(Rgba, f64)>,
    pub box_pad: (f64, f64),
}

const BOX_TINT: f32 = 0.08;
const BOX_PAD: (f64, f64) = (0.32, 0.14);
const PILL_PAD: (f64, f64) = (0.6, 0.3);

pub fn text_look(style: TextStyle, color: Rgba, size: f64, unit: f64) -> TextLook {
    let (rgb, alpha) = color;
    let inverse = (contrast(rgb), alpha);
    let family = match style {
        TextStyle::Mono | TextStyle::MonoBox => MONO_FONT,
        TextStyle::Rounded => ROUNDED_FONT,
        _ => crate::screenshot_annotations::TEXT_FONT,
    };
    let bold = style != TextStyle::Rounded;
    match style {
        TextStyle::Standard | TextStyle::Rounded | TextStyle::Mono => TextLook {
            family,
            bold,
            color,
            outline: None,
            boxed: None,
            box_pad: BOX_PAD,
        },
        TextStyle::Outlined => TextLook {
            family,
            bold,
            color,
            outline: Some((inverse, (size * 0.08).clamp(1.5 * unit, 12. * unit))),
            boxed: None,
            box_pad: BOX_PAD,
        },
        TextStyle::Box | TextStyle::MonoBox | TextStyle::RoundedBox => {
            let fill = if style == TextStyle::MonoBox {
                ([255, 255, 255], alpha)
            } else {
                let tint = |channel: u8| {
                    (255. - (255. - f32::from(channel)) * BOX_TINT).round() as u8
                };
                ([tint(rgb[0]), tint(rgb[1]), tint(rgb[2])], alpha)
            };
            TextLook {
                family,
                bold,
                color,
                outline: None,
                boxed: Some((
                    fill,
                    match style {
                        TextStyle::Box => size * 0.2,
                        TextStyle::MonoBox => size * 0.06,
                        _ => size,
                    },
                )),
                box_pad: if style == TextStyle::RoundedBox {
                    PILL_PAD
                } else {
                    BOX_PAD
                },
            }
        }
    }
}

pub fn text_box(x: f64, baseline: f64, width: f64, size: f64, pad: (f64, f64)) -> Rect {
    let pad_x = size * pad.0;
    let pad_y = size * pad.1;
    let (ascent, descent) = (size * 0.8, size * 0.22);
    Rect {
        x: x - pad_x,
        y: baseline - ascent - pad_y,
        width: width + pad_x * 2.,
        height: ascent + descent + pad_y * 2.,
    }
}

pub fn counter_font_size(diameter: f64) -> f64 {
    (diameter.abs() * 0.56).max(4.)
}

pub const COUNTER_BASELINE: f32 = 0.35;

pub fn outline_offsets(width: f64) -> Vec<(f64, f64)> {
    (0..12)
        .map(|step| {
            let angle = f64::from(step) * std::f64::consts::TAU / 12.;
            (angle.cos() * width, angle.sin() * width)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub x0: f64,
    pub x1: f64,
    pub top: f64,
    pub bottom: f64,
}

const SNAP_SEARCH: i64 = 48;
const INK_THRESHOLD: i32 = 48;

pub fn snap_highlight(
    points: &[[f64; 2]],
    luma: impl Fn(i64, i64) -> Option<u8>,
) -> Option<Band> {
    if points.len() < 2 {
        return None;
    }
    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut sum_y = 0.;
    for [x, y] in points {
        min_x = min_x.min(*x);
        max_x = max_x.max(*x);
        min_y = min_y.min(*y);
        max_y = max_y.max(*y);
        sum_y += y;
    }
    let (dx, dy) = (max_x - min_x, max_y - min_y);
    if dx < 4. || dy > dx * 0.6 + 12. {
        return None;
    }
    let center = (sum_y / points.len() as f64).round() as i64;
    let (xa, xb) = (min_x.floor() as i64, max_x.ceil() as i64);

    let mut histogram = [0u32; 16];
    for y in center - SNAP_SEARCH..=center + SNAP_SEARCH {
        for x in xa..=xb {
            if let Some(value) = luma(x, y) {
                histogram[usize::from(value / 16)] += 1;
            }
        }
    }
    let bucket = histogram
        .iter()
        .enumerate()
        .max_by_key(|(_, count)| **count)
        .filter(|(_, count)| **count > 0)?
        .0;
    let background = bucket as i32 * 16 + 8;
    let ink = |x: i64, y: i64| {
        luma(x, y).is_some_and(|value| (i32::from(value) - background).abs() > INK_THRESHOLD)
    };
    let row_ink = |y: i64| (xa..=xb).filter(|x| ink(*x, y)).count() >= 2;

    let seed = (0..=SNAP_SEARCH / 2)
        .flat_map(|distance| [center - distance, center + distance])
        .find(|y| row_ink(*y))?;
    let mut top = seed;
    while top - 1 >= center - SNAP_SEARCH
        && (row_ink(top - 1) || (row_ink(top - 2) && top - 2 >= center - SNAP_SEARCH))
    {
        top -= 1;
    }
    let mut bottom = seed;
    while bottom + 1 <= center + SNAP_SEARCH
        && (row_ink(bottom + 1) || (row_ink(bottom + 2) && bottom + 2 <= center + SNAP_SEARCH))
    {
        bottom += 1;
    }
    let height = bottom - top + 1;
    if height < 3 || height > SNAP_SEARCH * 2 {
        return None;
    }

    let column_ink = |x: i64| (top..=bottom).any(|y| ink(x, y));
    let gap = (height / 2).max(2);
    let reach = |from: i64, step: i64| {
        let mut edge = None;
        let mut x = from;
        let mut misses = 0;
        loop {
            if column_ink(x) {
                edge = Some(x);
                misses = 0;
            } else {
                misses += 1;
                if misses > gap {
                    break;
                }
            }
            x += step;
            if (x - from).abs() > height * 12 {
                break;
            }
        }
        edge
    };
    let first = (xa..=xb).find(|x| column_ink(*x))?;
    let last = (xa..=xb).rev().find(|x| column_ink(*x))?;
    let x0 = if column_ink(xa) || (xa - first).abs() <= gap {
        reach(first, -1).unwrap_or(first)
    } else {
        first
    };
    let x1 = if column_ink(xb) || (last - xb).abs() <= gap {
        reach(last, 1).unwrap_or(last)
    } else {
        last
    };

    let pad = ((height as f64) * 0.2).round().max(2.);
    Some(Band {
        x0: x0 as f64 - pad,
        x1: x1 as f64 + 1. + pad,
        top: top as f64 - pad,
        bottom: bottom as f64 + 1. + pad,
    })
}

pub fn apply_band(annotation: &mut Annotation, band: Band) {
    annotation.x = band.x0;
    annotation.y = band.top;
    annotation.width = (band.x1 - band.x0).max(1.);
    annotation.height = (band.bottom - band.top).max(1.);
    annotation.stroke_width = annotation.height;
    annotation.points = Some(vec![[0., 0.5], [1., 0.5]]);
}

pub fn empty_text_width(size: f64) -> f64 {
    size * 10. / 3.
}

const CARET_ON: std::time::Duration = std::time::Duration::from_millis(600);
const CARET_PERIOD: std::time::Duration = std::time::Duration::from_millis(1000);

pub fn caret_visible(elapsed: std::time::Duration) -> bool {
    elapsed.as_nanos() % CARET_PERIOD.as_nanos() < CARET_ON.as_nanos()
}

pub fn caret_next_change(elapsed: std::time::Duration) -> std::time::Duration {
    let phase = elapsed.as_nanos() % CARET_PERIOD.as_nanos();
    let next = if phase < CARET_ON.as_nanos() {
        CARET_ON.as_nanos()
    } else {
        CARET_PERIOD.as_nanos()
    };
    std::time::Duration::from_nanos((next - phase) as u64)
}

pub const PEN_SAMPLE_STEP: usize = 3;
const PEN_CURVE_STEPS: usize = 6;

pub fn pen_samples(samples: &[[f64; 2]]) -> Vec<[f64; 2]> {
    // The press, then the first move and every third move after it: a
    // 30-move stroke ends on move 28, two samples short, as the reference does.
    let kept: Vec<[f64; 2]> = samples
        .iter()
        .enumerate()
        .filter(|(index, _)| *index == 0 || index % PEN_SAMPLE_STEP == 1)
        .map(|(_, sample)| *sample)
        .collect();
    if kept.len() < 2 && samples.len() >= 2 {
        return vec![samples[0], samples[samples.len() - 1]];
    }
    kept
}

// The live tail covers Cap's input-to-frame latency; the reference's stroke trails by less.
pub fn pen_points(samples: &[[f64; 2]], leg_from: Option<usize>, live: bool) -> Vec<[f64; 2]> {
    if let Some(from) = leg_from.filter(|from| *from < samples.len()) {
        let mut points = pen_curve(&pen_samples(&samples[..=from]));
        points.push(samples[from]);
        points.extend(samples.last().copied());
        return points;
    }
    let mut points = pen_curve(&pen_samples(samples));
    if live
        && let Some(newest) = samples.last()
        && points.last() != Some(newest)
    {
        points.push(*newest);
    }
    points
}

pub fn pen_curve(points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let last = points.len() - 1;
    let mut out = Vec::with_capacity(last * PEN_CURVE_STEPS + 1);
    out.push(points[0]);
    for index in 0..last {
        let p0 = points[index.saturating_sub(1)];
        let p1 = points[index];
        let p2 = points[index + 1];
        let p3 = points[(index + 2).min(last)];
        for step in 1..=PEN_CURVE_STEPS {
            let t = step as f64 / PEN_CURVE_STEPS as f64;
            let (t2, t3) = (t * t, t * t * t);
            let axis = |a: usize| {
                0.5 * (2. * p1[a]
                    + (p2[a] - p0[a]) * t
                    + (2. * p0[a] - 5. * p1[a] + 4. * p2[a] - p3[a]) * t2
                    + (3. * p1[a] - p0[a] - 3. * p2[a] + p3[a]) * t3)
            };
            out.push([axis(0), axis(1)]);
        }
    }
    out
}

pub fn smooth_stroke(points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let last = points.len() - 1;
    let averaged: Vec<[f64; 2]> = (0..points.len())
        .map(|index| {
            if index == 0 || index == last {
                return points[index];
            }
            let from = index.saturating_sub(2);
            let to = (index + 2).min(last);
            let count = (to - from + 1) as f64;
            let mut sum = [0., 0.];
            for point in &points[from..=to] {
                sum[0] += point[0];
                sum[1] += point[1];
            }
            [sum[0] / count, sum[1] / count]
        })
        .collect();
    let mut out = Vec::with_capacity(averaged.len() * 2);
    out.push(averaged[0]);
    for pair in averaged.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        out.push([a[0] * 0.75 + b[0] * 0.25, a[1] * 0.75 + b[1] * 0.25]);
        out.push([a[0] * 0.25 + b[0] * 0.75, a[1] * 0.25 + b[1] * 0.75]);
    }
    out.push(averaged[last]);
    out
}

pub const POPOVER_FADE: std::time::Duration = std::time::Duration::from_millis(200);
// The reference starts this fade 135-160 ms after mouse-up; Cap's own input-to-frame latency
// (about 35 ms, measured) comes on top of the timer.
pub const OWN_BUTTON_CLOSE_DELAY: std::time::Duration = std::time::Duration::from_millis(115);
pub const POPOVER_FADE_CURVE: (f64, f64, f64, f64) = (0.25, 0.42, 0.35, 0.94);
// The reference shows a tool's tooltip about 1.59 s after the pointer rests; Cap's hover-to-frame
// path adds about 130-170 ms on top of the timer (1622-1636 ms measured at 1460 ms).
pub const TOOL_TOOLTIP_DELAY: std::time::Duration = std::time::Duration::from_millis(1420);

pub fn nudge(key: &str, shift: bool) -> Option<(f64, f64)> {
    let step = if shift { 10. } else { 1. };
    match key {
        "left" => Some((-step, 0.)),
        "right" => Some((step, 0.)),
        "up" => Some((0., -step)),
        "down" => Some((0., step)),
        _ => None,
    }
}

pub fn cubic_bezier((x1, y1, x2, y2): (f64, f64, f64, f64), t: f64) -> f64 {
    if t <= 0. {
        return 0.;
    }
    if t >= 1. {
        return 1.;
    }
    let curve = |a: f64, b: f64, s: f64| {
        3. * (1. - s) * (1. - s) * s * a + 3. * (1. - s) * s * s * b + s * s * s
    };
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..48 {
        let mid = (lo + hi) / 2.;
        if curve(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    curve(y1, y2, (lo + hi) / 2.)
}

pub fn popover_fade_opacity(elapsed: std::time::Duration) -> f32 {
    let t = elapsed.as_secs_f64() / POPOVER_FADE.as_secs_f64();
    (1. - cubic_bezier(POPOVER_FADE_CURVE, t)).clamp(0., 1.) as f32
}

pub fn duplicate(annotation: &Annotation, id: String, offset: (f64, f64)) -> Annotation {
    let mut copy = annotation.clone();
    copy.id = id;
    copy.x += offset.0;
    copy.y += offset.1;
    copy
}

pub fn lock_axis(dx: f64, dy: f64) -> (f64, f64) {
    if dx.abs() >= dy.abs() { (dx, 0.) } else { (0., dy) }
}

#[cfg(test)]
#[path = "screenshot_tools/tests.rs"]
mod tests;

#[cfg(test)]
mod speed_tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    fn sampled(points: &[[f64; 2]], point: (f64, f64), reach: f64) -> bool {
        crate::screenshot_annotations::smooth_path_points(points)
            .windows(2)
            .any(|p| distance_to_segment(point, p[0], p[1]) <= reach)
    }
    #[test]
    fn freehand_hits_match_sampled_curves() {
        let stroke: Vec<_> = (0..63)
            .map(|i| [f64::from(i % 9) * 4., f64::from((i * 11) % 37)])
            .collect();
        for count in [0, 1, 2, 3, 8, 63] {
            let pts = &stroke[..count];
            for x in -2..42 {
                for y in -2..42 {
                    for r in [0., 1.25, 6.] {
                        let p = (f64::from(x), f64::from(y));
                        assert_eq!(
                            hit_smooth_path(pts, p, r),
                            sampled(pts, p, r),
                            "{count} {p:?} {r}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    #[ignore = "optimized benchmark"]
    fn bench_freehand_hover() {
        let stroke: Vec<_> = (0..4096)
            .map(|i| [f64::from(i) * 0.5, (f64::from(i) / 25.).sin() * 100.])
            .collect();
        type Hit = fn(&[[f64; 2]], (f64, f64), f64) -> bool;
        let run = |hit: Hit| {
            let mut times = [std::time::Duration::ZERO; 7];
            let mut hits = Vec::new();
            for t in &mut times {
                hits.clear();
                let start = Instant::now();
                for i in 0..64 {
                    hits.push(hit(black_box(&stroke), (f64::from(i) * 32., 0.), 6.));
                }
                *t = start.elapsed();
            }
            times.sort_unstable();
            eprintln!("64 pointer tests {:?}", times[3]);
            hits
        };
        assert_eq!(run(sampled), run(hit_smooth_path));
    }
}
