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
pub mod name_prompt;
pub mod naming;
pub(super) mod original;
pub mod presets;
pub mod settings;
pub mod shutter;
pub mod template_edit;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cap_gpui_kernels::image_meta::{self, ImageMeta};
use cap_project::ProjectConfiguration;
use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use chrono::{DateTime, FixedOffset, Local, Utc};
use gpui::{App, Task};
use image::RgbaImage;
use serde::{Deserialize, Serialize};

pub use settings::{ClipboardFormat, FileFormat, OutputSettings};
pub use shutter::{ScreenshotSound, play_screenshot_sound, prime_shutter, release_shutter};

/// The sidecar every new capture writes into its bundle, so a file saved
/// later is still named after the moment and window it was taken from.
pub const CAPTURE_INFO_FILE: &str = "capture.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    /// The name typed in the ask-for-name prompt; it replaces the template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The pixels are sRGB already, such as a frame rendered from a video,
    /// so the sRGB option has nothing to convert.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub srgb: bool,
}

impl CaptureInfo {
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

fn display_scale(display: &scap_targets::Display) -> Option<f64> {
    let physical = display.physical_size()?.width();
    let logical = display.logical_size()?.width();
    (logical > 0.).then(|| physical / logical)
}

pub fn target_meta(target: &ScreenCaptureTarget) -> ImageMeta {
    let display = target.display();
    capture_meta(&CaptureInfo {
        scale: display.as_ref().and_then(display_scale),
        display_id: display.map(|display| display.id().to_string()),
        ..CaptureInfo::default()
    })
}

pub fn capture_info(target: &ScreenCaptureTarget) -> CaptureInfo {
    let display = target.display();
    let scale = display.as_ref().and_then(display_scale);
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
        name: None,
        srgb: false,
    }
}

/// When Shift was last held at a capture action. The capture that follows
/// within [`SKIP_PRESET_WINDOW`] skips the preset; an older press, such as a
/// Shift release that only moved the selection, is ignored.
static SKIP_PRESET: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
const SKIP_PRESET_WINDOW: Duration = Duration::from_secs(3);

pub fn skip_background_preset_for_next_capture() {
    if let Ok(mut skip) = SKIP_PRESET.lock() {
        *skip = Some(Instant::now());
    }
}

fn take_skip_preset() -> bool {
    SKIP_PRESET
        .lock()
        .ok()
        .and_then(|mut skip| skip.take())
        .is_some_and(|at| at.elapsed() <= SKIP_PRESET_WINDOW)
}

/// Returns whether another preset may still apply: ⇧ was not held and
/// Settings names no background preset that still exists.
pub fn prepare_capture(
    bundle: &Path,
    info: &CaptureInfo,
    config: &mut ProjectConfiguration,
    image: (u32, u32),
) -> bool {
    let skip = take_skip_preset();
    let chosen = OutputSettings::load()
        .background_preset
        .and_then(|id| presets::resolve(&id, &presets::saved_presets()));
    if !skip
        && let Some(preset) = &chosen
        && !preset.apply(config, image)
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
    !skip && chosen.is_none()
}

// ---------------------------------------------------------------------------
// Naming
// ---------------------------------------------------------------------------

pub fn name_time(info: &CaptureInfo, use_utc: bool) -> DateTime<FixedOffset> {
    let time = info.time();
    if use_utc {
        time.with_timezone(&Utc).fixed_offset()
    } else {
        time.with_timezone(&Local).fixed_offset()
    }
}

pub fn file_name(settings: &OutputSettings, info: &CaptureInfo, increment: u64, random: &str) -> String {
    let inputs = naming::NameInputs {
        time: name_time(info, settings.use_utc),
        window_title: info.window_title.as_deref().unwrap_or(""),
        app_name: info.app_name.as_deref().unwrap_or(""),
        increment,
        random,
    };
    let expanded = match info.name.as_deref().filter(|name| !name.trim().is_empty()) {
        Some(name) => name.to_string(),
        None => naming::expand(&settings.file_name_template, &inputs),
    };
    let stem = naming::file_stem(&expanded, settings.remove_illegal);
    let suffix = naming::retina_suffix(
        info.scale(),
        settings.retina_suffix,
        settings.scale_retina_to_1x,
    );
    format!("{stem}{suffix}.{}", settings.file_format.extension())
}

/// The name the template gives this capture, without suffix or extension:
/// what the ask-for-name prompt starts with.
pub fn template_stem(settings: &OutputSettings, info: &CaptureInfo) -> String {
    let unnamed = CaptureInfo {
        name: None,
        ..info.clone()
    };
    let named = file_name(
        &OutputSettings {
            retina_suffix: false,
            ..settings.clone()
        },
        &unnamed,
        settings.increment_next,
        &naming::random_characters(),
    );
    named
        .strip_suffix(&format!(".{}", settings.file_format.extension()))
        .unwrap_or(&named)
        .to_string()
}

/// Blocking: reads the settings and the capture's info.
pub fn drag_out_file_name(bundle: &Path, extension: &str) -> String {
    let settings = OutputSettings::load();
    let info = CaptureInfo::load(bundle);
    drag_out_name(&settings, &info, extension, &stable_random(bundle))
}

/// A template's random characters stay the same for one capture, so every
/// drag of it reuses one copy.
fn stable_random(bundle: &Path) -> String {
    use std::hash::{Hash, Hasher};
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bundle.hash(&mut hasher);
    let mut value = hasher.finish();
    (0..naming::RANDOM_LEN)
        .map(|_| {
            let picked = CHARS[(value % CHARS.len() as u64) as usize] as char;
            value /= CHARS.len() as u64;
            picked
        })
        .collect()
}

fn drag_out_name(
    settings: &OutputSettings,
    info: &CaptureInfo,
    extension: &str,
    random: &str,
) -> String {
    let named = file_name(settings, info, settings.increment_next, random);
    let stem = named
        .strip_suffix(&format!(".{}", settings.file_format.extension()))
        .unwrap_or(&named);
    // Windows cannot create a file with these characters in its name, even
    // when the setting keeps them for Save.
    let stem = if cfg!(windows) {
        windows_safe(stem)
    } else {
        stem.to_string()
    };
    let stem = if stem.trim().is_empty() {
        "Screenshot"
    } else {
        &stem
    };
    format!("{stem}.{extension}")
}

/// What Windows will create: no characters it rejects, no trailing dot or
/// space, and no device name such as `CON` before the first dot. Unlike
/// [`naming::file_stem`], nothing is cut, so a Retina suffix stays.
fn windows_safe(stem: &str) -> String {
    const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    let cleaned: String = stem
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .filter(|c| !c.is_control())
        .collect();
    let cleaned = cleaned.trim_end_matches([' ', '.']).to_string();
    let base = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let device = RESERVED.contains(&base.as_str())
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && base[3..].chars().all(|c| c.is_ascii_digit() && c != '0'));
    if device {
        format!("Cap {cleaned}")
    } else {
        cleaned
    }
}

pub fn preview_stem(settings: &OutputSettings) -> String {
    let info = CaptureInfo {
        captured_at: Some(Local::now().fixed_offset().to_rfc3339()),
        window_title: Some("Inbox".into()),
        app_name: Some("Mail".into()),
        ..CaptureInfo::default()
    };
    let inputs = naming::NameInputs {
        time: name_time(&info, settings.use_utc),
        window_title: "Inbox",
        app_name: "Mail",
        increment: settings.increment_next,
        random: "a1B2c3",
    };
    naming::file_stem(
        &naming::expand(&settings.file_name_template, &inputs),
        settings.remove_illegal,
    )
}

// ---------------------------------------------------------------------------
// Pixels
// ---------------------------------------------------------------------------

pub fn capture_config() -> ProjectConfiguration {
    let mut config = ProjectConfiguration::default();
    config.background.source = cap_project::BackgroundSource::Color {
        value: [255, 255, 255],
        alpha: 0,
    };
    config.background.shadow = 0.0;
    config
}

pub fn is_unstyled(config: &ProjectConfiguration) -> bool {
    match (
        serde_json::to_value(config),
        serde_json::to_value(capture_config()),
    ) {
        (Ok(config), Ok(plain)) => config == plain,
        _ => false,
    }
}

