use std::path::{Path, PathBuf};

use image::RgbImage;
use serde_json::{Map, Value};

use crate::store;

pub const KIND_KEY: &str = "captureWallpaper";
pub const IMAGE_KEY: &str = "captureWallpaperImage";
pub const COLOR_KEY: &str = "captureWallpaperColor";
pub const FOLLOWS_SPACES_KEY: &str = "captureWallpaperFollowsSpaces";

pub const DEFAULT_COLOR: [u8; 3] = [0x1F, 0x6F, 0xEB];

pub const SWATCHES: [[u8; 3]; 6] = [
    DEFAULT_COLOR,
    [0x2B, 0x2D, 0x31],
    [0xF2, 0xF2, 0xF0],
    [0x3F, 0xB9, 0x50],
    [0xF5, 0x9E, 0x0B],
    [0xE5, 0x48, 0x4D],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Desktop,
    Image,
    Color,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Desktop, Kind::Image, Kind::Color];

    pub fn as_json(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Image => "image",
            Self::Color => "color",
        }
    }

    fn from_json(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_json() == value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Desktop,
    Image(Option<PathBuf>),
    Color([u8; 3]),
}

impl Source {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Desktop => Kind::Desktop,
            Self::Image(_) => Kind::Image,
            Self::Color(_) => Kind::Color,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub source: Source,
    pub follows_spaces: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            source: Source::Desktop,
            follows_spaces: true,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        Self::from_section(&store::store_section(store::GENERAL_SETTINGS))
    }

    pub fn from_section(section: &Map<String, Value>) -> Self {
        let kind = section
            .get(KIND_KEY)
            .and_then(Value::as_str)
            .and_then(Kind::from_json)
            .unwrap_or(Kind::Desktop);
        let source = match kind {
            Kind::Desktop => Source::Desktop,
            Kind::Image => Source::Image(
                section
                    .get(IMAGE_KEY)
                    .and_then(Value::as_str)
                    .filter(|path| !path.is_empty())
                    .map(PathBuf::from),
            ),
            Kind::Color => Source::Color(
                section
                    .get(COLOR_KEY)
                    .and_then(Value::as_str)
                    .and_then(parse_hex)
                    .unwrap_or(DEFAULT_COLOR),
            ),
        };
        Self {
            source,
            follows_spaces: section
                .get(FOLLOWS_SPACES_KEY)
                .and_then(Value::as_bool)
                .unwrap_or(true),
        }
    }

    pub fn stored_color(section: &Map<String, Value>) -> [u8; 3] {
        section
            .get(COLOR_KEY)
            .and_then(Value::as_str)
            .and_then(parse_hex)
            .unwrap_or(DEFAULT_COLOR)
    }

    pub fn stored_image(section: &Map<String, Value>) -> Option<PathBuf> {
        section
            .get(IMAGE_KEY)
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    }
}

pub fn parse_hex(value: &str) -> Option<[u8; 3]> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

pub fn to_hex(color: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}

/// The picture for `display`. A colour comes back as a single pixel, which
/// [`crate::window_shot::cover`] fills without resampling. Blocking: decodes
/// files and talks to the window server.
pub fn image(source: &Source, display: Option<&scap_targets::DisplayId>) -> Option<RgbImage> {
    match source {
        Source::Color(color) => Some(RgbImage::from_pixel(1, 1, image::Rgb(*color))),
        Source::Image(Some(path)) => decode(path).or_else(|| desktop(display)),
        Source::Image(None) | Source::Desktop => desktop(display),
    }
}

fn desktop(display: Option<&scap_targets::DisplayId>) -> Option<RgbImage> {
    #[cfg(target_os = "macos")]
    {
        let display = display
            .cloned()
            .or_else(|| Some(scap_targets::Display::primary().id()));
        if let Some(image) = display
            .as_ref()
            .and_then(cap_recording::screenshot::capture_desktop_wallpaper)
        {
            return Some(image);
        }
        tracing::debug!("no wallpaper layer to capture; reading the desktop picture file");
    }
    #[cfg(not(target_os = "macos"))]
    let _ = display;
    crate::platform::desktop_picture_path().and_then(|path| decode(&path))
}

