//! The screenshot editor's tool set: the twelve toolbar tools, their keys,
//! sizes and remembered options, and the geometry every tool draws with.
//!
//! Everything here is pure, so the preview (gpui) and the export (tiny-skia)
//! paint the same shapes from the same numbers. An annotation saved before
//! these tools existed has no `style`, and both painters keep drawing it
//! through their original code; only annotations with a `style` come here.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use cap_project::{
    Annotation, AnnotationKind, AnnotationStyle, AnnotationType, ArrowStyle, CounterStyle,
    MaskType, RedactStyle, SpotlightShape, TextStyle,
};
use serde_json::{Map, Value};

use crate::screenshot_annotations::{
    Rect, Tool, draw_points, normalized_rect, parse_css_rgba, smooth_path,
    PathSegment,
};

// ---------------------------------------------------------------------------
// Tools, keys and controls
// ---------------------------------------------------------------------------

/// The contextual controls the toolbar shows after the tool group.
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
        Tool::Highlighter => &[Color, Size, Opacity, Lock],
    }
}

/// The single key that picks a tool, lower-case as gpui reports it.
pub fn tool_for_key(key: &str) -> Option<Tool> {
    Tool::ALL
        .into_iter()
        .find(|tool| tool.shortcut().eq_ignore_ascii_case(key))
}

/// `1`..`6` pick one of the six sizes.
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

/// The tool an existing annotation belongs to, so selecting it shows its
/// options.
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

// ---------------------------------------------------------------------------
// Sizes
// ---------------------------------------------------------------------------

/// The six line weights the size menu lists and keys 1-6 pick.
/// The default (third) weight is the reference's measured 7 pt; the others
/// keep the proportions of its weight menu.
pub const STROKE_WIDTHS: [f64; 6] = [3., 4., 7., 9., 10., 13.];
/// The default highlighter band is the reference's measured 14 pt.
pub const HIGHLIGHTER_WIDTHS: [f64; 6] = [6., 10., 14., 20., 28., 36.];
/// A counter badge's diameter per size.
pub const COUNTER_DIAMETERS: [f64; 6] = [18., 22., 28., 34., 42., 52.];
/// The text size menu.
pub const TEXT_SIZES: [f64; 13] = [
    10., 13., 16., 20., 24., 30., 36., 48., 72., 96., 144., 216., 288.,
];
/// What keys 1-6 pick for text.
pub const TEXT_KEY_SIZES: [f64; 6] = [13., 20., 30., 48., 72., 144.];
/// What keys 1-6 pick for the redaction intensity.
pub const REDACT_LEVELS: [f64; 6] = [6., 10., 16., 24., 34., 46.];
pub const DEFAULT_STROKE_INDEX: usize = 2;
pub const DEFAULT_TEXT_SIZE: f64 = 30.;
pub const DEFAULT_REDACT_LEVEL: f64 = 16.;
pub const REDACT_RANGE: (f64, f64) = (4., 50.);
pub const DEFAULT_SPOTLIGHT_DIM: f64 = 0.45;
/// Measured: the reference band composites at about 29%.
pub const DEFAULT_HIGHLIGHTER_OPACITY: f64 = 0.3;
/// A curved arrow's default bow; negative bows to the left of its direction.
pub const DEFAULT_BEND: f64 = -0.22;
/// How many colours the favourites row keeps.
pub const FAVORITES_LIMIT: usize = 10;

/// The index of the entry nearest `value`.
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

/// Step a size list one entry up or down, for `=` and `-`.
pub fn step_size(values: &[f64], value: f64, up: bool) -> f64 {
    let index = nearest_index(values, value);
    let next = if up {
        (index + 1).min(values.len() - 1)
    } else {
        index.saturating_sub(1)
    };
    values[next]
}

// ---------------------------------------------------------------------------
// Colours
// ---------------------------------------------------------------------------