pub async fn bundle_pixels(bundle: PathBuf) -> Result<RgbaImage, String> {
    // An edit drawn before redactions followed the text is drawn again
    // first; while it cannot be, nothing is handed out and the person is
    // told why.
    let refreshed = crate::screenshot_canvas::stale_edit::refresh(bundle.clone()).await;
    let check = bundle.clone();
    let stale =
        tokio::task::spawn_blocking(move || crate::screenshot_canvas::stale_edit::is_stale(&check))
            .await
            .map_err(|error| error.to_string())?;
    if let Err(error) = refreshed.and_then(|_| {
        if stale {
            Err("The screenshot's redactions could not be drawn again".to_string())
        } else {
            Ok(())
        }
    }) {
        crate::screenshot_canvas::stale_edit::refused(&bundle, &error);
        return Err(error);
    }
    // The last Done edit is the capture as the user left it: what it blurs or
    // pixelates lives only in that image, so it is the source when it exists.
    if let Some(edited) = crate::screenshot_canvas::output::edited_image(&bundle) {
        return tokio::task::spawn_blocking(move || {
            image::open(&edited)
                .map(image::DynamicImage::into_rgba8)
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| error.to_string())?;
    }
    render_bundle_unedited(bundle).await
}

/// The capture as its project and canvas edit draw it, ignoring the image
/// Done last wrote: what a change made outside the editor renders from.
pub async fn render_bundle_unedited(bundle: PathBuf) -> Result<RgbaImage, String> {
    let loaded = ProjectConfiguration::load(&bundle);
    if crate::screenshot_canvas::stale_edit::project_lost(&bundle, &loaded) {
        return Err("The screenshot project did not load".into());
    }
    let config = loaded.ok();
    if config.as_ref().is_none_or(is_unstyled) {
        let path = crate::screenshot_editor::bundle_image_path(&bundle)
            .ok_or_else(|| format!("No image in {}", bundle.display()))?;
        let inset = config.as_ref().map_or(0, |config| config.background.inset);
        return tokio::task::spawn_blocking(move || unstyled_pixels(&bundle, &path, inset))
            .await
            .map_err(|error| error.to_string())?;
    }
    render_bundle(bundle).await
}

// Crop, rotation, resize and combined images live in `canvas-edit.json`, not
// in the project config, so a bundle whose config is unstyled can still have
// been edited.
fn canvas_untouched(bundle: &Path) -> bool {
    crate::screenshot_canvas::stale_edit::saved_canvas(bundle)
        .is_some_and(|edit| edit.is_identity())
        && !crate::screenshot_canvas::canvas_info(bundle)
            .is_some_and(|info| !info.edit.is_identity())
}

fn unstyled_pixels(bundle: &Path, path: &Path, inset: u32) -> Result<RgbaImage, String> {
    let image = image::open(path).map_err(|error| error.to_string())?;
    let edit = crate::screenshot_canvas::stale_edit::saved_canvas(bundle)
        .ok_or("The canvas edit did not load")?;
    if edit.is_identity() {
        if crate::screenshot_canvas::canvas_info(bundle)
            .is_some_and(|info| !info.edit.is_identity())
        {
            return Err("The canvas edit did not load".into());
        }
        return Ok(image.into_rgba8());
    }
    crate::screenshot_canvas::apply_canvas(bundle, image, inset)
        .map(image::DynamicImage::into_rgba8)
}

async fn render_bundle(bundle: PathBuf) -> Result<RgbaImage, String> {
    use cap_rendering::{DecodedFrame, FrameRenderer, RenderOptions, RenderVideoConstants, RendererLayers};

    let source = tokio::task::spawn_blocking(move || crate::screenshot_editor::load_source(&bundle))
        .await
        .map_err(|error| error.to_string())??;
    if source.project_lost || source.project_missing {
        return Err("The screenshot project did not load".into());
    }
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
    let decoded = DecodedFrame::new_with_arc(source.rgba, source.width, source.height);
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

#[cfg(test)]
pub fn finish_pixels(image: RgbaImage, settings: &OutputSettings, info: &CaptureInfo) -> RgbaImage {
    finish(image, settings, info, &image_meta::Colour::Untagged).0
}

pub fn finish_with_meta(
    image: RgbaImage,
    settings: &OutputSettings,
    info: &CaptureInfo,
    bundle: Option<&Path>,
) -> (RgbaImage, ImageMeta) {
    let original = pixel_meta(bundle, info);
    let (image, srgb_failed) = finish(image, settings, info, &original.colour);
    (image, finished_meta(settings, info, original, srgb_failed))
}

fn finish(
    image: RgbaImage,
    settings: &OutputSettings,
    info: &CaptureInfo,
    colour: &image_meta::Colour,
) -> (RgbaImage, bool) {
    let mut image = image;
    let mut srgb_failed = false;
    if settings.scale_retina_to_1x {
        image = encode::scale_to_1x(image, info.scale());
    }
    if settings.convert_to_srgb && !info.srgb && !matches!(colour, image_meta::Colour::Srgb) {
        let profile = match colour {
            image_meta::Colour::Profile(bytes) => Some(bytes.as_ref()),
            _ => None,
        };
        image = encode::convert_from_profile(image, info.display_id.as_deref(), profile)
            .unwrap_or_else(|image| {
                srgb_failed = true;
                image
            });
    }
    if settings.add_border {
        image = encode::add_border(&image);
    }
    (image, srgb_failed)
}

pub fn leaves_pixels_alone(settings: &OutputSettings, info: &CaptureInfo) -> bool {
    !settings.add_border
        && !(settings.convert_to_srgb && !info.srgb)
        && !(settings.scale_retina_to_1x && info.scale() > 1.0)
}

/// The resolution and colour profile a capture's own PNG is written with: its
/// scale, and the profile of the display it came from where Cap can read one.
pub fn capture_meta(info: &CaptureInfo) -> ImageMeta {
    ImageMeta {
        dpi: info.scale.and_then(ImageMeta::dpi_for_scale),
        colour: encode::display_profile(info.display_id.as_deref())
            .map_or(image_meta::Colour::Untagged, image_meta::Colour::Profile),
    }
}

/// What a file of the capture's own pixels says about itself: the resolution
/// it was taken at and the colour profile its pixels are in (the capture
/// file's own, or sRGB for pixels rendered as sRGB). The capture file's own
/// resolution wins, so a capture keeps its size when another system saves it.
pub fn pixel_meta(bundle: Option<&Path>, info: &CaptureInfo) -> ImageMeta {
    let source = bundle
        .and_then(crate::screenshot_editor::bundle_image_path)
        .and_then(|path| {
            use std::io::Read as _;
            let mut head = Vec::new();
            std::fs::File::open(path)
                .ok()?
                .take(1 << 20)
                .read_to_end(&mut head)
                .ok()?;
            Some(image_meta::read_png(&head))
        })
        .unwrap_or_default();
    ImageMeta {
        dpi: source.dpi.or_else(|| info.scale.and_then(ImageMeta::dpi_for_scale)),
        colour: if info.srgb {
            image_meta::Colour::Srgb
        } else {
            source.colour
        },
    }
}

/// [`pixel_meta`] after [`finish_pixels`]: scale 1 once scaled to 1x, and sRGB
/// when the sRGB option is on.
#[cfg(test)]
pub fn output_meta(
    settings: &OutputSettings,
    info: &CaptureInfo,
    bundle: Option<&Path>,
) -> ImageMeta {
    finished_meta(settings, info, pixel_meta(bundle, info), false)
}

fn finished_meta(
    settings: &OutputSettings,
    info: &CaptureInfo,
    mut meta: ImageMeta,
    srgb_failed: bool,
) -> ImageMeta {
    if settings.scale_retina_to_1x && info.scale() > 1.0 {
        meta.dpi = Some(meta.dpi.map_or(image_meta::POINT_DPI, |dpi| dpi / info.scale()));
    }
    if settings.convert_to_srgb && !srgb_failed {
        meta.colour = image_meta::Colour::Srgb;
    }
    meta
}

pub fn encode_file(
    image: &RgbaImage,
    settings: &OutputSettings,
    meta: &ImageMeta,
) -> Result<Vec<u8>, String> {
    encode::encode(image, settings.file_format, settings.jpeg_quality, meta)
}

// ---------------------------------------------------------------------------
// Save
// ---------------------------------------------------------------------------

pub enum Source {
    Bundle(PathBuf),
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

fn spawn_output<T: 'static>(
    cx: &mut App,
    output: impl AsyncFnOnce(&mut gpui::AsyncApp) -> T + 'static,
) -> Task<T> {
    let activity = crate::screenshot::CaptureActivity::begin(cx);
    cx.spawn(async move |cx| {
        let _activity = activity;
        output(cx).await
    })
}

pub fn save_bundle(bundle: PathBuf, cx: &mut App) -> Task<Result<Option<PathBuf>, String>> {
    let open = editor_open(&bundle, cx);
    after_open_edits(open, bundle, cx, save_bundle_now)
}

pub(crate) fn save_bundle_now(
    bundle: PathBuf,
    cx: &mut App,
) -> Task<Result<Option<PathBuf>, String>> {
    save(Source::Bundle(bundle), cx)
}

/// Save to a path the user chose, such as Save As: the same format, scale,
/// sRGB and border settings as the export location, with the extension
/// fixed to the format.
pub fn save_bundle_to(bundle: PathBuf, path: PathBuf, cx: &mut App) -> Task<Result<PathBuf, String>> {
    let open = editor_open(&bundle, cx);
    after_open_edits(open, bundle, cx, move |bundle, cx| save_bundle_to_now(bundle, path, cx))
}

/// An editor open on the capture (`open`) saves a change a moment after it
/// is made: it writes what it shows before `then` hands the capture out, and
/// a hand-out it cannot finish for is refused.
fn after_open_edits<T: 'static>(
    open: bool,
    bundle: PathBuf,
    cx: &mut App,
    then: impl FnOnce(PathBuf, &mut App) -> Task<Result<T, String>> + 'static,
) -> Task<Result<T, String>> {
    if !open {
        return then(bundle, cx);
    }
    spawn_output(cx, async move |cx| {
        take_open_edits(&bundle, cx).await?;
        cx.update(|cx| then(bundle, cx)).await
    })
}

/// Whether an editor is open (or opening) on the capture at `bundle`.
pub(crate) fn editor_open(bundle: &Path, cx: &App) -> bool {
    #[cfg(test)]
    if TEST_EDITORS.with(|editors| editors.borrow().contains_key(bundle)) {
        return true;
    }
    crate::app_windows::screenshot_editor_open(bundle, cx)
}

/// The open editor writes what it shows; an error means it could not.
pub(crate) async fn take_open_edits(bundle: &Path, cx: &mut gpui::AsyncApp) -> Result<(), String> {
    #[cfg(test)]
    if let Some(answer) = TEST_EDITORS.with(|editors| editors.borrow().get(bundle).cloned()) {
        return cx.update(|cx| answer(cx));
    }
    crate::screenshot_card::take_open_edits(bundle, cx).await
}

/// Tests: captures with an editor open, and what that editor does when
/// asked to write what it shows.
#[cfg(test)]
pub(crate) type TestEditor = std::rc::Rc<dyn Fn(&mut App) -> Result<(), String>>;

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_EDITORS: std::cell::RefCell<std::collections::HashMap<PathBuf, TestEditor>> =
        std::cell::RefCell::default();
    /// Tests: when set, a save records its capture here instead of writing.
    pub(crate) static TEST_SAVES: std::cell::RefCell<Option<Vec<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
}

