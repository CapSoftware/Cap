//! The `screenshot_output` store section: where a saved screenshot goes, what
//! it is called, how it is encoded, what Copy puts on the clipboard, and the
//! capture sound.

use std::path::PathBuf;

use serde_json::{Map, Value};

use super::naming::DEFAULT_TEMPLATE;
use crate::store;

pub const SECTION: &str = "screenshot_output";

pub const EXPORT_PATH: &str = "exportPath";
pub const FILE_FORMAT: &str = "fileFormat";
pub const JPEG_QUALITY: &str = "jpegQuality";
pub const CONVERT_TO_SRGB: &str = "convertToSrgb";
pub const SCALE_RETINA_TO_1X: &str = "scaleRetinaTo1x";
pub const ADD_BORDER: &str = "addBorder";
pub const BACKGROUND_PRESET: &str = "backgroundPreset";
pub const FILE_NAME_TEMPLATE: &str = "fileNameTemplate";
pub const REMOVE_ILLEGAL: &str = "removeIllegalCharacters";
pub const USE_UTC: &str = "useUtc";
pub const INCREMENT_START: &str = "autoIncrementStart";
pub const INCREMENT_NEXT: &str = "autoIncrementNext";
pub const ASK_FOR_NAME: &str = "askForName";
pub const RETINA_SUFFIX: &str = "retinaSuffix";
pub const CLIPBOARD_FORMAT: &str = "clipboardFormat";
pub const CLOSE_EDITOR_AFTER_COPY: &str = "closeEditorAfterCopy";
pub const PLAY_SOUNDS: &str = "playSounds";
pub const SHUTTER_SOUND: &str = "shutterSound";
pub const MIGRATED: &str = "migrated";

pub const DEFAULT_JPEG_QUALITY: u8 = 90;
pub const MIN_JPEG_QUALITY: u8 = 10;
pub const MAX_JPEG_QUALITY: u8 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileFormat {
    Png,
    Jpeg,
    WebP,
}

impl FileFormat {
    pub const ALL: [Self; 3] = [Self::Png, Self::Jpeg, Self::WebP];

    pub fn as_json(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::WebP => "webp",
        }
    }

    pub fn from_json(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.as_json() == value)
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::WebP => "webp",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::WebP => "WebP",
        }
    }

    pub fn has_quality(self) -> bool {
        matches!(self, Self::Jpeg)
    }

    pub fn keeps_alpha(self) -> bool {
        !matches!(self, Self::Jpeg)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardFormat {
    FileAndImage,
    Image,
    File,
}

impl ClipboardFormat {
    pub const ALL: [Self; 3] = [Self::FileAndImage, Self::Image, Self::File];

    pub fn as_json(self) -> &'static str {
        match self {
            Self::FileAndImage => "fileAndImage",
            Self::Image => "image",
            Self::File => "file",
        }
    }

    pub fn from_json(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.as_json() == value)
    }

    pub fn includes_file(self) -> bool {
        matches!(self, Self::FileAndImage | Self::File)
    }

    pub fn includes_image(self) -> bool {
        matches!(self, Self::FileAndImage | Self::Image)
    }

    /// Every desktop Cap runs on can put a file and an image on the
    /// clipboard together (Linux through gpui's X11 and Wayland clipboards).
    pub fn choosable() -> bool {
        cfg!(any(target_os = "macos", target_os = "windows", target_os = "linux"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutterSound {
    /// The system's own screenshot sound: macOS ships one, Linux reads the
    /// desktop's sound theme; Classic where neither has one.
    SystemDefault,
    /// Cap's capture cue, the sound every screenshot made before this setting.
    Classic,
    Pop,
    Subtle,
    EightBit,
}

impl ShutterSound {
    pub const ALL: [Self; 5] = [
        Self::SystemDefault,
        Self::Classic,
        Self::Pop,
        Self::Subtle,
        Self::EightBit,
    ];

    pub fn as_json(self) -> &'static str {
        match self {
            Self::SystemDefault => "systemDefault",
            Self::Classic => "classic",
            Self::Pop => "pop",
            Self::Subtle => "subtle",
            Self::EightBit => "8bit",
        }
    }

    pub fn from_json(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_json() == value)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutputSettings {
    /// `None` is the Desktop.
    pub export_path: Option<String>,
    pub file_format: FileFormat,
    pub jpeg_quality: u8,
    pub convert_to_srgb: bool,
    pub scale_retina_to_1x: bool,
    pub add_border: bool,
    pub background_preset: Option<String>,
    pub file_name_template: String,
    pub remove_illegal: bool,
    pub use_utc: bool,
    pub increment_start: u64,
    pub increment_next: u64,
    pub ask_for_name: bool,
    pub retina_suffix: bool,
    pub clipboard_format: ClipboardFormat,
    pub close_editor_after_copy: bool,
    pub play_sounds: bool,
    pub shutter_sound: ShutterSound,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            export_path: None,
            file_format: FileFormat::Png,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            convert_to_srgb: false,
            scale_retina_to_1x: false,
            add_border: false,
            background_preset: None,
            file_name_template: DEFAULT_TEMPLATE.to_string(),
            remove_illegal: true,
            use_utc: false,
            increment_start: 1,
            increment_next: 1,
            ask_for_name: false,
            retina_suffix: false,
            clipboard_format: if ClipboardFormat::choosable() {
                ClipboardFormat::FileAndImage
            } else {
                ClipboardFormat::Image
            },
            close_editor_after_copy: false,
            play_sounds: true,
            shutter_sound: ShutterSound::SystemDefault,
        }
    }
}

fn bool_at(map: &Map<String, Value>, key: &str, default: bool) -> bool {
    map.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn u64_at(map: &Map<String, Value>, key: &str) -> Option<u64> {
    map.get(key).and_then(Value::as_u64)
}

fn str_at<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str)
}