/// The swatch column, top to bottom, with the names "Show color names" shows.
pub const PALETTE: [(&str, fn() -> &'static str); 10] = [
    ("#020202", crate::i18n::tr::screenshot_tools::color::black),
    ("#E3675B", crate::i18n::tr::screenshot_tools::color::red),
    ("#EDA541", crate::i18n::tr::screenshot_tools::color::orange),
    ("#F9E45E", crate::i18n::tr::screenshot_tools::color::yellow),
    ("#91D679", crate::i18n::tr::screenshot_tools::color::green),
    ("#89D3CE", crate::i18n::tr::screenshot_tools::color::teal),
    ("#5695F9", crate::i18n::tr::screenshot_tools::color::blue),
    ("#937BF8", crate::i18n::tr::screenshot_tools::color::purple),
    ("#E76880", crate::i18n::tr::screenshot_tools::color::pink),
    ("#F8F8F8", crate::i18n::tr::screenshot_tools::color::white),
];
pub const DEFAULT_COLOR: &str = "#E3675B";

/// `#RRGGBB` from bytes.
pub fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// A normalised `#RRGGBB`, or `None` for anything that is not one.
pub fn normalize_hex(value: &str) -> Option<String> {
    let digits = value.trim().trim_start_matches('#');
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", digits.to_ascii_uppercase()))
}

/// Add a favourite at the front; `Err` when the row is full.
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

/// White or black, whichever reads on `rgb`.
pub fn contrast(rgb: [u8; 3]) -> [u8; 3] {
    let luma = 0.299 * f64::from(rgb[0]) + 0.587 * f64::from(rgb[1]) + 0.114 * f64::from(rgb[2]);
    if luma > 170. { [0, 0, 0] } else { [255, 255, 255] }
}

/// The colour the toolbar's swatch shows for an annotation.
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

/// Recolour an annotation the way its tool paints. `false` when nothing
/// changed (or the tool has no colour).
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

// ---------------------------------------------------------------------------
// Remembered options and the Annotate settings
// ---------------------------------------------------------------------------

/// The store section the tool options and the Annotate settings live in.
pub const SECTION: &str = "screenshot_annotate";

#[derive(Debug, Clone, PartialEq)]
pub struct ToolSettings {
    pub tool: Tool,
    pub color: String,
    pub stroke_width: f64,
    pub highlighter_width: f64,
    pub counter_diameter: f64,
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
    // The Annotate section of Settings.
    pub inverse_arrow: bool,
    pub smooth_drawing: bool,
    pub draw_shadow: bool,
    pub show_color_names: bool,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            tool: Tool::Rectangle,
            color: DEFAULT_COLOR.to_string(),
            stroke_width: STROKE_WIDTHS[DEFAULT_STROKE_INDEX],
            highlighter_width: HIGHLIGHTER_WIDTHS[DEFAULT_STROKE_INDEX],
            counter_diameter: COUNTER_DIAMETERS[DEFAULT_STROKE_INDEX],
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
        }
    }
}

pub mod keys {
    pub const TOOL: &str = "tool";
    pub const COLOR: &str = "color";
    pub const STROKE_WIDTH: &str = "strokeWidth";
    pub const HIGHLIGHTER_WIDTH: &str = "highlighterWidth";
    pub const COUNTER_DIAMETER: &str = "counterDiameter";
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
    pub const INVERSE_ARROW: &str = "inverseArrowDirection";
    pub const SMOOTH_DRAWING: &str = "smoothDrawing";
    pub const DRAW_SHADOW: &str = "drawShadow";
    pub const SHOW_COLOR_NAMES: &str = "showColorNames";
}

static SAVE_GENERATION: AtomicU64 = AtomicU64::new(0);
static SAVE_WRITER: Mutex<()> = Mutex::new(());

