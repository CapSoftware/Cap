//! The background tool's model: alignment, the ratio menu, swatches and the
//! saved presets. It maps onto the project's own background config
//! (`source`, `padding`, `rounding`, `shadow`, `display_position`,
//! `aspect_ratio`); inset lives on `background.inset` and is applied to the
//! source pixels by the canvas pipeline.

use cap_project::{AspectRatio, BackgroundSource, ProjectConfiguration, XY};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Store section holding the presets (`{"presets": [...], "default": name}`).
pub const PRESETS_SECTION: &str = "screenshot_background_presets";
const PRESETS_KEY: &str = "presets";
const DEFAULT_KEY: &str = "default";

/// The inset slider's range, in source pixels.
pub const MAX_INSET: u32 = 200;

/// Padding a first background pick gets when padding is zero. The live tool
/// gave a 600x300 shot about 88 pt a side; Cap's padding is a percentage of
/// the longer side times 0.4, so 88 / (600 * 0.4) is about 37.
pub const FIRST_PICK_PADDING: f64 = 37.;

/// One cell of the 3 x 3 alignment grid. `col`/`row` are 0, 1 or 2.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alignment {
    pub col: u8,
    pub row: u8,
}

impl Alignment {
    pub const CENTER: Self = Self { col: 1, row: 1 };

    pub fn all() -> impl Iterator<Item = Self> {
        (0..3u8).flat_map(|row| (0..3u8).map(move |col| Self { col, row }))
    }

    fn fraction(index: u8) -> f64 {
        f64::from(index.min(2)) / 2.
    }

    /// The renderer's `display_position` for this cell. The display can only
    /// move where the ratio left room beyond the padding: `content_offset` is
    /// where the centred content sits in an `output` sized frame, and the
    /// padding is the smaller of its two offsets (one axis is always flush).
    pub fn display_position(
        self,
        output: (f64, f64),
        content_offset: (f64, f64),
    ) -> Option<XY<f64>> {
        if self == Self::CENTER || output.0 <= 0. || output.1 <= 0. {
            return None;
        }
        let padding = content_offset.0.min(content_offset.1).max(0.);
        let slack = (
            (content_offset.0 - padding).max(0.),
            (content_offset.1 - padding).max(0.),
        );
        Some(XY::new(
            0.5 + (Self::fraction(self.col) - 0.5) * 2. * slack.0 / output.0,
            0.5 + (Self::fraction(self.row) - 0.5) * 2. * slack.1 / output.1,
        ))
    }

    /// Back from a stored position: which side of centre each axis sits on.
    pub fn from_position(position: Option<&XY<f64>>) -> Self {
        let Some(position) = position else {
            return Self::CENTER;
        };
        let index = |value: f64| {
            if value < 0.5 - 1e-6 {
                0
            } else if value > 0.5 + 1e-6 {
                2
            } else {
                1
            }
        };
        Self {
            col: index(position.x),
            row: index(position.y),
        }
    }
}

/// The ratio popup: Auto, then what the renderer can draw.
pub const RATIOS: [Option<AspectRatio>; 6] = [
    None,
    Some(AspectRatio::Square),
    Some(AspectRatio::Classic),
    Some(AspectRatio::Wide),
    Some(AspectRatio::Tall),
    Some(AspectRatio::Vertical),
];

pub fn ratio_label(ratio: &Option<AspectRatio>) -> &'static str {
    match ratio {
        None => "Auto",
        Some(AspectRatio::Square) => "1 : 1",
        Some(AspectRatio::Classic) => "4 : 3",
        Some(AspectRatio::Wide) => "16 : 9",
        Some(AspectRatio::Tall) => "3 : 4",
        Some(AspectRatio::Vertical) => "9 : 16",
    }
}

pub fn ratio_index(ratio: &Option<AspectRatio>) -> usize {
    RATIOS
        .iter()
        .position(|candidate| match (candidate, ratio) {
            (None, None) => true,
            (Some(a), Some(b)) => std::mem::discriminant(a) == std::mem::discriminant(b),
            _ => false,
        })
        .unwrap_or(0)
}

/// Plain colours: two rows of nine, the last cell of row one transparent and
/// of row two the custom colour wheel (drawn by the panel).
pub const PLAIN_COLORS: [[u8; 3]; 16] = [
    [0, 0, 0],
    [255, 255, 255],
    [235, 64, 52],
    [247, 145, 40],
    [250, 204, 21],
    [52, 199, 89],
    [10, 132, 255],
    [142, 68, 230],
    // Row two: lighter tints.
    [99, 99, 102],
    [229, 229, 234],
    [255, 160, 152],
    [255, 204, 153],
    [255, 236, 153],
    [168, 230, 180],
    [153, 204, 255],
    [204, 170, 245],
];