/// Decode a picture file to RGB. macOS also goes through `sips`, which reads
/// the HEIC files its own wallpapers ship as.
pub fn decode(path: &Path) -> Option<RgbImage> {
    #[cfg(target_os = "linux")]
    let decoded = crate::linux_wallpaper::decode_jpeg_xl(path)
        .unwrap_or_else(|| cap_gpui_kernels::codec::decode_image_file(path));
    #[cfg(not(target_os = "linux"))]
    let decoded = cap_gpui_kernels::codec::decode_image_file(path);
    match decoded {
        Ok(image) => Some(image.into_rgb8()),
        Err(error) => {
            #[cfg(target_os = "macos")]
            if let Some(image) = decode_with_sips(path) {
                return Some(image);
            }
            tracing::warn!(path = %path.display(), "could not read the wallpaper picture: {error}");
            None
        }
    }
}

#[cfg(target_os = "macos")]
fn decode_with_sips(path: &Path) -> Option<RgbImage> {
    let out = std::env::temp_dir().join(format!(
        "cap-wallpaper-{}-{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    let status = std::process::Command::new("sips")
        .args(["-s", "format", "png"])
        .arg(path)
        .arg("--out")
        .arg(&out)
        .output()
        .ok()?;
    let image = status
        .status
        .success()
        .then(|| cap_gpui_kernels::codec::decode_image_file(&out).ok())
        .flatten()
        .map(image::DynamicImage::into_rgb8);
    let _ = std::fs::remove_file(&out);
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn section(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn defaults_are_the_desktop_and_following_spaces() {
        let settings = Settings::from_section(&Map::new());
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.source, Source::Desktop);
        assert!(settings.follows_spaces);
    }

    #[test]
    fn each_kind_reads_its_own_key() {
        let image = Settings::from_section(&section(json!({
            KIND_KEY: "image",
            IMAGE_KEY: "/tmp/sea.jpg",
            FOLLOWS_SPACES_KEY: false,
        })));
        assert_eq!(
            image.source,
            Source::Image(Some(PathBuf::from("/tmp/sea.jpg")))
        );
        assert!(!image.follows_spaces);

        let no_file = Settings::from_section(&section(json!({ KIND_KEY: "image", IMAGE_KEY: "" })));
        assert_eq!(no_file.source, Source::Image(None));

        let color = Settings::from_section(&section(json!({
            KIND_KEY: "color",
            COLOR_KEY: "#102030",
        })));
        assert_eq!(color.source, Source::Color([0x10, 0x20, 0x30]));

        let bad_color = Settings::from_section(&section(json!({
            KIND_KEY: "color",
            COLOR_KEY: "teal",
        })));
        assert_eq!(bad_color.source, Source::Color(DEFAULT_COLOR));

        let unknown = Settings::from_section(&section(json!({ KIND_KEY: "video" })));
        assert_eq!(unknown.source, Source::Desktop);
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(parse_hex("#1f6FEB"), Some([0x1F, 0x6F, 0xEB]));
        assert_eq!(parse_hex("1F6FEB"), Some([0x1F, 0x6F, 0xEB]));
        assert_eq!(parse_hex("#1F6FE"), None);
        assert_eq!(parse_hex("#GGGGGG"), None);
        assert_eq!(parse_hex("#ÅÅÅ"), None);
        for color in SWATCHES {
            assert_eq!(parse_hex(&to_hex(color)), Some(color));
        }
    }

    #[test]
    fn a_colour_is_one_pixel_that_fills_any_size() {
        let image = image(&Source::Color([1, 2, 3]), None).unwrap();
        assert_eq!(image.dimensions(), (1, 1));
        let filled = crate::window_shot::cover(&image, 300, 200);
        assert_eq!(filled.dimensions(), (300, 200));
        assert_eq!(filled.get_pixel(299, 199).0, [1, 2, 3]);
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_wallpaper_decode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallpaper.jpg");
        let rgb = image::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/main-window-expanded.png"),
        )
        .unwrap()
        .into_rgb8();
        rgb.save(&path).unwrap();
        let expected = image::open(&path).unwrap().into_rgb8();
        let mut samples = [0; 21];
        for sample in &mut samples {
            let start = std::time::Instant::now();
            let result = std::hint::black_box(decode(&path).unwrap());
            *sample = start.elapsed().as_micros();
            assert!(result == expected);
        }
        samples.sort_unstable();
        eprintln!("wallpaper_decode {} us", samples[10]);
    }

    #[test]
    fn decode_refuses_a_missing_file() {
        assert!(decode(Path::new("/nonexistent/cap-wallpaper-test.png")).is_none());
    }
}
