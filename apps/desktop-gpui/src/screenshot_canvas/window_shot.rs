//! Window captures that keep the bare window beside the composed shot
//! (`window.png` + `window-shot.json`): the editor starts from the bare window
//! and rebuilds the background as settings, so it stays editable.

use std::{
    path::Path,
    time::{Duration, Instant},
};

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
    #[serde(default)]
    wallpaper_color: Option<[u8; 3]>,
    #[serde(default)]
    wallpaper_image: Option<String>,
}

/// On first open of an untouched window capture, switch the canvas to the
/// bare window and describe its background, padding and shadow in `config`
/// (both saved). Anything else, or a missing bare window, keeps the composed
/// image. True when it changed the bundle.
pub fn adopt_bare_window(bundle: &Path, config: &mut ProjectConfiguration) -> bool {
    adopt_with(bundle, config, SIDECAR_WAIT, |bundle| {
        crate::editor_sidebar::import_desktop_background(bundle).ok()
    })
}

/// The capture hands the bundle on once the bare window and its placement are
/// on disk; the wallpaper the placement names lands after it. A reader waits
/// this long for a missing file, then uses the desktop picture as before.
const SIDECAR_WAIT: Duration = Duration::from_secs(2);

fn wait_for(path: &Path, deadline: Instant) -> bool {
    loop {
        if path.is_file() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn adopt_with(
    bundle: &Path,
    config: &mut ProjectConfiguration,
    wait: Duration,
    wallpaper: impl FnOnce(&Path) -> Option<std::path::PathBuf>,
) -> bool {
    if !CanvasEdit::load(bundle).is_identity() {
        return false;
    }
    let Some(meta) = std::fs::read(bundle.join(META))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Meta>(&bytes).ok())
    else {
        return false;
    };
    let deadline = Instant::now() + wait;
    let window = bundle.join(BARE_WINDOW);
    if !wait_for(&window, deadline) {
        return false;
    }
    let saved_wallpaper = meta
        .wallpaper_image
        .as_ref()
        .map(|name| bundle.join(name))
        .filter(|path| wait_for(path, deadline));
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
    next.background.source = if meta.background != "wallpaper" {
        transparent()
    } else if let Some(color) = meta.wallpaper_color {
        BackgroundSource::Color {
            value: color.map(u16::from),
            alpha: 255,
        }
    } else {
        // The picture saved at capture; shots from before it was saved fall
        // back to the current desktop picture.
        match saved_wallpaper.or_else(|| wallpaper(bundle)) {
            Some(path) => BackgroundSource::Image {
                path: Some(path.to_string_lossy().into_owned()),
            },
            None => transparent(),
        }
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

fn transparent() -> BackgroundSource {
    BackgroundSource::Color {
        value: [255, 255, 255],
        alpha: 0,
    }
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
        config.background.source = BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 0,
        };
        let wallpaper = dir.path().join("wallpaper.jpg");
        assert!(adopt_with(dir.path(), &mut config, Duration::ZERO, |_| {
            Some(wallpaper.clone())
        }));
        assert_eq!(
            CanvasEdit::load(dir.path()).base.as_deref(),
            Some(BARE_WINDOW)
        );
        assert_eq!(config.background.padding_mode, PaddingMode::Even);
        assert!(
            (config.background.padding - 20.).abs() < 1e-9,
            "16 px of an 80 px side"
        );
        assert_eq!(config.background.shadow, WINDOW_SHADOW);
        assert!(matches!(
            config.background.source,
            BackgroundSource::Image { .. }
        ));
        let saved = ProjectConfiguration::load(dir.path()).unwrap();
        assert_eq!(saved.background.padding_mode, PaddingMode::Even);
        // Second open: already adopted, nothing changes.
        assert!(!adopt_with(dir.path(), &mut config, Duration::ZERO, |_| {
            None
        }));
    }

    #[test]
    fn without_the_bare_window_or_after_edits_the_composed_shot_stays() {
        let dir = bundle(Some(WALLPAPER), false);
        let mut config = ProjectConfiguration::default();
        assert!(!adopt_with(dir.path(), &mut config, Duration::ZERO, |_| {
            None
        }));
        assert!(CanvasEdit::load(dir.path()).base.is_none());

        let edited = bundle(Some(WALLPAPER), true);
        let mut padded = ProjectConfiguration::default();
        padded.background.padding = 12.;
        assert!(!adopt_with(
            edited.path(),
            &mut padded,
            Duration::ZERO,
            |_| None
        ));
    }

    #[test]
    fn reopening_keeps_the_background_the_shot_was_taken_with() {
        let colored = bundle(
            Some(
                r#"{"background":"wallpaper","paddingPx":16,"shadow":true,"systemShadow":false,"windowX":20,"windowY":20,"wallpaperColor":[229,72,77]}"#,
            ),
            true,
        );
        let mut config = ProjectConfiguration::default();
        assert!(adopt_with(
            colored.path(),
            &mut config,
            Duration::ZERO,
            |_| panic!("the desktop picture is not used")
        ));
        assert!(matches!(
            config.background.source,
            BackgroundSource::Color {
                value: [229, 72, 77],
                alpha: 255
            }
        ));

        let pictured = bundle(
            Some(
                r#"{"background":"wallpaper","paddingPx":16,"shadow":true,"systemShadow":false,"windowX":20,"windowY":20,"wallpaperImage":"window-wallpaper.jpg"}"#,
            ),
            true,
        );
        image::RgbImage::from_pixel(40, 30, image::Rgb([0, 128, 255]))
            .save(pictured.path().join("window-wallpaper.jpg"))
            .unwrap();
        let mut config = ProjectConfiguration::default();
        assert!(adopt_with(
            pictured.path(),
            &mut config,
            Duration::ZERO,
            |_| panic!("the desktop picture is not used")
        ));
        let BackgroundSource::Image { path: Some(path) } = &config.background.source else {
            panic!(
                "expected the saved picture, got {:?}",
                config.background.source
            );
        };
        assert_eq!(
            std::path::Path::new(path),
            pictured.path().join("window-wallpaper.jpg")
        );
    }

    #[test]
    fn an_editor_opened_right_after_the_capture_waits_for_the_bare_window() {
        let dir = bundle(Some(WALLPAPER), false);
        let late = dir.path().join(BARE_WINDOW);
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let part = late.with_extension("png.part");
            image::RgbaImage::from_pixel(200, 80, image::Rgba([200, 200, 200, 255]))
                .save_with_format(&part, image::ImageFormat::Png)
                .unwrap();
            std::fs::rename(&part, &late).unwrap();
        });
        let mut config = ProjectConfiguration::default();
        assert!(adopt_with(
            dir.path(),
            &mut config,
            Duration::from_secs(5),
            |_| None
        ));
        writer.join().unwrap();
        assert_eq!(
            CanvasEdit::load(dir.path()).base.as_deref(),
            Some(BARE_WINDOW)
        );
    }

    #[test]
    fn a_wallpaper_that_never_lands_falls_back_to_the_desktop_picture() {
        let dir = bundle(
            Some(
                r#"{"background":"wallpaper","paddingPx":16,"shadow":true,"systemShadow":false,"windowX":20,"windowY":20,"wallpaperImage":"window-wallpaper.jpg"}"#,
            ),
            true,
        );
        let desktop = dir.path().join("desktop.jpg");
        let mut config = ProjectConfiguration::default();
        assert!(adopt_with(
            dir.path(),
            &mut config,
            Duration::from_millis(50),
            |_| Some(desktop.clone())
        ));
        let BackgroundSource::Image { path: Some(path) } = &config.background.source else {
            panic!(
                "expected the desktop picture, got {:?}",
                config.background.source
            );
        };
        assert_eq!(Path::new(path), desktop);
    }

    #[test]
    fn a_transparent_window_shot_keeps_no_background() {
        let dir = bundle(
            Some(
                r#"{"background":"transparent","paddingPx":0,"shadow":true,"systemShadow":true,"windowX":0,"windowY":0}"#,
            ),
            true,
        );
        let mut config = ProjectConfiguration::default();
        assert!(adopt_with(
            dir.path(),
            &mut config,
            Duration::ZERO,
            |_| panic!("no wallpaper needed")
        ));
        assert!(matches!(
            config.background.source,
            BackgroundSource::Color { alpha: 0, .. }
        ));
        assert_eq!(config.background.shadow, 0.);
    }
}
