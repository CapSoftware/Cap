//! Screenshot output: what Save writes and Copy puts on the clipboard.
//!
//! Every capture still lands in its `.cap` bundle in the library, unchanged.
//! Save is the step that turns a capture into a file the user keeps: it goes
//! to the export location, named from the file name template, in the chosen
//! format, with the Retina, colour and border options applied. Copy follows
//! the clipboard setting.
//!
//! Entry points for other surfaces: [`save_bundle`] and [`copy_bundle`] for a
//! capture as it is in the library (the post-capture card, After Capture),
//! [`save_image`] and [`copy_image`] for pixels the caller already rendered
//! (the screenshot editor), [`prepare_capture`] and
//! [`skip_background_preset_for_next_capture`] for the capture itself.

pub mod clipboard;
pub mod encode;
pub mod naming;
pub mod presets;
pub mod settings;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cap_project::ProjectConfiguration;
use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use chrono::{DateTime, FixedOffset, Local, Utc};
use gpui::{App, Task};
use image::RgbaImage;
use serde::{Deserialize, Serialize};

pub use settings::{ClipboardFormat, FileFormat, OutputSettings, ShutterSound};

/// The sidecar every new capture writes into its bundle, so a file saved
/// later is still named after the moment and window it was taken from.
pub const CAPTURE_INFO_FILE: &str = "capture.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureInfo {
    /// RFC 3339, with the local offset at capture time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<String>,
    /// Pixels per point of the captured display: 2 on a Retina screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
}