/// The keys the Settings window owns.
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
        // Unit tests see the defaults, never the machine's own store.
        if cfg!(test) {
            return Self::default();
        }
        Self::from_map(&crate::store::store_section(SECTION))
    }

    pub fn from_map(map: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        let flag = |key: &str, fallback: bool| map.get(key).and_then(Value::as_bool).unwrap_or(fallback);
        Self {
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
            highlighter_width: number_in(map, keys::HIGHLIGHTER_WIDTH, 2., 120.)
                .unwrap_or(defaults.highlighter_width),
            counter_diameter: number_in(map, keys::COUNTER_DIAMETER, 8., 160.)
                .unwrap_or(defaults.counter_diameter),
            text_size: number_in(map, keys::TEXT_SIZE, 6., 400.).unwrap_or(defaults.text_size),
            arrow_style: enum_from(map, keys::ARROW_STYLE).unwrap_or(defaults.arrow_style),
            text_style: enum_from(map, keys::TEXT_STYLE).unwrap_or(defaults.text_style),
            redact_style: enum_from(map, keys::REDACT_STYLE).unwrap_or(defaults.redact_style),
            redact_level: number_in(map, keys::REDACT_LEVEL, REDACT_RANGE.0, REDACT_RANGE.1)
                .unwrap_or(defaults.redact_level),
            spotlight_shape: enum_from(map, keys::SPOTLIGHT_SHAPE).unwrap_or(defaults.spotlight_shape),
            spotlight_dim: number_in(map, keys::SPOTLIGHT_DIM, 0.05, 0.95)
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
        }
    }

    pub fn to_map(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert(keys::TOOL.into(), Value::from(self.tool.id()));
        map.insert(keys::COLOR.into(), Value::from(self.color.clone()));
        map.insert(keys::STROKE_WIDTH.into(), Value::from(self.stroke_width));
        map.insert(keys::HIGHLIGHTER_WIDTH.into(), Value::from(self.highlighter_width));
        map.insert(keys::COUNTER_DIAMETER.into(), Value::from(self.counter_diameter));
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

    /// Write the remembered tool options back to the store, off the main
    /// thread. The four Annotate settings are left alone: Settings owns them,
    /// and an editor that was open while they changed must not undo that.
    pub fn save(&self) {
        // Unit tests drive the editor; they must never write the real store.
        if cfg!(test) {
            return;
        }
        let mut map = self.to_map();
        for key in SETTINGS_KEYS {
            map.remove(key);
        }
        let generation = SAVE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        std::thread::spawn(move || {
            let _writer = SAVE_WRITER.lock();
            // Saves race on separate threads; a snapshot that is no longer the
            // newest must not overwrite the one that is.
            if SAVE_GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            crate::store::update_store_section(SECTION, |section| {
                for (key, value) in map {
                    section.insert(key, value);
                }
                true
            });
        });
    }

    /// Take the Annotate settings as Settings last stored them.
    pub fn refresh_settings(&mut self) {
        let stored = Self::load();
        self.inverse_arrow = stored.inverse_arrow;
        self.smooth_drawing = stored.smooth_drawing;
        self.draw_shadow = stored.draw_shadow;
        self.show_color_names = stored.show_color_names;
    }

    /// The size a tool draws at.
    pub fn size_for(&self, tool: Tool) -> f64 {
        match tool {
            Tool::Highlighter => self.highlighter_width,
            Tool::Counter => self.counter_diameter,
            Tool::Text => self.text_size,
            Tool::Mask => self.redact_level,
            _ => self.stroke_width,
        }
    }

    /// The six sizes a tool's keys 1-6 pick from.
    pub fn key_sizes(tool: Tool) -> &'static [f64] {
        match tool {
            Tool::Highlighter => &HIGHLIGHTER_WIDTHS,
            Tool::Counter => &COUNTER_DIAMETERS,
            Tool::Text => &TEXT_KEY_SIZES,
            Tool::Mask => &REDACT_LEVELS,
            _ => &STROKE_WIDTHS,
        }
    }

    /// The list `=` and `-` step through.
    pub fn step_sizes(tool: Tool) -> &'static [f64] {
        match tool {
            Tool::Text => &TEXT_SIZES,
            other => Self::key_sizes(other),
        }
    }

    pub fn set_size_for(&mut self, tool: Tool, value: f64) {
        match tool {
            Tool::Highlighter => self.highlighter_width = value,
            Tool::Counter => self.counter_diameter = value,
            Tool::Text => self.text_size = value,
            Tool::Mask => self.redact_level = value,
            _ => self.stroke_width = value,
        }
    }
}

/// The size an annotation is drawn at, in its tool's units.
pub fn size_of(annotation: &Annotation) -> Option<f64> {
    match tool_for_annotation(annotation) {
        Tool::Select | Tool::FilledRectangle | Tool::Spotlight => None,
        Tool::Counter => Some(annotation.width.abs()),
        Tool::Text => Some(annotation.height),
        Tool::Mask => annotation.mask_level,
        _ => Some(annotation.stroke_width),
    }
}

