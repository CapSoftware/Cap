//! Background presets a new screenshot can start with: a few of the screenshot
//! editor's own wallpapers, gradients and colours, then the presets saved in
//! the editor's Background panel. Applying one writes the same project config
//! the editor writes when that background is picked, so the editor opens on it
//! and can change or remove it.

use cap_project::{BackgroundSource, ProjectConfiguration};

use crate::editor_sidebar::{GRADIENT_PRESETS, wallpaper_path};
use crate::i18n::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackgroundPreset {
    Wallpaper(&'static str),
    Gradient(usize),
    White,
    Black,
}

const WALLPAPERS: [&str; 4] = [
    "macOS/tahoe-day-min",
    "macOS/tahoe-dusk-min",
    "macOS/sequoia-light",
    "macOS/sequoia-dark",
];

const GRADIENTS: usize = 6;

impl BackgroundPreset {
    pub fn all() -> Vec<Self> {
        let mut all: Vec<Self> = WALLPAPERS.iter().copied().map(Self::Wallpaper).collect();
        all.extend((0..GRADIENTS.min(GRADIENT_PRESETS.len())).map(Self::Gradient));
        all.push(Self::White);
        all.push(Self::Black);
        all
    }

    pub fn id(self) -> String {
        match self {
            Self::Wallpaper(name) => format!("wallpaper:{name}"),
            Self::Gradient(index) => format!("gradient:{index}"),
            Self::White => "color:white".into(),
            Self::Black => "color:black".into(),
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::all().into_iter().find(|preset| preset.id() == id)
    }

    pub fn label(self) -> String {
        match self {
            Self::Wallpaper(name) => wallpaper_label(name).to_string(),
            Self::Gradient(index) => tr::screenshot_output::preset::gradient(index + 1),
            Self::White => tr::screenshot_output::preset::white().to_string(),
            Self::Black => tr::screenshot_output::preset::black().to_string(),
        }
    }

    pub fn source(self) -> Option<BackgroundSource> {
        match self {
            Self::Wallpaper(name) => Some(BackgroundSource::Wallpaper {
                path: Some(wallpaper_path(name)?.to_string_lossy().into_owned()),
            }),
            Self::Gradient(index) => {
                let (from, to) = GRADIENT_PRESETS.get(index).copied()?;
                Some(BackgroundSource::Gradient {
                    from,
                    to,
                    angle: crate::editor_sidebar::DEFAULT_GRADIENT_ANGLE,
                    noise_intensity: None,
                    noise_scale: None,
                    animated: None,
                    animation_speed: None,
                })
            }
            Self::White => Some(BackgroundSource::Color {
                value: [255, 255, 255],
                alpha: 255,
            }),
            Self::Black => Some(BackgroundSource::Color {
                value: [0, 0, 0],
                alpha: 255,
            }),
        }
    }

    /// Puts the preset on a new screenshot's config the way the editor does
    /// on a first background pick: the background plus the padding, corner
    /// radius and shadow that make it show. Returns false, leaving the config
    /// alone, when the preset cannot be drawn.
    pub fn apply(self, config: &mut ProjectConfiguration) -> bool {
        let Some(source) = self.source() else {
            return false;
        };
        config.background.source = source;
        crate::screenshot_editor::ScreenshotEditorWindow::ensure_padding_for_background(config);
        true
    }
}

/// Settings names a preset saved in the editor's Background panel by this
/// prefix and its name.
const SAVED: &str = "saved:";

pub fn saved_id(name: &str) -> String {
    format!("{SAVED}{name}")
}

pub fn saved_name(id: &str) -> Option<&str> {
    id.strip_prefix(SAVED).filter(|name| !name.is_empty())
}

/// What a Settings preset id names right now.
#[derive(Clone, Debug)]
pub enum Chosen {
    Builtin(BackgroundPreset),
    Saved(SavedPreset),
}

pub type SavedPreset = crate::screenshot_canvas::background::BackgroundPreset;

/// A built-in background, or a saved preset that still exists. A saved preset
/// deleted in the editor names nothing, so the capture behaves as with None
/// and the editor's Default Preset can still fill in.
pub fn resolve(id: &str, saved: &[SavedPreset]) -> Option<Chosen> {
    if let Some(builtin) = BackgroundPreset::from_id(id) {
        return Some(Chosen::Builtin(builtin));
    }
    let name = saved_name(id)?;
    saved
        .iter()
        .find(|preset| preset.name == name)
        .cloned()
        .map(Chosen::Saved)
}

impl Chosen {
    pub fn id(&self) -> String {
        match self {
            Self::Builtin(preset) => preset.id(),
            Self::Saved(preset) => saved_id(&preset.name),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Builtin(preset) => preset.label(),
            Self::Saved(preset) => preset.name.clone(),
        }
    }

    /// Returns false, leaving the config alone, when the background cannot
    /// be drawn.
    pub fn apply(&self, config: &mut ProjectConfiguration, image: (u32, u32)) -> bool {
        match self {
            Self::Builtin(preset) => preset.apply(config),
            Self::Saved(preset) => {
                crate::screenshot_canvas::background::apply_preset_to_capture(
                    preset, config, image,
                );
                true
            }
        }
    }
}

/// The menu's rows in order: None, the built-ins, then the saved presets.
/// Each row is the id it writes (None for the first).
pub fn menu_choices(saved: &[SavedPreset]) -> Vec<Option<Chosen>> {
    std::iter::once(None)
        .chain(
            BackgroundPreset::all()
                .into_iter()
                .map(|preset| Some(Chosen::Builtin(preset))),
        )
        .chain(
            saved
                .iter()
                .cloned()
                .map(|preset| Some(Chosen::Saved(preset))),
        )
        .collect()
}

pub fn saved_presets() -> Vec<SavedPreset> {
    crate::screenshot_canvas::background::Presets::load().presets
}

fn wallpaper_label(name: &str) -> &'static str {
    match name {
        "macOS/tahoe-day-min" => "Tahoe Day",
        "macOS/tahoe-dusk-min" => "Tahoe Dusk",
        "macOS/sequoia-light" => "Sequoia Light",
        "macOS/sequoia-dark" => "Sequoia Dark",
        _ => "Wallpaper",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_are_unique() {
        let all = BackgroundPreset::all();
        let mut ids: Vec<String> = all.iter().map(|p| p.id()).collect();
        for preset in &all {
            assert_eq!(BackgroundPreset::from_id(&preset.id()), Some(*preset));
        }
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), all.len());
        assert_eq!(BackgroundPreset::from_id("gradient:99"), None);
        assert_eq!(BackgroundPreset::from_id(""), None);
    }

    #[test]
    fn offered_wallpapers_exist_in_the_catalogue() {
        for name in WALLPAPERS {
            assert!(crate::editor_sidebar::WALLPAPER_NAMES.contains(&name), "{name}");
        }
    }

    #[test]
    fn applying_a_gradient_seeds_padding_like_the_editor() {
        let mut config = ProjectConfiguration::default();
        config.background.padding = 0.;
        config.background.rounding = 0.;
        config.background.shadow = 0.;
        assert!(BackgroundPreset::Gradient(1).apply(&mut config));
        assert!(matches!(
            config.background.source,
            BackgroundSource::Gradient { .. }
        ));
        assert!(config.background.padding > 0.);
        assert!(config.background.rounding > 0.);
        assert!(config.background.shadow > 0.);
    }

    fn saved(name: &str) -> SavedPreset {
        let mut config = ProjectConfiguration::default();
        config.background.source = BackgroundSource::Color {
            value: [12, 34, 56],
            alpha: 255,
        };
        config.background.padding = 17.;
        SavedPreset::capture(name, &config)
    }

    #[test]
    fn saved_ids_round_trip() {
        assert_eq!(saved_name(&saved_id("Blue card")), Some("Blue card"));
        assert_eq!(saved_name("saved:"), None);
        assert_eq!(saved_name("gradient:1"), None);
    }

    #[test]
    fn the_menu_lists_none_then_built_ins_then_saved_presets() {
        let presets = [saved("One"), saved("Two")];
        let choices = menu_choices(&presets);
        let builtins = BackgroundPreset::all().len();
        assert_eq!(choices.len(), 1 + builtins + 2);
        assert!(choices[0].is_none());
        assert_eq!(
            choices[1].as_ref().map(Chosen::id),
            Some(BackgroundPreset::all()[0].id())
        );
        assert_eq!(
            choices[1 + builtins].as_ref().map(Chosen::label).as_deref(),
            Some("One")
        );
        assert_eq!(
            choices[2 + builtins].as_ref().map(Chosen::id).as_deref(),
            Some("saved:Two")
        );
        assert_eq!(menu_choices(&[]).len(), 1 + builtins);
    }

    #[test]
    fn a_saved_preset_applies_its_background_at_capture() {
        let presets = [saved("Card")];
        let chosen = resolve("saved:Card", &presets).unwrap();
        let mut config = ProjectConfiguration::default();
        assert!(chosen.apply(&mut config, (600, 300)));
        assert!(matches!(
            config.background.source,
            BackgroundSource::Color {
                value: [12, 34, 56],
                ..
            }
        ));
        assert_eq!(config.background.padding, 17.);
    }

    #[test]
    fn a_deleted_saved_preset_resolves_to_nothing() {
        assert!(resolve("saved:Gone", &[saved("Card")]).is_none());
        assert!(resolve("saved:Gone", &[]).is_none());
        assert!(matches!(
            resolve("color:white", &[]),
            Some(Chosen::Builtin(BackgroundPreset::White))
        ));
        assert!(resolve("nonsense", &[saved("Card")]).is_none());
    }

    #[test]
    fn applying_white_is_opaque() {
        let mut config = ProjectConfiguration::default();
        assert!(BackgroundPreset::White.apply(&mut config));
        assert!(!crate::screenshot_editor::has_no_visible_background(
            &config.background.source
        ));
    }
}