/// The Blurred row: the screenshot itself behind the screenshot, at three
/// blur strengths.
pub const BLUR_LEVELS: [f64; 3] = [30., 60., 100.];

/// How many gradients show before "Show more".
pub const GRADIENTS_COLLAPSED: usize = 10;

/// What a preset captures: the background and the style sliders.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundPreset {
    pub name: String,
    pub source: BackgroundSource,
    #[serde(default)]
    pub blur: f64,
    pub padding: f64,
    pub rounding: f64,
    pub shadow: f32,
    #[serde(default)]
    pub inset: u32,
    #[serde(default)]
    pub alignment: Alignment,
    #[serde(default)]
    pub aspect_ratio: Option<AspectRatio>,
}

impl BackgroundPreset {
    pub fn capture(name: impl Into<String>, config: &ProjectConfiguration) -> Self {
        let background = &config.background;
        Self {
            name: name.into(),
            source: background.source.clone(),
            blur: background.blur,
            padding: background.padding,
            rounding: background.rounding,
            shadow: background.shadow,
            inset: background.inset,
            alignment: Alignment::from_position(background.display_position.as_ref()),
            aspect_ratio: config.aspect_ratio.clone(),
        }
    }

    /// Put the preset on `config`. Alignment needs the rendered layout, so
    /// the caller re-derives `display_position` from [`Self::alignment`];
    /// without a layout (a new capture) the content stays centred.
    pub fn apply(&self, config: &mut ProjectConfiguration) {
        let background = &mut config.background;
        background.source = self.source.clone();
        background.blur = self.blur;
        background.padding = self.padding;
        background.rounding = self.rounding;
        background.shadow = self.shadow;
        background.inset = self.inset;
        background.display_position = None;
        config.aspect_ratio = self.aspect_ratio.clone();
    }
}

/// The saved presets and which one is the default.
#[derive(Clone, Debug, Default)]
pub struct Presets {
    pub presets: Vec<BackgroundPreset>,
    pub default: Option<String>,
}

impl Presets {
    pub fn from_section(section: &serde_json::Map<String, Value>) -> Self {
        let presets = section
            .get(PRESETS_KEY)
            .and_then(|value| serde_json::from_value::<Vec<Value>>(value.clone()).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| serde_json::from_value::<BackgroundPreset>(value).ok())
            .collect::<Vec<_>>();
        let default = section
            .get(DEFAULT_KEY)
            .and_then(Value::as_str)
            .filter(|name| presets.iter().any(|preset| preset.name == *name))
            .map(str::to_string);
        Self { presets, default }
    }

    pub fn write_section(&self, section: &mut serde_json::Map<String, Value>) {
        section.insert(
            PRESETS_KEY.into(),
            serde_json::to_value(&self.presets).unwrap_or(Value::Array(Vec::new())),
        );
        match &self.default {
            Some(name) => section.insert(DEFAULT_KEY.into(), Value::String(name.clone())),
            None => section.remove(DEFAULT_KEY),
        };
    }

    pub fn load() -> Self {
        Self::from_section(&crate::store::store_section(PRESETS_SECTION))
    }

    pub fn save(&self) -> bool {
        let next = self.clone();
        crate::store::update_store_section(PRESETS_SECTION, move |section| {
            next.write_section(section);
            true
        })
    }

    pub fn find(&self, name: &str) -> Option<&BackgroundPreset> {
        self.presets.iter().find(|preset| preset.name == name)
    }