/// Resize an annotation the way its tool's size control does. `false` when
/// nothing changed.
pub fn apply_size(annotation: &mut Annotation, value: f64) -> bool {
    match tool_for_annotation(annotation) {
        Tool::Select | Tool::FilledRectangle | Tool::Spotlight => false,
        Tool::Counter => {
            if annotation.width == value && annotation.height == value {
                return false;
            }
            let center = (
                annotation.x + annotation.width / 2.,
                annotation.y + annotation.height / 2.,
            );
            annotation.x = center.0 - value / 2.;
            annotation.y = center.1 - value / 2.;
            annotation.width = value;
            annotation.height = value;
            true
        }
        Tool::Text => {
            if annotation.height == value || annotation.height <= 0. {
                return false;
            }
            let factor = value / annotation.height;
            // The baseline stays where it is: the text grows upward.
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

// ---------------------------------------------------------------------------
// New annotations
// ---------------------------------------------------------------------------

/// The annotation a tool starts at `point` -- a zero-size shape the drag then
/// grows, or (counter, text) the finished object.
pub fn new_annotation(
    tool: Tool,
    settings: &ToolSettings,
    point: (f64, f64),
    id: String,
    default_text: &str,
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
                style.bend = Some(DEFAULT_BEND);
            }
        }
        Tool::Text => {
            style.text_style = Some(settings.text_style);
            annotation.height = settings.text_size;
            // The baseline sits a line below the press, so the text lands
            // where the caret was clicked.
            annotation.y = point.1 - settings.text_size * 0.75;
            annotation.width = settings.text_size * 3.;
            annotation.stroke_width = 0.;
            annotation.text = Some(default_text.to_string());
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
            let diameter = settings.counter_diameter;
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

/// The filter an older build shows for a redaction it does not know: every
/// style still hides what is under it.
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

/// The kernel redaction a mask asks for. `Legacy` keeps the original
/// blur / pixelate; `None` means the mask is painted, not filtered.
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

/// A stable seed for a mask's noise, from its id.
pub fn redact_seed(id: &str) -> u64 {
    // FNV-1a: stable across runs and builds, unlike `DefaultHasher`.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

// ---------------------------------------------------------------------------
// Counters
// ---------------------------------------------------------------------------

/// A counter's label for its number in a style. Letters and Roman numerals
/// only cover 1 and up; zero and below fall back to the number.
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

/// Every counter's label, keyed by id: counters number in list order from
/// their start, so deleting one renumbers the rest.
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

/// Apply a counter style and start to every counter, so the sequence stays
/// one sequence. `false` when nothing changed.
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

// ---------------------------------------------------------------------------
// Paint order
// ---------------------------------------------------------------------------

/// One step of the paint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    At(usize),
    /// The one dim layer every spotlight cuts its hole in.
    Spotlight,
}

/// Highlighters first, under everything; then the list; then the spotlight
/// dim; then counters, which always stay on top. A list with none of those
/// paints in plain list order, exactly as before.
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

/// Annotation indices topmost first, for hit testing.
pub fn hit_order(annotations: &[Annotation]) -> Vec<usize> {
    let mut order: Vec<usize> = paint_layers(annotations)
        .into_iter()
        .filter_map(|layer| match layer {
            Layer::At(index) => Some(index),
            Layer::Spotlight => None,
        })
        .collect();
    // Spotlights are hit like the shapes they cut, under the counters.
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

// ---------------------------------------------------------------------------
// Draw ops
// ---------------------------------------------------------------------------

pub type Rgba = ([u8; 3], f32);

/// One path command in frame space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmd {
    Move(f64, f64),
    Line(f64, f64),
    /// Control, then end.
    Quad(f64, f64, f64, f64),
    /// Two controls, then end.
    Cubic(f64, f64, f64, f64, f64, f64),
    Close,
}

/// One paint. Fills use the even-odd rule (gpui's tessellator default), so a
/// path with holes paints the same in both painters.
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
        /// Round caps and joins; butt caps and miter joins otherwise.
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

/// The corner radius of a filled rectangle.
pub const FILLED_RECT_RADIUS: f64 = 4.;

/// What a styled annotation paints, minus text and the spotlight dim (which
/// the painters draw themselves). Empty for anything the original painter
/// still owns.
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

/// The soft shadow under an annotation: the same shapes, nudged down twice
/// at falling strength. Empty unless the annotation asked for one.
pub fn shadow_ops(annotation: &Annotation, ops: &[Op], unit: f64) -> Vec<Op> {
    if annotation.style.as_ref().and_then(|style| style.shadow) != Some(true) {
        return Vec::new();
    }
    let offset = shadow_offset(annotation, unit);
    let alpha = annotation.opacity.clamp(0., 1.) as f32;
    let mut out = Vec::with_capacity(ops.len() * 2);
    for (factor, strength) in [(2., 0.10_f32), (1., 0.18_f32)] {
        for op in ops {
            out.push(op.translated(offset * 0.35 * factor, offset * factor, ([0, 0, 0], strength * alpha)));
        }
    }
    out
}

/// How far an annotation's shadow drops, in frame units.
pub fn shadow_offset(annotation: &Annotation, unit: f64) -> f64 {
    match tool_for_annotation(annotation) {
        Tool::Text => (annotation.height * 0.04).clamp(unit, 4. * unit),
        Tool::Counter | Tool::FilledRectangle => 2. * unit,
        _ => (annotation.stroke_width * 0.3).clamp(unit, 4. * unit),
    }
}

// ---------------------------------------------------------------------------
// Arrows
// ---------------------------------------------------------------------------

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

/// A curved arrow's quadratic control point.
pub fn curve_control(start: (f64, f64), end: (f64, f64), bend: f64) -> (f64, f64) {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let mid = ((start.0 + end.0) / 2., (start.1 + end.1) / 2.);
    // The perpendicular scaled by the length is `(-dy, dx)` itself.
    (mid.0 - dy * bend, mid.1 + dx * bend)
}

/// The point on the curve halfway along it, where the bend grip sits.
pub fn curve_midpoint(start: (f64, f64), end: (f64, f64), bend: f64) -> (f64, f64) {
    quad_point(start, curve_control(start, end, bend), end, 0.5)
}

/// The bend that puts the curve's midpoint nearest `point`.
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

/// A straight arrow as one polygon: the shaft from the tail to a head whose
/// barbs sweep back past its base. `tapered` (the standard style) widens
/// the shaft from a point at the tail to the head; otherwise the shaft keeps
/// the stroke's width (the fancy style). Proportions measured off the
/// reference at a 7 pt stroke: a 40 pt head, 36 pt across, barbs 12 pt
/// behind the base.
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

/// An open chevron at `end`, pointing along `angle`: the curved styles'
/// head.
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

/// Flip an arrow end for end -- what "Inverse arrow direction" and Option
/// while drawing do.
pub fn invert_arrow(annotation: &mut Annotation) {
    annotation.x += annotation.width;
    annotation.y += annotation.height;
    annotation.width = -annotation.width;
    annotation.height = -annotation.height;
    if let Some(style) = annotation.style.as_mut()
        && let Some(bend) = style.bend
    {
        // Swapping the ends flips the perpendicular, so the bow keeps its
        // side by flipping the bend's sign.
        style.bend = Some(-bend);
    }
}

/// Whether a drawn arrow should point back at where the drag began.
pub fn arrow_inverted(setting: bool, option_held: bool) -> bool {
    setting != option_held
}

/// A hit test for the shapes the original test does not know. `None` hands
/// the annotation back to it.
pub fn hit_styled(annotation: &Annotation, point: (f64, f64), tolerance: f64) -> Option<bool> {
    if annotation.annotation_type != AnnotationType::Arrow || annotation.style.is_none() {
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
            Some(
                samples
                    .windows(2)
                    .any(|pair| distance_to_segment(point, pair[0], pair[1]) <= reach),
            )
        }
    }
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

/// Everything an op list can touch, for the export's canvas bounds.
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

// ---------------------------------------------------------------------------
// Spotlight
// ---------------------------------------------------------------------------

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

/// The spotlights in `annotations`, and the strongest dim among them.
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

// ---------------------------------------------------------------------------
// Text styles
// ---------------------------------------------------------------------------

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

/// How a text style draws: the face, the glyph colour, an optional outline
/// and an optional box behind the run.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLook {
    pub family: &'static str,
    pub bold: bool,
    pub color: Rgba,
    /// Colour and width of the ring drawn around each glyph.
    pub outline: Option<(Rgba, f64)>,
    /// Fill and corner radius of the box behind the run.
    pub boxed: Option<(Rgba, f64)>,
}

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
        },
        TextStyle::Outlined => TextLook {
            family,
            bold,
            color,
            outline: Some((inverse, (size * 0.08).clamp(1.5 * unit, 12. * unit))),
            boxed: None,
        },
        TextStyle::Box | TextStyle::MonoBox | TextStyle::RoundedBox => TextLook {
            family,
            bold,
            color: inverse,
            outline: None,
            boxed: Some((
                color,
                match style {
                    TextStyle::Box => size * 0.2,
                    TextStyle::MonoBox => size * 0.06,
                    _ => size,
                },
            )),
        },
    }
}