impl OutputSettings {
    pub fn load() -> Self {
        Self::from_section(&store::store_section(SECTION))
    }

    pub fn from_section(map: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        let increment_start = u64_at(map, INCREMENT_START).unwrap_or(defaults.increment_start);
        Self {
            export_path: str_at(map, EXPORT_PATH)
                .filter(|path| !path.trim().is_empty())
                .map(str::to_string),
            file_format: str_at(map, FILE_FORMAT)
                .and_then(FileFormat::from_json)
                .unwrap_or(defaults.file_format),
            jpeg_quality: u64_at(map, JPEG_QUALITY)
                .map(|q| q.clamp(u64::from(MIN_JPEG_QUALITY), u64::from(MAX_JPEG_QUALITY)) as u8)
                .unwrap_or(defaults.jpeg_quality),
            convert_to_srgb: bool_at(map, CONVERT_TO_SRGB, defaults.convert_to_srgb)
                && super::encode::srgb_conversion_available(),
            scale_retina_to_1x: bool_at(map, SCALE_RETINA_TO_1X, defaults.scale_retina_to_1x),
            add_border: bool_at(map, ADD_BORDER, defaults.add_border),
            background_preset: str_at(map, BACKGROUND_PRESET)
                .filter(|id| {
                    super::presets::BackgroundPreset::from_id(id).is_some()
                        || super::presets::saved_name(id).is_some()
                })
                .map(str::to_string),
            file_name_template: str_at(map, FILE_NAME_TEMPLATE)
                .filter(|template| !template.trim().is_empty())
                .map(str::to_string)
                .unwrap_or(defaults.file_name_template),
            remove_illegal: bool_at(map, REMOVE_ILLEGAL, defaults.remove_illegal),
            use_utc: bool_at(map, USE_UTC, defaults.use_utc),
            increment_start,
            increment_next: u64_at(map, INCREMENT_NEXT)
                .unwrap_or(increment_start)
                .max(increment_start),
            ask_for_name: bool_at(map, ASK_FOR_NAME, defaults.ask_for_name),
            retina_suffix: bool_at(map, RETINA_SUFFIX, defaults.retina_suffix),
            clipboard_format: if ClipboardFormat::choosable() {
                str_at(map, CLIPBOARD_FORMAT)
                    .and_then(ClipboardFormat::from_json)
                    .unwrap_or(defaults.clipboard_format)
            } else {
                ClipboardFormat::Image
            },
            close_editor_after_copy: bool_at(
                map,
                CLOSE_EDITOR_AFTER_COPY,
                defaults.close_editor_after_copy,
            ),
            play_sounds: bool_at(map, PLAY_SOUNDS, defaults.play_sounds),
            shutter_sound: str_at(map, SHUTTER_SOUND)
                .and_then(ShutterSound::from_json)
                .unwrap_or(defaults.shutter_sound),
        }
    }