enum SaveImage {
    Original(Vec<u8>),
    Pixels(RgbaImage),
}

impl SaveImage {
    fn encode(
        self,
        settings: &OutputSettings,
        info: &CaptureInfo,
        bundle: Option<&Path>,
    ) -> Result<Vec<u8>, String> {
        match self {
            Self::Original(bytes) => {
                if !bundle.is_some_and(original::unedited) {
                    return Err("The screenshot changed while saving".into());
                }
                Ok(bytes)
            }
            Self::Pixels(image) => {
                let (image, meta) = finish_with_meta(image, settings, info, bundle);
                encode_file(&image, settings, &meta)
            }
        }
    }
}

fn prepare_save(
    source: Source,
    settings: &OutputSettings,
    info: &CaptureInfo,
    cx: &mut App,
) -> Task<anyhow::Result<SaveImage>> {
    match source {
        Source::Rendered { image, .. } => Task::ready(Ok(SaveImage::Pixels(image))),
        Source::Bundle(bundle) => {
            let settings = settings.clone();
            let info = info.clone();
            gpui_tokio::Tokio::spawn_result(cx, async move {
                let path = bundle.clone();
                let original = tokio::task::spawn_blocking(move || {
                    original::reusable(&path, &settings, &info)
                })
                .await?;
                if let Some(bytes) = original {
                    return Ok(SaveImage::Original(bytes));
                }
                bundle_pixels(bundle)
                    .await
                    .map(SaveImage::Pixels)
                    .map_err(anyhow::Error::msg)
            })
        }
    }
}

pub(crate) fn save_bundle_to_now(
    bundle: PathBuf,
    path: PathBuf,
    cx: &mut App,
) -> Task<Result<PathBuf, String>> {
    let settings = OutputSettings::load();
    let info = CaptureInfo::load(&bundle);
    let source = bundle.clone();
    let pixels = prepare_save(Source::Bundle(bundle), &settings, &info, cx);
    spawn_output(cx, async move |cx| {
        let image = pixels.await.map_err(|error| format!("{error:#}"))?;
        let dest = cx
            .background_executor()
            .spawn(async move { write_prepared(path, image, &settings, &info, Some(&source)) })
            .await?;
        tracing::info!(path = %dest.display(), "screenshot saved to a chosen path");
        Ok(dest)
    })
}

/// Writes the capture over the file it was saved as, in that file's own
/// format, so a change made after saving keeps the file's name and type.
pub fn rewrite_saved_file(
    bundle: PathBuf,
    path: PathBuf,
    cx: &mut App,
) -> Task<Result<PathBuf, String>> {
    let mut settings = OutputSettings::load();
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase());
    if let Some(format) = FileFormat::ALL.into_iter().find(|format| {
        extension.as_deref() == Some(format.extension())
            || (*format == FileFormat::Jpeg && extension.as_deref() == Some("jpeg"))
    }) {
        settings.file_format = format;
    }
    let info = CaptureInfo::load(&bundle);
    let source = bundle.clone();
    let pixels: Task<anyhow::Result<RgbaImage>> = gpui_tokio::Tokio::spawn_result(cx, async move {
        bundle_pixels(bundle).await.map_err(anyhow::Error::msg)
    });
    spawn_output(cx, async move |cx| {
        let image = pixels.await.map_err(|error| format!("{error:#}"))?;
        cx.background_executor()
            .spawn(async move { write_to(path, image, &settings, &info, Some(&source)) })
            .await
    })
}

/// Finishes and encodes `image` per the settings and writes it to `path`,
/// with the extension the format needs. The bytes go to a temp file beside
/// `path` that is then renamed over it, so a write that fails part way never
/// leaves a cut-short image where a good one was.
pub fn write_to(
    path: PathBuf,
    image: RgbaImage,
    settings: &OutputSettings,
    info: &CaptureInfo,
    bundle: Option<&Path>,
) -> Result<PathBuf, String> {
    write_prepared(path, SaveImage::Pixels(image), settings, info, bundle)
}

fn write_prepared(
    path: PathBuf,
    image: SaveImage,
    settings: &OutputSettings,
    info: &CaptureInfo,
    bundle: Option<&Path>,
) -> Result<PathBuf, String> {
    let path = with_extension(path, settings.file_format);
    let bytes = image.encode(settings, info, bundle)?;
    if let Some(bundle) = bundle {
        crate::library::check_screenshot_destination(bundle, &path)
            .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
    }
    replace_file(&path, &bytes)
        .map(|()| path.clone())
        .map_err(|error| format!("Could not write {}: {error}", path.display()))
}

static REPLACE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    /// Tests: sees each temp file once it exists, before any byte is in it.
    static REPLACE_TEMP: std::cell::RefCell<Option<Box<dyn FnMut(&Path)>>> =
        const { std::cell::RefCell::new(None) };
}