/// The box behind a run whose glyphs span `x .. x + width` on `baseline`.
/// Its height comes from the font size, not the measured line, so the
/// preview and the export (two different text stacks) draw the same box.
pub fn text_box(x: f64, baseline: f64, width: f64, size: f64) -> Rect {
    let pad_x = size * 0.32;
    let pad_y = size * 0.14;
    let (ascent, descent) = (size * 0.8, size * 0.22);
    Rect {
        x: x - pad_x,
        y: baseline - ascent - pad_y,
        width: width + pad_x * 2.,
        height: ascent + descent + pad_y * 2.,
    }
}

/// A counter label's font size for a badge `diameter` across.
pub fn counter_font_size(diameter: f64) -> f64 {
    (diameter.abs() * 0.56).max(4.)
}

/// Where a counter label's baseline sits below the badge's centre, as a
/// fraction of the font size: half a digit's height.
pub const COUNTER_BASELINE: f32 = 0.35;

/// Where the ring of an outline is drawn: the run, offset in a circle.
pub fn outline_offsets(width: f64) -> Vec<(f64, f64)> {
    (0..12)
        .map(|step| {
            let angle = f64::from(step) * std::f64::consts::TAU / 12.;
            (angle.cos() * width, angle.sin() * width)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Highlighter snapping and smooth drawing
// ---------------------------------------------------------------------------

/// A snapped highlight: the band over one line of text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub x0: f64,
    pub x1: f64,
    pub top: f64,
    pub bottom: f64,
}

/// How far from the stroke the line search looks, in frame pixels.
const SNAP_SEARCH: i64 = 48;
/// How far a pixel's brightness must sit from the background to be ink.
const INK_THRESHOLD: i32 = 48;

/// Snap a roughly horizontal highlighter stroke to the line of text under
/// it: the band takes the line's height and grows to the ends of the words
/// the stroke started and ended in. `luma(x, y)` reads the screenshot's
/// brightness in frame pixels (`None` outside the image). `None` when the
/// stroke is not horizontal or there is no text under it.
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

    // The background is the most common brightness around the stroke.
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

    // The text line nearest the stroke's middle.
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

    // Grow each end to the edge of the word it landed in.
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

/// Turn a snapped band into the highlighter annotation's geometry: a
/// straight stroke as thick as the band.
pub fn apply_band(annotation: &mut Annotation, band: Band) {
    annotation.x = band.x0;
    annotation.y = band.top;
    annotation.width = (band.x1 - band.x0).max(1.);
    annotation.height = (band.bottom - band.top).max(1.);
    annotation.stroke_width = annotation.height;
    annotation.points = Some(vec![[0., 0.5], [1., 0.5]]);
}

/// "Smooth drawing": a short moving average to take the tremor out, then
/// one round of corner cutting. The ends stay where they were drawn.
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

/// Duplicate an annotation under a new id, offset by `offset`.
pub fn duplicate(annotation: &Annotation, id: String, offset: (f64, f64)) -> Annotation {
    let mut copy = annotation.clone();
    copy.id = id;
    copy.x += offset.0;
    copy.y += offset.1;
    copy
}

/// Shift-drag: keep only the larger of the two axes.
pub fn lock_axis(dx: f64, dy: f64) -> (f64, f64) {
    if dx.abs() >= dy.abs() { (dx, 0.) } else { (0., dy) }
}

#[cfg(test)]
#[path = "screenshot_tools/tests.rs"]
mod tests;