    pub fn export_dir(&self) -> PathBuf {
        self.export_path
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(default_export_dir)
    }
}

pub fn default_export_dir() -> PathBuf {
    dirs::desktop_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir)
}

pub fn set(key: &str, value: Value) -> bool {
    store::set_store_setting(SECTION, key, value)
}

/// What the first launch with these settings writes. Someone updating from a
/// version without them keeps what they had: Copy puts the image alone on the
/// clipboard and a capture plays the Classic sound. A new install starts on
/// the defaults. Every other default is what the app already did.
pub fn migration(section: &Map<String, Value>, existing_user: bool) -> Option<Map<String, Value>> {
    if section.get(MIGRATED).is_some() {
        return None;
    }
    let mut patch = Map::new();
    patch.insert(MIGRATED.into(), Value::from(1));
    if existing_user && !section.contains_key(CLIPBOARD_FORMAT) {
        patch.insert(
            CLIPBOARD_FORMAT.into(),
            Value::from(ClipboardFormat::Image.as_json()),
        );
    }
    if existing_user && !section.contains_key(SHUTTER_SOUND) {
        patch.insert(
            SHUTTER_SOUND.into(),
            Value::from(ShutterSound::Classic.as_json()),
        );
    }
    Some(patch)
}

/// Runs [`migration`] against the store. Called at launch, before
/// onboarding can mark a new install as started.
pub fn migrate() {
    let existing_user = store::existing_install_now();
    store::update_store_section(SECTION, |section| {
        let Some(patch) = migration(section, existing_user) else {
            return false;
        };
        section.extend(patch);
        true
    });
}

