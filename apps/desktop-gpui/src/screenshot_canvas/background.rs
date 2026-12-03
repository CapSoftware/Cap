
use cap_project::{AspectRatio, BackgroundSource, ProjectConfiguration, XY};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PRESETS_SECTION: &str = "screenshot_background_presets";
const PRESETS_KEY: &str = "presets";
const DEFAULT_KEY: &str = "default";

pub const MAX_INSET: u32 = 200;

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

/// The panel's gradients: Cap's shared presets plus two, for 4 rows of 5.
pub const GRADIENTS: [([u16; 3], [u16; 3]); 20] = {
    let shared = crate::editor_sidebar::GRADIENT_PRESETS;
    let extra = [([255, 154, 158], [250, 208, 196]), ([33, 147, 176], [109, 213, 237])];
    let mut all = [([0; 3], [0; 3]); 20];
    let mut index = 0;
    while index < shared.len() {
        all[index] = shared[index];
        index += 1;
    }
    all[18] = extra[0];
    all[19] = extra[1];
    all
};

/// The reference's order: landscape and square, then portrait.
pub const RATIOS: [Option<AspectRatio>; 9] = [
    None,
    Some(AspectRatio::Square),
    Some(AspectRatio::FiveByFour),
    Some(AspectRatio::Classic),
    Some(AspectRatio::ThreeByTwo),
    Some(AspectRatio::Wide),
    Some(AspectRatio::FourByFive),
    Some(AspectRatio::Tall),
    Some(AspectRatio::Vertical),
];

/// A background nobody styled (an imported image, or a bundle saved before
/// screenshots got their own defaults) opens as None: nothing paints behind
/// see-through pixels, so they show the checkerboard. Opaque images look the
/// same either way.
pub fn open_unstyled_as_none(config: &mut ProjectConfiguration) {
    let background = &config.background;
    let unstyled = matches!(
        background.source,
        BackgroundSource::Color { value: [255, 255, 255], alpha: 255 }
    ) && background.padding == 0.
        && background.rounding == 0.
        && background.border.is_none()
        && background.frame.is_none()
        && config.aspect_ratio.is_none();
    if unstyled {
        config.background.source = BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 0,
        };
        config.background.shadow = 0.;
    }
}

pub fn ratio_label(ratio: &Option<AspectRatio>) -> &'static str {
    match ratio {
        None => "Auto",
        Some(AspectRatio::Square) => "1 : 1",
        Some(AspectRatio::Classic) => "4 : 3",
        Some(AspectRatio::Wide) => "16 : 9",
        Some(AspectRatio::Tall) => "3 : 4",
        Some(AspectRatio::Vertical) => "9 : 16",
        Some(AspectRatio::FiveByFour) => "5 : 4",
        Some(AspectRatio::ThreeByTwo) => "3 : 2",
        Some(AspectRatio::FourByFive) => "4 : 5",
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

pub const PLAIN_COLORS: [[u8; 3]; 16] = [
    [0, 0, 0],
    [255, 255, 255],
    [235, 64, 52],
    [247, 145, 40],
    [250, 204, 21],
    [52, 199, 89],
    [10, 132, 255],
    [142, 68, 230],
    [99, 99, 102],
    [229, 229, 234],
    [255, 160, 152],
    [255, 204, 153],
    [255, 236, 153],
    [168, 230, 180],
    [153, 204, 255],
    [204, 170, 245],
];

pub const BLUR_LEVELS: [f64; 3] = [30., 60., 100.];

pub const GRADIENTS_COLLAPSED: usize = 10;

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
    /// Presets saved before even padding read as proportional.
    #[serde(default)]
    pub padding_mode: cap_project::PaddingMode,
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
            padding_mode: background.padding_mode,
        }
    }

    pub fn apply(&self, config: &mut ProjectConfiguration) {
        let background = &mut config.background;
        background.source = self.source.clone();
        background.blur = self.blur;
        background.padding = self.padding;
        background.padding_mode = self.padding_mode;
        background.rounding = self.rounding;
        background.shadow = self.shadow;
        background.inset = self.inset;
        background.display_position = None;
        config.aspect_ratio = self.aspect_ratio.clone();
    }
}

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

    /// `name` itself when no preset has it, else the next free numbered name,
    /// so adding a preset never replaces one.
    pub fn unused_name(&self, name: &str) -> String {
        let name = name.trim();
        if self.find(name).is_none() {
            name.to_string()
        } else {
            self.next_name(name)
        }
    }

    pub fn next_name(&self, base: &str) -> String {
        (1..)
            .map(|n| format!("{base} {n}"))
            .find(|name| self.find(name).is_none())
            .unwrap_or_else(|| base.to_string())
    }
}

#[allow(dead_code)]
pub fn preset_names() -> Vec<String> {
    Presets::load()
        .presets
        .into_iter()
        .map(|preset| preset.name)
        .collect()
}