    /// Add or replace by name.
    pub fn upsert(&mut self, preset: BackgroundPreset) {
        match self.presets.iter_mut().find(|p| p.name == preset.name) {
            Some(existing) => *existing = preset,
            None => self.presets.push(preset),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.presets.retain(|preset| preset.name != name);
        if self.default.as_deref() == Some(name) {
            self.default = None;
        }
    }

    /// "Preset 1", "Preset 2", ... -- the first free one.
    pub fn next_name(&self, base: &str) -> String {
        (1..)
            .map(|n| format!("{base} {n}"))
            .find(|name| self.find(name).is_none())
            .unwrap_or_else(|| base.to_string())
    }
}

/// For the screenshot output settings: the saved presets' names, so its
/// "Background preset" menu can offer them.
pub fn preset_names() -> Vec<String> {
    Presets::load()
        .presets
        .into_iter()
        .map(|preset| preset.name)
        .collect()
}

/// For the capture path: put the named preset on a new screenshot's config.
/// Returns false when no preset has that name.
pub fn apply_named_preset(name: &str, config: &mut ProjectConfiguration) -> bool {
    match Presets::load().find(name) {
        Some(preset) => {
            preset.apply(config);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centre_alignment_leaves_the_renderer_alone() {
        assert_eq!(
            Alignment::CENTER.display_position((1000., 500.), (200., 50.)),
            None
        );
        assert_eq!(Alignment::from_position(None), Alignment::CENTER);
    }

    #[test]
    fn alignment_moves_only_into_the_room_the_ratio_left() {
        // A 1000x500 frame, padding 50 (the flush axis), content centred with
        // 200 px either side horizontally: 150 px of slack.
        let left = Alignment { col: 0, row: 1 };
        let position = left.display_position((1000., 500.), (200., 50.)).unwrap();
        // The content moves 150 left: centre goes from 0.5 to 0.35.
        assert!((position.x - 0.35).abs() < 1e-9, "{position:?}");
        assert!((position.y - 0.5).abs() < 1e-9);
        let bottom_right = Alignment { col: 2, row: 2 };
        let position = bottom_right
            .display_position((1000., 500.), (200., 50.))
            .unwrap();
        assert!((position.x - 0.65).abs() < 1e-9);
        // No vertical slack, so no vertical move.
        assert!((position.y - 0.5).abs() < 1e-9);
        assert_eq!(Alignment::from_position(Some(&position)).col, 2);
    }

    #[test]
    fn with_auto_ratio_alignment_has_no_room_to_move() {
        let top_left = Alignment { col: 0, row: 0 };
        let position = top_left.display_position((800., 400.), (40., 40.)).unwrap();
        assert!((position.x - 0.5).abs() < 1e-9 && (position.y - 0.5).abs() < 1e-9);
    }

    #[test]
    fn the_grid_has_nine_cells_in_reading_order() {
        let cells: Vec<Alignment> = Alignment::all().collect();
        assert_eq!(cells.len(), 9);
        assert_eq!(cells[0], Alignment { col: 0, row: 0 });
        assert_eq!(cells[4], Alignment::CENTER);
        assert_eq!(cells[8], Alignment { col: 2, row: 2 });
    }

    #[test]
    fn ratio_menu_starts_at_auto_and_round_trips() {
        assert_eq!(ratio_label(&RATIOS[0]), "Auto");
        for (index, ratio) in RATIOS.iter().enumerate() {
            assert_eq!(ratio_index(ratio), index);
        }
    }

    #[test]
    fn presets_round_trip_through_the_store_section() {
        let mut config = ProjectConfiguration::default();
        config.background.source = BackgroundSource::Color {
            value: [10, 20, 30],
            alpha: 255,
        };
        config.background.padding = 30.;
        config.background.rounding = 12.;
        config.background.shadow = 20.;
        config.background.inset = 16;
        config.aspect_ratio = Some(AspectRatio::Wide);

        let mut presets = Presets::default();
        let name = presets.next_name("Preset");
        assert_eq!(name, "Preset 1");
        presets.upsert(BackgroundPreset::capture(name.clone(), &config));
        presets.default = Some(name.clone());
        assert_eq!(presets.next_name("Preset"), "Preset 2");

        let mut section = serde_json::Map::new();
        presets.write_section(&mut section);
        let loaded = Presets::from_section(&section);
        assert_eq!(loaded.default, presets.default);
        assert_eq!(
            serde_json::to_value(&loaded.presets).unwrap(),
            serde_json::to_value(&presets.presets).unwrap()
        );

        let mut fresh = ProjectConfiguration::default();
        loaded.find(&name).unwrap().apply(&mut fresh);
        assert_eq!(fresh.background.padding, 30.);
        assert_eq!(fresh.background.inset, 16);
        assert!(matches!(fresh.aspect_ratio, Some(AspectRatio::Wide)));

        let mut removed = loaded.clone();
        removed.remove(&name);
        assert!(removed.presets.is_empty());
        assert_eq!(removed.default, None);
    }

    #[test]
    fn a_missing_or_broken_section_means_no_presets() {
        let empty = Presets::from_section(&serde_json::Map::new());
        assert!(empty.presets.is_empty() && empty.default.is_none());
        let mut section = serde_json::Map::new();
        section.insert(PRESETS_KEY.into(), Value::String("nope".into()));
        section.insert(DEFAULT_KEY.into(), Value::String("ghost".into()));
        let loaded = Presets::from_section(&section);
        assert!(loaded.presets.is_empty());
        assert_eq!(loaded.default, None);
    }

    #[test]
    fn swatch_rows_hold_eight_colours_each() {
        assert_eq!(PLAIN_COLORS.len(), 16);
        assert_eq!(BLUR_LEVELS.len(), 3);
    }
}
