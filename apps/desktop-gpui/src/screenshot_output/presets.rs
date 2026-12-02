//! Background presets a new screenshot can start with: a few of the screenshot
//! editor's own wallpapers, gradients and colours. Applying one writes the
//! same project config the editor writes when that background is picked, so
//! the editor opens on it and can change or remove it.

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

/// How many of the editor's gradients are offered.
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

    /// The background this preset paints, or `None` when its wallpaper file
    /// is missing from this install.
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

    #[test]
    fn applying_white_is_opaque() {
        let mut config = ProjectConfiguration::default();
        assert!(BackgroundPreset::White.apply(&mut config));
        assert!(!crate::screenshot_editor::has_no_visible_background(
            &config.background.source
        ));
    }
}