impl CaptureInfo {
    /// What the bundle recorded, or for one made before the sidecar existed
    /// (or imported), the image's modification time and a 1x scale.
    pub fn load(bundle: &Path) -> Self {
        let mut info: Self = std::fs::read(bundle.join(CAPTURE_INFO_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if info.captured_at.is_none() {
            info.captured_at = crate::screenshot_editor::bundle_image_path(bundle)
                .and_then(|path| std::fs::metadata(path).ok())
                .and_then(|meta| meta.modified().ok())
                .map(|time| DateTime::<Local>::from(time).fixed_offset().to_rfc3339());
        }
        info
    }

    pub fn time(&self) -> DateTime<FixedOffset> {
        self.captured_at
            .as_deref()
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .unwrap_or_else(|| Local::now().fixed_offset())
    }

    pub fn scale(&self) -> f64 {
        self.scale
            .filter(|scale| scale.is_finite() && *scale >= 1.0)
            .unwrap_or(1.0)
    }
}

/// The scale and window details for a capture of `target`, read right after
/// the capture while the same windows are still on screen. Display and area
/// captures take the window under the pointer.
pub fn capture_info(target: &ScreenCaptureTarget) -> CaptureInfo {
    let display = target.display();
    let scale = display.as_ref().and_then(|display| {
        let physical = display.physical_size()?.width();
        let logical = display.logical_size()?.width();
        (logical > 0.).then(|| physical / logical)
    });
    let window = match target {
        ScreenCaptureTarget::Window { id } => scap_targets::Window::from_id(id),
        _ => crate::devices::topmost_foreign_window_at_cursor(),
    };
    CaptureInfo {
        captured_at: Some(Local::now().fixed_offset().to_rfc3339()),
        scale,
        display_id: display.map(|display| display.id().to_string()),
        window_title: window.as_ref().and_then(|window| window.name()),
        app_name: window.as_ref().and_then(|window| window.owner_name()),
    }
}

static SKIP_PRESET: AtomicBool = AtomicBool::new(false);

/// The next capture skips the Background preset (Shift held while capturing).
/// Cleared by that capture.
pub fn skip_background_preset_for_next_capture() {
    SKIP_PRESET.store(true, Ordering::Release);
}

/// Called while a new bundle is written, before its project config is saved:
/// records the capture details and puts the Background preset on the config.
pub fn prepare_capture(bundle: &Path, info: &CaptureInfo, config: &mut ProjectConfiguration) {
    let skip = SKIP_PRESET.swap(false, Ordering::AcqRel);
    if !skip
        && let Some(preset) = OutputSettings::load()
            .background_preset
            .as_deref()
            .and_then(presets::BackgroundPreset::from_id)
        && !preset.apply(config)
    {
        tracing::warn!(preset = preset.id(), "background preset unavailable; skipped");
    }
    match serde_json::to_vec_pretty(info) {
        Ok(bytes) => {
            if let Err(error) = std::fs::write(bundle.join(CAPTURE_INFO_FILE), bytes) {
                tracing::warn!("could not write the capture details: {error}");
            }
        }
        Err(error) => tracing::warn!("could not encode the capture details: {error}"),
    }
}

/// The capture sound, when Play sounds is on. It no longer depends on the
/// notifications setting.
pub fn play_capture_sound() {
    let settings = OutputSettings::load();
    if !settings.play_sounds {
        return;
    }
    match settings.shutter_sound {
        ShutterSound::Cap => crate::app_sounds::AppSound::Notification.play(),
        ShutterSound::System => {
            #[cfg(target_os = "macos")]
            if system_sound::play() {
                return;
            }
            crate::app_sounds::AppSound::Notification.play();
        }
    }
}

#[cfg(target_os = "macos")]
mod system_sound {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    const PATH: &str = "/System/Library/Components/CoreAudio.component/Contents/SharedSupport/SystemSounds/system/Screen Capture.aif";

    pub fn available() -> bool {
        std::path::Path::new(PATH).is_file()
    }

    /// Plays the system screenshot sound on its own thread. False when the
    /// file is missing, so the caller can play Cap's instead.
    pub fn play() -> bool {
        if !available() {
            return false;
        }
        std::thread::Builder::new()
            .name("shutter-sound".into())
            .spawn(|| unsafe {
                let path = NSString::from_str(PATH);
                let sound: *mut AnyObject = msg_send![class!(NSSound), alloc];
                let sound: *mut AnyObject =
                    msg_send![sound, initWithContentsOfFile: &*path, byReference: Bool::YES];
                let Some(sound) = Retained::<AnyObject>::from_raw(sound) else {
                    return;
                };
                let duration: f64 = msg_send![&*sound, duration];
                let _: Bool = msg_send![&*sound, play];
                std::thread::sleep(std::time::Duration::from_secs_f64(
                    duration.clamp(0.1, 5.0) + 0.2,
                ));
                drop(sound);
            })
            .is_ok()
    }
}

/// Whether this platform can play the system shutter sound.
pub fn system_shutter_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        system_sound::available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

// ---------------------------------------------------------------------------
// Naming
// ---------------------------------------------------------------------------

/// The capture time in the zone the name is written in.
pub fn name_time(info: &CaptureInfo, use_utc: bool) -> DateTime<FixedOffset> {
    let time = info.time();
    if use_utc {
        time.with_timezone(&Utc).fixed_offset()
    } else {
        time.with_timezone(&Local).fixed_offset()
    }
}

/// `<stem><@2x>.<ext>` for a capture with these details.
pub fn file_name(settings: &OutputSettings, info: &CaptureInfo, increment: u64, random: &str) -> String {
    let inputs = naming::NameInputs {
        time: name_time(info, settings.use_utc),
        window_title: info.window_title.as_deref().unwrap_or(""),
        app_name: info.app_name.as_deref().unwrap_or(""),
        increment,
        random,
    };
    let expanded = naming::expand(&settings.file_name_template, &inputs);
    let stem = naming::file_stem(&expanded, settings.remove_illegal);
    let suffix = naming::retina_suffix(
        info.scale(),
        settings.retina_suffix,
        settings.scale_retina_to_1x,
    );
    format!("{stem}{suffix}.{}", settings.file_format.extension())
}

/// What the settings page shows: a name for a capture taken now on a Retina
/// screen of the frontmost app, without using up an increment number.
pub fn preview_name(settings: &OutputSettings) -> String {
    let info = CaptureInfo {
        captured_at: Some(Local::now().fixed_offset().to_rfc3339()),
        scale: Some(2.0),
        display_id: None,
        window_title: Some("Inbox".into()),
        app_name: Some("Mail".into()),
    };
    file_name(settings, &info, settings.increment_next, "a1B2c3")
}

// ---------------------------------------------------------------------------
// Pixels
// ---------------------------------------------------------------------------

/// The project config a new capture is written with: nothing on top of the
/// image. A bundle still on it saves its `original.png` as it is.
pub fn capture_config() -> ProjectConfiguration {
    let mut config = ProjectConfiguration::default();
    config.background.source = cap_project::BackgroundSource::Color {
        value: [255, 255, 255],
        alpha: 0,
    };
    config.background.shadow = 0.0;
    config
}

/// True when the bundle's look is exactly the capture's, so the pixels are
/// the source image and need no render.
pub fn is_unstyled(config: &ProjectConfiguration) -> bool {
    match (
        serde_json::to_value(config),
        serde_json::to_value(capture_config()),
    ) {
        (Ok(config), Ok(plain)) => config == plain,
        _ => false,
    }
}

/// The bundle's pixels as they look in the editor: the source image when
/// nothing is styled, else one export render with annotations baked in.
pub async fn bundle_pixels(bundle: PathBuf) -> Result<RgbaImage, String> {
    let config = ProjectConfiguration::load(&bundle).ok();
    if config.as_ref().is_none_or(is_unstyled) {
        let path = crate::screenshot_editor::bundle_image_path(&bundle)
            .ok_or_else(|| format!("No image in {}", bundle.display()))?;
        return tokio::task::spawn_blocking(move || {
            image::open(&path)
                .map(|image| image.to_rgba8())
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| error.to_string())?;
    }
    render_bundle(bundle).await
}

async fn render_bundle(bundle: PathBuf) -> Result<RgbaImage, String> {
    use cap_rendering::{DecodedFrame, FrameRenderer, RenderOptions, RenderVideoConstants, RendererLayers};

    let source = tokio::task::spawn_blocking(move || crate::screenshot_editor::load_source(&bundle))
        .await
        .map_err(|error| error.to_string())??;
    let options = RenderOptions {
        screen_size: cap_project::XY::new(source.width, source.height),
        camera_size: None,
        preserve_screen_alpha: true,
    };
    let constants = match crate::app_windows::shared_wgpu_device().await {
        Some(shared) => Ok(RenderVideoConstants::from_shared_device(
            shared,
            options,
            source.studio_meta,
            source.meta,
            Arc::new(cap_rendering::BackgroundTextureCache::default()),
        )),
        None => RenderVideoConstants::new_with_options(options, source.meta, source.studio_meta).await,
    }
    .map_err(|error| format!("{error}"))?;
    let config = source.config;
    let decoded = DecodedFrame::new_with_arc(Arc::new(source.rgba), source.width, source.height);
    let mut frame_renderer = FrameRenderer::new(&constants);
    let mut layers = RendererLayers::new_with_options(
        &constants.device,
        &constants.queue,
        constants.is_software_adapter,
    );
    let raw = crate::screenshot_editor::render_export_rgba(
        &constants,
        &mut frame_renderer,
        &mut layers,
        &decoded,
        &config,
    )
    .await?;
    let out = crate::screenshot_export::composite(&raw, &config);
    RgbaImage::from_raw(out.width, out.height, out.rgba)
        .ok_or_else(|| "The rendered screenshot has the wrong size".to_string())
}

/// Scale, colour and border, in that order, per the settings.
pub fn finish_pixels(image: RgbaImage, settings: &OutputSettings, info: &CaptureInfo) -> RgbaImage {
    let mut image = image;
    if settings.scale_retina_to_1x {
        image = encode::scale_to_1x(image, info.scale());
    }
    if settings.convert_to_srgb {
        image = encode::convert_to_srgb(image, info.display_id.as_deref());
    }
    if settings.add_border {
        image = encode::add_border(&image);
    }
    image
}

/// True when [`finish_pixels`] would leave this capture's pixels alone.
pub fn leaves_pixels_alone(settings: &OutputSettings, info: &CaptureInfo) -> bool {
    !settings.add_border
        && !settings.convert_to_srgb
        && !(settings.scale_retina_to_1x && info.scale() > 1.0)
}

pub fn encode_file(image: &RgbaImage, settings: &OutputSettings) -> Result<Vec<u8>, String> {
    encode::encode(
        image,
        settings.file_format,
        settings.jpeg_quality,
        settings.convert_to_srgb,
    )
}

// ---------------------------------------------------------------------------
// Save
// ---------------------------------------------------------------------------

/// Where the pixels come from.
pub enum Source {
    /// A capture as it stands in the library.
    Bundle(PathBuf),
    /// Pixels the caller rendered from `bundle`.
    Rendered {
        image: RgbaImage,
        bundle: Option<PathBuf>,
    },
}

impl Source {
    fn bundle(&self) -> Option<&Path> {
        match self {
            Self::Bundle(bundle) => Some(bundle),
            Self::Rendered { bundle, .. } => bundle.as_deref(),
        }
    }
}

/// Save a library capture to the export location. `Ok(None)` when the name
/// prompt was dismissed.
pub fn save_bundle(bundle: PathBuf, cx: &mut App) -> Task<Result<Option<PathBuf>, String>> {
    save(Source::Bundle(bundle), cx)
}

/// Save rendered pixels (the editor's output) to the export location.
pub fn save_image(
    image: RgbaImage,
    bundle: Option<PathBuf>,
    cx: &mut App,
) -> Task<Result<Option<PathBuf>, String>> {
    save(Source::Rendered { image, bundle }, cx)
}

fn save(source: Source, cx: &mut App) -> Task<Result<Option<PathBuf>, String>> {
    let settings = OutputSettings::load();
    let info = source.bundle().map(CaptureInfo::load).unwrap_or_default();
    let pixels: Task<anyhow::Result<RgbaImage>> = match source {
        Source::Bundle(bundle) => gpui_tokio::Tokio::spawn_result(cx, async move {
            bundle_pixels(bundle).await.map_err(anyhow::Error::msg)
        }),
        Source::Rendered { image, .. } => Task::ready(Ok(image)),
    };
    cx.spawn(async move |cx| {
        let image = pixels.await.map_err(|error| format!("{error:#}"))?;
        let dir = settings.export_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("Could not create {}: {error}", dir.display()))?;

        let increment = if naming::uses_token(&settings.file_name_template, naming::Token::Increment) {
            settings::take_increment()
        } else {
            settings.increment_next
        };
        let name = file_name(&settings, &info, increment, &naming::random_characters());

        let dest = if settings.ask_for_name {
            let prompt = cx.update(|cx| cx.prompt_for_new_path(&dir, Some(&name)));
            match prompt.await {
                Ok(Ok(Some(path))) => with_extension(path, settings.file_format),
                Ok(Ok(None)) | Err(_) => return Ok(None),
                Ok(Err(error)) => return Err(format!("{error:#}")),
            }
        } else {
            let unique = cap_utils::ensure_unique_filename(&name, &dir)?;
            dir.join(unique)
        };

        let encode_settings = settings.clone();
        let target = dest.clone();
        cx.background_executor()
            .spawn(async move {
                let image = finish_pixels(image, &encode_settings, &info);
                let bytes = encode_file(&image, &encode_settings)?;
                std::fs::write(&target, bytes)
                    .map_err(|error| format!("Could not write {}: {error}", target.display()))
            })
            .await?;
        tracing::info!(path = %dest.display(), "screenshot saved");
        Ok(Some(dest))
    })
}

/// Keeps a name the user typed, adding the format's extension when theirs
/// is missing or different.
pub fn with_extension(path: PathBuf, format: FileFormat) -> PathBuf {
    let wanted = format.extension();
    let matches = path.extension().is_some_and(|ext| {
        let ext = ext.to_string_lossy().to_ascii_lowercase();
        ext == wanted || (format == FileFormat::Jpeg && ext == "jpeg")
    });
    if matches {
        return path;
    }
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".");
    name.push(wanted);
    path.with_file_name(name)
}

// ---------------------------------------------------------------------------
// Copy
// ---------------------------------------------------------------------------

/// Copy a library capture per the Clipboard setting.
pub fn copy_bundle(bundle: PathBuf, cx: &mut App) -> Task<Result<(), String>> {
    let settings = OutputSettings::load();
    let info = CaptureInfo::load(&bundle);
    let plain = ProjectConfiguration::load(&bundle)
        .ok()
        .as_ref()
        .is_none_or(is_unstyled);
    // Unchanged from before these settings: the source image as it is.
    if plain
        && settings.clipboard_format == ClipboardFormat::Image
        && leaves_pixels_alone(&settings, &info)
        && let Some(png) = crate::screenshot_editor::bundle_image_path(&bundle)
    {
        return crate::platform::copy_image_to_clipboard(png, cx);
    }
    let pixels = gpui_tokio::Tokio::spawn_result(cx, async move {
        bundle_pixels(bundle).await.map_err(anyhow::Error::msg)
    });
    cx.spawn(async move |cx| {
        let image = pixels.await.map_err(|error| format!("{error:#}"))?;
        copy_pixels(image, settings, info, cx).await
    })
}

/// Copy rendered pixels (the editor's output) per the Clipboard setting.
pub fn copy_image(image: RgbaImage, bundle: Option<PathBuf>, cx: &mut App) -> Task<Result<(), String>> {
    let settings = OutputSettings::load();
    let info = bundle.as_deref().map(CaptureInfo::load).unwrap_or_default();
    cx.spawn(async move |cx| copy_pixels(image, settings, info, cx).await)
}

async fn copy_pixels(
    image: RgbaImage,
    settings: OutputSettings,
    info: CaptureInfo,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    let format = settings.clipboard_format;
    let name = file_name(&settings, &info, settings.increment_next, &naming::random_characters());
    let (png, file) = cx
        .background_executor()
        .spawn(async move {
            let image = finish_pixels(image, &settings, &info);
            let png = if format.includes_image() {
                Some(crate::screenshot_export::encode_rgba_png(
                    image.as_raw(),
                    image.width(),
                    image.height(),
                )?)
            } else {
                None
            };
            let file = if format.includes_file() {
                let bytes = encode_file(&image, &settings)?;
                Some(clipboard::write_clipboard_file(&name, &bytes)?)
            } else {
                None
            };
            Ok::<_, String>((png, file))
        })
        .await?;
    let image = match &png {
        Some(png) if file.is_none() => Some(
            cx.background_executor()
                .spawn({
                    let png = png.clone();
                    async move { crate::platform::prepare_clipboard_image(png) }
                })
                .await?,
        ),
        _ => None,
    };
    cx.update(|cx| match (png, file, image) {
        (_, None, Some(image)) => crate::platform::write_clipboard_image(image, cx),
        (Some(png), Some(file), _) => clipboard::write_file_and_image(&file, &png, cx),
        (None, Some(file), _) => crate::platform::copy_file_to_clipboard(&file, cx),
        _ => Err("Nothing to copy".to_string()),
    })
}

/// First launch with these settings: see [`settings::migration`].
pub fn migrate_settings() {
    settings::migrate();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> CaptureInfo {
        CaptureInfo {
            captured_at: Some("2026-08-04T13:05:09+02:00".into()),
            scale: Some(2.0),
            display_id: None,
            window_title: Some("Inbox: Mail".into()),
            app_name: Some("Mail".into()),
        }
    }

    #[test]
    fn default_name_is_the_template_in_local_time() {
        let settings = OutputSettings::default();
        let local = name_time(&info(), false);
        let expected = format!(
            "Cap {} at {}.png",
            local.format("%Y-%m-%d"),
            local.format("%H.%M.%S")
        );
        assert_eq!(file_name(&settings, &info(), 1, "r"), expected);
    }

    #[test]
    fn utc_names_use_utc() {
        let settings = OutputSettings {
            use_utc: true,
            ..OutputSettings::default()
        };
        assert_eq!(
            file_name(&settings, &info(), 1, "r"),
            "Cap 2026-08-04 at 11.05.09.png"
        );
    }

    #[test]
    fn custom_name_format_and_suffix() {
        let settings = OutputSettings {
            file_name_template: "%a - %t #%i".into(),
            file_format: FileFormat::Jpeg,
            retina_suffix: true,
            use_utc: true,
            ..OutputSettings::default()
        };
        assert_eq!(file_name(&settings, &info(), 12, "r"), "Mail - Inbox Mail #12@2x.jpg");
        let scaled = OutputSettings {
            scale_retina_to_1x: true,
            ..settings.clone()
        };
        assert_eq!(file_name(&scaled, &info(), 12, "r"), "Mail - Inbox Mail #12.jpg");
        let keep = OutputSettings {
            remove_illegal: false,
            ..settings
        };
        assert_eq!(file_name(&keep, &info(), 3, "r"), "Mail - Inbox: Mail #3@2x.jpg");
    }

    #[test]
    fn missing_details_fall_back() {
        let blank = CaptureInfo::default();
        assert_eq!(blank.scale(), 1.0);
        let settings = OutputSettings {
            file_name_template: "%t".into(),
            retina_suffix: true,
            ..OutputSettings::default()
        };
        assert_eq!(file_name(&settings, &blank, 1, "r"), "Cap.png");
        let odd = CaptureInfo {
            scale: Some(f64::NAN),
            captured_at: Some("not a time".into()),
            ..CaptureInfo::default()
        };
        assert_eq!(odd.scale(), 1.0);
        let _ = odd.time();
    }

    #[test]
    fn capture_info_round_trips_and_old_bundles_still_load() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(CaptureInfo::load(dir.path()).scale, None);
        std::fs::write(
            dir.path().join(CAPTURE_INFO_FILE),
            serde_json::to_vec(&info()).unwrap(),
        )
        .unwrap();
        assert_eq!(CaptureInfo::load(dir.path()), info());
        let json = serde_json::to_value(CaptureInfo::default()).unwrap();
        assert_eq!(json, serde_json::json!({}));
    }