/// A new screenshot starts with the default preset the user picked under
/// Presets… > Default Preset, when there is one.
pub fn apply_default_preset(config: &mut ProjectConfiguration, image: (u32, u32)) -> bool {
    let presets = Presets::load();
    match presets.default.as_deref().and_then(|name| presets.find(name)) {
        Some(preset) => {
            apply_preset_to_capture(preset, config, image);
            true
        }
        None => false,
    }
}

/// A preset on a new capture, its alignment included (the panel places the
/// image itself when it applies one by hand).
pub fn apply_preset_to_capture(preset: &BackgroundPreset, config: &mut ProjectConfiguration, image: (u32, u32)) {
    preset.apply(config);
    if preset.alignment == Alignment::CENTER {
        return;
    }
    let options = cap_rendering::RenderOptions {
        camera_size: None,
        screen_size: XY::new(image.0, image.1),
        preserve_screen_alpha: true,
    };
    let (base_w, base_h) = cap_rendering::ProjectUniforms::get_base_size(&options, config);
    let base = XY::new(base_w, base_h);
    let output = cap_rendering::ProjectUniforms::get_output_size(&options, config, base);
    let offset = cap_rendering::ProjectUniforms::display_offset(&options, config, base).coord;
    config.background.display_position = preset
        .alignment
        .display_position((f64::from(output.0), f64::from(output.1)), (offset.x, offset.y));
}

#[allow(dead_code)]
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
    fn a_default_preset_keeps_its_alignment_on_a_new_capture() {
        let mut styled = ProjectConfiguration::default();
        styled.background.padding = 20.;
        styled.aspect_ratio = Some(AspectRatio::Square);
        let mut preset = BackgroundPreset::capture("Corner", &styled);
        preset.alignment = Alignment { col: 0, row: 0 };
        let mut capture = ProjectConfiguration::default();
        apply_preset_to_capture(&preset, &mut capture, (600, 300));
        let position = capture.background.display_position.expect("aligned");
        assert!(position.x <= 0.5 && position.y < 0.5, "{position:?}");

        preset.alignment = Alignment::CENTER;
        let mut centred = ProjectConfiguration::default();
        apply_preset_to_capture(&preset, &mut centred, (600, 300));
        assert!(centred.background.display_position.is_none());
    }

    #[test]
    fn presets_keep_their_padding_mode_and_old_ones_read_as_proportional() {
        let mut config = ProjectConfiguration::default();
        config.background.padding = 29.34;
        config.background.padding_mode = cap_project::PaddingMode::Even;
        let preset = BackgroundPreset::capture("Even", &config);
        let json = serde_json::to_value(&preset).unwrap();
        let back: BackgroundPreset = serde_json::from_value(json.clone()).unwrap();
        let mut fresh = ProjectConfiguration::default();
        back.apply(&mut fresh);
        assert_eq!(fresh.background.padding_mode, cap_project::PaddingMode::Even);

        let mut old = json;
        old.as_object_mut().unwrap().remove("paddingMode");
        let old: BackgroundPreset = serde_json::from_value(old).unwrap();
        assert_eq!(old.padding_mode, cap_project::PaddingMode::Proportional);
    }

    #[test]
    fn an_unstyled_background_opens_as_none_and_a_styled_one_is_kept() {
        let mut imported = ProjectConfiguration::default();
        open_unstyled_as_none(&mut imported);
        assert!(matches!(imported.background.source, BackgroundSource::Color { alpha: 0, .. }));
        assert_eq!(imported.background.shadow, 0.);
        let mut styled = ProjectConfiguration::default();
        styled.background.padding = 10.;
        open_unstyled_as_none(&mut styled);
        assert!(matches!(styled.background.source, BackgroundSource::Color { alpha: 255, .. }));
        let mut ratio = ProjectConfiguration::default();
        ratio.aspect_ratio = Some(AspectRatio::Square);
        open_unstyled_as_none(&mut ratio);
        assert!(matches!(ratio.background.source, BackgroundSource::Color { alpha: 255, .. }));
    }

    #[test]
    fn the_panel_shows_twenty_distinct_gradients() {
        assert_eq!(GRADIENTS.len(), 20);
        assert_eq!(&GRADIENTS[..18], &crate::editor_sidebar::GRADIENT_PRESETS[..]);
        for (index, gradient) in GRADIENTS.iter().enumerate() {
            assert!(!GRADIENTS[..index].contains(gradient), "gradient {index} repeats");
        }
    }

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
        let left = Alignment { col: 0, row: 1 };
        let position = left.display_position((1000., 500.), (200., 50.)).unwrap();
        assert!((position.x - 0.35).abs() < 1e-9, "{position:?}");
        assert!((position.y - 0.5).abs() < 1e-9);
        let bottom_right = Alignment { col: 2, row: 2 };
        let position = bottom_right
            .display_position((1000., 500.), (200., 50.))
            .unwrap();
        assert!((position.x - 0.65).abs() < 1e-9);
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
        assert_eq!(presets.unused_name("Preset 1"), "Preset 1 1");
        assert_eq!(presets.unused_name(" Warm "), "Warm");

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