pub fn take_increment() -> u64 {
    let mut taken = 1;
    store::update_store_section(SECTION, |section| {
        let settings = OutputSettings::from_section(section);
        taken = settings.increment_next;
        section.insert(INCREMENT_NEXT.into(), Value::from(taken.saturating_add(1)));
        true
    });
    taken
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Fresh, onboarded, started but not onboarded: the shared
    /// existing-install test decides who keeps the old clipboard and sound.
    #[test]
    fn output_migration_follows_the_shared_install_test() {
        for (name, general, existing) in store::install_profiles() {
            let patch = migration(&Map::new(), store::is_existing_install(&general)).unwrap();
            assert_eq!(patch.contains_key(CLIPBOARD_FORMAT), existing, "{name}");
            assert_eq!(patch.contains_key(SHUTTER_SOUND), existing, "{name}");
        }
    }

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn defaults() {
        let settings = OutputSettings::from_section(&Map::new());
        assert_eq!(settings, OutputSettings::default());
        assert_eq!(settings.export_path, None);
        assert_eq!(settings.file_format, FileFormat::Png);
        assert_eq!(settings.file_name_template, "Cap %y-%m-%d at %H.%M.%S");
        assert!(settings.remove_illegal);
        assert!(!settings.use_utc);
        assert!(!settings.ask_for_name);
        assert!(!settings.retina_suffix);
        assert!(!settings.scale_retina_to_1x);
        assert!(!settings.convert_to_srgb);
        assert!(!settings.add_border);
        assert_eq!(settings.background_preset, None);
        assert!(!settings.close_editor_after_copy);
        assert!(settings.play_sounds);
        assert_eq!(settings.shutter_sound, ShutterSound::SystemDefault);
        assert_eq!(settings.increment_next, 1);
        if ClipboardFormat::choosable() {
            assert_eq!(settings.clipboard_format, ClipboardFormat::FileAndImage);
        } else {
            assert_eq!(settings.clipboard_format, ClipboardFormat::Image);
        }
    }

    #[test]
    fn stored_values_round_trip() {
        let settings = OutputSettings::from_section(&map(json!({
            "exportPath": "/tmp/shots",
            "fileFormat": "jpeg",
            "jpegQuality": 70,
            "scaleRetinaTo1x": true,
            "addBorder": true,
            "backgroundPreset": "gradient:2",
            "fileNameTemplate": "Shot %i",
            "removeIllegalCharacters": false,
            "useUtc": true,
            "autoIncrementStart": 5,
            "autoIncrementNext": 9,
            "askForName": true,
            "retinaSuffix": true,
            "closeEditorAfterCopy": true,
            "playSounds": false,
            "shutterSound": "8bit",
        })));
        assert_eq!(settings.export_dir(), PathBuf::from("/tmp/shots"));
        assert_eq!(settings.file_format, FileFormat::Jpeg);
        assert_eq!(settings.jpeg_quality, 70);
        assert!(settings.scale_retina_to_1x);
        assert!(settings.add_border);
        assert_eq!(settings.background_preset.as_deref(), Some("gradient:2"));
        assert_eq!(settings.file_name_template, "Shot %i");
        assert!(!settings.remove_illegal);
        assert!(settings.use_utc);
        assert_eq!(settings.increment_start, 5);
        assert_eq!(settings.increment_next, 9);
        assert!(settings.ask_for_name);
        assert!(settings.retina_suffix);
        assert!(settings.close_editor_after_copy);
        assert!(!settings.play_sounds);
        assert_eq!(settings.shutter_sound, ShutterSound::EightBit);
    }

    #[test]
    fn bad_values_fall_back() {
        let settings = OutputSettings::from_section(&map(json!({
            "exportPath": "  ",
            "fileFormat": "bmp",
            "jpegQuality": 400,
            "backgroundPreset": "nope",
            "fileNameTemplate": "   ",
            "autoIncrementStart": 10,
            "autoIncrementNext": 3,
            "clipboardFormat": "files",
            "shutterSound": "bell",
            "playSounds": "yes",
        })));
        assert_eq!(settings.export_path, None);
        assert_eq!(settings.file_format, FileFormat::Png);
        assert_eq!(settings.jpeg_quality, MAX_JPEG_QUALITY);
        assert_eq!(settings.background_preset, None);
        assert_eq!(settings.file_name_template, DEFAULT_TEMPLATE);
        assert_eq!(settings.increment_next, 10);
        assert_eq!(settings.shutter_sound, ShutterSound::SystemDefault);
        assert!(settings.play_sounds);
        assert_eq!(
            settings.clipboard_format,
            OutputSettings::default().clipboard_format
        );
    }

    #[test]
    fn formats_round_trip_and_heic_is_not_offered() {
        for format in FileFormat::ALL {
            let settings =
                OutputSettings::from_section(&map(json!({ "fileFormat": format.as_json() })));
            assert_eq!(settings.file_format, format);
        }
        let settings = OutputSettings::from_section(&map(json!({ "fileFormat": "heic" })));
        assert_eq!(settings.file_format, FileFormat::Png);
        for sound in ShutterSound::ALL {
            assert_eq!(ShutterSound::from_json(sound.as_json()), Some(sound));
        }
    }

    #[test]
    fn existing_users_keep_image_only_copy() {
        let patch = migration(&Map::new(), true).unwrap();
        assert_eq!(patch.get(CLIPBOARD_FORMAT), Some(&json!("image")));
        assert_eq!(patch.get(SHUTTER_SOUND), Some(&json!("classic")));
        assert_eq!(patch.get(MIGRATED), Some(&json!(1)));
        let mut section = Map::new();
        section.extend(patch);
        if ClipboardFormat::choosable() {
            assert_eq!(
                OutputSettings::from_section(&section).clipboard_format,
                ClipboardFormat::Image
            );
        }
        assert_eq!(migration(&section, true), None);
    }

    #[test]
    fn new_installs_get_the_default_copy() {
        let patch = migration(&Map::new(), false).unwrap();
        assert_eq!(patch.get(CLIPBOARD_FORMAT), None);
        assert_eq!(patch.get(SHUTTER_SOUND), None);
        let mut section = Map::new();
        section.extend(patch);
        assert_eq!(
            OutputSettings::from_section(&section).clipboard_format,
            OutputSettings::default().clipboard_format
        );
        assert_eq!(
            OutputSettings::from_section(&section).shutter_sound,
            ShutterSound::SystemDefault
        );
    }

    #[test]
    fn migration_keeps_a_choice_already_made() {
        let section = map(json!({ "clipboardFormat": "file" }));
        let patch = migration(&section, true).unwrap();
        assert_eq!(patch.get(CLIPBOARD_FORMAT), None);
    }

    #[test]
    fn default_export_dir_is_the_desktop() {
        if let Some(desktop) = dirs::desktop_dir() {
            assert_eq!(OutputSettings::default().export_dir(), desktop);
        }
    }
}