    #[test]
    fn a_fresh_capture_config_is_unstyled() {
        assert!(is_unstyled(&capture_config()));
        let mut styled = capture_config();
        presets::BackgroundPreset::White.apply(&mut styled);
        assert!(!is_unstyled(&styled));
        let mut padded = capture_config();
        padded.background.padding = 5.;
        assert!(!is_unstyled(&padded));
    }

    #[test]
    fn finishing_pixels_follows_the_settings() {
        let image = RgbaImage::from_pixel(40, 20, image::Rgba([10, 20, 30, 255]));
        let defaults = OutputSettings::default();
        assert!(leaves_pixels_alone(&defaults, &info()));
        assert_eq!(finish_pixels(image.clone(), &defaults, &info()), image);

        let both = OutputSettings {
            scale_retina_to_1x: true,
            add_border: true,
            ..OutputSettings::default()
        };
        assert!(!leaves_pixels_alone(&both, &info()));
        assert_eq!(finish_pixels(image.clone(), &both, &info()).dimensions(), (22, 12));
        let at_1x = CaptureInfo {
            scale: Some(1.0),
            ..info()
        };
        let scale_only = OutputSettings {
            scale_retina_to_1x: true,
            ..OutputSettings::default()
        };
        assert!(leaves_pixels_alone(&scale_only, &at_1x));
    }

    #[test]
    fn user_typed_names_get_the_format_extension() {
        let path = PathBuf::from("/tmp/My shot");
        assert_eq!(
            with_extension(path, FileFormat::WebP),
            PathBuf::from("/tmp/My shot.webp")
        );
        assert_eq!(
            with_extension(PathBuf::from("/tmp/a.JPEG"), FileFormat::Jpeg),
            PathBuf::from("/tmp/a.JPEG")
        );
        assert_eq!(
            with_extension(PathBuf::from("/tmp/a.png"), FileFormat::Jpeg),
            PathBuf::from("/tmp/a.png.jpg")
        );
    }

    #[test]
    fn the_preview_never_uses_up_a_number() {
        let settings = OutputSettings {
            file_name_template: "Shot %i".into(),
            increment_next: 41,
            ..OutputSettings::default()
        };
        assert_eq!(preview_name(&settings), "Shot 41.png");
        assert_eq!(preview_name(&settings), "Shot 41.png");
    }
}
