//! Window captures that keep the bare window beside the composed shot
//! (`window.png` + `window-shot.json`): the editor starts from the bare window
//! and rebuilds the background as settings, so it stays editable.

use std::path::Path;

use cap_project::{BackgroundSource, PaddingMode, ProjectConfiguration};

use super::model::CanvasEdit;

pub const BARE_WINDOW: &str = "window.png";
const META: &str = "window-shot.json";
/// The drop shadow drawn around a window, on the background panel's scale.
const WINDOW_SHADOW: f32 = 35.;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    background: String,
    padding_px: u32,
    shadow: bool,
    system_shadow: bool,
}

/// On first open of an untouched window capture, switch the canvas to the
/// bare window and describe its background, padding and shadow in `config`
/// (both saved). Anything else, or a missing bare window, keeps the composed
/// image. True when it changed the bundle.
pub fn adopt_bare_window(bundle: &Path, config: &mut ProjectConfiguration) -> bool {
    adopt_with(bundle, config, |bundle| {
        crate::editor_sidebar::import_desktop_background(bundle).ok()
    })
}

fn adopt_with(
    bundle: &Path,
    config: &mut ProjectConfiguration,
    wallpaper: impl FnOnce(&Path) -> Option<std::path::PathBuf>,
) -> bool {
    let window = bundle.join(BARE_WINDOW);
    if !window.is_file() || !CanvasEdit::load(bundle).is_identity() {
        return false;
    }
    let Some(meta) = std::fs::read(bundle.join(META))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Meta>(&bytes).ok())
    else {
        return false;
    };
    let background = &config.background;
    let untouched = config.annotations.is_empty()
        && config.aspect_ratio.is_none()
        && background.padding == 0.
        && background.crop.is_none()
        && matches!(background.source, BackgroundSource::Color { .. });
    if !untouched {
        return false;
    }
    let Ok((width, height)) = image::image_dimensions(&window) else {
        return false;
    };

    let mut next = config.clone();
    let shorter = f64::from(width.min(height).max(1));
    next.background.padding_mode = PaddingMode::Even;
    next.background.padding = (f64::from(meta.padding_px) / shorter * 100.).clamp(0., 100.);
    next.background.shadow = if meta.shadow && !meta.system_shadow {
        WINDOW_SHADOW
    } else {
        0.
    };
    next.background.rounding = 0.;
    let wallpaper = (meta.background == "wallpaper").then(|| wallpaper(bundle)).flatten();
    next.background.source = match wallpaper {
        Some(path) => BackgroundSource::Image {
            path: Some(path.to_string_lossy().into_owned()),
        },
        None => BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 0,
        },
    };
    let edit = CanvasEdit {
        base: Some(BARE_WINDOW.into()),
        ..CanvasEdit::default()
    };
    if let Err(error) = next.write(bundle).and_then(|()| edit.save(bundle)) {
        tracing::warn!("keeping the composed window shot: {error}");
        return false;
    }
    *config = next;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(meta: Option<&str>, window: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        image::RgbaImage::from_pixel(240, 120, image::Rgba([10, 20, 30, 255]))
            .save(dir.path().join("original.png"))
            .unwrap();
        if window {
            image::RgbaImage::from_pixel(200, 80, image::Rgba([200, 200, 200, 255]))
                .save(dir.path().join(BARE_WINDOW))
                .unwrap();
        }
        if let Some(meta) = meta {
            std::fs::write(dir.path().join(META), meta).unwrap();
        }
        dir
    }

    const WALLPAPER: &str = r#"{"background":"wallpaper","paddingPx":16,"shadow":true,"systemShadow":false,"windowX":20,"windowY":20}"#;

    #[test]
    fn a_window_shot_opens_on_the_bare_window_with_an_editable_background() {
        let dir = bundle(Some(WALLPAPER), true);
        let mut config = ProjectConfiguration::default();
        config.background.source = BackgroundSource::Color { value: [255, 255, 255], alpha: 0 };
        let wallpaper = dir.path().join("wallpaper.jpg");
        assert!(adopt_with(dir.path(), &mut config, |_| Some(wallpaper.clone())));
        assert_eq!(CanvasEdit::load(dir.path()).base.as_deref(), Some(BARE_WINDOW));
        assert_eq!(config.background.padding_mode, PaddingMode::Even);
        assert!((config.background.padding - 20.).abs() < 1e-9, "16 px of an 80 px side");
        assert_eq!(config.background.shadow, WINDOW_SHADOW);
        assert!(matches!(config.background.source, BackgroundSource::Image { .. }));
        let saved = ProjectConfiguration::load(dir.path()).unwrap();
        assert_eq!(saved.background.padding_mode, PaddingMode::Even);
        // Second open: already adopted, nothing changes.
        assert!(!adopt_with(dir.path(), &mut config, |_| None));
    }

    #[test]
    fn without_the_bare_window_or_after_edits_the_composed_shot_stays() {
        let dir = bundle(Some(WALLPAPER), false);
        let mut config = ProjectConfiguration::default();
        assert!(!adopt_with(dir.path(), &mut config, |_| None));
        assert!(CanvasEdit::load(dir.path()).base.is_none());

        let edited = bundle(Some(WALLPAPER), true);
        let mut padded = ProjectConfiguration::default();
        padded.background.padding = 12.;
        assert!(!adopt_with(edited.path(), &mut padded, |_| None));
    }

    #[test]
    fn a_transparent_window_shot_keeps_no_background() {
        let dir = bundle(
            Some(r#"{"background":"transparent","paddingPx":0,"shadow":true,"systemShadow":true,"windowX":0,"windowY":0}"#),
            true,
        );
        let mut config = ProjectConfiguration::default();
        assert!(adopt_with(dir.path(), &mut config, |_| panic!("no wallpaper needed")));
        assert!(matches!(config.background.source, BackgroundSource::Color { alpha: 0, .. }));
        assert_eq!(config.background.shadow, 0.);
    }
}