/// Writes `bytes` to `path` through a temp file in the same folder that is
/// renamed over it, so the file already there stays whole until the new one
/// is complete. The temp name is short whatever `path` is called, a file
/// being replaced keeps its permissions (on Unix nothing wider than them is
/// ever open), and a symlink is written through rather than replaced.
fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let target = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        }
        _ => path.to_path_buf(),
    };
    let existing = std::fs::metadata(&target)
        .ok()
        .map(|meta| meta.permissions());
    let dir = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let (tmp, mut file) = loop {
        let tmp = dir.join(format!(
            ".cap-{}-{}.tmp",
            std::process::id(),
            REPLACE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if existing.is_some() {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        match options.open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        #[cfg(unix)]
        if let Some(permissions) = existing {
            file.set_permissions(permissions)?;
        }
        #[cfg(not(unix))]
        let _ = existing;
        #[cfg(test)]
        REPLACE_TEMP.with(|slot| {
            if let Some(watch) = slot.borrow_mut().as_mut() {
                watch(&tmp);
            }
        });
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, &target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// `path` with the format's extension, kept when it is already there.
fn with_extension(path: PathBuf, format: FileFormat) -> PathBuf {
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

pub fn save_image(
    image: RgbaImage,
    bundle: Option<PathBuf>,
    cx: &mut App,
) -> Task<Result<Option<PathBuf>, String>> {
    save(Source::Rendered { image, bundle }, cx)
}

fn save(source: Source, cx: &mut App) -> Task<Result<Option<PathBuf>, String>> {
    #[cfg(test)]
    if let Some(bundle) = source.bundle()
        && TEST_SAVES.with(|saves| saves.borrow().is_some())
    {
        TEST_SAVES.with(|saves| {
            if let Some(all) = saves.borrow_mut().as_mut() {
                all.push(bundle.to_path_buf());
            }
        });
        return Task::ready(Ok(Some(bundle.join("saved.png"))));
    }
    let settings = OutputSettings::load();
    let info = source.bundle().map(CaptureInfo::load).unwrap_or_default();
    let bundle = source.bundle().map(Path::to_path_buf);
    let pixels = prepare_save(source, &settings, &info, cx);
    spawn_output(cx, async move |cx| {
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

        let encode_settings = settings.clone();
        let dest = cx
            .background_executor()
            .spawn(async move {
                let bytes = image.encode(&encode_settings, &info, bundle.as_deref())?;
                write_new_file(&dir, &name, &bytes)
            })
            .await?;
        tracing::info!(path = %dest.display(), "screenshot saved");
        Ok(Some(dest))
    })
}

/// The first free variant of `name` in `dir`: `name` itself, then " (1)",
/// " (2)" and on with no upper bound, so captures quicker than the name's own
/// clock (a minute, for library bundles) never run out of names.
fn next_free_name(name: &str, dir: &Path) -> Result<String, String> {
    cap_utils::ensure_unique_filename_with_attempts(name, dir, std::num::NonZeroI32::MAX)
}

/// Creates the directory `name` in `dir`, or under the next free variant of
/// it, and returns its path. `create_dir` claims it, so two captures racing
/// for one name each get their own.
pub fn claim_new_dir(dir: &Path, name: &str) -> Result<PathBuf, String> {
    loop {
        let path = dir.join(next_free_name(name, dir)?);
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Could not create {}: {error}", path.display())),
        }
    }
}

/// Writes `bytes` under `name` in `dir`, or under the next free variant of
/// it. The file is claimed with `create_new`, so two saves racing for the
/// same name each get their own file instead of one replacing the other.
pub fn write_new_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write as _;

    loop {
        let path = dir.join(next_free_name(name, dir)?);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                return file
                    .write_all(bytes)
                    .map(|()| path.clone())
                    .map_err(|error| format!("Could not write {}: {error}", path.display()));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Could not write {}: {error}", path.display())),
        }
    }
}

// ---------------------------------------------------------------------------
// Copy
// ---------------------------------------------------------------------------

/// No edit, a project as the capture wrote it (or none at all) and an
/// untouched canvas: the capture's own file is the image. A project that
/// cannot be read is never taken for an untouched one.
fn copies_as_captured(bundle: &Path) -> bool {
    let loaded = ProjectConfiguration::load_read_only(bundle);
    if crate::screenshot_canvas::stale_edit::project_lost(bundle, &loaded) {
        return false;
    }
    let project = match loaded {
        Ok(project) => is_unstyled(&project),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    };
    crate::screenshot_canvas::output::edited_image(bundle).is_none()
        && project
        && canvas_untouched(bundle)
        && !crate::screenshot_canvas::stale_edit::is_stale(bundle)
}

pub fn copy_bundle(bundle: PathBuf, cx: &mut App) -> Task<Result<(), String>> {
    let copied = try_copy_bundle(bundle, cx);
    cx.spawn(async move |_| copied.await.map(drop))
}

pub(crate) fn copy_after_capture(
    bundle: PathBuf,
    turn: crate::app_windows::CaptureTurn,
    offer_retry: bool,
    cx: &mut App,
) -> Task<Result<(), String>> {
    if !turn.is_current(cx) {
        return Task::ready(Ok(()));
    }
    #[cfg(target_os = "linux")]
    if offer_retry && cap_recording::screenshot::uses_wayland_portal() {
        return copy_with_retry(bundle, cx, move |bundle, copy, cx| {
            if turn.is_current(cx)
                && clipboard::is_latest(copy)
                && let Some(main) = cx
                    .try_global::<crate::app_windows::AppWindows>()
                    .map(|app| app.main)
            {
                main.update(cx, |view, _, cx| {
                    view.offer_screenshot_copy(bundle, turn, copy, cx);
                })
                .ok();
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = offer_retry;
    copy_bundle(bundle, cx)
}

#[cfg(any(target_os = "linux", test))]
fn copy_with_retry(
    bundle: PathBuf,
    cx: &mut App,
    failed: impl FnOnce(PathBuf, u64, &mut App) + 'static,
) -> Task<Result<(), String>> {
    let copy = clipboard::begin_copy();
    let open = editor_open(&bundle, cx);
    let copied = after_open_edits(open, bundle.clone(), cx, move |bundle, cx| {
        copy_bundle_now(bundle, copy, cx)
    });
    spawn_output(cx, async move |cx| {
        let result = copied.await;
        if result.is_err() {
            cx.update(|cx| failed(bundle, copy, cx));
        }
        result.map(drop)
    })
}

pub(crate) fn try_copy_bundle(bundle: PathBuf, cx: &mut App) -> Task<Result<bool, String>> {
    let open = editor_open(&bundle, cx);
    claimed_copy(open, bundle, cx, copy_bundle_now)
}

/// The copy takes its place in line at the click, so one that waits for an
/// editor never lands over a copy made after it.
fn claimed_copy<T: 'static>(
    open: bool,
    bundle: PathBuf,
    cx: &mut App,
    then: impl FnOnce(PathBuf, u64, &mut App) -> Task<Result<T, String>> + 'static,
) -> Task<Result<T, String>> {
    let copy = clipboard::begin_copy();
    after_open_edits(open, bundle, cx, move |bundle, cx| then(bundle, copy, cx))
}

pub(crate) fn copy_card_bundle(bundle: PathBuf, cx: &mut App) -> Task<Result<bool, String>> {
    claimed_copy(true, bundle, cx, |bundle, copy, cx| {
        // The editor may have changed while it rendered the card's first save.
        let open = crate::app_windows::screenshot_editor_open(&bundle, cx);
        after_open_edits(open, bundle, cx, move |bundle, cx| {
            copy_bundle_now(bundle, copy, cx)
        })
    })
}

fn copy_bundle_now(bundle: PathBuf, copy: u64, cx: &mut App) -> Task<Result<bool, String>> {
    let settings = OutputSettings::load();
    let info = CaptureInfo::load(&bundle);
    let plain = copies_as_captured(&bundle);
    let untouched = plain && leaves_pixels_alone(&settings, &info);
    // Unchanged from before these settings: the source image as it is.
    if untouched
        && settings.clipboard_format == ClipboardFormat::Image
        && let Some(png) = crate::screenshot_editor::bundle_image_path(&bundle)
    {
        let copy = crate::platform::try_copy_claimed_image_to_clipboard(png, copy, cx);
        return spawn_output(cx, async move |_| copy.await);
    }
    // A capture's own 8-bit RGB PNG is byte for byte what encoding its pixels
    // as a PNG file writes (the same encoder and compression rule), so it is
    // the file and the image as they are. With nothing to decode or encode,
    // the copy finishes here, before the card and the rest of the capture's
    // follow-up work take the main thread.
    if untouched
        && settings.file_format == FileFormat::Png
        && let Some(result) = copy_capture_png(&bundle, copy, &settings, &info, cx)
    {
        return Task::ready(result);
    }
    let source = bundle.clone();
    let pixels = gpui_tokio::Tokio::spawn_result(cx, async move {
        bundle_pixels(bundle).await.map_err(anyhow::Error::msg)
    });
    spawn_output(cx, async move |cx| {
        let image = pixels.await.map_err(|error| format!("{error:#}"))?;
        copy_pixels(image, copy, settings, info, Some(source), cx).await
    })
}

pub fn copy_image(
    image: RgbaImage,
    bundle: Option<PathBuf>,
    copy: u64,
    cx: &mut App,
) -> Task<Result<bool, String>> {
    let settings = OutputSettings::load();
    let info = bundle.as_deref().map(CaptureInfo::load).unwrap_or_default();
    spawn_output(cx, async move |cx| {
        copy_pixels(image, copy, settings, info, bundle, cx).await
    })
}

/// The copy of a capture whose own PNG is the file and the image: the file is
/// a clone of it and the pasteboard gets its bytes. `None` when the bundle's
/// image is not an 8-bit RGB PNG, for the decoding path to handle.
fn copy_capture_png(
    bundle: &Path,
    copy: u64,
    settings: &OutputSettings,
    info: &CaptureInfo,
    cx: &App,
) -> Option<Result<bool, String>> {
    let path = crate::screenshot_editor::bundle_image_path(bundle)?;
    let png = std::fs::read(&path).ok()?;
    if !encode::is_rgb8_png(&png) {
        return None;
    }
    let format = settings.clipboard_format;
    let name = file_name(settings, info, settings.increment_next, &naming::random_characters());
    #[cfg(target_os = "linux")]
    let file = if format.includes_file() {
        match clipboard::write_clipboard_file(copy, &name, &png) {
            Ok(file) => file,
            Err(error) => return Some(Err(error)),
        }
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let file = if format.includes_file() {
        match clipboard::clone_clipboard_file(copy, &name, &path) {
            Ok(file) => Some(file),
            Err(error) => return Some(Err(error)),
        }
    } else {
        None
    };
    if !clipboard::is_latest(copy) {
        return Some(Ok(false));
    }
    let result = match file {
        Some(file) if format.includes_image() => clipboard::write_file_and_image(&file, &png, cx),
        Some(file) => crate::platform::copy_file_to_clipboard(&file, cx),
        None => crate::platform::prepare_clipboard_image(png)
            .and_then(|image| crate::platform::write_clipboard_image(image, cx)),
    };
    Some(result.map(|()| true))
}

async fn copy_pixels(
    image: RgbaImage,
    copy: u64,
    settings: OutputSettings,
    info: CaptureInfo,
    bundle: Option<PathBuf>,
    cx: &mut gpui::AsyncApp,
) -> Result<bool, String> {
    let format = settings.clipboard_format;
    let name = file_name(&settings, &info, settings.increment_next, &naming::random_characters());
    let (png, file) = cx
        .background_executor()
        .spawn(async move {
            let (image, meta) = finish_with_meta(image, &settings, &info, bundle.as_deref());
            let file_bytes = if format.includes_file() {
                Some(encode_file(&image, &settings, &meta)?)
            } else {
                None
            };
            // A PNG file of this image is also its image flavour, unless it
            // carries the sRGB tag the flavour has never had.
            let png = match &file_bytes {
                _ if !format.includes_image() => None,
                Some(bytes)
                    if settings.file_format == FileFormat::Png && !settings.convert_to_srgb =>
                {
                    Some(bytes.clone())
                }
                _ => Some(encode::clipboard_png(&image, &without_srgb(meta))?),
            };
            let file = match file_bytes {
                #[cfg(target_os = "linux")]
                Some(bytes) => match clipboard::write_clipboard_file(copy, &name, &bytes)? {
                    Some(file) => Some(file),
                    None => return Ok((None, None)),
                },
                #[cfg(not(target_os = "linux"))]
                Some(bytes) => Some(clipboard::write_clipboard_file(copy, &name, &bytes)?),
                None => None,
            };
            Ok::<_, String>((png, file))
        })
        .await?;
    deliver_copy(copy, png, file, cx).await
}

async fn deliver_copy(
    copy: u64,
    png: Option<Vec<u8>>,
    file: Option<PathBuf>,
    cx: &mut gpui::AsyncApp,
) -> Result<bool, String> {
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
    if !clipboard::is_latest(copy) {
        return Ok(false);
    }
    cx.update(|cx| match (png, file, image) {
        (_, None, Some(image)) => crate::platform::write_clipboard_image(image, cx),
        (Some(png), Some(file), _) => clipboard::write_file_and_image(&file, &png, cx),
        (None, Some(file), _) => crate::platform::copy_file_to_clipboard(&file, cx),
        _ => Err("Nothing to copy".to_string()),
    })
    .map(|()| true)
}

/// The image flavour never carried the sRGB marker; it keeps the resolution.
fn without_srgb(meta: ImageMeta) -> ImageMeta {
    match meta.colour {
        image_meta::Colour::Srgb => ImageMeta {
            colour: image_meta::Colour::Untagged,
            ..meta
        },
        _ => meta,
    }
}

pub fn migrate_settings() {
    settings::migrate();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_detached_screenshot_write_blocks_updates_until_it_finishes(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Shot.png");
        let destination = path.clone();
        let owner = cx.open_window(size(px(200.), px(200.)), |_, _| gpui::Empty);
        let (finish, waiting) = flume::bounded::<()>(1);
        owner
            .update(cx, |_, window, cx| {
                spawn_output(cx, async move |_| {
                    waiting.recv_async().await.unwrap();
                    write_to(
                        destination,
                        RgbaImage::new(8, 8),
                        &OutputSettings::default(),
                        &info(),
                        None,
                    )
                    .unwrap();
                })
                .detach();
                assert!(crate::updates::background_work_in_flight(cx));
                window.remove_window();
            })
            .unwrap();
        cx.run_until_parked();
        assert!(cx.update(crate::updates::background_work_in_flight));
        assert!(!path.exists());
        finish.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(image::image_dimensions(path).unwrap(), (8, 8));
        assert!(!cx.update(|cx| crate::screenshot::CaptureActivity::in_flight(cx)));
    }

    /// With an editor open, a hand-out starts only once the editor has
    /// written what it shows; with none, at once.
    #[gpui::test]
    fn a_hand_out_waits_for_an_open_editor_to_write(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        for (open, at_once) in [(false, true), (true, false)] {
            let ran = Rc::new(Cell::new(false));
            let done = ran.clone();
            let _task = cx.update(|cx| {
                after_open_edits(open, PathBuf::from("/nowhere/Shot.cap"), cx, move |_, _| {
                    done.set(true);
                    Task::ready(Ok::<(), String>(()))
                })
            });
            assert_eq!(ran.get(), at_once, "editor open: {open}");
            assert_eq!(
                cx.update(|cx| crate::screenshot::CaptureActivity::in_flight(cx)),
                open
            );
            cx.run_until_parked();
            assert!(ran.get(), "editor open: {open}");
            assert!(!cx.update(|cx| crate::screenshot::CaptureActivity::in_flight(cx)));
        }
    }

    /// A copy held back by an open editor and then a copy of another
    /// capture: the later click is the one that reaches the clipboard.
    #[gpui::test]
    fn a_copy_waiting_for_an_editor_yields_to_a_later_copy(cx: &mut gpui::TestAppContext) {
        use std::cell::RefCell;
        use std::rc::Rc;

        let ran = Rc::new(RefCell::new(Vec::new()));
        let mut copies = Vec::new();
        for (name, open) in [("A", true), ("B", false)] {
            let ran = ran.clone();
            let bundle = PathBuf::from(format!("/nowhere/{name}.cap"));
            copies.push(cx.update(|cx| {
                claimed_copy(open, bundle, cx, move |_, copy, _| {
                    ran.borrow_mut().push((name, copy, clipboard::is_latest(copy)));
                    Task::ready(Ok(()))
                })
            }));
        }
        cx.run_until_parked();
        let ran = ran.borrow();
        let [(b, b_copy, _), (a, a_copy, a_lands)] = ran.as_slice() else {
            panic!("both copies run: {ran:?}");
        };
        assert_eq!((*b, *a), ("B", "A"));
        assert!(a_copy < b_copy);
        assert!(!a_lands);
    }

    #[gpui::test]
    fn a_hand_out_an_open_editor_cannot_write_for_is_refused(cx: &mut gpui::TestAppContext) {
        use std::cell::RefCell;
        use std::rc::Rc;

        let bundle = PathBuf::from("/nowhere/Busy.cap");
        TEST_EDITORS.with(|editors| {
            editors
                .borrow_mut()
                .insert(bundle.clone(), std::rc::Rc::new(|_| Err("busy".to_string())))
        });
        let answers = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            let saved = save_bundle(bundle.clone(), cx);
            let saved_to = save_bundle_to(bundle.clone(), PathBuf::from("/nowhere/Busy.png"), cx);
            let copied = copy_bundle(bundle.clone(), cx);
            let expected = bundle.clone();
            let (retry, offered) = flume::bounded(1);
            let retried = copy_with_retry(bundle.clone(), cx, move |path, copy, _| {
                assert_eq!(path, expected);
                retry.send(copy).unwrap();
            });
            let later = clipboard::begin_copy();
            let answers = answers.clone();
            cx.spawn(async move |_| {
                let saved = saved.await.map(|_| ());
                let saved_to = saved_to.await.map(|_| ());
                let copied = copied.await;
                let retried = retried.await;
                let offered = offered.try_recv().unwrap();
                assert!(offered < later);
                assert!(!clipboard::is_latest(offered));
                answers
                    .borrow_mut()
                    .extend([saved, saved_to, copied, retried]);
            })
            .detach();
        });
        cx.run_until_parked();
        TEST_EDITORS.with(|editors| editors.borrow_mut().remove(&bundle));
        assert_eq!(
            *answers.borrow(),
            vec![Err("busy".to_string()); 4],
            "save, save as, copy and retry"
        );
    }

    #[test]
    fn only_an_untouched_readable_capture_copies_as_captured() {
        let dir = tempfile::tempdir().unwrap();
        image::RgbaImage::new(4, 4).save(dir.path().join("original.png")).unwrap();
        assert!(copies_as_captured(dir.path()), "no project");
        capture_config().write(dir.path()).unwrap();
        assert!(copies_as_captured(dir.path()), "the capture's own project");
        std::fs::write(dir.path().join("project-config.json"), b"{ not json").unwrap();
        assert!(!copies_as_captured(dir.path()), "an unreadable project");

        // Lost once (the reader kept a copy aside), then written again as a
        // plain capture's project: still not trusted.
        let lost = tempfile::tempdir().unwrap();
        image::RgbaImage::new(4, 4).save(lost.path().join("original.png")).unwrap();
        std::fs::write(lost.path().join("project-config.json.unreadable-1"), b"{").unwrap();
        capture_config().write(lost.path()).unwrap();
        assert!(!copies_as_captured(lost.path()), "a project that was lost");
    }

    /// Copy and Save read a capture through here: after Done, the edited
    /// image is the source, so what it blurs or pixelates stays hidden.
    #[tokio::test]
    async fn an_edited_capture_copies_and_saves_its_edit() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().to_path_buf();
        capture_config().write(&bundle).unwrap();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]))
            .save(bundle.join("original.png"))
            .unwrap();
        let edited = image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255]));
        edited
            .save(crate::screenshot_canvas::output::edited_path(&bundle))
            .unwrap();
        assert_eq!(bundle_pixels(bundle).await.unwrap(), edited);
    }

    /// An edit from before the marker over a project that does not read is
    /// not handed out, and neither is the capture under it.
    #[tokio::test]
    async fn an_older_edit_over_an_unreadable_project_is_not_handed_out() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().to_path_buf();
        RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]))
            .save(bundle.join("original.png"))
            .unwrap();
        RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255]))
            .save(crate::screenshot_canvas::output::edited_path(&bundle))
            .unwrap();
        std::fs::write(bundle.join("project-config.json"), b"{ not json").unwrap();
        assert!(bundle_pixels(bundle).await.is_err());
    }

    #[tokio::test]
    async fn canvas_output_checks_the_current_file_before_rendering() {
        use crate::screenshot_canvas::model::{CanvasEdit, IRect};

        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().to_path_buf();
        capture_config().write(&bundle).unwrap();
        RgbaImage::new(40, 20)
            .save(bundle.join("original.png"))
            .unwrap();
        let edit = CanvasEdit {
            crop: Some(IRect::new(8, 0, 32, 20)),
            ..Default::default()
        };
        edit.save(&bundle).unwrap();
        let image = render_bundle_unedited(bundle.clone()).await.unwrap();
        assert_eq!(image.dimensions(), (32, 20));
        std::fs::remove_file(CanvasEdit::path(&bundle)).unwrap();
        assert!(render_bundle_unedited(bundle.clone()).await.is_err());
        std::fs::write(CanvasEdit::path(&bundle), b"invalid").unwrap();
        assert!(render_bundle_unedited(bundle.clone()).await.is_err());
        edit.save(&bundle).unwrap();
        let image = render_bundle_unedited(bundle).await.unwrap();
        assert_eq!(image.dimensions(), (32, 20));
    }

    /// A capture turned on the canvas and then pixelated: the Done image,
    /// which carries both, wins over re-applying the turn to the original.
    #[tokio::test]
    async fn a_rotated_redacted_capture_exports_its_edit() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().to_path_buf();
        capture_config().write(&bundle).unwrap();
        RgbaImage::from_pixel(40, 20, image::Rgba([200, 10, 10, 255]))
            .save(bundle.join("original.png"))
            .unwrap();
        crate::screenshot_canvas::model::CanvasEdit {
            quarter_turns: 1,
            ..Default::default()
        }
        .save(&bundle)
        .unwrap();
        let edited = RgbaImage::from_pixel(20, 40, image::Rgba([90, 90, 90, 255]));
        edited
            .save(crate::screenshot_canvas::output::edited_path(&bundle))
            .unwrap();
        assert_eq!(bundle_pixels(bundle.clone()).await.unwrap(), edited);

        std::fs::remove_file(crate::screenshot_canvas::output::edited_path(&bundle)).unwrap();
        let turned = bundle_pixels(bundle).await.unwrap();
        assert_eq!(turned.dimensions(), (20, 40));
        assert_ne!(turned, edited);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn failed_conversion_preserves_the_original_pixels_and_profile() {
        let dir = tempfile::tempdir().unwrap();
        let pixels = RgbaImage::from_pixel(4, 5, image::Rgba([81, 91, 202, 187]));
        let meta = ImageMeta {
            dpi: Some(144.),
            colour: image_meta::Colour::Profile(vec![0; 36].into()),
        };
        let png = encode::clipboard_png(&pixels, &meta).unwrap();
        std::fs::write(dir.path().join("original.png"), png).unwrap();
        let settings = OutputSettings {
            convert_to_srgb: true,
            ..Default::default()
        };
        let (finished, metadata) =
            finish_with_meta(pixels.clone(), &settings, &info(), Some(dir.path()));
        assert_eq!(finished, pixels);
        assert_eq!(metadata.colour, meta.colour);
    }

    #[test]
    fn srgb_pixels_are_not_converted_again() {
        let srgb = CaptureInfo {
            srgb: true,
            ..info()
        };
        let settings = OutputSettings {
            convert_to_srgb: true,
            ..OutputSettings::default()
        };
        assert!(leaves_pixels_alone(&settings, &srgb));
        assert!(!leaves_pixels_alone(&settings, &info()));
        let image = RgbaImage::from_pixel(2, 2, image::Rgba([200, 10, 10, 255]));
        assert_eq!(finish_pixels(image.clone(), &settings, &srgb), image);

        let older: CaptureInfo = serde_json::from_str(r#"{"scale":2.0}"#).unwrap();
        assert!(!older.srgb);
        assert!(!serde_json::to_string(&info()).unwrap().contains("srgb"));
        assert!(serde_json::to_string(&srgb).unwrap().contains("\"srgb\":true"));
    }

    /// Save As goes through the output settings: format and extension,
    /// the 1 px border, Retina scaling.
    /// The copy fast path hands the capture's own PNG over as the file: it
    /// has to be what encoding the decoded pixels as a PNG file writes.
    #[test]
    fn a_capture_png_is_byte_for_byte_its_png_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.png");
        let mut rgb = image::RgbImage::new(640, 360);
        for (x, y, pixel) in rgb.enumerate_pixels_mut() {
            *pixel = image::Rgb([(x * 7 % 251) as u8, (y * 13 % 241) as u8, ((x ^ y) % 239) as u8]);
        }
        let captured = ImageMeta {
            dpi: ImageMeta::dpi_for_scale(2.),
            colour: image_meta::Colour::Profile(vec![5u8; 300].into()),
        };
        cap_gpui_kernels::codec::write_png(
            image_meta::PngChunkWriter::new(
                std::io::BufWriter::new(std::fs::File::create(&path).unwrap()),
                image_meta::png_chunks(&captured),
            ),
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
            image::codecs::png::CompressionType::Default,
            image::codecs::png::FilterType::Adaptive,
        )
        .unwrap();
        let original = std::fs::read(&path).unwrap();
        assert!(encode::is_rgb8_png(&original));
        let decoded = image::load_from_memory(&original).unwrap().to_rgba8();
        let settings = OutputSettings::default();
        let meta = output_meta(&settings, &info(), Some(dir.path()));
        assert_eq!(meta.colour, captured.colour);
        let file = encode_file(&decoded, &settings, &meta).unwrap();
        assert_eq!(file, original);
    }

    #[test]
    fn a_capture_keeps_its_saved_resolution_on_any_system() {
        let dir = tempfile::tempdir().unwrap();
        let rgb: Vec<u8> = vec![90; 8 * 4 * 3];
        let png = cap_gpui_kernels::png::encode(&rgb, 8, 4, image::ExtendedColorType::Rgb8).unwrap();
        let from_a_mac = ImageMeta {
            dpi: Some(144.),
            colour: image_meta::Colour::Untagged,
        };
        std::fs::write(
            dir.path().join("original.png"),
            image_meta::tag_png(png, &from_a_mac),
        )
        .unwrap();
        let settings = OutputSettings::default();
        let dpi = output_meta(&settings, &info(), Some(dir.path())).dpi.unwrap();
        assert!((dpi - 144.).abs() < 0.01, "{dpi}");
        let at_1x = OutputSettings {
            scale_retina_to_1x: true,
            ..OutputSettings::default()
        };
        let dpi = output_meta(&at_1x, &info(), Some(dir.path())).dpi.unwrap();
        assert!((dpi - 72.).abs() < 0.01, "{dpi}");
    }

    /// Fullscreen once every 0.7 s puts ~85 captures in one minute-named
    /// bundle slot; every one of them gets a folder.
    #[test]
    fn rapid_captures_never_run_out_of_bundle_names() {
        let dir = tempfile::tempdir().unwrap();
        let name = "Display (Display) 2026-12-03 07.14 AM.cap";
        let paths: Vec<PathBuf> = (0..120)
            .map(|_| claim_new_dir(dir.path(), name).unwrap())
            .collect();
        let names: Vec<String> = paths
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names[0], name);
        assert_eq!(names[1], "Display (Display) 2026-12-03 07.14 AM (1).cap");
        assert_eq!(names[50], "Display (Display) 2026-12-03 07.14 AM (50).cap");
        assert_eq!(names[119], "Display (Display) 2026-12-03 07.14 AM (119).cap");
        let unique: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(unique.len(), 120);
        assert!(paths.iter().all(|path| path.is_dir()));
    }

    #[test]
    fn racing_captures_each_claim_their_own_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let root = root.clone();
                std::thread::spawn(move || {
                    (0..25)
                        .map(|_| claim_new_dir(&root, "Race.cap").unwrap())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let all: Vec<PathBuf> = threads
            .into_iter()
            .flat_map(|thread| thread.join().unwrap())
            .collect();
        let unique: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(unique.len(), 200);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 200);
    }

    #[test]
    fn saves_never_run_out_of_file_names() {
        let dir = tempfile::tempdir().unwrap();
        let first = write_new_file(dir.path(), "Shot 07.14.png", b"a").unwrap();
        assert_eq!(first.file_name().unwrap(), "Shot 07.14.png");
        for _ in 1..120 {
            write_new_file(dir.path(), "Shot 07.14.png", b"a").unwrap();
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 120);
        assert!(dir.path().join("Shot 07.14 (119).png").is_file());
    }

    #[test]
    fn an_unstyled_bundle_exports_its_canvas_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.png");
        let mut source = RgbaImage::from_pixel(40, 20, image::Rgba([200, 10, 10, 255]));
        source.put_pixel(0, 0, image::Rgba([10, 200, 10, 255]));
        source.save(&path).unwrap();

        assert!(canvas_untouched(dir.path()));
        let untouched = unstyled_pixels(dir.path(), &path, 0).unwrap();
        assert_eq!(untouched, source);

        crate::screenshot_canvas::model::CanvasEdit {
            quarter_turns: 1,
            ..Default::default()
        }
        .save(dir.path())
        .unwrap();
        assert!(!canvas_untouched(dir.path()));
        let edited = unstyled_pixels(dir.path(), &path, 0).unwrap();
        assert_eq!(edited.dimensions(), (20, 40));
        assert_ne!(edited, untouched);
    }

    #[test]
    fn the_clipboard_image_is_rgb_when_opaque_and_keeps_its_pixels() {
        let mut opaque = RgbaImage::from_pixel(30, 20, image::Rgba([10, 200, 30, 255]));
        opaque.put_pixel(3, 4, image::Rgba([250, 1, 2, 255]));
        let png = encode::clipboard_png(&opaque, &ImageMeta::default()).unwrap();
        assert!(encode::is_rgb8_png(&png));
        assert_eq!(image::load_from_memory(&png).unwrap().to_rgba8(), opaque);

        let mut clear = opaque.clone();
        clear.put_pixel(0, 0, image::Rgba([1, 2, 3, 0]));
        let png = encode::clipboard_png(&clear, &ImageMeta::default()).unwrap();
        assert!(!encode::is_rgb8_png(&png));
        assert_eq!(image::load_from_memory(&png).unwrap().to_rgba8(), clear);
    }

    #[test]
    fn only_an_8_bit_rgb_png_header_counts() {
        let rgba = cap_gpui_kernels::codec::encode_png_rgba(&[0; 4 * 4], 2, 2).unwrap();
        assert!(!encode::is_rgb8_png(&rgba));
        assert!(!encode::is_rgb8_png(b"\xff\xd8\xff\xe0 not a png"));
        assert!(!encode::is_rgb8_png(&[]));
    }

    #[test]
    fn a_chosen_path_gets_the_output_settings() {
        let dir = tempfile::tempdir().unwrap();
        let image = RgbaImage::from_pixel(40, 20, image::Rgba([200, 40, 40, 255]));
        let settings = OutputSettings {
            file_format: FileFormat::Jpeg,
            add_border: true,
            scale_retina_to_1x: true,
            convert_to_srgb: false,
            ..OutputSettings::default()
        };
        let written = write_to(dir.path().join("Shot"), image, &settings, &info(), None).unwrap();
        assert_eq!(written, dir.path().join("Shot.jpg"));
        let bytes = std::fs::read(&written).unwrap();
        assert_eq!(image::guess_format(&bytes).unwrap(), image::ImageFormat::Jpeg);
        assert_eq!(
            (bytes[13], u16::from_be_bytes([bytes[14], bytes[15]])),
            (1, image_meta::POINT_DPI as u16)
        );
        let decoded = image::load_from_memory(&bytes).unwrap();
        // 40 x 20 at 2x is 20 x 10 points, plus a 1 px border each side.
        assert_eq!((decoded.width(), decoded.height()), (22, 12));

        let plain = write_to(
            dir.path().join("Plain"),
            RgbaImage::new(8, 8),
            &OutputSettings::default(),
            &info(),
            None,
        )
        .unwrap();
        assert_eq!(plain, dir.path().join("Plain.png"));
        let meta = image_meta::read_png(&std::fs::read(&plain).unwrap());
        assert!((meta.dpi.unwrap() - 2. * image_meta::POINT_DPI).abs() < 0.01);

        let srgb = OutputSettings {
            convert_to_srgb: true,
            ..OutputSettings::default()
        };
        assert_eq!(
            output_meta(&srgb, &info(), None).colour,
            image_meta::Colour::Srgb
        );
    }

    #[test]
    fn edited_exports_cannot_replace_either_original() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir(&bundle).unwrap();
        let png = bundle.join("original.png");
        let heic = bundle.join("original.heic");
        std::fs::write(&png, b"original SDR").unwrap();
        std::fs::write(&heic, b"original HDR").unwrap();
        let alias = dir.path().join("alias.png");
        std::fs::hard_link(&heic, &alias).unwrap();
        let export = |path| {
            write_to(
                path,
                RgbaImage::new(4, 8),
                &OutputSettings::default(),
                &info(),
                Some(&bundle),
            )
        };

        assert!(export(bundle.join("original")).is_err());
        assert!(export(alias.clone()).is_err());
        #[cfg(unix)]
        {
            let link = dir.path().join("link.png");
            std::os::unix::fs::symlink(&heic, &link).unwrap();
            assert!(export(link).is_err());
        }
        let saved = export(dir.path().join("edited.png")).unwrap();
        assert_eq!(image::image_dimensions(saved).unwrap(), (4, 8));
        assert_eq!(std::fs::read(png).unwrap(), b"original SDR");
        assert_eq!(std::fs::read(heic).unwrap(), b"original HDR");
        assert_eq!(std::fs::read(alias).unwrap(), b"original HDR");
    }

    #[test]
    fn a_rewrite_replaces_the_saved_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Shot.png");
        let settings = OutputSettings::default();
        let red = RgbaImage::from_pixel(8, 4, image::Rgba([200, 40, 40, 255]));
        let blue = RgbaImage::from_pixel(4, 8, image::Rgba([40, 40, 200, 255]));
        write_to(path.clone(), red, &settings, &info(), None).unwrap();
        let first = std::fs::read(&path).unwrap();

        let written = write_to(path.clone(), blue.clone(), &settings, &info(), None).unwrap();

        assert_eq!(written, path);
        let second = std::fs::read(&path).unwrap();
        assert_ne!(second, first);
        let decoded = image::load_from_memory(&second).unwrap().to_rgba8();
        assert_eq!(decoded, blue);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_failed_rewrite_keeps_the_saved_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Shot.png");
        let settings = OutputSettings::default();
        let red = RgbaImage::from_pixel(8, 4, image::Rgba([200, 40, 40, 255]));
        write_to(path.clone(), red, &settings, &info(), None).unwrap();
        let good = std::fs::read(&path).unwrap();

        // The temp file vanishes before its bytes land, so the write fails.
        REPLACE_TEMP.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(|tmp: &Path| {
                std::fs::remove_file(tmp).unwrap();
            }));
        });
        let failed = write_to(path.clone(), RgbaImage::new(4, 8), &settings, &info(), None);
        REPLACE_TEMP.with(|slot| *slot.borrow_mut() = None);

        let error = failed.unwrap_err();
        assert!(
            error.starts_with(&format!("Could not write {}: ", path.display())),
            "{error}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), good);
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("Shot.png")]);
    }

    #[test]
    fn a_long_file_name_can_be_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("{}.png", "a".repeat(246)));
        let settings = OutputSettings::default();
        write_to(path.clone(), RgbaImage::new(8, 4), &settings, &info(), None).unwrap();
        let blue = RgbaImage::from_pixel(4, 8, image::Rgba([40, 40, 200, 255]));

        write_to(path.clone(), blue.clone(), &settings, &info(), None).unwrap();

        let decoded = image::load_from_memory(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(decoded.to_rgba8(), blue);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_rewrite_keeps_the_file_permissions_and_symlink() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let settings = OutputSettings::default();
        let path = dir.path().join("Shot.png");
        write_to(path.clone(), RgbaImage::new(8, 4), &settings, &info(), None).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = seen.clone();
        REPLACE_TEMP.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |tmp: &Path| {
                let mode = std::fs::metadata(tmp).unwrap().permissions().mode() & 0o777;
                sink.borrow_mut().push(mode);
            }));
        });
        let written = write_to(path.clone(), RgbaImage::new(4, 8), &settings, &info(), None);
        REPLACE_TEMP.with(|slot| *slot.borrow_mut() = None);
        written.unwrap();
        assert_eq!(*seen.borrow(), [0o640]);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);

        let link = dir.path().join("Link.png");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let blue = RgbaImage::from_pixel(4, 8, image::Rgba([40, 40, 200, 255]));
        write_to(link.clone(), blue.clone(), &settings, &info(), None).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let decoded = image::load_from_memory(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(decoded.to_rgba8(), blue);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    fn info() -> CaptureInfo {
        CaptureInfo {
            captured_at: Some("2026-08-04T13:05:09+02:00".into()),
            scale: Some(2.0),
            display_id: None,
            window_title: Some("Inbox: Mail".into()),
            app_name: Some("Mail".into()),
            name: None,
            srgb: false,
        }
    }

    #[test]
    fn a_typed_name_replaces_the_template() {
        let settings = OutputSettings {
            retina_suffix: true,
            file_format: FileFormat::WebP,
            ..OutputSettings::default()
        };
        let named = CaptureInfo {
            name: Some("Launch: hero shot".into()),
            ..info()
        };
        assert_eq!(file_name(&settings, &named, 1, "r"), "Launch hero shot@2x.webp");
        let blank = CaptureInfo {
            name: Some("   ".into()),
            ..info()
        };
        assert!(file_name(&settings, &blank, 1, "r").starts_with("Cap "));
    }

    #[test]
    fn shift_skips_only_the_capture_right_after_it() {
        skip_background_preset_for_next_capture();
        assert!(take_skip_preset());
        assert!(!take_skip_preset(), "one capture per press");
        if let Ok(mut skip) = SKIP_PRESET.lock() {
            *skip = Instant::now().checked_sub(SKIP_PRESET_WINDOW + Duration::from_secs(1));
        }
        assert!(!take_skip_preset(), "a stale press is ignored");
    }

    #[test]
    fn saves_racing_for_one_name_both_land() {
        let dir = tempfile::tempdir().unwrap();
        let first = write_new_file(dir.path(), "Shot.png", b"one").unwrap();
        let second = write_new_file(dir.path(), "Shot.png", b"two").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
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

    /// A drag out carries the name Save writes, never the window title or
    /// display unless the template asks for them, with the dragged image's
    /// own extension.
    #[test]
    fn a_drag_out_is_named_like_a_save() {
        let settings = OutputSettings {
            file_name_template: "Cap %y-%m-%d at %H.%M.%S".into(),
            file_format: FileFormat::Jpeg,
            retina_suffix: true,
            ..OutputSettings::default()
        };
        let saved = file_name(&settings, &info(), settings.increment_next, "a1B2c3");
        let dragged = drag_out_name(&settings, &info(), "png", "a1B2c3");
        assert_eq!(saved.strip_suffix(".jpg"), dragged.strip_suffix(".png"));
        assert!(dragged.ends_with("@2x.png"), "{dragged}");
        assert!(!dragged.contains("Inbox"), "{dragged}");

        let typed = CaptureInfo {
            name: Some("Invoice".into()),
            ..info()
        };
        assert_eq!(
            drag_out_name(&settings, &typed, "png", "a1B2c3"),
            "Invoice@2x.png"
        );
    }

    #[test]
    fn windows_drag_names_are_ones_windows_can_create() {
        assert_eq!(windows_safe("Shot 10:42"), "Shot 1042");
        assert_eq!(windows_safe("CON?"), "Cap CON");
        assert_eq!(windows_safe("com1@2x"), "com1@2x");
        assert_eq!(windows_safe("lpt3"), "Cap lpt3");
        assert_eq!(windows_safe("name ?"), "name");
        let long = format!("{}@2x", "a".repeat(220));
        assert_eq!(windows_safe(&long), long);
    }

    #[test]
    fn the_preview_never_uses_up_a_number() {
        let settings = OutputSettings {
            file_name_template: "Shot %i".into(),
            increment_next: 41,
            ..OutputSettings::default()
        };
        assert_eq!(preview_stem(&settings), "Shot 41");
        assert_eq!(preview_stem(&settings), "Shot 41");
        let suffixed = OutputSettings {
            retina_suffix: true,
            ..settings
        };
        assert_eq!(preview_stem(&suffixed), "Shot 41");
    }
}
