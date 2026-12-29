
use std::path::{Path, PathBuf};

use gpui::{App, AsyncWindowContext, Context, Global, Window};
use cap_gpui_kernels::image_meta::{self, ImageMeta};
use image::RgbaImage;

use crate::i18n::tr;
use crate::screenshot_editor::{ExportDestination, ExportRequest, ScreenshotEditorWindow};
use crate::ui;

pub type SaveImageHook =
    fn(RgbaImage, Option<PathBuf>, &mut App) -> gpui::Task<Result<Option<PathBuf>, String>>;
pub type PinHook = fn(PathBuf, &mut App);
/// Called with the capture's own image and the finished edit beside it.
pub type CardHook = fn(&Path, &Path, &mut App);

#[derive(Default)]
struct OutputHooks {
    save: Option<SaveImageHook>,
    pin: Option<PinHook>,
    card: Option<CardHook>,
}

impl Global for OutputHooks {}

#[allow(dead_code)]
pub fn register_save_hook(hook: SaveImageHook, cx: &mut App) {
    cx.default_global::<OutputHooks>().save = Some(hook);
}

#[allow(dead_code)]
pub fn register_pin_hook(hook: PinHook, cx: &mut App) {
    cx.default_global::<OutputHooks>().pin = Some(hook);
}

pub(crate) fn save_hook(cx: &App) -> Option<SaveImageHook> {
    cx.try_global::<OutputHooks>().and_then(|hooks| hooks.save)
}

/// Let the screenshot card follow Done: thumbnail and file become the edit.
#[allow(dead_code)]
pub fn register_card_hook(hook: CardHook, cx: &mut App) {
    cx.default_global::<OutputHooks>().card = Some(hook);
}

fn card_hook(cx: &App) -> Option<CardHook> {
    cx.try_global::<OutputHooks>().and_then(|hooks| hooks.card)
}

/// Where Done writes the finished image inside the bundle.
/// An edit as a number that changes whenever anything the output shows does.
/// The canvas geometry (crop, rotation, flip, size) counts as well as the
/// project.
pub fn edit_key(
    project: &cap_project::ProjectConfiguration,
    canvas: Option<&super::model::CanvasEdit>,
) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_vec(project).ok()?.hash(&mut hasher);
    serde_json::to_vec(&canvas).ok()?.hash(&mut hasher);
    Some(hasher.finish())
}

pub fn edited_path(bundle: &Path) -> PathBuf {
    bundle.join("edited.png")
}

/// Files the canvas writes into a bundle, which are never the capture itself.
pub fn is_canvas_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let numbered = |prefix: &str| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(".png"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    name == "edited.png" || name == "layer.png" || numbered("layer-") || numbered("flattened-")
}

/// The edit Done last wrote for this bundle, when there is one.
pub fn edited_image(bundle: &Path) -> Option<PathBuf> {
    Some(edited_path(bundle)).filter(|path| path.is_file())
}

/// The image a card, history, pin or the editor's Get link shows for a
/// capture: the last Done result, else the capture itself.
pub fn display_image(bundle: &Path) -> Option<PathBuf> {
    if super::stale_edit::is_stale(bundle) {
        super::stale_edit::request(bundle);
        return None;
    }
    edited_image(bundle).or_else(|| {
        let saved = super::stale_edit::saved_canvas(bundle)?;
        if !super::stale_edit::canvas_baseline(&saved) {
            return None;
        }
        crate::screenshot_editor::bundle_image_path(bundle)
    })
}

pub(crate) fn pin_hook(cx: &App) -> Option<PinHook> {
    cx.try_global::<OutputHooks>().and_then(|hooks| hooks.pin)
}

#[derive(Default)]
pub struct OutputState {
    pub(crate) project_unavailable: bool,
    pub(crate) prompt_open: bool,
    pub(crate) busy: bool,
    pub(crate) copy_succeeded: bool,
    pub(super) queued_copy: Option<(u64, bool)>,
    close_after_copy: bool,
    fade_done: bool,
    fade_task: Option<gpui::Task<()>>,
    pub(crate) drag_file: Option<(u64, PathBuf)>,
    pub(crate) drag_task: Option<gpui::Task<()>>,
    /// A write of `edited.png` is on its way: from its render until the file
    /// and `written_edit` are in place. Writes never overlap, so an older one
    /// cannot land last.
    writing: bool,
    /// Writes asked for while one was on its way (or a render or export held
    /// the output). They run as one write of the edit as it is once that ends.
    queued_writes: Vec<QueuedWrite>,
    queued_in_place: Vec<tokio::sync::oneshot::Sender<bool>>,
    /// Save As Project requests made while a render, canvas reload or another
    /// copy was on its way; each starts once the one before it has ended.
    queued_projects: std::collections::VecDeque<ProjectDest>,
    /// Save As Project copies started and not yet written, failed or
    /// cancelled.
    projects_running: usize,
    /// A close asked for while a project copy was queued or running: the
    /// window closes once the copy ends.
    close_after_project: bool,
    /// Done or Pin finished while a project copy was queued or running: the
    /// window closes once the copy ends.
    close_editor_after_project: bool,
    /// What waits for the running export or upload to end: a Get Link's
    /// upload, a save's close. In order; one that starts another export
    /// leaves the rest for when that one ends.
    after_export: std::collections::VecDeque<AfterExport>,
    /// Done or a close is saving the edit: if that write fails, the window
    /// still closes once the error has been shown.
    closing: bool,
    /// The edit whose write of `edited.png` last failed. Closing on that same
    /// edit closes at once instead of trying the write again (the edit stays
    /// in the capture's project and canvas files, and `original.png` is
    /// untouched); a newer edit is written as usual.
    failed_edit: Option<u64>,
    retry_canvas: bool,
    close_task: Option<gpui::Task<()>>,
}

type AfterExport =
    Box<dyn FnOnce(&mut ScreenshotEditorWindow, &mut Window, &mut Context<ScreenshotEditorWindow>)>;

struct QueuedWrite {
    hide: bool,
    recover: bool,
    then: WriteCallback,
}

type WriteCallback =
    Box<dyn FnOnce(&mut ScreenshotEditorWindow, PathBuf, &mut Window, &mut Context<ScreenshotEditorWindow>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFormat {
    Project,
    Jpeg,
    Png,
    Heic,
    WebP,
}

impl SaveFormat {
    pub fn all() -> Vec<Self> {
        let mut all = vec![Self::Project, Self::Jpeg, Self::Png];
        if cfg!(target_os = "macos") {
            all.push(Self::Heic);
        }
        all.push(Self::WebP);
        all
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Project => "cap",
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Heic => "heic",
            Self::WebP => "webp",
        }
    }

    /// The Format popup's row: "PNG Image", or the project row as is.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn sheet_label(self) -> String {
        match self {
            Self::Project => self.label().to_string(),
            other => tr::screenshot_canvas::save::format_image(other.label()),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Project => tr::screenshot_canvas::save::project(),
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Heic => "HEIC",
            Self::WebP => "WebP",
        }
    }
}

/// The file a Save as sheet answer becomes: the typed name with the chosen
/// format's extension. A name the sheet never checked is not overwritten.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn sheet_destination(chosen: &Path, format: SaveFormat) -> PathBuf {
    let extension = format.extension();
    let names = |ext: &str, format: SaveFormat| {
        ext.eq_ignore_ascii_case(format.extension())
            || (format == SaveFormat::Jpeg && ext.eq_ignore_ascii_case("jpeg"))
    };
    let typed = chosen.extension().and_then(|ext| ext.to_str());
    if typed.is_some_and(|ext| names(ext, format)) {
        return chosen.to_path_buf();
    }
    let known = SaveFormat::all();
    let stem = match typed {
        Some(ext) if known.iter().any(|&format| names(ext, format)) => chosen.file_stem(),
        _ => chosen.file_name(),
    }
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default();
    let dir = chosen.parent().unwrap_or_else(|| Path::new("."));
    unique_path(dir, &stem, extension)
}

/// The format and file a Linux save dialog answer becomes: the format the
/// dialog's choice names, else the typed extension, else PNG. A typed
/// ".jpeg" stays as typed for a JPEG.
#[cfg(target_os = "linux")]
pub fn dialog_destination(chosen: &Path, picked: Option<&str>) -> (SaveFormat, PathBuf) {
    let formats = SaveFormat::all();
    let by_key = |key: &str| {
        formats
            .iter()
            .copied()
            .find(|format| format.extension().eq_ignore_ascii_case(key))
    };
    let typed = chosen.extension().and_then(|ext| ext.to_str());
    let format = picked
        .and_then(by_key)
        .or_else(|| {
            typed.and_then(|ext| {
                if ext.eq_ignore_ascii_case("jpeg") {
                    Some(SaveFormat::Jpeg)
                } else {
                    by_key(ext)
                }
            })
        })
        .unwrap_or(SaveFormat::Png);
    if format == SaveFormat::Jpeg && typed.is_some_and(|ext| ext.eq_ignore_ascii_case("jpeg")) {
        return (format, chosen.to_path_buf());
    }
    (format, sheet_destination(chosen, format))
}

pub fn save_as_menu_items() -> Vec<ui::MenuItem> {
    SaveFormat::all()
        .into_iter()
        .map(|format| ui::MenuItem::new(format.label(), format == SaveFormat::Png))
        .collect()
}

/// The reference's Copy fade, fitted as a damped spring: ω 53 rad/s, ζ 1.15.
const CLOSE_FADE_OMEGA: f64 = 53.;
const CLOSE_FADE_ZETA: f64 = 1.15;
const CLOSE_FADE_END: f64 = 0.985;

/// Progress 0..1 of an overdamped spring from rest, `t` seconds in.
pub fn close_fade_progress(t: f64) -> f64 {
    if t <= 0. {
        return 0.;
    }
    let root = (CLOSE_FADE_ZETA * CLOSE_FADE_ZETA - 1.).sqrt();
    let r1 = CLOSE_FADE_OMEGA * (-CLOSE_FADE_ZETA + root);
    let r2 = CLOSE_FADE_OMEGA * (-CLOSE_FADE_ZETA - root);
    (1. - (r2 * (r1 * t).exp() - r1 * (r2 * t).exp()) / (r2 - r1)).clamp(0., 1.)
}

/// A project keeps redactions editable, so the hidden content is still in
/// the file; say so before writing one.
fn confirm_editable_redactions() -> bool {
    crate::platform::confirm_dialog(
        tr::screenshot_canvas::save::redactions_title(),
        tr::screenshot_canvas::save::redactions_detail(),
        tr::common::save(),
        tr::common::cancel(),
        false,
    )
}

fn default_save_dir() -> PathBuf {
    dirs::desktop_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(std::env::temp_dir)
}

pub fn unique_path(dir: &Path, name: &str, extension: &str) -> PathBuf {
    let first = dir.join(format!("{name}.{extension}"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{name} {n}.{extension}")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

fn flatten_onto_white(image: &RgbaImage) -> image::RgbImage {
    let mut rgb = image::RgbImage::new(image.width(), image.height());
    for (src, dst) in image.pixels().zip(rgb.pixels_mut()) {
        let [r, g, b, a] = src.0;
        let a = u16::from(a);
        let over = |c: u8| ((u16::from(c) * a + 255 * (255 - a)) / 255) as u8;
        *dst = image::Rgb([over(r), over(g), over(b)]);
    }
    rgb
}

/// The resolution and colour profile of the capture in `bundle`, for a file
/// of its edited pixels. Reads the bundle, so off the main thread.
pub fn file_meta(bundle: &Path) -> ImageMeta {
    let info = crate::screenshot_output::CaptureInfo::load(bundle);
    crate::screenshot_output::pixel_meta(Some(bundle), &info)
}

/// Writes `image` as the capture's edit (`edited.png`), with its resolution
/// and profile and the marker that tells it from an edit drawn before
/// redactions followed the text under them. Whole or not at all: a reader
/// never sees half a file.
pub fn write_edit(image: &RgbaImage, bundle: &Path) -> Result<PathBuf, String> {
    write_edit_marked(
        image,
        bundle,
        super::stale_edit::mark,
        project_digest(bundle).as_deref(),
        None,
        false,
    )
}

pub fn write_edit_from(
    image: &RgbaImage,
    bundle: &Path,
    drawn_from: Option<&str>,
) -> Result<PathBuf, String> {
    write_edit_marked(image, bundle, super::stale_edit::mark, drawn_from, None, true)
}

/// [`write_edit`] for an edit drawn again from its project rather than made
/// by a person (see `stale_edit::drawn_again`).
pub fn write_redrawn_edit(image: &RgbaImage, bundle: &Path) -> Result<PathBuf, String> {
    write_redrawn_edit_from(image, bundle, project_digest(bundle).as_deref())
}

pub fn write_redrawn_edit_from(
    image: &RgbaImage,
    bundle: &Path,
    drawn_from: Option<&str>,
) -> Result<PathBuf, String> {
    write_edit_marked(
        image,
        bundle,
        super::stale_edit::mark_redrawn,
        drawn_from,
        None,
        false,
    )
}

/// [`write_redrawn_edit_from`] for a redraw that began at `generation`
/// (`stale_edit::generation`): an edit replaced since keeps its mark.
pub fn write_redrawn_edit_since(
    image: &RgbaImage,
    bundle: &Path,
    drawn_from: Option<&str>,
    generation: u64,
) -> Result<PathBuf, String> {
    write_edit_marked(
        image,
        bundle,
        super::stale_edit::mark_redrawn,
        drawn_from,
        Some(generation),
        true,
    )
}

/// The project file an edit is drawn from, by content: kept in the edit so
/// a project changed after it was drawn is told apart from it.
pub fn project_digest(bundle: &Path) -> Option<String> {
    let bytes = std::fs::read(bundle.join("project-config.json")).ok()?;
    Some(digest(&bytes))
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

pub(crate) struct InterruptedProject {
    pub(crate) expected: Option<String>,
}

enum RenderProject {
    Current,
    NewerEdit,
    Replaced,
}

fn same_project(bundle: &Path, drawn_from: Option<&str>) -> bool {
    match drawn_from {
        Some(digest) => project_digest(bundle).as_deref() == Some(digest),
        None => !super::stale_edit::project_appeared(bundle),
    }
}

fn write_edit_marked(
    image: &RgbaImage,
    bundle: &Path,
    mark: fn(Vec<u8>) -> Vec<u8>,
    drawn_from: Option<&str>,
    since: Option<u64>,
    check_project: bool,
) -> Result<PathBuf, String> {
    let (width, height) = image.dimensions();
    let png = crate::screenshot_export::encode_rgba_png(image.as_raw(), width, height)?;
    let png = mark(image_meta::tag_png(png, &file_meta(bundle)));
    let png = super::stale_edit::with_project(png, drawn_from);
    let path = edited_path(bundle);
    // Each writer its own part file, so two writes never share one.
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let write = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let part = bundle.join(format!(".edited.png.{}-{write}.part", std::process::id()));
    std::fs::write(&part, png)
        .and_then(|()| {
            if check_project && !same_project(bundle, drawn_from) {
                return Err(std::io::Error::other("The screenshot project changed"));
            }
            std::fs::rename(&part, &path)
        })
        .map_err(|error| {
            let _ = std::fs::remove_file(&part);
            error.to_string()
        })?;
    match since {
        Some(generation) => super::stale_edit::clear_superseded_since(bundle, generation),
        None => super::stale_edit::clear_superseded(bundle),
    }
    Ok(path)
}

fn write_export_image(
    bundle: &Path,
    image: &RgbaImage,
    format: SaveFormat,
    path: &Path,
) -> Result<(), String> {
    let bytes = encode_image(image, format, &file_meta(bundle))?;
    crate::library::check_screenshot_destination(bundle, path)
        .map_err(|error| error.to_string())?;
    std::fs::write(path, bytes).map_err(|error| error.to_string())
}

pub fn write_image(
    image: &RgbaImage,
    format: SaveFormat,
    path: &Path,
    meta: &ImageMeta,
) -> Result<(), String> {
    let bytes = encode_image(image, format, meta)?;
    std::fs::write(path, bytes).map_err(|error| error.to_string())
}

fn encode_image(
    image: &RgbaImage,
    format: SaveFormat,
    meta: &ImageMeta,
) -> Result<Vec<u8>, String> {
    let bytes = match format {
        SaveFormat::Png => {
            let (width, height) = image.dimensions();
            let png = crate::screenshot_export::encode_rgba_png(image.as_raw(), width, height)?;
            image_meta::tag_png(png, meta)
        }
        SaveFormat::Jpeg => {
            let mut bytes = Vec::new();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 92);
            if cap_gpui_kernels::screenshot::is_opaque(image) {
                encoder.encode_image(image)
            } else {
                encoder.encode_image(&flatten_onto_white(image))
            }
            .map_err(|error| error.to_string())?;
            image_meta::tag_jpeg(bytes, meta)
        }
        SaveFormat::WebP => {
            let mut bytes = Vec::new();
            image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
                .encode(image.as_raw(), image.width(), image.height(), image::ExtendedColorType::Rgba8)
                .map_err(|error| error.to_string())?;
            image_meta::tag_webp(bytes, meta)
        }
        SaveFormat::Heic => return encode_heic(image, meta),
        SaveFormat::Project => return Err("A project is not an image".into()),
    };
    Ok(bytes)
}

/// HEIC through the system's own encoder (`sips`), from a PNG.
#[cfg(target_os = "macos")]
fn encode_heic(image: &RgbaImage, meta: &ImageMeta) -> Result<Vec<u8>, String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let png = dir.path().join("image.png");
    let heic = dir.path().join("image.heic");
    write_image(image, SaveFormat::Png, &png, meta)?;
    let status = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "heic"])
        .arg(&png)
        .arg("--out")
        .arg(&heic)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err("HEIC encoding failed".into());
    }
    let bytes = std::fs::read(heic).map_err(|error| error.to_string())?;
    if bytes.is_empty() {
        return Err("HEIC encoding failed".into());
    }
    Ok(bytes)
}

#[cfg(not(target_os = "macos"))]
fn encode_heic(_image: &RgbaImage, _meta: &ImageMeta) -> Result<Vec<u8>, String> {
    Err("HEIC is only available on macOS".into())
}

/// A project copy that failed. `kept_at`: where the project it was
/// replacing was left when it could not be put back.
#[derive(Debug)]
pub struct CopyFailed {
    error: String,
    kept_at: Option<PathBuf>,
}

impl From<String> for CopyFailed {
    fn from(error: String) -> Self {
        Self {
            error,
            kept_at: None,
        }
    }
}

enum ProjectDest {
    At(PathBuf),
    Ask(String),
    Beside(String),
}

/// Copies the capture to `dest` with `project`, `canvas` and their rendered
/// `edit` as the copy's settings and finished image. Built beside `dest` and
/// moved into place whole, so a copy that fails leaves what was at `dest` as
/// it was.
pub fn copy_bundle(
    bundle: &Path,
    dest: &Path,
    project: &cap_project::ProjectConfiguration,
    canvas: &super::model::CanvasEdit,
    edit: &RgbaImage,
) -> Result<(), CopyFailed> {
    if dest.starts_with(bundle) {
        return Err(String::from("Cannot save a project inside itself").into());
    }
    let staging = sibling(dest, "saving");
    // A folder left by an earlier process with the same id is never merged into.
    let _ = std::fs::remove_dir_all(&staging);
    let built = std::fs::create_dir(&staging)
        .and_then(|()| copy_dir(bundle, &staging))
        .and_then(|()| canvas.save(&staging))
        .map_err(|error| error.to_string())
        .and_then(|()| {
            relinked(project, bundle, dest)
                .write(&staging)
                .map_err(|error| error.to_string())
        })
        .and_then(|()| write_edit(edit, &staging).map(|_| ()))
        .map_err(CopyFailed::from)
        .and_then(|()| replace_with(&staging, dest, rename));
    if built.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    built
}

/// A hidden name beside `dest`, unique to this process and call. It stays
/// within the 255-byte name limit however long `dest`'s name is.
fn sibling(dest: &Path, purpose: &str) -> PathBuf {
    const NAME_MAX: usize = 255;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let suffix = format!(".{purpose}-{}-{next}", std::process::id());
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    let mut end = name.len().min(NAME_MAX.saturating_sub(1 + suffix.len()));
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    dest.with_file_name(format!(".{}{suffix}", &name[..end]))
}

/// Moves `staging` to `dest`. Whatever was at `dest` is set aside first and
/// put back if the move fails; if it cannot be, the error says where it is.
fn replace_with(
    staging: &Path,
    dest: &Path,
    rename: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), CopyFailed> {
    if std::fs::symlink_metadata(dest).is_err() {
        return rename(staging, dest).map_err(|error| error.to_string().into());
    }
    let aside = sibling(dest, "replaced");
    rename(dest, &aside).map_err(|error| CopyFailed::from(error.to_string()))?;
    if let Err(error) = rename(staging, dest) {
        return Err(match rename(&aside, dest) {
            Ok(()) => error.to_string().into(),
            Err(restore) => CopyFailed {
                error: format!("{error}; putting the previous project back failed: {restore}"),
                kept_at: Some(aside),
            },
        });
    }
    let _ = if aside.is_dir() {
        std::fs::remove_dir_all(&aside)
    } else {
        std::fs::remove_file(&aside)
    };
    Ok(())
}

/// On Windows a folder just written can be held for a moment by a virus
/// scanner or the indexer, which refuses the rename; a few short retries.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut attempt = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(error)
                if cfg!(windows)
                    && error.kind() == std::io::ErrorKind::PermissionDenied
                    && attempt < 5 =>
            {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(50 * attempt));
            }
            result => return result,
        }
    }
}

/// A background image inside the bundle (the Blurred tool's own screenshot)
/// must point at the copy, or deleting the original breaks it.
fn relinked(
    project: &cap_project::ProjectConfiguration,
    bundle: &Path,
    dest: &Path,
) -> cap_project::ProjectConfiguration {
    let mut config = project.clone();
    if let cap_project::BackgroundSource::Image { path: Some(path) } = &config.background.source
        && let Ok(inner) = Path::new(path).strip_prefix(bundle)
    {
        config.background.source = cap_project::BackgroundSource::Image {
            path: Some(dest.join(inner).to_string_lossy().into_owned()),
        };
    }
    config
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

pub async fn pick_color(start: [u8; 3], executor: gpui::BackgroundExecutor) -> Option<[u8; 3]> {
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "choose color default color {{{}, {}, {}}}",
            u32::from(start[0]) * 257,
            u32::from(start[1]) * 257,
            u32::from(start[2]) * 257
        );
        let output = executor
            .spawn(async move {
                std::process::Command::new("/usr/bin/osascript")
                    .args(["-e", &script])
                    .output()
            })
            .await
            .ok()?;
        if !output.status.success() {
            return None;
        }
        parse_apple_color(&String::from_utf8_lossy(&output.stdout))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (start, executor);
        None
    }
}

pub fn parse_apple_color(text: &str) -> Option<[u8; 3]> {
    let values: Vec<u32> = text
        .trim()
        .split(',')
        .map(|part| part.trim().parse::<u32>().ok())
        .collect::<Option<_>>()?;
    match values.as_slice() {
        [r, g, b] => Some([r, g, b].map(|c| ((*c).min(65535) / 257) as u8)),
        _ => None,
    }
}

impl ScreenshotEditorWindow {
    fn has_redactions(&self) -> bool {
        self.project
            .annotations
            .iter()
            .any(|annotation| annotation.annotation_type == cap_project::AnnotationType::Mask)
    }

    pub(super) fn output_name(&self) -> String {
        self.bundle
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("Screenshot")
            .to_string()
    }

    pub(crate) fn with_output_image(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, RgbaImage, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.render_output_image(false, window, cx, then, |_, _, _| {});
    }

    /// [`Self::with_output_image`], with `failed` run when the render fails.
    /// Writes waiting on the output start once it is free again.
    /// `during_export`: a write of `edited.png` renders while an export or
    /// upload runs (the upload itself may be waiting on that write).
    fn render_output_image(
        &mut self,
        during_export: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, RgbaImage, &mut Window, &mut Context<Self>) + 'static,
        failed: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.canvas.output.busy || (self.exporting && !during_export) {
            return;
        }
        if self.project_unavailable() && !self.canvas.output.writing {
            self.toast_error(tr::screenshot_editor::project_lost(), window, cx);
            failed(self, window, cx);
            return;
        }
        let Some(export_tx) = self.export_tx.clone() else {
            return;
        };
        if !during_export {
            self.commit_open_edits(window, cx);
        }
        self.canvas.output.busy = true;
        cx.notify();
        let config = self.project.clone();
        cx.spawn_in(window, async move |this, cx| {
            let image = render_output(export_tx, config, cx).await;
            this.update_in(cx, |this, window, cx| {
                this.canvas.output.busy = false;
                match image {
                    Ok(image) => then(this, image, window, cx),
                    Err(error) => {
                        tracing::error!("rendering the screenshot failed: {error}");
                        if let Some(native) = super::window::fade_handle(window) {
                            native.set(1.);
                        }
                        this.toast_error(error, window, cx);
                        failed(this, window, cx);
                    }
                }
                this.drain_queued_writes(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `action` now, or once the running export or upload ends.
    pub(crate) fn after_export(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.exporting {
            self.canvas.output.after_export.push_back(Box::new(action));
        } else {
            action(self, window, cx);
        }
    }

    /// An export or upload ended: what waited on it runs, one at a time.
    pub(crate) fn run_after_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while !self.exporting
            && let Some(action) = self.canvas.output.after_export.pop_front()
        {
            action(self, window, cx);
        }
    }

    /// The writes asked for while the output was taken, as one write of the
    /// edit as it is now; each asker's follow-up runs once it is on disk.
    /// A Save As Project that waited starts first, once no other copy runs.
    pub(crate) fn drain_queued_writes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.output.busy || self.canvas.reloading {
            return;
        }
        self.resume_image_copy(window, cx);
        if self.canvas.output.projects_running == 0
            && let Some(dest) = self.canvas.output.queued_projects.pop_front()
        {
            self.save_project(dest, window, cx);
        }
        let output = &self.canvas.output;
        if output.writing || output.busy {
            return;
        }
        let mut in_place = std::mem::take(&mut self.canvas.output.queued_in_place);
        if !in_place.is_empty() && self.requires_editor_save() {
            for done in in_place.drain(..) {
                let _ = done.send(false);
            }
        }
        let queued = std::mem::take(&mut self.canvas.output.queued_writes);
        if queued.is_empty() && in_place.is_empty() {
            return;
        }
        let hide = queued.iter().any(|write| write.hide);
        let recover = queued.iter().any(|write| write.recover);
        self.start_edit_write(hide, recover, window, cx, move |this, path, window, cx| {
            for done in in_place {
                let _ = done.send(true);
            }
            for write in queued {
                (write.then)(this, path.clone(), window, cx);
            }
        });
    }


    /// Done / ⌘S: the edit goes into the capture's own bundle (it stays the
    /// editable project), the card is told, and the window closes in the
    /// click's frame. Nothing goes to the export location.
    pub(crate) fn save_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let recover = self.canvas.output.project_unavailable && self.canvas_has_changes();
        self.save_before_close(recover, window, cx);
    }

    fn save_before_close(&mut self, recover: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.output.closing = true;
        self.start_edit_write(true, recover, window, cx, |this, _, window, cx| {
            // An export still running finishes before the window goes.
            this.after_export(window, cx, |this, window, cx| {
                this.close_after_copies(window, cx)
            });
        });
    }

    fn project_needs_output(&self) -> bool {
        let pending = self.pending_save();
        let pending = pending.borrow();
        pending.interrupted.is_some()
            || pending.has_pending_write()
            || (self.written_edit.is_none() && pending.written.is_some())
    }

    fn requires_editor_save(&self) -> bool {
        self.project_unavailable() || super::stale_edit::needs_editor_save(&self.bundle)
    }

    pub(crate) fn edits_on_disk(&self) -> bool {
        if self.canvas.reloading
            || self.write_pending()
            || self.requires_editor_save()
            || self.project_needs_output()
        {
            return false;
        }
        if edited_image(&self.bundle).is_none() {
            return !self.canvas_has_changes()
                && !super::stale_edit::needs_canvas_output(&self.bundle);
        }
        let edit = edit_key(
            &self.project,
            self.canvas.info.as_ref().map(|info| &info.edit),
        );
        edit.is_some() && edit == self.written_edit
    }

    /// A card about to hand the capture on (Get link, Copy, Save, a drag):
    /// the edits on screen go into the capture as Done writes them, and the
    /// editor stays open. `true` once they are on disk or when there is
    /// nothing to write; `false` while a render or export holds the output.
    pub(crate) fn save_edits_in_place(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> tokio::sync::oneshot::Receiver<bool> {
        let (done, written) = tokio::sync::oneshot::channel();
        if self.edits_on_disk() {
            let _ = done.send(true);
        } else if self.export_tx.is_some()
            && !self.requires_editor_save()
            && (self.canvas.reloading || self.write_pending() || self.canvas_source_loaded())
        {
            let output = &mut self.canvas.output;
            if output.writing || output.busy || self.canvas.reloading {
                output.queued_in_place.push(done);
            } else {
                self.commit_edit(false, window, cx, move |_, _, _, _| {
                    let _ = done.send(true);
                });
            }
        } else {
            let _ = done.send(false);
        }
        written
    }

    /// `closing`: the window fades out as the save starts (Done, Pin).
    fn commit_edit(
        &mut self,
        closing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.write_edit(closing, window, cx, then);
    }

    /// An image written from the editor shows exactly what the project file
    /// holds: an annotation still being dragged out (a redaction whose
    /// release never arrived) is committed and saved first.
    pub(crate) fn commit_open_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_annotation_history_edit(window, cx);
        self.pending_save().borrow_mut().flush();
    }

    fn canvas_source_loaded(&self) -> bool {
        let reverting = self.canvas.output.retry_canvas
            || self.canvas.output.failed_edit.is_some()
            || self
                .canvas
                .opened
                .as_ref()
                .is_some_and(|(_, edit)| !super::stale_edit::canvas_baseline(edit));
        super::stale_edit::editor_source_matches(
            &self.bundle,
            self.canvas.info.as_ref().map(|info| &info.edit),
            reverting,
        )
    }

    fn prepare_edit_write(
        &mut self,
        recover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let recover = recover && self.canvas.output.project_unavailable && self.canvas_has_changes();
        if !self.canvas_source_loaded()
            || self.pending_save().borrow().project_appeared()
            || (self.canvas.output.project_unavailable && !recover)
        {
            return false;
        }
        self.finish_annotation_history_edit(window, cx);
        let pending = self.pending_save();
        let mut pending = pending.borrow_mut();
        if recover {
            return pending.replace_project(&self.project);
        }
        if pending.interrupted.is_some()
            || self.canvas.output.retry_canvas
            || super::stale_edit::needs_editor_save(&self.bundle)
        {
            return pending.save_now(&self.project);
        }
        pending.flush();
        !pending.has_pending_write() && !pending.project_appeared()
    }

    /// Writes the edit into the bundle as Done does (the card is told) and
    /// then runs `then` with its path. `hide` hides the window meanwhile, for
    /// callers that close it.
    pub(crate) fn write_edit(
        &mut self,
        hide: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.start_edit_write(hide, false, window, cx, then);
    }

    fn start_edit_write(
        &mut self,
        hide: bool,
        recover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.export_tx.is_none() {
            return;
        }
        if hide && let Some(native) = super::window::fade_handle(window) {
            native.set(0.);
        }
        // Behind another write, a render, or a canvas reload (whose new
        // renderer is the one to draw the edit). An export or upload does not
        // hold it up: an upload may itself be waiting for this write.
        if self.canvas.output.writing || self.canvas.output.busy || self.canvas.reloading {
            self.canvas.output.queued_writes.push(QueuedWrite {
                hide,
                recover,
                then: Box::new(then),
            });
            return;
        }
        if !self.prepare_edit_write(recover, window, cx) {
            if hide && let Some(native) = super::window::fade_handle(window) {
                native.set(1.);
            }
            self.canvas.output.closing = false;
            self.toast_error(tr::screenshot_canvas::save::failed(), window, cx);
            return;
        }
        let bundle = self.bundle.clone();
        let canvas = self.canvas.info.as_ref().map(|info| &info.edit);
        let edit = edit_key(&self.project, canvas);
        let attempted_canvas = canvas.and_then(super::stale_edit::canvas_source);
        // The project just written above is the one this render draws.
        let drawn_from = project_digest(&bundle);
        let previous = self.pending_save().borrow().written.clone();
        let failed_from = (drawn_from.clone(), previous.clone());
        self.canvas.output.writing = true;
        self.render_output_image(true, window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let source = bundle.clone();
                let expected = drawn_from.clone();
                let written = cx
                    .background_executor()
                    .spawn(async move { write_edit_from(&image, &source, drawn_from.as_deref()) })
                    .await;
                this.update_in(cx, |this, window, cx| {
                    this.canvas.output.writing = false;
                    match this.render_project(expected.as_deref(), previous.as_deref()) {
                        RenderProject::Current => {}
                        RenderProject::NewerEdit => {
                            this.canvas.output.queued_writes.push(QueuedWrite {
                                hide,
                                recover: false,
                                then: Box::new(then),
                            });
                            this.drain_queued_writes(window, cx);
                            return;
                        }
                        RenderProject::Replaced => {
                            if written.is_ok() {
                                super::stale_edit::supersede_attempt(&bundle, false, attempted_canvas);
                            }
                            this.project_replaced(expected, window, cx);
                            this.drain_queued_writes(window, cx);
                            return;
                        }
                    }
                    match written {
                        Ok(path) => {
                            this.canvas.output.project_unavailable = false;
                            this.canvas.output.failed_edit = None;
                            this.canvas.output.retry_canvas = false;
                            this.written_edit = edit;
                            // A new edit is saved: what the notice warned
                            // about is in the capture again.
                            if this.notice.take().is_some() {
                                cx.notify();
                            }
                            if let (Some(hook), Some(original)) = (
                                card_hook(cx),
                                crate::screenshot_editor::bundle_image_path(&bundle),
                            ) {
                                hook(&original, &path, cx);
                            }
                            then(this, path, window, cx);
                        }
                        Err(error) => {
                            tracing::error!("saving the edited screenshot failed: {error}");
                            if hide && let Some(native) = super::window::fade_handle(window) {
                                native.set(1.);
                            }
                            this.toast_error(tr::screenshot_canvas::save::failed(), window, cx);
                            this.edit_write_failed(edit, attempted_canvas, window, cx);
                        }
                    }
                    this.drain_queued_writes(window, cx);
                })
                .ok();
            })
            .detach();
        }, move |this, window, cx| {
            this.canvas.output.writing = false;
            match this.render_project(failed_from.0.as_deref(), failed_from.1.as_deref()) {
                RenderProject::Replaced => this.project_replaced(failed_from.0, window, cx),
                _ => this.edit_write_failed(edit, attempted_canvas, window, cx),
            }
        });
    }

    fn render_project(&self, expected: Option<&str>, previous: Option<&str>) -> RenderProject {
        let pending = self.pending_save();
        let pending = pending.borrow();
        let current = project_digest(&self.bundle);
        let saved = pending.written.as_deref();
        let autosaved = saved != previous;
        if pending.project_appeared() || (autosaved && saved != current.as_deref()) {
            return RenderProject::Replaced;
        }
        if current.as_deref() == expected {
            RenderProject::Current
        } else if autosaved {
            RenderProject::NewerEdit
        } else {
            RenderProject::Replaced
        }
    }

    fn project_replaced(
        &mut self,
        expected: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(native) = super::window::fade_handle(window) {
            native.set(1.);
        }
        self.canvas.output.closing = false;
        self.canvas.output.close_task = None;
        {
            let pending = self.pending_save();
            let mut pending = pending.borrow_mut();
            pending.discard();
            pending.interrupted = Some(InterruptedProject {
                expected: pending.written.clone().or(expected),
            });
        }
        self.toast_error(tr::screenshot_editor::project_lost(), window, cx);
    }

    /// A write of the edit failed (its render or the file). The error toast
    /// is already up; a close waiting on the write still happens once the
    /// toast has been seen, so a render that cannot succeed never keeps the
    /// window open.
    fn edit_write_failed(
        &mut self,
        edit: Option<u64>,
        attempted_canvas: Option<super::stale_edit::CanvasSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The edit on screen is not on disk: the older `edited.png` must not
        // stand for it once this window is gone.
        // The project the editor shows goes to disk now, so a redraw of the
        // older edit draws what failed to save; when it cannot, no redraw
        // is drawn from the older project on disk.
        let project = self.project.clone();
        let project_saved = self.pending_save().borrow_mut().save_now(&project);
        let marked = (edit.is_some()
            && edit == self.written_edit
            && edited_image(&self.bundle).is_some())
            || super::stale_edit::supersede_attempt(&self.bundle, project_saved, attempted_canvas);
        let output = &mut self.canvas.output;
        // A revert removes the sidecar. Once the window closes, a lost sidecar
        // and an intentional revert cannot be distinguished.
        let persisted = marked && project_saved;
        output.retry_canvas = (!persisted || attempted_canvas.is_none())
            && super::stale_edit::needs_editor_save(&self.bundle);
        if output.retry_canvas || !persisted {
            // The older edit could not be marked on disk, or the edit on
            // screen is only on screen: the window stays open with it, and a
            // close tries the save again instead of closing on it.
            output.failed_edit = None;
            output.close_task = None;
            output.closing = false;
            return;
        }
        output.failed_edit = edit;
        // A newer write is queued behind this one: it reports for itself.
        if !output.queued_writes.is_empty()
            || output.close_task.is_some()
            || !std::mem::take(&mut output.closing)
        {
            return;
        }
        output.close_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(crate::screenshot_editor::TOAST_DURATION)
                .await;
            this.update_in(cx, |this, window, cx| {
                // This timer is done: a later failed save may set its own.
                if let Some(task) = this.canvas.output.close_task.take() {
                    task.detach();
                }
                // An export still running finishes first, as it does for Done.
                // Checked when the close runs: an edit made while the error
                // showed or the export ran (one still being drawn too) is
                // saved first; with none, the window just closes.
                this.after_export(window, cx, |this, window, cx| {
                    this.close_saving_edits(window, cx)
                });
            })
            .ok();
        }));
    }

    pub(crate) fn commit_save_as_menu(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(format) = SaveFormat::all().get(index).copied() else {
            return;
        };
        if window.modifiers().alt {
            self.save_as_quick(format, window, cx);
        } else {
            self.save_as(format, window, cx);
        }
    }

    /// Save as… (button, ⇧⌘S, or ⌘S without Done). On macOS the save sheet
    /// carries the format; ⌥ skips it and saves a PNG beside the others.
    pub(crate) fn open_save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            if window.modifiers().alt {
                self.save_as_quick(SaveFormat::Png, window, cx);
            } else {
                self.open_save_sheet(window, cx);
            }
        }
        #[cfg(target_os = "linux")]
        {
            if window.modifiers().alt {
                self.save_as_quick(SaveFormat::Png, window, cx);
            } else {
                self.open_save_dialog(window, cx);
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        self.toggle_canvas_menu(super::CanvasMenu::SaveAs, super::CanvasAnchor::SaveAs, window, cx);
    }

    #[cfg(target_os = "linux")]
    fn open_save_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.output.prompt_open {
            return;
        }
        self.canvas.menu = None;
        let formats: Vec<(&'static str, String)> = SaveFormat::all()
            .into_iter()
            .map(|format| (format.extension(), format.sheet_label()))
            .collect();
        let name = self.output_name();
        self.canvas.output.prompt_open = true;
        cx.spawn_in(window, async move |this, cx| {
            let answer = crate::platform::save_file_panel_with_format_async(
                &name,
                Some(default_save_dir()),
                tr::screenshot_canvas::save::format_label(),
                &formats,
                SaveFormat::Png.extension(),
                cx,
            )
            .await;
            this.update_in(cx, |this, window, cx| {
                this.canvas.output.prompt_open = false;
                if let Some((chosen, picked)) = answer {
                    let (format, dest) = dialog_destination(&chosen, picked.as_deref());
                    this.save_to(format, dest, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    #[cfg(target_os = "macos")]
    fn open_save_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.output.prompt_open {
            return;
        }
        let Some(ns) = crate::platform::ns_window(window) else {
            return;
        };
        self.canvas.menu = None;
        let formats = SaveFormat::all();
        let labels: Vec<String> = formats.iter().map(|format| format.sheet_label()).collect();
        let selected = formats.iter().position(|format| *format == SaveFormat::Png).unwrap_or(0);
        let Some(answer) = super::share_mac::begin_save_sheet(
            &ns,
            &self.output_name(),
            &default_save_dir(),
            &labels,
            Some(0),
            selected,
            tr::screenshot_canvas::save::format_label(),
            tr::screenshot_canvas::save::format_help(),
        ) else {
            return;
        };
        self.canvas.output.prompt_open = true;
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await.ok().flatten();
            this.update_in(cx, |this, window, cx| {
                this.canvas.output.prompt_open = false;
                if let Some((chosen, index)) = answer
                    && let Some(format) = formats.get(index).copied()
                {
                    this.save_to(format, sheet_destination(&chosen, format), window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn save_to(&mut self, format: SaveFormat, dest: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if format == SaveFormat::Project {
            self.save_project(ProjectDest::At(dest), window, cx);
            return;
        }
        let bundle = self.bundle.clone();
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let saved = cx
                    .background_executor()
                    .spawn(async move { write_export_image(&bundle, &image, format, &dest) })
                    .await;
                this.update_in(cx, |this, window, cx| match saved {
                    Ok(()) => this.toast_success(tr::screenshot_editor::toast::saved(), window, cx),
                    Err(error) => this.toast_save_failed(error, window, cx),
                })
                .ok();
            })
            .detach();
        });
    }

    /// A copy of the project carries the edit on screen as its finished
    /// image, so what the copy hands out matches its settings.
    fn save_project(&mut self, dest: ProjectDest, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_tx.is_none() {
            self.toast_error(tr::screenshot_editor::error::renderer_not_running(), window, cx);
            return;
        }
        if self.canvas.output.busy
            || self.canvas.reloading
            || self.canvas.output.projects_running > 0
        {
            self.canvas.output.queued_projects.push_back(dest);
            return;
        }
        self.commit_open_edits(window, cx);
        let bundle = self.bundle.clone();
        let project = self.project.clone();
        // Read with the project: a crop or turn while the copy renders
        // rewrites the bundle's canvas file.
        let canvas = super::model::CanvasEdit::load(&bundle);
        let redactions = self.has_redactions();
        let then = move |_: &mut Self,
                         image: RgbaImage,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
            cx.spawn_in(window, async move |this, cx| {
                let copied = {
                    let cx = &mut *cx;
                    async move {
                        if redactions && !confirm_editable_redactions() {
                            return None;
                        }
                        let dest = match dest {
                            ProjectDest::At(dest) => dest,
                            ProjectDest::Ask(name) => {
                                let dest = crate::platform::save_file_panel_async(
                                    &format!("{name}.cap"),
                                    &["cap"],
                                    cx,
                                )
                                .await?;
                                if dest.extension().is_some_and(|ext| ext == "cap") {
                                    dest
                                } else {
                                    dest.with_extension("cap")
                                }
                            }
                            ProjectDest::Beside(name) => unique_path(
                                &default_save_dir(),
                                &name,
                                SaveFormat::Project.extension(),
                            ),
                        };
                        let copied =
                            cx.background_executor()
                                .spawn(async move {
                                    copy_bundle(&bundle, &dest, &project, &canvas, &image)
                                })
                                .await;
                        Some(copied)
                    }
                    .await
                };
                this.update_in(cx, |this, window, cx| {
                    match copied {
                        Some(Ok(())) => {
                            this.toast_success(tr::screenshot_editor::toast::saved(), window, cx)
                        }
                        Some(Err(failed)) => this.toast_copy_failed(failed, window, cx),
                        None => {}
                    }
                    this.project_copy_ended(window, cx);
                })
                .ok();
            })
            .detach();
        };
        self.canvas.output.projects_running += 1;
        // Like a write of `edited.png`, the copy does not wait for a running
        // export or upload.
        self.render_output_image(true, window, cx, then, |this, window, cx| {
            this.project_copy_ended(window, cx)
        });
    }

    fn project_copy_pending(&self) -> bool {
        !self.canvas.output.queued_projects.is_empty() || self.canvas.output.projects_running > 0
    }

    fn project_copy_ended(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let output = &mut self.canvas.output;
        output.projects_running = output.projects_running.saturating_sub(1);
        if !self.project_copy_pending() {
            if std::mem::take(&mut self.canvas.output.close_editor_after_project) {
                self.close_editor(window, cx);
                return;
            }
            if std::mem::take(&mut self.canvas.output.close_after_project) {
                self.close_saving_edits(window, cx);
                return;
            }
        }
        self.drain_queued_writes(window, cx);
    }

    /// Done and Pin close once every Save As Project asked for has ended.
    fn close_after_copies(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project_copy_pending() {
            self.canvas.output.close_editor_after_project = true;
            return;
        }
        self.close_editor(window, cx);
    }

    pub(crate) fn save_as(&mut self, format: SaveFormat, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.output_name();
        if format == SaveFormat::Project {
            self.save_project(ProjectDest::Ask(name), window, cx);
            return;
        }
        let bundle = self.bundle.clone();
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let saved = save_with_panel(image, format, &name, bundle, cx).await;
                this.update_in(cx, |this, window, cx| match saved {
                    Ok(true) => this.toast_success(tr::screenshot_editor::toast::saved(), window, cx),
                    Ok(false) => {}
                    Err(error) => this.toast_save_failed(error, window, cx),
                })
                .ok();
            })
            .detach();
        });
    }

    pub(crate) fn save_as_quick(&mut self, format: SaveFormat, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.output_name();
        let bundle = self.bundle.clone();
        if format == SaveFormat::Project {
            self.save_project(ProjectDest::Beside(name), window, cx);
            return;
        }
        let hook = save_hook(cx).filter(|_| format == SaveFormat::Png);
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let saved = match hook {
                    Some(hook) => match cx.update(|_, cx| hook(image, Some(bundle), cx)) {
                        Ok(task) => task.await,
                        Err(_) => return,
                    },
                    None => {
                        let dir = default_save_dir();
                        cx.background_executor()
                            .spawn(async move {
                                let path = unique_path(&dir, &name, format.extension());
                                write_export_image(&bundle, &image, format, &path)
                                    .map(|()| Some(path))
                            })
                            .await
                    }
                };
                this.update_in(cx, |this, window, cx| match saved {
                    Ok(Some(_)) => this.toast_success(tr::screenshot_editor::toast::saved(), window, cx),
                    Ok(None) => {}
                    Err(error) => this.toast_save_failed(error, window, cx),
                })
                .ok();
            })
            .detach();
        });
    }


    /// A save that failed: the raw error goes to the log, the toast says it
    /// plainly.
    fn toast_save_failed(&mut self, error: String, window: &mut Window, cx: &mut Context<Self>) {
        tracing::error!(%error, "saving the screenshot failed");
        self.toast_error(tr::screenshot_canvas::save::failed(), window, cx);
    }

    fn toast_copy_failed(
        &mut self,
        failed: CopyFailed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(kept_at) = failed.kept_at else {
            self.toast_save_failed(failed.error, window, cx);
            return;
        };
        tracing::error!(error = %failed.error, kept_at = %kept_at.display(), "saving the project copy failed");
        self.toast_error(
            tr::screenshot_canvas::save::previous_kept(kept_at.display()),
            window,
            cx,
        );
    }

    pub(crate) fn keyboard_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.copy_selected_annotation(cx) {
            let close =
                crate::screenshot_output::settings::OutputSettings::load().close_editor_after_copy;
            self.request_image_copy(close, window, cx);
        }
    }

    pub(crate) fn copy_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_image_copy(true, window, cx);
    }

    pub(crate) fn request_image_copy(
        &mut self,
        close: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas.output.close_after_copy {
            return;
        }
        self.commit_open_edits(window, cx);
        let copy = crate::screenshot_output::clipboard::reserve_copy();
        self.canvas.output.queued_copy = Some((copy, close));
        self.resume_image_copy(window, cx);
    }

    pub(crate) fn resume_image_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.reloading
            || self.canvas.output.busy
            || self.exporting
            || self.annotation_state.gesture_active()
            || self.annotation_state.editing_text()
        {
            return;
        }
        let Some((copy, close)) = self.canvas.output.queued_copy.take() else {
            return;
        };
        if self.export_tx.is_none() {
            return;
        }
        self.canvas.output.copy_succeeded = false;
        self.canvas.output.close_after_copy = close && self.canvas.crop.is_none();
        self.canvas.output.fade_done = false;
        self.export_image(ExportDestination::Clipboard(copy), window, cx);
    }

    fn start_close_fade(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(native) = super::window::fade_handle(window) else {
            self.canvas.output.fade_done = true;
            return;
        };
        self.canvas.output.fade_task = Some(cx.spawn_in(window, async move |this, cx| {
            let start = std::time::Instant::now();
            loop {
                let progress = close_fade_progress(start.elapsed().as_secs_f64());
                native.set(1. - progress);
                if progress >= CLOSE_FADE_END {
                    native.set(0.);
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(8)).await;
            }
            this.update_in(cx, |this, window, cx| {
                this.canvas.output.fade_done = true;
                this.finish_copy_close(window, cx);
            })
            .ok();
        }));
    }

    /// `export_image` finished, one way or the other.
    pub(crate) fn canvas_export_settled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closing_copy = self.canvas.output.close_after_copy;
        self.drain_queued_writes(window, cx);
        self.run_after_export(window, cx);
        if !closing_copy {
            return;
        }
        if self.canvas.output.copy_succeeded {
            if !self.canvas.output.fade_done && self.canvas.output.fade_task.is_none() {
                self.start_close_fade(window, cx);
            }
            self.finish_copy_close(window, cx);
        } else {
            self.cancel_copy_close(window);
        }
    }

    pub(crate) fn cancel_copy_close(&mut self, window: &mut Window) {
        if self.canvas.output.close_after_copy {
            self.canvas.output.close_after_copy = false;
            self.canvas.output.fade_task = None;
            if let Some(native) = super::window::fade_handle(window) {
                native.set(1.);
            }
        }
    }

    fn finish_copy_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let output = &self.canvas.output;
        if output.close_after_copy && output.fade_done && output.copy_succeeded {
            if self.exporting {
                // A Get Link upload started as the copy ended: close after it.
                self.after_export(window, cx, |this, window, cx| this.finish_copy_close(window, cx));
                return;
            }
            self.canvas.output.close_after_copy = false;
            self.canvas.output.fade_task = None;
            // Like every other close: the edit goes into `edited.png`, which
            // the card, Recent and Get link read.
            self.close_saving_edits(window, cx);
        }
    }

    pub(crate) fn upload_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.share_screenshot(window, cx);
    }

    /// Pin from the editor: saved like Done, pinned, and the editor closes.
    pub(crate) fn pin_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hook) = pin_hook(cx) else {
            return;
        };
        self.commit_edit(true, window, cx, move |this, path, window, cx| {
            hook(path, cx);
            this.after_export(window, cx, |this, window, cx| {
                this.close_after_copies(window, cx)
            });
        });
    }

    /// ⌘P: the finished image through the system print panel.
    #[cfg(target_os = "macos")]
    pub(crate) fn print_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.output_name();
        let bundle = self.bundle.clone();
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let written = cx
                    .background_executor()
                    .spawn(async move {
                        write_temp_png(&image, &bundle, &name, "print")
                    })
                    .await;
                let ns = this
                    .update_in(cx, |_, window, _| crate::platform::ns_window(window))
                    .ok()
                    .flatten();
                match (written, ns) {
                    (Ok(path), Some(ns)) => {
                        super::share_mac::print_image(&ns, &path);
                    }
                    (Err(error), _) => {
                        this.update_in(cx, |this, window, cx| this.toast_error(error, window, cx))
                            .ok();
                    }
                    _ => {}
                }
            })
            .detach();
        });
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn print_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.output_name();
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            let parent = crate::platform::LinuxFileDialogParent::from_window(window);
            let printed = crate::linux_hand_off::print_image(
                cx,
                parent,
                name,
                image::DynamicImage::ImageRgba8(image),
            );
            cx.spawn_in(window, async move |this, cx| {
                if let Err(error) = printed.await {
                    this.update_in(cx, |this, window, cx| this.toast_error(error, window, cx))
                        .ok();
                }
            })
            .detach();
        });
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub(crate) fn print_output(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    #[cfg(target_os = "macos")]
    pub(crate) fn share_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.output_name();
        let bundle = self.bundle.clone();
        let anchor = self.canvas.anchor_bounds(super::CanvasAnchor::More);
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let written = cx
                    .background_executor()
                    .spawn(async move {
                        write_temp_png(&image, &bundle, &name, "share")
                    })
                    .await;
                this.update_in(cx, |this, window, cx| match written {
                    Ok(path) => {
                        if !super::share_mac::show_share_picker(window, &path, anchor) {
                            this.toast_error("Sharing is not available".to_string(), window, cx);
                        }
                    }
                    Err(error) => this.toast_error(error, window, cx),
                })
                .ok();
            })
            .detach();
        });
    }

    /// Share is only offered on macOS (the ⋯ menu leaves it out elsewhere).
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn share_output(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}


    pub(crate) fn prepare_drag_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let revision = self.revision;
        if self
            .canvas
            .output
            .drag_file
            .as_ref()
            .is_some_and(|(at, path)| *at == revision && path.exists())
            || self.canvas.output.busy
        {
            return;
        }
        let name = self.output_name();
        let bundle = self.bundle.clone();
        self.with_output_image(window, cx, move |this, image, window, cx| {
            this.canvas.output.drag_task = Some(cx.spawn_in(window, async move |this, cx| {
                let written = cx
                    .background_executor()
                    .spawn(async move {
                        write_temp_png(&image, &bundle, &name, "drag")
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if let Ok(path) = written {
                        this.canvas.output.drag_file = Some((revision, path));
                        cx.notify();
                    }
                })
                .ok();
            }));
        });
    }

    pub(crate) fn drag_file_ready(&self) -> bool {
        self.canvas
            .output
            .drag_file
            .as_ref()
            .is_some_and(|(at, _)| *at == self.revision)
    }

    pub(crate) fn start_drag_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready = self
            .canvas
            .output
            .drag_file
            .as_ref()
            .filter(|(at, path)| *at == self.revision && path.exists())
            .map(|(_, path)| path.clone());
        match ready {
            Some(path) => {
                #[cfg(target_os = "macos")]
                let started = crate::platform::ns_window(window)
                    .is_some_and(|ns| super::share_mac::begin_image_drag(&ns, &path));
                #[cfg(not(target_os = "macos"))]
                let started = crate::platform::begin_file_drag(window, &path);
                if !started {
                    tracing::warn!("the drag-out session did not start");
                }
            }
            None => self.prepare_drag_file(window, cx),
        }
    }


    pub(crate) fn escape_to_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.menu.is_some() || self.canvas.menu.is_some() {
            return false;
        }
        // An in-canvas colour pick takes Esc first: it cancels the pick.
        if self.tool_picking() {
            return false;
        }
        if self.active_popover.is_some() || self.tool_popover_open() {
            self.active_popover = None;
            self.dismiss_tool_popover(cx);
            cx.notify();
            return true;
        }
        if self.selected_annotation.take().is_some()
            || self.tool != crate::screenshot_annotations::Tool::Select
        {
            self.select_tool(crate::screenshot_annotations::Tool::Select, cx);
            cx.notify();
            return true;
        }
        if self.canvas.background_open {
            self.toggle_background_panel(window, cx);
            return true;
        }
        self.close_saving_edits(window, cx);
        true
    }

    /// Esc and ⌘W never ask: edits save into the capture as Done saves
    /// them (the original stays in the bundle), then the window closes. With
    /// nothing changed, or while a render or export holds the output, it
    /// just closes; the project config is written on close either way.
    pub(crate) fn close_saving_edits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A Save As Project asked for is never dropped: the window closes
        // once it ends (`project_copy_ended`).
        if self.project_copy_pending() {
            self.canvas.output.close_after_project = true;
            return;
        }
        if self.canvas.reloading {
            // The renderer is switching to the latest crop or inset; the save
            // waits for it (`renderer_restarted`), with the window hidden.
            self.canvas.close_after_reload = true;
            if let Some(native) = super::window::fade_handle(window) {
                native.set(0.);
            }
            return;
        }
        let state = self.pending_save().borrow().project_state();
        match state {
            crate::screenshot_editor::ProjectState::Current => {}
            crate::screenshot_editor::ProjectState::Replaced => {
                self.pending_save().borrow_mut().discard();
                self.close_editor(window, cx);
                return;
            }
            crate::screenshot_editor::ProjectState::Unavailable => {
                if let Some(native) = super::window::fade_handle(window) {
                    native.set(1.);
                }
                self.toast_error(tr::screenshot_editor::project_lost(), window, cx);
                return;
            }
        }
        if self.can_save_edits_now() {
            if self.project_unavailable() {
                if let Some(native) = super::window::fade_handle(window) {
                    native.set(1.);
                }
                self.toast_error(tr::screenshot_editor::project_lost(), window, cx);
                return;
            }
            self.save_before_close(false, window, cx);
        } else {
            self.close_editor(window, cx);
        }
    }

    pub(crate) fn can_save_edits_now(&self) -> bool {
        // A render, export or write on its way does not stop the save: it
        // queues behind it (`write_edit`). A write still on its way is also
        // followed by one of the edit as it is now, so the file never ends on
        // an edit that was undone after it started.
        if self.canvas.reloading || self.export_tx.is_none() {
            return false;
        }
        let output = &self.canvas.output;
        let current = || {
            edit_key(
                &self.project,
                self.canvas.info.as_ref().map(|info| &info.edit),
            )
        };
        if output.failed_edit.is_some() && output.failed_edit == current() {
            return false;
        }
        self.canvas_has_changes()
            || self.write_pending()
            || output.retry_canvas
            || self.project_needs_output()
            || (self.written_edit.is_some() && self.written_edit != current())
            || (output.failed_edit.is_some() && super::stale_edit::needs_editor_save(&self.bundle))
    }

    /// A write of `edited.png` on its way or waiting to start.
    pub(crate) fn write_pending(&self) -> bool {
        self.canvas.output.writing
            || !self.canvas.output.queued_writes.is_empty()
            || !self.canvas.output.queued_in_place.is_empty()
    }

    /// Whether closing goes through [`Self::close_saving_edits`] rather than
    /// closing at once.
    pub(crate) fn closing_saves_edits(&self) -> bool {
        self.canvas.reloading || self.can_save_edits_now() || self.project_copy_pending()
    }
}

pub(super) async fn render_output(
    export_tx: tokio::sync::mpsc::Sender<ExportRequest>,
    config: cap_project::ProjectConfiguration,
    cx: &mut AsyncWindowContext,
) -> Result<RgbaImage, String> {
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    let request = ExportRequest::Render {
        config: config.clone(),
        reply: reply_tx,
    };
    if export_tx.send(request).await.is_err() {
        return Err(tr::screenshot_editor::error::renderer_not_running().into());
    }
    let raw = reply_rx
        .await
        .map_err(|_| tr::screenshot_editor::error::renderer_stopped().to_string())??;
    cx.background_executor()
        .spawn(async move {
            let out = crate::screenshot_export::composite(&raw, &config);
            RgbaImage::from_raw(out.width, out.height, out.rgba)
                .ok_or_else(|| "The rendered screenshot has the wrong size".to_string())
        })
        .await
}

async fn save_with_panel(
    image: RgbaImage,
    format: SaveFormat,
    name: &str,
    bundle: PathBuf,
    cx: &mut AsyncWindowContext,
) -> Result<bool, String> {
    let extension = format.extension();
    let Some(dest) =
        crate::platform::save_file_panel_async(&format!("{name}.{extension}"), &[extension], cx).await
    else {
        return Ok(false);
    };
    cx.background_executor()
        .spawn(async move { write_export_image(&bundle, &image, format, &dest) })
        .await
        .map(|()| true)
}

/// Each capture writes into its own folder, so two captures with the same
/// name never share a file; the file keeps the capture's name, which is what
/// a drop or a share shows.
#[cfg(not(target_os = "linux"))]
fn write_temp_png(
    image: &RgbaImage,
    bundle: &Path,
    name: &str,
    purpose: &str,
) -> Result<PathBuf, String> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bundle.hash(&mut hasher);
    let dir = temp_png_root()
        .join(purpose)
        .join(format!("{:016x}", hasher.finish()));
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let meta = file_meta(bundle);
    let safe: String = name
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':') { '-' } else { c })
        .collect();
    let path = dir.join(format!("{safe}.png"));
    write_image(image, SaveFormat::Png, &path, &meta)?;
    Ok(path)
}

#[cfg(not(target_os = "linux"))]
fn temp_png_root() -> PathBuf {
    std::env::temp_dir().join("cap-screenshot-output")
}

/// Windows never clears `%TEMP%`; macOS already removes files there that go
/// unused for three days, so Windows gets the same rule.
#[cfg(windows)]
const TEMP_PNG_KEEP: std::time::Duration = std::time::Duration::from_secs(3 * 24 * 60 * 60);

#[cfg(windows)]
pub(crate) fn sweep_temp_pngs() {
    sweep_temp_pngs_in(&temp_png_root(), TEMP_PNG_KEEP, 3);
}

#[cfg(windows)]
fn sweep_temp_pngs_in(dir: &Path, keep: std::time::Duration, depth: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let old = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > keep)
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() && depth > 1 => sweep_temp_pngs_in(&path, keep, depth - 1),
            Ok(kind) if kind.is_file() && old(&path) => {
                let _ = std::fs::remove_file(&path);
            }
            _ => {}
        }
    }
}

/// A newer file for the same capture and purpose replaces the one before, so
/// the small runtime folder holds one file per capture.
#[cfg(target_os = "linux")]
fn write_temp_png(
    image: &RgbaImage,
    bundle: &Path,
    name: &str,
    purpose: &str,
) -> Result<PathBuf, String> {
    let root = crate::linux_private_temp::root().map_err(|error| error.to_string())?;
    write_temp_png_in(&root, image, bundle, name, purpose)
}

#[cfg(target_os = "linux")]
fn write_temp_png_in(
    root: &Path,
    image: &RgbaImage,
    bundle: &Path,
    name: &str,
    purpose: &str,
) -> Result<PathBuf, String> {
    use std::io::Write as _;
    static WRITTEN: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<(PathBuf, String), PathBuf>>,
    > = std::sync::LazyLock::new(Default::default);
    let meta = file_meta(bundle);
    let (width, height) = image.dimensions();
    let png = crate::screenshot_export::encode_rgba_png(image.as_raw(), width, height)?;
    let bytes = image_meta::tag_png(png, &meta);
    let safe: String = name
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':') { '-' } else { c })
        .collect();
    let (path, mut file) = crate::linux_private_temp::create_file_in(root, &format!("{safe}.png"))
        .map_err(|error| error.to_string())?;
    if let Err(error) = file.write_all(&bytes) {
        crate::linux_private_temp::remove(&path);
        return Err(error.to_string());
    }
    let earlier = WRITTEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert((bundle.to_path_buf(), purpose.to_string()), path.clone());
    if let Some(earlier) = earlier {
        crate::linux_private_temp::remove(&earlier);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_launch_sweep_removes_only_old_screenshot_temp_files() {
        let root = tempfile::tempdir().unwrap();
        let capture = root.path().join("drag").join("aaaa");
        let share = root.path().join("share").join("bbbb");
        std::fs::create_dir_all(&capture).unwrap();
        std::fs::create_dir_all(&share).unwrap();
        std::fs::create_dir_all(root.path().join("print")).unwrap();
        let old = capture.join("Old.png");
        let legacy = root.path().join("print").join("Legacy.png");
        let fresh = share.join("Fresh.png");
        for file in [&old, &legacy, &fresh] {
            std::fs::write(file, b"png").unwrap();
        }
        let long_ago =
            std::time::SystemTime::now() - TEMP_PNG_KEEP - std::time::Duration::from_secs(60);
        for file in [&old, &legacy] {
            std::fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }

        sweep_temp_pngs_in(root.path(), TEMP_PNG_KEEP, 3);

        assert!(!old.exists());
        assert!(!legacy.exists());
        assert!(fresh.exists());
        assert!(capture.exists(), "a writer may be about to use the folder");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_linux_save_dialog_answer_takes_the_picked_format() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        assert_eq!(dialog_destination(&at("Shot"), Some("jpg")), (SaveFormat::Jpeg, at("Shot.jpg")));
        assert_eq!(dialog_destination(&at("Shot.png"), Some("webp")), (SaveFormat::WebP, at("Shot.webp")));
        assert_eq!(dialog_destination(&at("Shot"), Some("cap")), (SaveFormat::Project, at("Shot.cap")));
        assert_eq!(dialog_destination(&at("Shot.jpg"), None), (SaveFormat::Jpeg, at("Shot.jpg")));
        assert_eq!(dialog_destination(&at("Shot.jpeg"), Some("jpg")), (SaveFormat::Jpeg, at("Shot.jpeg")));
        assert_eq!(dialog_destination(&at("Shot"), None), (SaveFormat::Png, at("Shot.png")));
        assert_eq!(
            dialog_destination(&at("Display 1 07.47 PM"), Some("png")),
            (SaveFormat::Png, at("Display 1 07.47 PM.png"))
        );
    }

    struct SaveShell(gpui::Entity<ScreenshotEditorWindow>);

    impl gpui::Render for SaveShell {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().size_full().child(self.0.clone())
        }
    }

    struct SaveFixture {
        editor: gpui::Entity<ScreenshotEditorWindow>,
        bundle: PathBuf,
        original: RgbaImage,
        renders: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        drawn: std::sync::Arc<std::sync::Mutex<Vec<cap_project::ProjectConfiguration>>>,
        release: flume::Sender<()>,
        _config: tokio::sync::watch::Receiver<crate::screenshot_editor::ConfigUpdate>,
        _store: tempfile::TempDir,
        /// The bundle's directory: held here, not by the window, so a test
        /// that closes the window can still read what was written into it.
        _project: tempfile::TempDir,
    }

    impl SaveFixture {
        fn renders(&self) -> usize {
            self.renders.load(std::sync::atomic::Ordering::SeqCst)
        }

        /// What a write of `project` puts in `edited.png`.
        fn expected(&self, project: &cap_project::ProjectConfiguration) -> Vec<u8> {
            let raw = crate::screenshot_export::RawFrame {
                rgba: self.original.clone().into_raw(),
                width: 200,
                height: 100,
                base_width: 200,
                base_height: 100,
            };
            crate::screenshot_export::composite(&raw, project).rgba
        }
    }

    /// An editor on a 200 x 100 capture with a renderer stand-in answering
    /// every render with the capture's pixels; with `hold_first`, the first
    /// render waits for `release`.
    fn save_fixture(
        cx: &mut gpui::TestAppContext,
        hold_first: bool,
    ) -> (SaveFixture, &mut gpui::VisualTestContext) {
        save_fixture_answering(cx, hold_first, None)
    }

    /// [`save_fixture`]; from render `fail_from` on (1 is the first), every
    /// render answers with the error a GPU readback gives when the device
    /// refused the frame.
    fn save_fixture_answering(
        cx: &mut gpui::TestAppContext,
        hold_first: bool,
        fail_from: Option<usize>,
    ) -> (SaveFixture, &mut gpui::VisualTestContext) {
        use gpui::AppContext as _;

        let store = tempfile::tempdir().unwrap();
        let store_path = store.path().join("store.json");
        std::fs::write(&store_path, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(store_path));

        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let original = RgbaImage::from_fn(200, 100, |x, y| {
            image::Rgba([(x % 256) as u8, (y * 2) as u8, ((x ^ y) % 256) as u8, 255])
        });
        original.save(bundle.join("original.png")).unwrap();
        let path = bundle.clone();
        let (shell, cx) = cx.add_window_view(move |window, cx| {
            let editor = cx.new(|cx| ScreenshotEditorWindow::new(path.clone(), window, cx));
            SaveShell(editor)
        });
        let editor = shell.read_with(cx, |shell, _| shell.0.clone());

        let (export_tx, mut export_rx) = tokio::sync::mpsc::channel::<ExportRequest>(4);
        let (release, held) = flume::bounded::<()>(1);
        let renders = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let drawn = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let pixels = original.clone().into_raw();
        let counted = renders.clone();
        let asked = drawn.clone();
        let executor = cx.executor();
        cx.executor()
            .spawn(async move {
                // Each render answers on its own, so a held one never holds
                // up the ones after it.
                while let Some(ExportRequest::Render { reply, config }) = export_rx.recv().await {
                    asked.lock().unwrap().push(config);
                    let number = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    let (held, pixels) = (held.clone(), pixels.clone());
                    executor
                        .spawn(async move {
                            if hold_first && number == 1 {
                                let _ = held.recv_async().await;
                            }
                            if fail_from.is_some_and(|first| number >= first) {
                                let _ = reply.send(Err("Failed to wait for buffer mapping".into()));
                                return;
                            }
                            let _ = reply.send(Ok(crate::screenshot_export::RawFrame {
                                rgba: pixels,
                                width: 200,
                                height: 100,
                                base_width: 200,
                                base_height: 100,
                            }));
                        })
                        .detach();
                }
            })
            .detach();

        let path = bundle.clone();
        let (config_tx, config_rx) = tokio::sync::watch::channel(crate::screenshot_editor::ConfigUpdate {
            revision: 0,
            config: cap_project::ProjectConfiguration::default(),
        });
        editor.update(cx, |editor, _| {
            editor.config_tx = Some(config_tx);
            editor.project.background.padding = 0.;
            editor.project.background.crop = None;
            editor.project.aspect_ratio = None;
            editor.image_size = Some((200, 100));
            editor.frame_size = (200., 100.);
            editor.pending_save().borrow_mut().path = Some(path);
            editor.export_tx = Some(export_tx);
        });
        let fixture = SaveFixture {
            editor,
            bundle,
            original,
            renders,
            drawn,
            release,
            _config: config_rx,
            _store: store,
            _project: project,
        };
        (fixture, cx)
    }

    fn redaction(id: &str, x: f64) -> cap_project::Annotation {
        cap_project::Annotation {
            id: id.into(),
            annotation_type: cap_project::AnnotationType::Mask,
            x,
            y: 10.,
            width: 60.,
            height: 60.,
            stroke_color: "#000000".into(),
            stroke_width: 0.,
            fill_color: "transparent".into(),
            opacity: 1.,
            rotation: 0.,
            text: None,
            mask_type: Some(cap_project::MaskType::Pixelate),
            mask_level: Some(16.),
            points: None,
            style: None,
        }
    }

    /// Where `mask` lands on the capture's own pixels: through the content
    /// rect the renderer itself draws the capture at for `project`
    /// (`ProjectUniforms`, alignment included). The same rect means the same
    /// pixels are hidden.
    fn image_rect_of(
        project: &cap_project::ProjectConfiguration,
        mask: &cap_project::Annotation,
    ) -> (f64, f64, f64, f64) {
        use cap_rendering::{ProjectUniforms, RenderOptions};
        let options = RenderOptions {
            camera_size: None,
            screen_size: cap_project::XY::new(200, 100),
            preserve_screen_alpha: true,
        };
        let (width, height) = ProjectUniforms::get_base_size(&options, project);
        let base = cap_project::XY::new(width, height);
        let offset = ProjectUniforms::display_offset(&options, project, base).coord;
        let size = ProjectUniforms::display_size(&options, project, base).coord;
        let scale = (200. / size.x, 100. / size.y);
        (
            (mask.x - offset.x) * scale.0,
            (mask.y - offset.y) * scale.1,
            mask.width * scale.0,
            mask.height * scale.1,
        )
    }

    /// The same layout drawn twice: the same rect, exactly.
    fn assert_same_pixels(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64), what: &str) {
        assert_pixels_within(a, b, 0.01, what);
    }

    /// Two layouts: the editor places the capture as the renderer does to
    /// half a frame pixel (`even_padding_places_the_image_where_the_renderer_draws_it`),
    /// so each side of the mask lands within a pixel of the capture's.
    fn assert_on_pixels(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64), what: &str) {
        assert_pixels_within(a, b, 1.1, what);
    }

    fn assert_pixels_within(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64), within: f64, what: &str) {
        let close = |x: f64, y: f64| (x - y).abs() < within;
        assert!(
            close(a.0, b.0) && close(a.1, b.1) && close(a.2, b.2) && close(a.3, b.3),
            "{what}: the mask covers {a:?} of the capture, but {b:?} before"
        );
    }

    /// A shown frame for a fixture editor (its pixels are never read).
    fn blank_frame(size: (f32, f32)) -> std::sync::Arc<gpui::RenderImage> {
        let buffer = RgbaImage::new(size.0 as u32, size.1 as u32);
        std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![image::Frame::new(buffer)]))
    }

    /// The editor showing the fixture's capture with one redaction, its frame
    /// in place (no layout edit on its way).
    fn redacted_on_screen(fixture: &SaveFixture, cx: &mut gpui::VisualTestContext) {
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("secret", 40.));
            // As a loaded capture with no alignment set has it.
            editor.canvas.panel.alignment = super::super::background::Alignment::CENTER;
            let layout = crate::screenshot_editor::laid_out((200, 100), &editor.project);
            editor.frame_size = layout.0;
            editor.previous_transform = Some(layout);
            editor.render_gate = crate::screenshot_editor::RenderInputGate::published(&mut editor.project);
            editor.history = crate::editor_edits::ProjectHistory::new(editor.project.clone());
            editor.schedule_save(window, cx);
            editor.pending_save().borrow_mut().flush();
        });
    }

    /// A background picked and, in the same tick, the edit handed out (the
    /// card's flush), copied and saved, before the renderer's frame for the
    /// new padding arrives. Every image drawn hides the same capture pixels
    /// as once the frame is in, and nothing waits on that frame.
    #[gpui::test]
    fn a_write_before_a_layout_edit_s_frame_masks_the_same_pixels(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        let before = fixture.editor.read_with(cx, |editor, _| {
            image_rect_of(&editor.project, &editor.project.annotations[0])
        });

        let heard = Rc::new(Cell::new(false));
        let flushed = heard.clone();
        let harness = fixture.bundle.join("export.png");
        let written = fixture.editor.update_in(cx, |editor, window, cx| {
            editor.pick_source(
                cap_project::BackgroundSource::Color {
                    value: [30, 120, 220],
                    alpha: 255,
                },
                None,
                window,
                cx,
            );
            assert!(editor.project.background.padding > 0., "a picked background pads the capture");
            // Pointer input, clamps and canvas edits map through the new
            // layout's frame at once, not the one still shown.
            assert_eq!(
                editor.frame_size,
                super::super::apply::frame_layout((200, 100), &editor.project).0
            );
            let written = editor.save_edits_in_place(window, cx);
            editor.write_edit(false, window, cx, move |_, _, _, _| flushed.set(true));
            editor.export_image(ExportDestination::Harness(harness.clone()), window, cx);
            written
        });
        cx.run_until_parked();

        // No frame has arrived: nothing waits for one.
        assert!(heard.get(), "the hand-out write finished without the frame");
        assert!(edited_path(&fixture.bundle).is_file());
        let mut written = written;
        assert_eq!(written.try_recv(), Ok(true), "the hand-out flush answered");
        let drawn = fixture.drawn.lock().unwrap().clone();
        assert!(drawn.len() >= 3, "{} renders", drawn.len());
        let on_disk = cap_project::ProjectConfiguration::load(&fixture.bundle).unwrap();

        fixture.editor.update_in(cx, |editor, window, cx| {
            let (frame, _) = super::super::apply::frame_layout((200, 100), &editor.project);
            let revision = editor.revision;
            editor.frame_arrived(blank_frame(frame), (frame.0 as u32, frame.1 as u32), revision, window, cx);
        });
        let after = fixture.editor.read_with(cx, |editor, _| {
            image_rect_of(&editor.project, &editor.project.annotations[0])
        });
        for (index, project) in drawn.iter().enumerate() {
            assert!(project.background.padding > 0.);
            assert_same_pixels(
                image_rect_of(project, &project.annotations[0]),
                after,
                &format!("render {}", index + 1),
            );
        }
        assert_same_pixels(
            image_rect_of(&on_disk, &on_disk.annotations[0]),
            after,
            "the project file written with the edit",
        );
        assert_on_pixels(after, before, "the frame keeps the mask on the capture");
        crate::store::set_test_tauri_store_path(None);
    }

    /// The frame's move of the annotations reaches the project file, so a
    /// reopened capture hides the same pixels.
    #[gpui::test]
    fn a_layout_edit_s_frame_saves_the_moved_mask(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                |project| {
                    project.background.padding = 20.;
                    true
                },
                window,
                cx,
            );
            let (frame, _) = super::super::apply::frame_layout((200, 100), &editor.project);
            let revision = editor.revision;
            editor.frame_arrived(blank_frame(frame), (frame.0 as u32, frame.1 as u32), revision, window, cx);
            editor.pending_save().borrow_mut().flush();
        });
        let shown = fixture.editor.read_with(cx, |editor, _| {
            image_rect_of(&editor.project, &editor.project.annotations[0])
        });
        let on_disk = cap_project::ProjectConfiguration::load(&fixture.bundle).unwrap();
        assert_same_pixels(image_rect_of(&on_disk, &on_disk.annotations[0]), shown, "the reopened project");
        crate::store::set_test_tauri_store_path(None);
    }

    /// A background picked, its frame shown, then undone: the undone project
    /// keeps the mask on the same capture pixels, both in a write asked for
    /// before the older layout's frame is back and once it is.
    #[gpui::test]
    fn undoing_a_layout_edit_keeps_the_mask_on_the_same_pixels(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        let before = fixture.editor.read_with(cx, |editor, _| {
            image_rect_of(&editor.project, &editor.project.annotations[0])
        });
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.pick_source(
                cap_project::BackgroundSource::Color {
                    value: [30, 120, 220],
                    alpha: 255,
                },
                None,
                window,
                cx,
            );
            let (frame, _) = super::super::apply::frame_layout((200, 100), &editor.project);
            let revision = editor.revision;
            editor.frame_arrived(blank_frame(frame), (frame.0 as u32, frame.1 as u32), revision, window, cx);
        });
        cx.run_until_parked();

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.undo(window, cx);
            assert_eq!(editor.project.background.padding, 0.);
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();
        let drawn = fixture.drawn.lock().unwrap().last().cloned().expect("the write rendered");
        assert_same_pixels(image_rect_of(&drawn, &drawn.annotations[0]), before, "the write after undo");

        fixture.editor.update_in(cx, |editor, window, cx| {
            let (frame, _) = super::super::apply::frame_layout((200, 100), &editor.project);
            let revision = editor.revision;
            editor.frame_arrived(blank_frame(frame), (frame.0 as u32, frame.1 as u32), revision, window, cx);
        });
        let after = fixture.editor.read_with(cx, |editor, _| {
            image_rect_of(&editor.project, &editor.project.annotations[0])
        });
        assert_same_pixels(after, before, "the undone project once its frame is back");
        crate::store::set_test_tauri_store_path(None);
    }

    /// While a picked background's frame is on its way, the redaction the
    /// preview shows keeps its overlay; the matching frame redraws it.
    #[gpui::test]
    fn a_layout_edit_keeps_the_shown_redaction_until_its_frame(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            let frame = editor.frame_size;
            let revision = editor.revision;
            editor.frame_arrived(blank_frame(frame), (frame.0 as u32, frame.1 as u32), revision, window, cx);
        });
        cx.run_until_parked();
        let shown = fixture.editor.read_with(cx, |editor, _| editor.mask_overlay_count());
        assert_eq!(shown, 1, "the redaction has its overlay");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.pick_source(
                cap_project::BackgroundSource::Color {
                    value: [30, 120, 220],
                    alpha: 255,
                },
                None,
                window,
                cx,
            );
        });
        cx.run_until_parked();
        let pending = fixture.editor.read_with(cx, |editor, _| editor.mask_overlay_count());
        assert_eq!(pending, 1, "the overlay stays while the frame is on its way");

        fixture.editor.update_in(cx, |editor, window, cx| {
            let (frame, _) = super::super::apply::frame_layout((200, 100), &editor.project);
            let revision = editor.revision;
            editor.frame_arrived(blank_frame(frame), (frame.0 as u32, frame.1 as u32), revision, window, cx);
        });
        cx.run_until_parked();
        let after = fixture.editor.read_with(cx, |editor, _| editor.mask_overlay_count());
        assert_eq!(after, 1, "the matching frame redraws it");
        crate::store::set_test_tauri_store_path(None);
    }

    fn frame_in(fixture: &SaveFixture, cx: &mut gpui::VisualTestContext) {
        fixture.editor.update_in(cx, |editor, window, cx| {
            let (frame, _) = super::super::apply::frame_layout((200, 100), &editor.project);
            let revision = editor.revision;
            editor.frame_arrived(blank_frame(frame), (frame.0 as u32, frame.1 as u32), revision, window, cx);
        });
        cx.run_until_parked();
    }

    fn shown_rect(fixture: &SaveFixture, cx: &mut gpui::VisualTestContext) -> (f64, f64, f64, f64) {
        fixture.editor.read_with(cx, |editor, _| {
            image_rect_of(&editor.project, &editor.project.annotations[0])
        })
    }

    /// After a layout step: the mask hides the capture pixels it hid before,
    /// in the project at once, in a write asked for before the step's frame,
    /// and once that frame is in.
    fn assert_step_keeps_pixels(
        fixture: &SaveFixture,
        cx: &mut gpui::VisualTestContext,
        before: (f64, f64, f64, f64),
        step: &str,
    ) {
        assert_on_pixels(shown_rect(fixture, cx), before, &format!("{step}, at once"));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();
        let drawn = fixture.drawn.lock().unwrap().last().cloned().expect("the write rendered");
        assert_on_pixels(
            image_rect_of(&drawn, &drawn.annotations[0]),
            before,
            &format!("{step}, written before its frame"),
        );
        frame_in(fixture, cx);
        assert_on_pixels(shown_rect(fixture, cx), before, &format!("{step}, once its frame is in"));
    }

    fn preset(
        alignment: super::super::background::Alignment,
        padding: f64,
        padding_mode: cap_project::PaddingMode,
        aspect_ratio: Option<cap_project::AspectRatio>,
    ) -> super::super::background::BackgroundPreset {
        super::super::background::BackgroundPreset {
            name: "Probe".into(),
            source: cap_project::BackgroundSource::Color {
                value: [200, 60, 90],
                alpha: 255,
            },
            blur: 0.,
            padding,
            rounding: 0.,
            shadow: 0.,
            inset: 0,
            alignment,
            aspect_ratio,
            padding_mode,
        }
    }

    /// The capture aligned off centre: padding, aspect, a centred preset, an
    /// aligned preset, and undo back across them all keep the mask on the
    /// pixels it hid, wherever the alignment moves the capture.
    /// `mode` and `aspect` give the capture room to move along the
    /// alignment's axis (`Alignment::display_position` moves it only by the
    /// padding one side has over the other).
    fn an_off_centre_capture_keeps_its_mask(
        cx: &mut gpui::TestAppContext,
        alignment: super::super::background::Alignment,
        mode: cap_project::PaddingMode,
        aspect: Option<cap_project::AspectRatio>,
        aspect_change: cap_project::AspectRatio,
    ) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        let before = shown_rect(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.pick_source(
                cap_project::BackgroundSource::Color {
                    value: [30, 120, 220],
                    alpha: 255,
                },
                None,
                window,
                cx,
            );
        });
        assert_step_keeps_pixels(&fixture, cx, before, "the picked background");
        let placed = aspect.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                move |project| {
                    project.background.padding_mode = mode;
                    project.background.padding = 40.;
                    project.aspect_ratio = placed;
                    true
                },
                window,
                cx,
            );
        });
        assert_step_keeps_pixels(&fixture, cx, before, "room to align");
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.panel.alignment = alignment;
            editor.realign_background(window, cx);
            let shift = crate::screenshot_editor::display_shift(&editor.project, editor.frame_size);
            assert!(shift.0.abs() + shift.1.abs() > 1., "aligned off centre: {shift:?}");
        });
        assert_step_keeps_pixels(&fixture, cx, before, "the alignment");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                |project| {
                    project.background.padding = 50.;
                    true
                },
                window,
                cx,
            );
            assert!(editor.project.background.display_position.is_some());
        });
        assert_step_keeps_pixels(&fixture, cx, before, "a padding change");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                |project| {
                    project.aspect_ratio = Some(aspect_change);
                    true
                },
                window,
                cx,
            );
        });
        assert_step_keeps_pixels(&fixture, cx, before, "an aspect change");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.apply_preset(
                &preset(super::super::background::Alignment::CENTER, 30., cap_project::PaddingMode::Even, None),
                window,
                cx,
            );
            assert!(editor.project.background.display_position.is_none(), "the preset centres it");
        });
        assert_step_keeps_pixels(&fixture, cx, before, "a centred preset");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.apply_preset(&preset(alignment, 40., mode, aspect), window, cx);
            let shift = crate::screenshot_editor::display_shift(&editor.project, editor.frame_size);
            assert!(shift.0.abs() + shift.1.abs() > 1., "the preset aligns it: {shift:?}");
        });
        assert_step_keeps_pixels(&fixture, cx, before, "an aligned preset");

        for step in [
            "undo the aligned preset",
            "undo the centred preset",
            "undo the aspect",
            "undo the padding",
            "undo the alignment",
            "undo the room to align",
        ] {
            fixture.editor.update_in(cx, |editor, window, cx| editor.undo(window, cx));
            assert_step_keeps_pixels(&fixture, cx, before, step);
        }
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn a_left_aligned_capture_keeps_its_mask_through_layout_edits(cx: &mut gpui::TestAppContext) {
        an_off_centre_capture_keeps_its_mask(
            cx,
            super::super::background::Alignment { col: 0, row: 1 },
            cap_project::PaddingMode::Proportional,
            None,
            cap_project::AspectRatio::Square,
        );
    }

    #[gpui::test]
    fn a_top_aligned_capture_keeps_its_mask_through_layout_edits(cx: &mut gpui::TestAppContext) {
        an_off_centre_capture_keeps_its_mask(
            cx,
            super::super::background::Alignment { col: 1, row: 0 },
            cap_project::PaddingMode::Even,
            Some(cap_project::AspectRatio::Square),
            cap_project::AspectRatio::Classic,
        );
    }

    /// Done in the same tick as a picked background: the edit it writes hides
    /// the pixels the mask hid.
    #[gpui::test]
    fn done_in_the_same_tick_as_a_layout_edit_masks_the_same_pixels(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        let before = shown_rect(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.pick_source(
                cap_project::BackgroundSource::Color {
                    value: [30, 120, 220],
                    alpha: 255,
                },
                None,
                window,
                cx,
            );
            editor.save_and_close(window, cx);
        });
        cx.run_until_parked();
        assert!(edited_path(&fixture.bundle).is_file(), "Done wrote the edit");
        let drawn = fixture.drawn.lock().unwrap().last().cloned().expect("Done rendered");
        assert!(drawn.background.padding > 0.);
        assert_on_pixels(image_rect_of(&drawn, &drawn.annotations[0]), before, "Done");
        crate::store::set_test_tauri_store_path(None);
    }

    /// A capture as it opens: one redaction inside the capture, the layout
    /// `open` gives it published to the renderer as revision 0, and no frame
    /// in yet. Returns the size of the frame drawn for that layout.
    fn redacted_before_the_first_frame(
        fixture: &SaveFixture,
        cx: &mut gpui::VisualTestContext,
        open: impl FnOnce(&mut cap_project::ProjectConfiguration),
    ) -> (f32, f32) {
        fixture
            .editor
            .update(cx, |editor, _| open(&mut editor.project));
        redacted_on_screen(fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            assert!(editor.frame.is_none());
            let layout = crate::screenshot_editor::laid_out((200, 100), &editor.project);
            let (offset, size) = (layout.1.offset, layout.1.size);
            let mask = &mut editor.project.annotations[0];
            mask.x = offset.0 + size.0 * 0.2;
            mask.y = offset.1 + size.1 * 0.2;
            mask.width = size.0 * 0.3;
            mask.height = size.1 * 0.5;
            editor.history = crate::editor_edits::ProjectHistory::new(editor.project.clone());
            editor.schedule_save(window, cx);
            editor.pending_save().borrow_mut().flush();
            editor.published_layouts = vec![(0, layout)];
            layout.0
        })
    }

    /// A layout edit while the capture's first frame is still rendering; then
    /// that frame, drawn for the layout the capture opened with, and the frame
    /// for the edit. The annotations stay where the edit put them, and the
    /// project file and every image written hide the capture pixels the mask
    /// hid.
    fn an_edit_before_the_first_frame_keeps_the_mask(
        cx: &mut gpui::TestAppContext,
        open: impl FnOnce(&mut cap_project::ProjectConfiguration),
        edit: impl FnOnce(
            &mut ScreenshotEditorWindow,
            &mut Window,
            &mut Context<ScreenshotEditorWindow>,
        ),
    ) {
        let (fixture, cx) = save_fixture(cx, false);
        let opened = redacted_before_the_first_frame(&fixture, cx, open);
        let before = shown_rect(&fixture, cx);
        let (edited, project) = fixture.editor.update_in(cx, |editor, window, cx| {
            let layout = crate::screenshot_editor::laid_out((200, 100), &editor.project);
            edit(editor, window, cx);
            let now = crate::screenshot_editor::laid_out((200, 100), &editor.project);
            assert!(
                !crate::screenshot_editor::same_layout(&now, &layout),
                "the edit changed the layout"
            );
            (mask_rect(editor), editor.project.clone())
        });
        assert_on_pixels(shown_rect(&fixture, cx), before, "the edit");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.frame_arrived(
                blank_frame(opened),
                (opened.0 as u32, opened.1 as u32),
                0,
                window,
                cx,
            );
            assert_eq!(
                mask_rect(editor),
                edited,
                "the frame for the opening layout moves nothing"
            );
            assert!(
                editor.frame.is_none() && !editor.ready,
                "no frame drawn for another layout is shown first"
            );
            editor.pending_save().borrow_mut().flush();
        });
        cx.run_until_parked();
        let on_disk = cap_project::ProjectConfiguration::load(&fixture.bundle).unwrap();
        assert_same_pixels(
            image_rect_of(&on_disk, &on_disk.annotations[0]),
            image_rect_of(&project, &project.annotations[0]),
            "the project file",
        );

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();
        let drawn = fixture
            .drawn
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("the write rendered");
        assert_on_pixels(
            image_rect_of(&drawn, &drawn.annotations[0]),
            before,
            "written before the edit's frame",
        );
        let written = image::open(edited_path(&fixture.bundle))
            .unwrap()
            .to_rgba8();
        assert!(
            written.as_raw() == &fixture.expected(&project),
            "edited.png before the edit's frame"
        );

        frame_in(&fixture, cx);
        assert_on_pixels(
            shown_rect(&fixture, cx),
            before,
            "the mask once the edit's frame is in",
        );
        fixture.editor.read_with(cx, |editor, _| {
            assert!(
                editor.frame.is_some() && editor.ready,
                "the frame for the edit is shown"
            );
            let layout = crate::screenshot_editor::laid_out((200, 100), &editor.project);
            assert!(
                editor
                    .shown_layout
                    .is_some_and(|shown| crate::screenshot_editor::same_layout(&shown, &layout)),
                "the shown frame is drawn for the project's layout"
            );
            assert_eq!(
                mask_rect(editor),
                edited,
                "the frame for the edit moves nothing"
            );
        });
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();
        let written = image::open(edited_path(&fixture.bundle))
            .unwrap()
            .to_rgba8();
        assert!(
            written.as_raw() == &fixture.expected(&project),
            "edited.png once the edit's frame is in"
        );
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn padding_set_before_the_first_frame_keeps_the_mask(cx: &mut gpui::TestAppContext) {
        an_edit_before_the_first_frame_keeps_the_mask(
            cx,
            |_| {},
            |editor, window, cx| {
                editor.edit_project(
                    |project| {
                        project.background.padding = 20.;
                        true
                    },
                    window,
                    cx,
                );
            },
        );
    }

    #[gpui::test]
    fn an_alignment_set_before_the_first_frame_keeps_the_mask(cx: &mut gpui::TestAppContext) {
        an_edit_before_the_first_frame_keeps_the_mask(
            cx,
            |project| {
                project.background.source = cap_project::BackgroundSource::Color {
                    value: [30, 120, 220],
                    alpha: 255,
                };
                project.background.padding_mode = cap_project::PaddingMode::Proportional;
                project.background.padding = 40.;
            },
            |editor, window, cx| {
                editor.canvas.panel.alignment =
                    super::super::background::Alignment { col: 0, row: 1 };
                editor.realign_background(window, cx);
            },
        );
    }

    /// A frame whose revision has left the published layouts (33 later
    /// publishes) and whose size matches the project's frame, drawn for the
    /// alignment before the last one: it moves no annotation, and neither
    /// does the frame for the latest revision after it.
    #[gpui::test]
    fn a_same_size_frame_of_a_forgotten_revision_moves_no_annotation(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_before_the_first_frame(&fixture, cx, |project| {
            project.background.source = cap_project::BackgroundSource::Color {
                value: [30, 120, 220],
                alpha: 255,
            };
            project.background.padding_mode = cap_project::PaddingMode::Proportional;
            project.background.padding = 40.;
        });
        frame_in(&fixture, cx);
        let (old_revision, old_frame, aligned) =
            fixture.editor.update_in(cx, |editor, window, cx| {
                let (old_revision, old_frame) = (editor.revision, editor.frame_size);
                editor.canvas.panel.alignment =
                    super::super::background::Alignment { col: 0, row: 1 };
                editor.realign_background(window, cx);
                assert_eq!(
                    editor.frame_size, old_frame,
                    "the alignment keeps the frame's size"
                );
                for step in 0..33 {
                    editor.edit_project(
                        move |project| {
                            project.background.source = cap_project::BackgroundSource::Color {
                                value: [30, 120, step],
                                alpha: 255,
                            };
                            true
                        },
                        window,
                        cx,
                    );
                }
                assert!(
                    !editor
                        .published_layouts
                        .iter()
                        .any(|(revision, _)| *revision <= old_revision + 1),
                    "the older revisions have left the published layouts"
                );
                (old_revision, old_frame, mask_rect(editor))
            });

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.frame_arrived(
                blank_frame(old_frame),
                (old_frame.0 as u32, old_frame.1 as u32),
                old_revision,
                window,
                cx,
            );
            assert_eq!(
                mask_rect(editor),
                aligned,
                "the forgotten revision's frame moves nothing"
            );
            editor.pending_save().borrow_mut().flush();
        });
        cx.run_until_parked();
        let on_disk = cap_project::ProjectConfiguration::load(&fixture.bundle).unwrap();
        let mask = &on_disk.annotations[0];
        assert_eq!(
            (mask.x, mask.y, mask.width, mask.height),
            aligned,
            "the project file"
        );

        frame_in(&fixture, cx);
        fixture.editor.read_with(cx, |editor, _| {
            assert_eq!(
                mask_rect(editor),
                aligned,
                "the latest revision's frame moves nothing"
            );
        });
        crate::store::set_test_tauri_store_path(None);
    }

    mod before_the_first_frame {
        use super::*;
        use cap_project::{Annotation, AnnotationType};
        use gpui::AppContext as _;

        struct Shell(gpui::Entity<ScreenshotEditorWindow>);

        impl gpui::Render for Shell {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                use gpui::{ParentElement as _, Styled as _};
                gpui::div().size_full().child(self.0.clone())
            }
        }

        fn mask_rect(editor: &ScreenshotEditorWindow) -> (f64, f64, f64, f64) {
            let mask = &editor.project.annotations[0];
            (mask.x, mask.y, mask.width, mask.height)
        }

        fn blank_frame(size: (f32, f32)) -> std::sync::Arc<gpui::RenderImage> {
            let buffer = image::RgbaImage::new(size.0 as u32, size.1 as u32);
            std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                image::Frame::new(buffer)
            ]))
        }

        /// An inset set while the capture's first frame is still rendering:
        /// the reload places the redaction on the new source, and the frame
        /// the first renderer still sends for the opening layout, delivered
        /// as `run_renderer` delivers it, moves nothing.
        #[gpui::test]
        fn an_inset_set_before_the_first_frame_keeps_the_mask(cx: &mut gpui::TestAppContext) {
            let store = tempfile::tempdir().unwrap();
            let store_path = store.path().join("store.json");
            std::fs::write(&store_path, "{}").unwrap();
            crate::store::set_test_tauri_store_path(Some(store_path));

            let project = tempfile::tempdir().unwrap();
            let bundle = project.path().join("Shot.cap");
            std::fs::create_dir_all(&bundle).unwrap();
            image::RgbaImage::from_fn(200, 100, |x, y| {
                image::Rgba([x as u8, (y * 2) as u8, (x ^ y) as u8, 255])
            })
            .save(bundle.join("original.png"))
            .unwrap();
            cap_project::RecordingMeta {
                platform: Some(cap_project::Platform::default()),
                project_path: bundle.clone(),
                pretty_name: "Shot".into(),
                sharing: None,
                inner: cap_project::RecordingMetaInner::Studio(Box::new(
                    cap_project::StudioRecordingMeta::SingleSegment {
                        segment: cap_project::SingleSegment {
                            display: cap_project::VideoMeta {
                                path: "original.png".into(),
                                fps: 0,
                                start_time: Some(0.0),
                                device_id: None,
                            },
                            camera: None,
                            audio: None,
                            cursor: None,
                        },
                    },
                )),
                upload: None,
            }
            .save_for_project()
            .unwrap();
            let source = crate::screenshot_editor::load_source(&bundle).unwrap();
            let info = crate::screenshot_canvas::canvas_info(&bundle).unwrap();

            let path = bundle.clone();
            let (shell, cx) = cx.add_window_view(move |window, cx| {
                Shell(cx.new(|cx| ScreenshotEditorWindow::new(path.clone(), window, cx)))
            });
            let editor = shell.read_with(cx, |shell, _| shell.0.clone());
            let (opened, first_renderer) = editor.update(cx, |editor, _| {
                let mut config = source.config.clone();
                config.background.padding = 0.;
                config.annotations.push(Annotation {
                    id: "secret".into(),
                    annotation_type: AnnotationType::Mask,
                    x: 40.,
                    y: 10.,
                    width: 60.,
                    height: 60.,
                    stroke_color: "#000000".into(),
                    stroke_width: 0.,
                    fill_color: "transparent".into(),
                    opacity: 1.,
                    rotation: 0.,
                    text: None,
                    mask_type: Some(cap_project::MaskType::Pixelate),
                    mask_level: Some(16.),
                    points: None,
                    style: None,
                });
                editor.history = crate::editor_edits::ProjectHistory::new(config.clone());
                editor.project = config;
                editor.image_size = Some((200, 100));
                let layout = crate::screenshot_editor::laid_out((200, 100), &editor.project);
                editor.frame_size = layout.0;
                editor.previous_transform = Some(layout);
                editor.published_layouts = vec![(0, layout)];
                editor.canvas.info = Some(info);
                editor.canvas.renderer_generation += 1;
                (layout.0, editor.canvas.renderer_generation)
            });

            editor.update_in(cx, |editor, window, cx| {
                editor.apply_canvas_inset(16, window, cx);
            });
            // The reload has placed the annotations on the grown source; the
            // window here is not the editor's own, so no new renderer starts
            // and the first one is still the one sending frames.
            cx.run_until_parked();
            let (placed, grown) = editor.update_in(cx, |editor, window, cx| {
                assert_eq!(editor.canvas.info.as_ref().unwrap().inset, 16);
                let grown = {
                    let source =
                        crate::screenshot_editor::load_source_with_inset(&bundle, Some(16))
                            .unwrap();
                    (source.width, source.height)
                };
                assert_ne!(grown, (200, 100), "the inset grows the source");
                let placed = mask_rect(editor);
                if editor.canvas.renderer_generation == first_renderer {
                    editor.frame_arrived(
                        blank_frame(opened),
                        (opened.0 as u32, opened.1 as u32),
                        0,
                        window,
                        cx,
                    );
                }
                assert_eq!(
                    mask_rect(editor),
                    placed,
                    "the first renderer's frame moves nothing"
                );
                assert!(editor.frame.is_none());
                (placed, grown)
            });

            editor.update_in(cx, |editor, window, cx| {
                // The new renderer starts (`renderer_restarted`).
                editor.image_size = Some(grown);
                let layout = crate::screenshot_editor::laid_out(grown, &editor.project);
                editor.published_layouts = vec![(0, layout)];
                editor.frame_arrived(
                    blank_frame(layout.0),
                    (layout.0.0 as u32, layout.0.1 as u32),
                    0,
                    window,
                    cx,
                );
                assert!(editor.frame.is_some(), "the frame for the inset is shown");
                assert_eq!(
                    mask_rect(editor),
                    placed,
                    "the frame for the inset moves nothing"
                );
            });
            crate::store::set_test_tauri_store_path(None);
        }
    }

    /// An aspect change from `from` to `to` with its frame still on its way:
    /// the preview fits the older frame inside the new frame's rect
    /// (`ObjectFit::Contain`), and the redaction overlay sampled from it is
    /// painted with the same fit, over the pixels it hides in that image.
    fn a_pending_aspect_change_keeps_the_overlay_on_the_letterboxed_frame(
        cx: &mut gpui::TestAppContext,
        from: Option<cap_project::AspectRatio>,
        to: cap_project::AspectRatio,
    ) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                move |project| {
                    project.aspect_ratio = from;
                    true
                },
                window,
                cx,
            );
        });
        frame_in(&fixture, cx);
        let (sampled, _) = fixture.editor.read_with(cx, |editor, _| editor.mask_overlay_rects());
        assert_eq!(sampled.len(), 1, "the redaction has its overlay");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                move |project| {
                    project.aspect_ratio = Some(to);
                    true
                },
                window,
                cx,
            );
        });
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            let shown = editor.frame.as_ref().expect("a frame is shown").size(0);
            let (scale, offset) = crate::screenshot_annotations::contained_fit(shown, editor.frame_size)
                .expect("the older frame is letterboxed inside the new one");
            let image = (
                offset.0,
                offset.1,
                f64::from(shown.width.0) * scale,
                f64::from(shown.height.0) * scale,
            );
            let (retained, painted) = editor.mask_overlay_rects();
            assert_eq!(retained, sampled, "the overlay sampled from the shown frame is kept");
            let (sampled, painted) = (sampled[0], painted[0]);
            let want = (
                sampled.x * scale + offset.0,
                sampled.y * scale + offset.1,
                sampled.width * scale,
                sampled.height * scale,
            );
            let got = (painted.x, painted.y, painted.width, painted.height);
            assert_same_pixels(got, want, "the overlay over the letterboxed frame");
            assert!(
                got.0 >= image.0 - 1e-6
                    && got.1 >= image.1 - 1e-6
                    && got.0 + got.2 <= image.0 + image.2 + 1e-6
                    && got.1 + got.3 <= image.1 + image.3 + 1e-6,
                "the overlay {got:?} lies on the letterboxed image {image:?}"
            );
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn a_pending_square_aspect_keeps_the_overlay_on_the_letterboxed_frame(cx: &mut gpui::TestAppContext) {
        a_pending_aspect_change_keeps_the_overlay_on_the_letterboxed_frame(
            cx,
            None,
            cap_project::AspectRatio::Square,
        );
    }

    #[gpui::test]
    fn a_pending_wide_to_tall_aspect_keeps_the_overlay_on_the_letterboxed_frame(
        cx: &mut gpui::TestAppContext,
    ) {
        a_pending_aspect_change_keeps_the_overlay_on_the_letterboxed_frame(
            cx,
            Some(cap_project::AspectRatio::Wide),
            cap_project::AspectRatio::Vertical,
        );
    }

    fn mask_rect(editor: &ScreenshotEditorWindow) -> (f64, f64, f64, f64) {
        let mask = &editor.project.annotations[0];
        (mask.x, mask.y, mask.width, mask.height)
    }

    fn painted_overlay(editor: &ScreenshotEditorWindow) -> (f64, f64, f64, f64) {
        let (_, painted) = editor.mask_overlay_rects();
        assert_eq!(painted.len(), 1, "the redaction has its overlay");
        (painted[0].x, painted[0].y, painted[0].width, painted[0].height)
    }

    /// A layout edit that keeps the frame's size (an alignment click): until
    /// the renderer's frame for it arrives, the shown frame still has the
    /// capture where it was, and the overlay stays over those pixels.
    #[gpui::test]
    fn a_same_size_layout_edit_keeps_the_overlay_over_the_shown_frame(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                |project| {
                    project.background.padding_mode = cap_project::PaddingMode::Proportional;
                    project.background.padding = 40.;
                    true
                },
                window,
                cx,
            );
        });
        frame_in(&fixture, cx);
        let (shown_mask, frame) = fixture.editor.read_with(cx, |editor, _| (mask_rect(editor), editor.frame_size));

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.panel.alignment = super::super::background::Alignment { col: 0, row: 1 };
            editor.realign_background(window, cx);
            assert_eq!(editor.frame_size, frame, "the frame keeps its size");
            let moved = mask_rect(editor);
            assert!((moved.0 - shown_mask.0).abs() > 2., "the mask moved with the capture: {moved:?}");
        });
        cx.run_until_parked();
        let painted = fixture.editor.read_with(cx, |editor, _| painted_overlay(editor));
        assert_on_pixels(painted, shown_mask, "the overlay over the shown frame");

        frame_in(&fixture, cx);
        let (painted, mask) = fixture.editor.read_with(cx, |editor, _| (painted_overlay(editor), mask_rect(editor)));
        assert_on_pixels(painted, mask, "the overlay once the aligned frame is in");
        crate::store::set_test_tauri_store_path(None);
    }

    /// The renderer's frame for a new aspect arrives: until the overlay is
    /// sampled again from it, the overlay sampled from the older frame is
    /// painted over the capture's pixels where the new frame has them.
    #[gpui::test]
    fn a_new_frame_keeps_the_older_overlay_on_its_capture_pixels(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                |project| {
                    project.aspect_ratio = Some(cap_project::AspectRatio::Wide);
                    true
                },
                window,
                cx,
            );
        });
        frame_in(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                |project| {
                    project.aspect_ratio = Some(cap_project::AspectRatio::Square);
                    true
                },
                window,
                cx,
            );
        });
        cx.run_until_parked();
        let (painted, mask) = fixture.editor.update_in(cx, |editor, window, cx| {
            let (frame, _) = super::super::apply::frame_layout((200, 100), &editor.project);
            let revision = editor.revision;
            editor.frame_arrived(blank_frame(frame), (frame.0 as u32, frame.1 as u32), revision, window, cx);
            (painted_overlay(editor), mask_rect(editor))
        });
        assert_on_pixels(painted, mask, "the older overlay over the new frame");
        crate::store::set_test_tauri_store_path(None);
    }

    /// With no layout edit on its way, a write draws the project exactly as
    /// it is, at once.
    #[gpui::test]
    fn a_write_with_no_layout_edit_pending_is_not_held(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        redacted_on_screen(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                |project| {
                    project.annotations[0].x = 70.;
                    true
                },
                window,
                cx,
            );
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();

        assert_eq!(fixture.renders(), 1, "the write rendered straight away");
        let project = fixture.editor.read_with(cx, |editor, _| {
            assert!(!editor.write_pending());
            editor.project.clone()
        });
        let drawn = fixture.drawn.lock().unwrap().clone();
        assert_eq!(
            serde_json::to_value(&drawn[0]).unwrap(),
            serde_json::to_value(&project).unwrap(),
            "the render drew the project as it is"
        );
        let written = image::open(edited_path(&fixture.bundle)).unwrap().to_rgba8();
        assert_eq!(written.as_raw(), &fixture.expected(&project));
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn the_rules_after_an_upload_get_the_edit_as_shown(cx: &mut gpui::TestAppContext) {
        use std::cell::RefCell;
        use std::rc::Rc;

        let (fixture, cx) = save_fixture(cx, false);
        let shown = Rc::new(RefCell::new(None));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.edit_project(
                |project| {
                    project.annotations.push(redaction("rules", 40.));
                    true
                },
                window,
                cx,
            );
            let image = editor.shown_for_rules(window, cx);
            let shown = shown.clone();
            cx.spawn(async move |_, _| *shown.borrow_mut() = Some(image.await))
                .detach();
        });
        cx.run_until_parked();

        let edited = edited_path(&fixture.bundle);
        assert_eq!(*shown.borrow(), Some(Some(edited.clone())));
        let project = fixture.editor.read_with(cx, |editor, _| editor.project.clone());
        let written = image::open(&edited).unwrap().to_rgba8();
        assert_eq!(written.as_raw(), &fixture.expected(&project));
        crate::store::set_test_tauri_store_path(None);
    }

    /// Two saves of `edited.png` close together: the first is still
    /// rendering when a second redaction is added and saved again. The second
    /// waits for the first instead of racing it, then writes the newest edit,
    /// so the file ends on both redactions whatever finishes first; both
    /// askers hear back.
    #[gpui::test]
    fn a_save_during_a_save_ends_on_the_newest_edit(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        let (fixture, cx) = save_fixture(cx, true);
        let heard = Rc::new(Cell::new(0));
        let (first, second) = (heard.clone(), heard.clone());
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("first", 10.));
            editor.write_edit(false, window, cx, move |_, _, _, _| first.set(first.get() + 1));
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1, "the first save is rendering");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("second", 120.));
            editor.write_edit(false, window, cx, move |_, _, _, _| second.set(second.get() + 1));
            assert!(editor.write_pending(), "the second save waits");
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1, "no second render while the first is on its way");

        fixture.release.send(()).unwrap();
        cx.run_until_parked();

        assert_eq!(fixture.renders(), 2);
        assert_eq!(heard.get(), 2, "both saves report back");
        let newest = fixture.editor.read_with(cx, |editor, _| editor.project.clone());
        assert_eq!(newest.annotations.len(), 2);
        let written = image::open(edited_path(&fixture.bundle)).unwrap().to_rgba8();
        assert_eq!(written.as_raw(), &fixture.expected(&newest), "edited.png is the newest edit");
        fixture.editor.read_with(cx, |editor, _| {
            assert!(!editor.write_pending());
            assert_eq!(
                editor.written_edit,
                edit_key(&editor.project, editor.canvas.info.as_ref().map(|info| &info.edit))
            );
        });
        crate::store::set_test_tauri_store_path(None);
    }

    /// An export or upload running does not hold a save back (an upload may
    /// be waiting on that very save): the save writes straight away.
    #[gpui::test]
    fn a_save_during_an_export_writes_without_waiting(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.exporting = true;
            editor.project.annotations.push(redaction("only", 40.));
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();

        assert_eq!(fixture.renders(), 1);
        let project = fixture.editor.read_with(cx, |editor, _| {
            assert!(!editor.write_pending());
            editor.project.clone()
        });
        let written = image::open(edited_path(&fixture.bundle)).unwrap().to_rgba8();
        assert_eq!(written.as_raw(), &fixture.expected(&project));
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn keyboard_copy_keeps_selections_and_failed_exports_open(cx: &mut gpui::TestAppContext) {
        use crate::screenshot_output::settings::{self, CLOSE_EDITOR_AFTER_COPY};

        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.keyboard_copy(window, cx);
            assert!(!editor.canvas.output.close_after_copy);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);

        assert!(settings::set(CLOSE_EDITOR_AFTER_COPY, true.into()));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("selected", 40.));
            editor.selected_annotation = Some("selected".into());
            editor.keyboard_copy(window, cx);
            assert!(!editor.exporting);
            assert!(!editor.canvas.output.close_after_copy);

            editor.selected_annotation = None;
            editor.keyboard_copy(window, cx);
            assert!(editor.canvas.output.close_after_copy);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2);
        assert!(!cx.windows().is_empty());
        fixture.editor.read_with(cx, |editor, _| {
            assert!(!editor.exporting);
            assert!(!editor.canvas.output.close_after_copy);
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn keyboard_copy_waits_for_the_cropped_renderer(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        for close in [false, true] {
            fixture.editor.update_in(cx, |editor, window, cx| {
                editor.canvas.reloading = true;
                editor.keyboard_copy(window, cx);
                if close {
                    editor.copy_output(window, cx);
                }
                assert!(!editor.exporting);
                assert!(!editor.canvas.output.close_after_copy);
                editor.canvas.reloading = false;
                editor.exporting = close;
                editor.resume_image_copy(window, cx);
                if close {
                    editor.exporting = false;
                    editor.canvas_export_settled(window, cx);
                }
                assert!(editor.exporting);
                assert_eq!(editor.canvas.output.close_after_copy, close);
            });
            cx.run_until_parked();
        }
        assert_eq!(fixture.renders(), 2);
        assert!(!cx.windows().is_empty());
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn the_latest_shortcut_wins_while_an_export_outlasts_reload(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.exporting = true;
            editor.canvas.reloading = true;
            editor.copy_output(window, cx);
            editor.canvas.reloading = false;
            editor.drain_queued_writes(window, cx);
            editor.keyboard_copy(window, cx);
            editor.exporting = false;
            editor.canvas_export_settled(window, cx);
            assert!(editor.exporting);
            assert!(!editor.canvas.output.close_after_copy);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn a_copy_waits_through_flatten_and_its_second_reload(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.reloading = true;
            editor.copy_output(window, cx);
            editor.canvas.reloading = false;
            editor.canvas.output.busy = true;
            editor.drain_queued_writes(window, cx);
            assert!(!editor.exporting);
            editor.canvas.output.busy = false;
            editor.canvas.reloading = true;
            editor.drain_queued_writes(window, cx);
            assert!(!editor.exporting);
            editor.canvas.reloading = false;
            editor.drain_queued_writes(window, cx);
            assert!(editor.exporting);
            assert!(editor.canvas.output.close_after_copy);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn an_unavailable_project_does_not_supersede_another_copy(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        fixture.editor.update_in(cx, |editor, window, cx| {
            let pending = crate::screenshot_output::clipboard::reserve_copy();
            editor.canvas.output.project_unavailable = true;
            editor.copy_output(window, cx);
            assert!(crate::screenshot_output::clipboard::activate_copy(pending));
            assert!(!editor.canvas.output.close_after_copy);
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn a_later_copy_supersedes_a_copy_waiting_for_reload(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.reloading = true;
            editor.copy_output(window, cx);
            crate::screenshot_output::clipboard::begin_copy();
            editor.canvas.reloading = false;
            editor.resume_image_copy(window, cx);
            assert!(!editor.exporting);
            assert!(!editor.canvas.output.close_after_copy);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 0);
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn a_queued_copy_leaves_a_new_stroke_alone(cx: &mut gpui::TestAppContext) {
        use crate::screenshot_annotations::Tool;

        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.exporting = true;
            editor.copy_output(window, cx);
            editor.begin_test_stroke(Tool::Arrow, (20., 50.), (180., 50.), cx);
            editor.exporting = false;
            editor.canvas_export_settled(window, cx);
            assert!(editor.annotation_state.gesture_active());
            assert!(!editor.exporting);
            assert!(!editor.canvas.output.close_after_copy);
            assert!(editor.canvas.output.queued_copy.is_some());
            assert!(editor.annotation_mouse_up(window, cx));
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        fixture.editor.read_with(cx, |editor, _| {
            assert!(editor.canvas.output.queued_copy.is_none());
            assert_eq!(editor.project.annotations.len(), 1);
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn a_queued_copy_waits_for_the_new_text_to_be_committed(cx: &mut gpui::TestAppContext) {
        use crate::screenshot_annotations::Tool;

        cx.update(crate::ui::bind_text_input_keys);
        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        frame_in(&fixture, cx);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.exporting = true;
            editor.copy_output(window, cx);
            editor.begin_test_stroke(Tool::Text, (20., 50.), (120., 70.), cx);
            editor.exporting = false;
            editor.canvas_export_settled(window, cx);
            assert!(editor.annotation_mouse_up(window, cx));
        });
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            assert!(editor.annotation_state.editing_text());
            assert!(editor.canvas.output.queued_copy.is_some());
            assert!(!editor.canvas.output.close_after_copy);
        });
        assert_eq!(fixture.renders(), 0);
        cx.simulate_input("hi");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        let drawn = fixture.drawn.lock().unwrap();
        assert_eq!(drawn[0].annotations[0].text.as_deref(), Some("hi"));
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn entering_crop_cancels_a_pending_copy_close_and_its_fade(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(load_crop(&fixture, 160));
            for fading in [false, true] {
                editor.canvas.output.close_after_copy = true;
                editor.canvas.output.copy_succeeded = fading;
                editor.canvas.output.fade_task = fading.then(|| gpui::Task::ready(()));
                editor.enter_crop_mode(window, cx);
                assert!(editor.canvas.crop.is_some());
                assert!(!editor.canvas.output.close_after_copy);
                assert!(editor.canvas.output.fade_task.is_none());
                editor.canvas.output.copy_succeeded = true;
                editor.canvas_export_settled(window, cx);
                assert!(editor.canvas.crop.is_some());
                editor.cancel_crop_mode(window, cx);
            }
        });
        cx.run_until_parked();
        assert!(!cx.windows().is_empty());
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn copy_close_can_retry_after_the_edit_write_was_refused(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        let crop = load_crop(&fixture, 160);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("mask", 40.));
            editor.history.record(&editor.project);
            assert!(editor.can_save_edits_now());
            editor.canvas.output.close_after_copy = true;
            editor.canvas.output.copy_succeeded = true;
            editor.canvas.output.fade_done = true;
            editor.canvas.output.fade_task = Some(gpui::Task::ready(()));
            editor.finish_copy_close(window, cx);
            assert!(editor.error_toasts() > 0);
            assert!(!editor.canvas.output.closing);
            assert!(editor.canvas.output.fade_task.is_none());
        });
        cx.run_until_parked();
        assert!(!cx.windows().is_empty());
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(crop);
            editor.canvas.output.close_after_copy = true;
            editor.canvas.output.fade_done = false;
            editor.canvas_export_settled(window, cx);
        });
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn a_rendering_editor_copy_yields_to_a_later_card_copy(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        std::fs::write(
            fixture._store.path().join("store.json"),
            r#"{"screenshot_output":{"clipboardFormat":"image","playSounds":false}}"#,
        )
        .unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.request_image_copy(false, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        let card = cx.update(|_, cx| {
            cx.set_global(crate::platform::TestImageWrites::default());
            crate::screenshot_output::copy_card_bundle(fixture.bundle.clone(), cx)
        });
        cx.run_until_parked();
        assert!(card.is_ready());
        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            assert!(!editor.exporting);
            assert!(!editor.canvas.output.copy_succeeded);
        });
        crate::store::set_test_tauri_store_path(None);
    }

    /// During an export the save still writes at once, but what follows it
    /// (a close, a Get Link upload) waits for the export to end.
    #[gpui::test]
    fn a_save_s_follow_up_waits_for_a_running_export(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        let (fixture, cx) = save_fixture(cx, false);
        let followed = Rc::new(Cell::new(0));
        let follow = followed.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.exporting = true;
            editor.project.annotations.push(redaction("only", 40.));
            editor.write_edit(false, window, cx, move |this, _, window, cx| {
                this.after_export(window, cx, move |_, _, _| follow.set(follow.get() + 1));
            });
        });
        cx.run_until_parked();
        assert!(edited_path(&fixture.bundle).is_file(), "the save wrote");
        assert_eq!(followed.get(), 0, "its follow-up waits for the export");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.exporting = false;
            editor.canvas_export_settled(window, cx);
        });
        assert_eq!(followed.get(), 1, "and runs once it ends");
        crate::store::set_test_tauri_store_path(None);
    }

    /// Get Link pressed while an export runs: the edit is written at once,
    /// the upload waits for the export, then exactly one upload goes out, of
    /// the newest edit.
    #[gpui::test]
    fn get_link_during_an_export_uploads_the_newest_edit_once(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        crate::screenshot_editor::TEST_UPLOADS.with(|uploads| *uploads.borrow_mut() = Some(Vec::new()));
        let harness = fixture.bundle.join("export.png");
        let dest = harness.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.export_image(ExportDestination::Harness(dest), window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1, "the export is rendering");

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("first", 10.));
            editor.project.annotations.push(redaction("second", 120.));
            editor.share_screenshot(window, cx);
        });
        cx.run_until_parked();
        assert!(edited_path(&fixture.bundle).is_file(), "the edit is written during the export");
        let uploads = || crate::screenshot_editor::TEST_UPLOADS.with(|uploads| uploads.borrow().clone().unwrap());
        assert!(uploads().is_empty(), "the upload waits for the export");

        fixture.release.send(()).unwrap();
        cx.run_until_parked();

        assert!(harness.is_file(), "the export finished");
        let uploaded = uploads();
        assert_eq!(uploaded.len(), 1, "one upload");
        let newest = fixture.editor.read_with(cx, |editor, _| editor.project.clone());
        let decoded = image::load_from_memory(&uploaded[0]).unwrap().to_rgba8();
        assert_eq!(decoded.as_raw(), &fixture.expected(&newest), "of the newest edit");
        crate::screenshot_editor::TEST_UPLOADS.with(|uploads| *uploads.borrow_mut() = None);
        crate::store::set_test_tauri_store_path(None);
    }

    /// Done while an export runs: the edit is written, and the window stays
    /// until the export's file is written, then closes.
    #[gpui::test]
    fn done_during_an_export_closes_after_the_export_is_written(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        let harness = fixture.bundle.join("export.png");
        let dest = harness.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.export_image(ExportDestination::Harness(dest), window, cx);
        });
        cx.run_until_parked();

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("only", 40.));
            editor.history.record(&editor.project);
            editor.save_and_close(window, cx);
        });
        cx.run_until_parked();
        assert!(edited_path(&fixture.bundle).is_file(), "the edit is written");
        assert!(!harness.is_file(), "the export is still running");
        assert_eq!(cx.windows().len(), 1, "so the window stays");

        fixture.release.send(()).unwrap();
        cx.run_until_parked();

        assert!(harness.is_file(), "the export's file is written");
        assert!(cx.windows().is_empty(), "then the window closes");
        crate::store::set_test_tauri_store_path(None);
    }

    /// The window closing with an edit whose render fails (a GPU error): the
    /// error shows, then the window closes anyway, and a close asked for in
    /// the meantime is not held back by another try. The capture stays.
    #[gpui::test]
    fn a_close_whose_save_fails_still_closes(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        let original = std::fs::read(fixture.bundle.join("original.png")).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("only", 40.));
            editor.history.record(&editor.project);
            assert!(
                editor.closing_saves_edits(),
                "the close saves the edit first"
            );
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        assert!(
            !edited_path(&fixture.bundle).is_file(),
            "nothing was written"
        );
        fixture.editor.read_with(cx, |editor, _| {
            assert!(editor.error_toasts() > 0, "the error shows");
            assert!(
                !editor.closing_saves_edits(),
                "a second close closes at once"
            );
        });
        assert_eq!(
            cx.windows().len(),
            1,
            "the window stays while the error shows"
        );

        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        assert!(cx.windows().is_empty(), "then it closes");
        assert_eq!(fixture.renders(), 1, "without trying the render again");
        assert_eq!(
            std::fs::read(fixture.bundle.join("original.png")).unwrap(),
            original
        );
        crate::store::set_test_tauri_store_path(None);
    }

    /// A write that failed without closing: closing on that same edit does
    /// not try it again, but an edit made after it is written on close.
    #[gpui::test]
    fn an_edit_after_a_failed_write_is_still_saved_on_close(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("first", 10.));
            editor.history.record(&editor.project);
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();
        fixture.editor.update_in(cx, |editor, _, _| {
            assert!(
                !editor.closing_saves_edits(),
                "the failed edit is not retried"
            );
            editor.project.annotations.push(redaction("second", 120.));
            editor.history.record(&editor.project);
            assert!(
                editor.closing_saves_edits(),
                "a newer edit is saved on close"
            );
        });
        assert_eq!(cx.windows().len(), 1, "a failed write alone never closes");
        crate::store::set_test_tauri_store_path(None);
    }

    /// Saved once, then a second redaction whose save fails as the window
    /// closes: the older edit (without it) stays on disk but no hand-out
    /// treats it as current, and the window still closes.
    #[gpui::test]
    fn a_failed_save_never_leaves_the_older_edit_handed_out(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, false, Some(2));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("first", 10.));
            editor.history.record(&editor.project);
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();
        let older = std::fs::read(edited_path(&fixture.bundle)).unwrap();
        assert!(!super::super::stale_edit::is_stale(&fixture.bundle));

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("second", 120.));
            editor.history.record(&editor.project);
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        assert!(cx.windows().is_empty(), "the window closed");
        assert_eq!(fixture.renders(), 2);

        assert_eq!(std::fs::read(edited_path(&fixture.bundle)).unwrap(), older);
        assert!(super::super::stale_edit::is_stale(&fixture.bundle));
        assert!(display_image(&fixture.bundle).is_none());
        assert!(super::super::stale_edit::redacted_edit(&fixture.bundle).is_none());
        crate::store::set_test_tauri_store_path(None);
    }

    fn load_canvas(
        fixture: &SaveFixture,
        edit: super::super::model::CanvasEdit,
    ) -> super::super::CanvasInfo {
        edit.save(&fixture.bundle).unwrap();
        super::super::apply_canvas(
            &fixture.bundle,
            image::DynamicImage::ImageRgba8(fixture.original.clone()),
            0,
        )
        .unwrap();
        super::super::canvas_info(&fixture.bundle).unwrap()
    }

    fn load_crop(fixture: &SaveFixture, width: u32) -> super::super::CanvasInfo {
        use super::super::model::{CanvasEdit, IRect};

        load_canvas(
            fixture,
            CanvasEdit {
                crop: Some(IRect::new(40, 0, width, 100)),
                ..Default::default()
            },
        )
    }

    fn load_flattened(fixture: &SaveFixture) -> super::super::CanvasInfo {
        load_canvas(
            fixture,
            super::super::model::CanvasEdit {
                base: Some("flattened-1.png".into()),
                ..Default::default()
            },
        )
    }

    #[gpui::test]
    fn canvas_output_waits_for_the_first_and_next_reload(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        for count in 0..2 {
            let mut written = fixture.editor.update_in(cx, |editor, window, cx| {
                editor.canvas.reloading = true;
                editor.save_edits_in_place(window, cx)
            });
            cx.run_until_parked();
            assert_eq!(fixture.renders(), count);
            assert_eq!(
                written.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            );
            fixture.editor.update_in(cx, |editor, window, cx| {
                editor.canvas.info = Some(load_crop(&fixture, 160 - count as u32));
                editor.canvas.reloading = false;
                editor.drain_queued_writes(window, cx);
            });
            cx.run_until_parked();
            assert_eq!(written.try_recv(), Ok(true));
            assert_eq!(fixture.renders(), count + 1);
            assert!(edited_path(&fixture.bundle).is_file());
        }
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_waits_for_an_unfinished_write(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        let mut written = fixture.editor.update_in(cx, |editor, window, cx| {
            editor.write_edit(false, window, cx, |_, _, _, _| {});
            editor.save_edits_in_place(window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            written.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(written.try_recv(), Ok(true));
        assert!(edited_path(&fixture.bundle).is_file());
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_writes_a_reopened_crop(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        fixture.editor.update_in(cx, |editor, window, cx| {
            write_edit(&fixture.original, &fixture.bundle).unwrap();
            editor.canvas.info = Some(load_crop(&fixture, 160));
            assert!(!editor.canvas_has_changes());
            assert!(super::super::stale_edit::supersede(&fixture.bundle, true));
            assert_eq!(editor.save_edits_in_place(window, cx).try_recv(), Ok(false));
            editor.save_and_close(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        assert_eq!(
            display_image(&fixture.bundle),
            Some(edited_path(&fixture.bundle))
        );
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_keeps_a_missing_flattened_source_unavailable(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        let mut written = fixture.editor.update_in(cx, |editor, window, cx| {
            let info = load_flattened(&fixture);
            assert!(info.edit.base.is_none());
            editor.canvas.info = Some(info);
            editor.save_edits_in_place(window, cx)
        });
        cx.run_until_parked();
        assert_eq!(written.try_recv(), Ok(false));
        assert_eq!(fixture.renders(), 0);
        assert!(!edited_path(&fixture.bundle).exists());
        assert!(display_image(&fixture.bundle).is_none());
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_rejects_a_damaged_flattened_source_on_done(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        std::fs::write(fixture.bundle.join("flattened-1.png"), b"invalid").unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            let info = load_flattened(&fixture);
            assert!(info.edit.base.is_none());
            editor.canvas.info = Some(info);
            editor.save_and_close(window, cx);
            assert!(editor.error_toasts() > 0);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 0);
        assert!(!edited_path(&fixture.bundle).exists());
        assert!(display_image(&fixture.bundle).is_none());
        crate::store::set_test_tauri_store_path(None);
    }

    #[tokio::test]
    async fn canvas_output_requires_a_file_for_transformed_images() {
        use super::super::model::CanvasEdit;
        use crate::screenshot_output::{bundle_pixels, capture_config};

        let original = RgbaImage::from_fn(40, 20, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        for canvas in [
            CanvasEdit {
                quarter_turns: 1,
                ..Default::default()
            },
            CanvasEdit {
                flip_horizontal: true,
                ..Default::default()
            },
            CanvasEdit {
                flip_vertical: true,
                ..Default::default()
            },
            CanvasEdit {
                resize: Some((20, 10)),
                ..Default::default()
            },
        ] {
            let dir = tempfile::tempdir().unwrap();
            let bundle = dir.path().to_path_buf();
            original.save(bundle.join("original.png")).unwrap();
            capture_config().write(&bundle).unwrap();
            canvas.save(&bundle).unwrap();
            let pixels = bundle_pixels(bundle.clone()).await.unwrap();
            assert_ne!(pixels, original);
            let path = write_edit(&pixels, &bundle).unwrap();
            assert_eq!(display_image(&bundle).as_ref(), Some(&path));
            std::fs::remove_file(path).unwrap();
            assert!(display_image(&bundle).is_none());
            assert_eq!(bundle_pixels(bundle).await.unwrap(), pixels);
        }
    }

    #[gpui::test]
    fn canvas_output_allows_an_unchanged_window_capture(cx: &mut gpui::TestAppContext) {
        use super::super::model::{CanvasEdit, IRect};
        use super::super::window_shot;

        let (fixture, cx) = save_fixture(cx, false);
        let bundle = &fixture.bundle;
        fixture
            .original
            .save(bundle.join(window_shot::BARE_WINDOW))
            .unwrap();
        std::fs::write(
            bundle.join("window-shot.json"),
            br#"{"background":"transparent","paddingPx":8,"shadow":false,"systemShadow":false}"#,
        )
        .unwrap();
        let mut config = crate::screenshot_output::capture_config();
        assert!(window_shot::adopt_bare_window(bundle, &mut config));
        let mut edit = CanvasEdit::load(bundle);
        let original = bundle.join("original.png");
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project = config.clone();
            editor.canvas.info = Some(load_canvas(&fixture, edit.clone()));
            assert_eq!(editor.save_edits_in_place(window, cx).try_recv(), Ok(true));
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert_eq!(fixture.renders(), 0);
        assert!(!edited_path(bundle).exists());
        let mut reopened = cap_project::ProjectConfiguration::load(bundle).unwrap();
        assert!(!window_shot::adopt_bare_window(bundle, &mut reopened));
        assert_eq!(display_image(bundle), Some(original));
        assert!(super::super::stale_edit::supersede(bundle, true));
        assert!(display_image(bundle).is_none());
        super::super::stale_edit::clear_superseded(bundle);
        edit.quarter_turns = 1;
        edit.save(bundle).unwrap();
        assert!(display_image(bundle).is_none());
        edit.quarter_turns = 0;
        edit.crop = Some(IRect::new(40, 0, 160, 100));
        edit.save(bundle).unwrap();
        assert!(display_image(bundle).is_none());
        assert!(super::super::stale_edit::supersede(bundle, true));
        std::fs::remove_file(CanvasEdit::path(bundle)).unwrap();
        config = crate::screenshot_output::capture_config();
        assert!(window_shot::adopt_bare_window(bundle, &mut config));
        assert!(!super::super::stale_edit::editor_source_matches(
            bundle,
            Some(&CanvasEdit::load(bundle)),
            false,
        ));
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_allows_undo_after_a_failed_crop(cx: &mut gpui::TestAppContext) {
        close_after_undo(cx, false);
    }

    #[gpui::test]
    fn canvas_output_allows_undo_after_a_failed_flatten(cx: &mut gpui::TestAppContext) {
        close_after_undo(cx, true);
    }

    fn close_after_undo(cx: &mut gpui::TestAppContext, flatten: bool) {
        let (fixture, cx) = save_fixture(cx, false);
        let path = edited_path(&fixture.bundle);
        std::fs::create_dir(&path).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            if flatten {
                editor.project.annotations.push(redaction("mark", 25.));
            }
            editor.history = crate::editor_edits::ProjectHistory::new(editor.project.clone());
            editor.canvas.info = Some(if flatten {
                fixture
                    .original
                    .save(fixture.bundle.join("flattened-1.png"))
                    .unwrap();
                editor.project.annotations.clear();
                load_flattened(&fixture)
            } else {
                load_crop(&fixture, 160)
            });
            editor.history.record(&editor.project);
            editor.write_edit(false, window, cx, |_, _, _, _| panic!());
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        std::fs::remove_dir(&path).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            assert!(editor.canvas.output.failed_edit.is_some());
            editor.project = editor.history.undo().unwrap().clone();
            editor.canvas.info = Some(load_canvas(&fixture, Default::default()));
            assert!(!editor.canvas_has_changes());
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2);
        assert!(cx.windows().is_empty());
        if flatten {
            assert_ne!(image::open(&path).unwrap().to_rgba8(), fixture.original);
        }
        assert_eq!(display_image(&fixture.bundle), Some(path));
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_rechecks_a_queued_request(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, true, Some(1));
        let mut waiting = fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(load_crop(&fixture, 160));
            editor.write_edit(false, window, cx, |_, _, _, _| panic!());
            editor.save_edits_in_place(window, cx)
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        assert_eq!(waiting.try_recv(), Ok(false));
        assert!(display_image(&fixture.bundle).is_none());
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_retries_a_window_edit_with_its_source(cx: &mut gpui::TestAppContext) {
        use super::super::{model::CanvasEdit, stale_edit, window_shot};

        let (fixture, cx) = save_fixture_answering(cx, true, Some(1));
        let bundle = &fixture.bundle;
        let edit = CanvasEdit {
            base: Some(window_shot::BARE_WINDOW.into()),
            ..Default::default()
        };
        fixture
            .original
            .save(bundle.join(window_shot::BARE_WINDOW))
            .unwrap();
        write_edit(&fixture.original, bundle).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("mark", 25.));
            editor.canvas.info = Some(load_canvas(&fixture, edit.clone()));
            editor.write_edit(false, window, cx, |_, _, _, _| panic!());
        });
        cx.run_until_parked();
        std::fs::remove_file(CanvasEdit::path(bundle)).unwrap();
        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert!(!stale_edit::can_redraw(bundle));
        assert!(!stale_edit::editor_source_matches(
            bundle,
            Some(&CanvasEdit::default()),
            false
        ));
        let restored = load_canvas(&fixture, edit);
        assert!(stale_edit::editor_source_matches(
            bundle,
            Some(&restored.edit),
            false
        ));
        assert!(display_image(bundle).is_none());
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_restores_the_opening_crop_after_an_in_place_save(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, cx) = save_fixture(cx, false);
        let cropped = image::imageops::crop_imm(&fixture.original, 40, 0, 160, 100).to_image();
        let path = write_edit(&cropped, &fixture.bundle).unwrap();
        let mut saved = fixture.editor.update_in(cx, |editor, window, cx| {
            let opening = load_crop(&fixture, 160);
            editor.written_edit = edit_key(&editor.project, Some(&opening.edit));
            editor.canvas.opened = Some((
                super::super::apply::state_key(&editor.project),
                opening.edit,
            ));
            editor.canvas.info = Some(load_canvas(&fixture, Default::default()));
            editor.save_edits_in_place(window, cx)
        });
        cx.run_until_parked();
        assert_eq!(saved.try_recv(), Ok(true));
        assert_eq!(image::image_dimensions(&path).unwrap(), (200, 100));

        let (tx, mut rx) = tokio::sync::mpsc::channel::<ExportRequest>(1);
        cx.executor()
            .spawn(async move {
                if let Some(ExportRequest::Render { reply, .. }) = rx.recv().await {
                    let _ = reply.send(Ok(crate::screenshot_export::RawFrame {
                        rgba: cropped.into_raw(),
                        width: 160,
                        height: 100,
                        base_width: 160,
                        base_height: 100,
                    }));
                }
            })
            .detach();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(load_crop(&fixture, 160));
            editor.export_tx = Some(tx);
            assert!(!editor.canvas_has_changes());
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert_eq!(image::image_dimensions(&path).unwrap(), (160, 100));
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_waits_for_undo_on_native_close(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        let path = edited_path(&fixture.bundle);
        std::fs::create_dir(&path).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(load_crop(&fixture, 160));
            editor.write_edit(false, window, cx, |_, _, _, _| panic!());
        });
        cx.run_until_parked();
        std::fs::remove_dir(&path).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            assert!(editor.canvas.output.failed_edit.is_some());
            editor.canvas.reloading = true;
            assert!(editor.closing_saves_edits());
            editor.close_saving_edits(window, cx);
            assert!(std::mem::take(&mut editor.canvas.close_after_reload));
            editor.canvas.info = Some(load_canvas(&fixture, Default::default()));
            editor.canvas.reloading = false;
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2);
        assert!(cx.windows().is_empty());
        assert_eq!(display_image(&fixture.bundle), Some(path));
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_keeps_an_undo_open_until_it_saves(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        let path = edited_path(&fixture.bundle);
        std::fs::create_dir(&path).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.history = crate::editor_edits::ProjectHistory::new(editor.project.clone());
            editor.canvas.info = Some(load_crop(&fixture, 160));
            editor.history.record(&editor.project);
            editor.write_edit(false, window, cx, |_, _, _, _| panic!());
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project = editor.history.undo().unwrap().clone();
            editor.canvas.info = Some(load_canvas(&fixture, Default::default()));
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2);
        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        fixture
            .editor
            .read_with(cx, |editor, _| assert!(editor.closing_saves_edits()));
        assert!(display_image(&fixture.bundle).is_none());
        std::fs::remove_dir(&path).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.save_and_close(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 3);
        assert!(cx.windows().is_empty());
        assert_eq!(display_image(&fixture.bundle), Some(path));
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_recovers_when_neither_file_was_written(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        let path = edited_path(&fixture.bundle);
        let project = fixture.bundle.join("project-config.json");
        std::fs::create_dir(&path).unwrap();
        std::fs::create_dir(&project).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("mark", 25.));
            editor.history = crate::editor_edits::ProjectHistory::new(editor.project.clone());
            fixture
                .original
                .save(fixture.bundle.join("flattened-1.png"))
                .unwrap();
            editor.project.annotations.clear();
            editor.canvas.info = Some(load_flattened(&fixture));
            editor.history.record(&editor.project);
            editor.write_edit(false, window, cx, |_, _, _, _| panic!());
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        assert!(super::super::stale_edit::needs_editor_save(&fixture.bundle));
        std::fs::remove_dir(&project).unwrap();
        std::fs::remove_dir(&path).unwrap();
        fixture.editor.update_in(cx, |editor, window, cx| {
            assert!(editor.canvas.output.failed_edit.is_none());
            editor.project = editor.history.undo().unwrap().clone();
            editor.canvas.info = Some(load_canvas(&fixture, Default::default()));
            assert!(!editor.canvas_has_changes());
            assert_eq!(editor.save_edits_in_place(window, cx).try_recv(), Ok(false));
            assert!(editor.closing_saves_edits());
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2);
        assert!(cx.windows().is_empty());
        assert_ne!(image::open(&path).unwrap().to_rgba8(), fixture.original);
        assert_eq!(display_image(&fixture.bundle), Some(path));
        assert!(!super::super::stale_edit::needs_editor_save(
            &fixture.bundle
        ));
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_allows_reverting_a_reopened_crop(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        fixture.editor.update_in(cx, |editor, window, cx| {
            let cropped = load_crop(&fixture, 160);
            assert!(super::super::stale_edit::supersede(&fixture.bundle, true));
            editor.canvas.opened = Some((
                super::super::apply::state_key(&editor.project),
                cropped.edit,
            ));
            editor.canvas.info = Some(load_canvas(&fixture, Default::default()));
            editor.save_and_close(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        assert_eq!(
            display_image(&fixture.bundle),
            Some(edited_path(&fixture.bundle))
        );
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_tracks_the_attempted_crop(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, true, Some(1));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(load_crop(&fixture, 160));
            editor.write_edit(false, window, cx, |_, _, _, _| panic!());
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        std::fs::remove_file(super::super::model::CanvasEdit::path(&fixture.bundle)).unwrap();
        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert!(super::super::stale_edit::needs_editor_save(&fixture.bundle));
        assert!(display_image(&fixture.bundle).is_none());
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn canvas_output_after_a_failed_first_save(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(load_crop(&fixture, 160));
            editor.save_and_close(window, cx);
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert_eq!(fixture.renders(), 1);
        assert!(!edited_path(&fixture.bundle).exists());
        assert!(display_image(&fixture.bundle).is_none());
        assert!(fixture.bundle.join("edited.superseded").is_file());
        crate::store::set_test_tauri_store_path(None);
    }

    /// A save that fails while an export runs: the window waits for the
    /// export's file, as Done does, then closes.
    #[gpui::test]
    fn a_failed_save_during_an_export_closes_after_the_export(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, true, Some(2));
        let harness = fixture.bundle.join("export.png");
        let dest = harness.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.export_image(ExportDestination::Harness(dest), window, cx);
        });
        cx.run_until_parked();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("only", 40.));
            editor.history.record(&editor.project);
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2, "the export renders, the save fails");
        assert!(!harness.is_file(), "the export is still running");
        assert_eq!(cx.windows().len(), 1, "so the window stays");

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert!(harness.is_file(), "the export's file is written");
        assert!(cx.windows().is_empty(), "then the window closes");
        crate::store::set_test_tauri_store_path(None);
    }

    /// An edit made while the failed save's error shows is saved before the
    /// window closes, not dropped with it.
    #[gpui::test]
    fn an_edit_during_the_failed_save_error_is_saved_before_closing(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, false, Some(1));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("first", 10.));
            editor.history.record(&editor.project);
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1);
        fixture.editor.update_in(cx, |editor, _, _| {
            editor.project.annotations.push(redaction("second", 120.));
            editor.history.record(&editor.project);
        });
        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2, "the newer edit's save was tried");
        assert_eq!(cx.windows().len(), 1, "its error shows in turn");

        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        assert!(cx.windows().is_empty(), "then the window closes");
        assert_eq!(fixture.renders(), 2);
        crate::store::set_test_tauri_store_path(None);
    }

    /// A read-only capture: neither the image nor the project saves, and the
    /// replaced mark goes to Cap's data folder. The older edit is never handed
    /// out or drawn again from the older project, and the window stays open
    /// with the newer edit instead of closing on it.
    #[cfg(unix)]
    #[gpui::test]
    fn a_failed_save_whose_mark_cannot_be_written_keeps_the_window(cx: &mut gpui::TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;

        let (fixture, cx) = save_fixture_answering(cx, false, Some(2));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("first", 10.));
            editor.history.record(&editor.project);
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();
        assert!(edited_path(&fixture.bundle).is_file());
        let writable = std::fs::metadata(&fixture.bundle).unwrap().permissions();
        std::fs::set_permissions(&fixture.bundle, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::write(fixture.bundle.join("probe"), b"").is_ok() {
            // Nothing is read-only here (root, or a file system that ignores
            // the mode): the failure this test needs cannot be made.
            eprintln!("skipped: a read-only folder still takes writes here");
            std::fs::set_permissions(&fixture.bundle, writable).unwrap();
            crate::store::set_test_tauri_store_path(None);
            return;
        }

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("second", 120.));
            editor.history.record(&editor.project);
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        // Before the clock moves: the toast leaves after the same time.
        let errors = fixture
            .editor
            .read_with(cx, |editor, _| editor.error_toasts());
        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        let stale = super::super::stale_edit::is_stale(&fixture.bundle);
        let shown = display_image(&fixture.bundle);
        std::fs::set_permissions(&fixture.bundle, writable).unwrap();

        assert!(stale, "the older edit is not handed out");
        assert!(shown.is_none());
        assert!(
            !super::super::stale_edit::can_redraw(&fixture.bundle),
            "nor drawn again from the older project"
        );
        assert!(errors > 0, "the error shows");
        assert_eq!(cx.windows().len(), 1, "the window stays open");
        fixture.editor.read_with(cx, |editor, _| {
            assert!(editor.closing_saves_edits(), "a close tries the save again");
        });
        crate::store::set_test_tauri_store_path(None);
    }

    /// The image and the project both fail to save (the marker itself is
    /// written): the older edit is not drawn again from the older project,
    /// and the window stays open with the newer redaction on screen.
    #[gpui::test]
    fn a_failed_save_whose_project_did_not_save_keeps_the_window(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, false, Some(2));
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("first", 10.));
            editor.history.record(&editor.project);
            editor.write_edit(false, window, cx, |_, _, _, _| {});
        });
        cx.run_until_parked();
        let project_file = fixture.bundle.join("project-config.json");
        let _ = std::fs::remove_file(&project_file);
        std::fs::create_dir(&project_file).unwrap();

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("second", 120.));
            editor.history.record(&editor.project);
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        // Before the clock moves: the toast leaves after the same time.
        let errors = fixture
            .editor
            .read_with(cx, |editor, _| editor.error_toasts());
        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();

        assert!(super::super::stale_edit::is_stale(&fixture.bundle));
        assert!(!super::super::stale_edit::can_redraw(&fixture.bundle));
        assert!(errors > 0, "the error shows");
        assert_eq!(cx.windows().len(), 1, "the window stays open");
        fixture.editor.read_with(cx, |editor, _| {
            assert!(editor.closing_saves_edits(), "a close tries the save again");
        });
        crate::store::set_test_tauri_store_path(None);
    }

    /// A failed save whose close waits for an export, and an edit made while
    /// the export runs: that edit's save is tried when the close runs.
    #[gpui::test]
    fn an_edit_during_the_export_is_saved_before_the_delayed_close(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture_answering(cx, true, Some(2));
        let harness = fixture.bundle.join("export.png");
        let dest = harness.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.export_image(ExportDestination::Harness(dest), window, cx);
        });
        cx.run_until_parked();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.project.annotations.push(redaction("first", 40.));
            editor.history.record(&editor.project);
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2);
        fixture.editor.update_in(cx, |editor, _, _| {
            editor.project.annotations.push(redaction("second", 120.));
            editor.history.record(&editor.project);
        });

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert!(harness.is_file(), "the export's file is written");
        assert_eq!(fixture.renders(), 3, "the newer edit's save was tried");
        assert_eq!(cx.windows().len(), 1, "its error shows in turn");
        cx.executor()
            .advance_clock(crate::screenshot_editor::TOAST_DURATION);
        cx.run_until_parked();
        assert!(cx.windows().is_empty(), "then the window closes");
        crate::store::set_test_tauri_store_path(None);
    }

    /// ⇧⌘C right after drawing, the arrow's release not in yet: the copy
    /// commits the arrow, and the close that follows writes it into
    /// `edited.png`, which the card, Recent and Get link read.
    #[gpui::test]
    fn an_arrow_drawn_just_before_copy_close_is_in_edited_png(cx: &mut gpui::TestAppContext) {
        use crate::screenshot_annotations::Tool;
        use gpui::AppContext as _;

        struct Shell(gpui::Entity<ScreenshotEditorWindow>, tempfile::TempDir);
        impl gpui::Render for Shell {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                use gpui::{ParentElement as _, Styled as _};
                gpui::div().size_full().child(self.0.clone())
            }
        }

        let store = tempfile::tempdir().unwrap();
        let store_path = store.path().join("store.json");
        std::fs::write(&store_path, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(store_path));

        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let original = RgbaImage::from_pixel(200, 100, image::Rgba([240, 240, 240, 255]));
        original.save(bundle.join("original.png")).unwrap();
        let path = bundle.clone();
        let (shell, cx) = cx.add_window_view(move |window, cx| {
            let editor = cx.new(|cx| ScreenshotEditorWindow::new(path.clone(), window, cx));
            Shell(editor, project)
        });
        let editor = shell.read_with(cx, |shell, _| shell.0.clone());

        // A renderer stand-in. The copy's request is dropped, so nothing
        // reaches the pasteboard; every later one gets the capture's pixels.
        let (export_tx, mut export_rx) = tokio::sync::mpsc::channel::<ExportRequest>(4);
        let pixels = original.clone().into_raw();
        cx.executor()
            .spawn(async move {
                let mut first = true;
                while let Some(ExportRequest::Render { reply, .. }) = export_rx.recv().await {
                    if std::mem::take(&mut first) {
                        continue;
                    }
                    let _ = reply.send(Ok(crate::screenshot_export::RawFrame {
                        rgba: pixels.clone(),
                        width: 200,
                        height: 100,
                        base_width: 200,
                        base_height: 100,
                    }));
                }
            })
            .detach();

        editor.update_in(cx, |editor, window, cx| {
            editor.project.background.padding = 0.;
            editor.project.background.crop = None;
            editor.project.aspect_ratio = None;
            editor.image_size = Some((200, 100));
            editor.frame_size = (200., 100.);
            editor.pending_save().borrow_mut().path = Some(bundle.clone());
            editor.export_tx = Some(export_tx);
            editor.begin_test_stroke(Tool::Arrow, (20., 50.), (180., 50.), cx);
            editor.copy_output(window, cx);
            assert!(!editor.annotation_state.gesture_active(), "the copy committed the arrow");
        });
        cx.run_until_parked();
        let saved = cap_project::ProjectConfiguration::load(&bundle).unwrap();
        assert_eq!(saved.annotations.len(), 1, "the arrow is in the project file");

        // The copy went through; the close that follows it.
        editor.update_in(cx, |editor, window, cx| {
            editor.canvas.output.copy_succeeded = true;
            editor.canvas.output.close_after_copy = true;
            editor.canvas.output.fade_done = true;
            editor.finish_copy_close(window, cx);
        });
        cx.run_until_parked();

        let written = image::open(edited_path(&bundle))
            .expect("the copy-close wrote edited.png")
            .to_rgba8();
        assert_eq!(written.dimensions(), (200, 100));
        assert_ne!(written.as_raw(), original.as_raw(), "edited.png carries the arrow");
        crate::store::set_test_tauri_store_path(None);
    }

    #[test]
    fn canvas_files_are_never_the_capture() {
        for name in ["edited.png", "layer.png", "layer-1.png", "layer-12.png", "flattened-1.png"] {
            assert!(is_canvas_file(Path::new(name)), "{name}");
        }
        for name in ["original.png", "Shot 2026.png", "layer-.png", "layer-a.png", "layers.png"] {
            assert!(!is_canvas_file(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn a_sheet_answer_takes_the_format_extension_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let typed = dir.path().join("Shot");
        assert_eq!(sheet_destination(&typed, SaveFormat::Png), dir.path().join("Shot.png"));
        assert_eq!(
            sheet_destination(&dir.path().join("Shot.png"), SaveFormat::Jpeg),
            dir.path().join("Shot.jpg")
        );
        let confirmed = dir.path().join("Kept.png");
        std::fs::write(&confirmed, b"x").unwrap();
        assert_eq!(sheet_destination(&confirmed, SaveFormat::Png), confirmed);
        std::fs::write(dir.path().join("Shot.webp"), b"x").unwrap();
        assert_eq!(sheet_destination(&typed, SaveFormat::WebP), dir.path().join("Shot 2.webp"));
        let jpeg = dir.path().join("Shot.JPEG");
        assert_eq!(sheet_destination(&jpeg, SaveFormat::Jpeg), jpeg);
        assert_eq!(sheet_destination(&jpeg, SaveFormat::Png), dir.path().join("Shot.png"));
    }

    #[test]
    fn save_formats_follow_the_reference_order_with_png_checked() {
        let all = SaveFormat::all();
        assert_eq!(all[0], SaveFormat::Project);
        assert_eq!(all[1], SaveFormat::Jpeg);
        assert_eq!(all[2], SaveFormat::Png);
        assert_eq!(*all.last().unwrap(), SaveFormat::WebP);
        assert_eq!(all.contains(&SaveFormat::Heic), cfg!(target_os = "macos"));
        let items = save_as_menu_items();
        assert!(items[2].checked && !items[0].checked);
    }

    #[test]
    fn edited_exports_preserve_the_capture_and_its_hdr_original() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("shot.cap");
        std::fs::create_dir(&bundle).unwrap();
        let png = bundle.join("original.png");
        let heic = bundle.join("original.heic");
        std::fs::write(&png, b"original").unwrap();
        std::fs::write(&heic, b"hdr").unwrap();
        let image = RgbaImage::from_pixel(8, 4, image::Rgba([16, 32, 64, 255]));
        let export = |dest: &Path| write_export_image(&bundle, &image, SaveFormat::Png, dest);
        for source in [&png, &heic] {
            assert!(export(source).is_err());
            let link = dir.path().join(source.file_name().unwrap());
            std::fs::hard_link(source, &link).unwrap();
            assert!(export(&link).is_err());
            #[cfg(unix)]
            {
                std::fs::remove_file(&link).unwrap();
                std::os::unix::fs::symlink(source, &link).unwrap();
                assert!(export(&link).is_err());
            }
        }
        let edited = dir.path().join("edited.png");
        std::fs::write(&edited, b"prior").unwrap();
        export(&edited).unwrap();
        assert_eq!(image::open(&edited).unwrap().to_rgba8(), image);
        assert_eq!(std::fs::read(&png).unwrap(), b"original");
        assert_eq!(std::fs::read(&heic).unwrap(), b"hdr");
    }

    #[test]
    #[cfg(unix)]
    fn edited_exports_respect_the_selected_files_access() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir(&bundle).unwrap();
        let dest = dir.path().join("saved.png");
        std::fs::write(&dest, b"prior").unwrap();
        let inode = dest.metadata().unwrap().ino();
        let export = || write_export_image(&bundle, &RgbaImage::new(2, 2), SaveFormat::Png, &dest);
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::File::options().write(true).open(&dest).is_err() {
            assert!(export().is_err());
            assert_eq!(std::fs::read(&dest).unwrap(), b"prior");
        }
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600)).unwrap();
        export().unwrap();
        let after = dest.metadata().unwrap();
        assert_eq!(after.ino(), inode);
        assert_eq!(after.mode() & 0o777, 0o600);
    }

    #[test]
    fn edited_jpeg_matches_white_compositing_for_every_alpha() {
        for opaque in [false, true] {
            let image = RgbaImage::from_fn(257, 19, |x, y| {
                let alpha = if opaque { 255 } else { x as u8 };
                image::Rgba([x as u8, (y * 13) as u8, (x ^ y) as u8, alpha])
            });
            let reference = image::RgbImage::from_fn(image.width(), image.height(), |x, y| {
                let [r, g, b, a] = image.get_pixel(x, y).0;
                let a = u32::from(a);
                image::Rgb([r, g, b].map(|v| ((u32::from(v) * a + 255 * (255 - a)) / 255) as u8))
            });
            let mut expected = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut expected, 92)
                .encode_image(&reference)
                .unwrap();
            assert_eq!(
                encode_image(&image, SaveFormat::Jpeg, &ImageMeta::default()).unwrap(),
                expected
            );
        }
    }

    #[test]
    #[ignore = "manual JPEG export benchmark"]
    fn benchmark_edited_jpeg() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/main-window-expanded.png");
        let mut image = image::open(path).unwrap().into_rgba8();
        for opaque in [false, true] {
            if opaque {
                for pixel in image.pixels_mut() {
                    pixel.0[3] = 255;
                }
            }
            let mut expected = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut expected, 92)
                .encode_image(&flatten_onto_white(&image))
                .unwrap();
            let mut samples = Vec::new();
            for _ in 0..15 {
                let start = std::time::Instant::now();
                let jpeg = encode_image(&image, SaveFormat::Jpeg, &ImageMeta::default()).unwrap();
                samples.push(start.elapsed().as_micros());
                assert_eq!(jpeg, expected);
            }
            samples.sort_unstable();
            eprintln!("opaque={opaque} {} us", samples[7]);
        }
    }

    #[test]
    fn every_image_format_writes_a_readable_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut image = RgbaImage::from_pixel(8, 4, image::Rgba([200, 10, 10, 255]));
        image.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        for format in [SaveFormat::Png, SaveFormat::Jpeg, SaveFormat::WebP] {
            let path = dir.path().join(format!("out.{}", format.extension()));
            write_image(&image, format, &path, &ImageMeta::default()).unwrap();
            let read = image::open(&path).unwrap();
            assert_eq!((read.width(), read.height()), (8, 4), "{format:?}");
        }
        let clear = RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 0]));
        let clear_path = dir.path().join("clear.jpg");
        write_image(&clear, SaveFormat::Jpeg, &clear_path, &ImageMeta::default()).unwrap();
        let jpeg = image::open(&clear_path).unwrap().to_rgb8();
        assert!(jpeg.pixels().all(|p| p.0.iter().all(|c| *c > 245)));
        assert!(
            write_image(&image, SaveFormat::Project, &dir.path().join("x"), &ImageMeta::default())
                .is_err()
        );
    }

    #[test]
    fn a_project_copy_keeps_every_file_and_refuses_to_nest() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir_all(bundle.join("sub")).unwrap();
        std::fs::write(bundle.join("original.png"), b"png").unwrap();
        std::fs::write(bundle.join("project-config.json"), b"{}").unwrap();
        std::fs::write(bundle.join("sub").join("x"), b"x").unwrap();
        let dest = dir.path().join("Copy.cap");
        let (project, edit) = (cap_project::ProjectConfiguration::default(), plain_edit());
        copy_bundle(&bundle, &dest, &project, &Default::default(), &edit).unwrap();
        assert_eq!(std::fs::read(dest.join("original.png")).unwrap(), b"png");
        assert!(dest.join("sub").join("x").exists());
        assert!(
            copy_bundle(
                &bundle,
                &bundle.join("inner.cap"),
                &project,
                &Default::default(),
                &edit
            )
            .is_err()
        );
    }

    #[test]
    fn a_project_copy_points_its_blurred_background_at_itself() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir_all(&bundle).unwrap();
        let mut config = cap_project::ProjectConfiguration::default();
        config.background.source = cap_project::BackgroundSource::Image {
            path: Some(bundle.join("original.png").to_string_lossy().into_owned()),
        };
        config.write(&bundle).unwrap();
        let dest = dir.path().join("Copy.cap");
        copy_bundle(&bundle, &dest, &config, &Default::default(), &plain_edit()).unwrap();
        let copied = cap_project::ProjectConfiguration::load(&dest).unwrap();
        match copied.background.source {
            cap_project::BackgroundSource::Image { path: Some(path) } => {
                assert_eq!(std::path::PathBuf::from(path), dest.join("original.png"));
            }
            _ => panic!("background changed kind"),
        }
    }

    fn plain_edit() -> RgbaImage {
        RgbaImage::from_pixel(4, 2, image::Rgba([10, 20, 30, 255]))
    }

    /// Saved with Done, then edited again: a project copy carries the edit
    /// on screen as its finished image, not the one Done wrote before.
    #[gpui::test]
    fn a_project_copy_carries_the_edit_on_screen(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        let done_before = RgbaImage::from_pixel(200, 100, image::Rgba([255, 0, 0, 255]));
        write_edit(&done_before, &fixture.bundle).unwrap();
        let dest_dir = tempfile::tempdir().unwrap();
        let dest = dest_dir.path().join("Copy.cap");
        let target = dest.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            let mut shape = redaction("box", 30.);
            shape.annotation_type = cap_project::AnnotationType::Rectangle;
            shape.mask_type = None;
            shape.mask_level = None;
            editor.project.annotations.push(shape);
            editor.save_to(SaveFormat::Project, target, window, cx);
        });
        cx.run_until_parked();

        let project = fixture
            .editor
            .read_with(cx, |editor, _| editor.project.clone());
        let copied = cap_project::ProjectConfiguration::load(&dest).unwrap();
        assert_eq!(copied.annotations.len(), 1, "the copy has the new settings");
        let finished = image::open(edited_path(&dest)).unwrap().to_rgba8();
        assert_eq!(
            finished.as_raw(),
            &fixture.expected(&project),
            "and the edit they draw"
        );
        let bytes = std::fs::read(edited_path(&dest)).unwrap();
        assert_eq!(
            image_meta::read_text(&bytes, "Cap render").as_deref(),
            Some("3"),
            "the copy's image carries the current marker"
        );
        crate::store::set_test_tauri_store_path(None);
    }

    /// Save As Project while another render holds the output waits for it,
    /// then copies the edit on screen.
    #[gpui::test]
    fn a_project_copy_during_a_render_waits_for_it(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        let dest_dir = tempfile::tempdir().unwrap();
        let dest = dest_dir.path().join("Copy.cap");
        let target = dest.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.with_output_image(window, cx, |_, _, _, _| {});
            editor.save_to(SaveFormat::Project, target, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1, "the copy waits for the render on its way");
        assert!(!dest.exists());

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2);
        let project = fixture
            .editor
            .read_with(cx, |editor, _| editor.project.clone());
        let finished = image::open(edited_path(&dest)).unwrap().to_rgba8();
        assert_eq!(finished.as_raw(), &fixture.expected(&project));
        crate::store::set_test_tauri_store_path(None);
    }

    /// Save As Project during Flatten Annotations waits for the flatten and
    /// the canvas reload it starts, then copies once.
    #[gpui::test]
    fn a_project_copy_during_a_flatten_waits_for_it(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        let dest_dir = tempfile::tempdir().unwrap();
        let dest = dest_dir.path().join("Copy.cap");
        let target = dest.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            let mut shape = redaction("box", 30.);
            shape.annotation_type = cap_project::AnnotationType::Rectangle;
            shape.mask_type = None;
            shape.mask_level = None;
            editor.project.annotations.push(shape);
            editor.canvas.info = Some(super::super::CanvasInfo {
                edit: super::super::model::CanvasEdit::default(),
                inset: 0,
                original: (200, 100),
                layer_sizes: Vec::new(),
                transform: super::super::model::Affine::IDENTITY,
            });
            editor.flatten_annotations(window, cx);
            assert!(editor.canvas.output.busy, "the flatten holds the output");
            editor.save_to(SaveFormat::Project, target, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1, "the copy waits for the flatten");
        assert!(!dest.exists());

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2, "one render for the copy");
        let project = fixture
            .editor
            .read_with(cx, |editor, _| editor.project.clone());
        let finished = image::open(edited_path(&dest)).unwrap().to_rgba8();
        assert_eq!(finished.as_raw(), &fixture.expected(&project));

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.drain_queued_writes(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2, "and only one copy");
        crate::store::set_test_tauri_store_path(None);
    }

    /// Gives the save fixture's bundle the recording meta a canvas reload
    /// needs (without it every reload fails), and its canvas info.
    fn reloadable(bundle: &Path) -> super::super::CanvasInfo {
        cap_project::RecordingMeta {
            platform: Some(cap_project::Platform::default()),
            project_path: bundle.to_path_buf(),
            pretty_name: "Shot".into(),
            sharing: None,
            inner: cap_project::RecordingMetaInner::Studio(Box::new(
                cap_project::StudioRecordingMeta::SingleSegment {
                    segment: cap_project::SingleSegment {
                        display: cap_project::VideoMeta {
                            path: "original.png".into(),
                            fps: 0,
                            start_time: Some(0.0),
                            device_id: None,
                        },
                        camera: None,
                        audio: None,
                        cursor: None,
                    },
                },
            )),
            upload: None,
        }
        .save_for_project()
        .unwrap();
        crate::screenshot_editor::load_source(bundle).unwrap();
        super::super::canvas_info(bundle).unwrap()
    }

    /// A flatten that ends while another canvas reload runs (the Inset
    /// slider here) keeps the annotations through that reload, then runs
    /// again on its renderer: they end up drawn or baked in, never neither.
    #[gpui::test]
    fn a_flatten_ending_during_an_inset_reload_keeps_the_annotations(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, cx) = save_fixture(cx, true);
        let info = reloadable(&fixture.bundle);
        let flattened = |bundle: &std::path::Path| -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(bundle)
                .unwrap()
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .filter(|name| name.starts_with("flattened"))
                .collect();
            names.sort();
            names
        };
        let kept_or_baked = |editor: &ScreenshotEditorWindow, bundle: &std::path::Path| {
            let base = editor
                .canvas
                .info
                .as_ref()
                .and_then(|info| info.edit.base.clone());
            let baked = base.is_some_and(|name| bundle.join(name).exists());
            !editor.project.annotations.is_empty() || baked
        };
        fixture.editor.update_in(cx, |editor, window, cx| {
            let mut shape = redaction("box", 30.);
            shape.annotation_type = cap_project::AnnotationType::Rectangle;
            shape.mask_type = None;
            shape.mask_level = None;
            editor.project.annotations.push(shape);
            editor.canvas.info = Some(info);
            editor.flatten_annotations(window, cx);
            assert!(editor.canvas.output.busy, "the flatten holds the output");
            // The Inset slider is not held by the flatten: its reload runs
            // while the flattened image is written.
            editor.canvas.reloading = true;
        });
        cx.run_until_parked();
        fixture.release.send(()).unwrap();
        cx.run_until_parked();

        // That reload ends: the project takes its inset only now.
        fixture.editor.update_in(cx, |editor, window, cx| {
            assert!(!editor.canvas.output.busy);
            editor.canvas.reloading = false;
            editor.apply_canvas_inset(20, window, cx);
            assert!(editor.canvas.reloading);
        });
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            assert!(!editor.canvas.reloading);
            assert_eq!(editor.canvas.info.as_ref().map(|info| info.inset), Some(20));
            assert!(
                kept_or_baked(editor, &fixture.bundle),
                "the inset reload left the annotations neither drawn nor baked in"
            );
        });

        // Its renderer starts (`renderer_restarted`): the flatten runs again.
        fixture.editor.update_in(cx, |editor, window, cx| {
            if std::mem::take(&mut editor.canvas.flatten_after_restart) {
                editor.flatten_annotations(window, cx);
            }
        });
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            assert!(!editor.canvas.reloading && !editor.canvas.output.busy);
            assert!(editor.project.annotations.is_empty(), "the flatten ran");
            assert!(kept_or_baked(editor, &fixture.bundle));
            // The flattened image carries the inset; the flatten reloads at 0.
            assert_eq!(editor.canvas.info.as_ref().map(|info| info.inset), Some(0));
        });
        assert_eq!(flattened(&fixture.bundle).len(), 1, "one flattened image");
        assert_eq!(fixture.renders(), 2, "the dropped flatten and the one kept");
        crate::store::set_test_tauri_store_path(None);
    }

    /// A canvas edit that reloads and ends inside a flatten (an expand
    /// here, with the project reading the same) changes the source the
    /// flatten drew: the flatten runs again rather than replacing the
    /// newer canvas with the older image.
    #[gpui::test]
    fn a_flatten_outlasting_an_expand_runs_again_on_the_new_canvas(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        let info = reloadable(&fixture.bundle);
        let grown = super::super::model::IRect::new(0, 0, 240, 100);
        let started = fixture.editor.update_in(cx, |editor, window, cx| {
            let mut shape = redaction("box", 30.);
            shape.annotation_type = cap_project::AnnotationType::Rectangle;
            shape.mask_type = None;
            shape.mask_level = None;
            editor.project.annotations.push(shape);
            editor.canvas.info = Some(info);
            editor.flatten_annotations(window, cx);
            assert!(editor.canvas.output.busy, "the flatten holds the output");
            let mut next = editor.canvas.info.as_ref().unwrap().edit.clone();
            next.crop = Some(grown);
            next.fill = super::super::model::CanvasFill::White;
            editor.apply_canvas_edit(next, false, window, cx);
            assert!(editor.canvas.reloading);
            super::super::apply::state_key(&editor.project)
        });
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            assert!(!editor.canvas.reloading && editor.canvas.output.busy);
            assert_eq!(
                super::super::apply::state_key(&editor.project),
                started,
                "the expand leaves the project as it was"
            );
        });

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            let edit = &editor.canvas.info.as_ref().unwrap().edit;
            assert_eq!(
                edit.crop,
                Some(grown),
                "the older flatten replaced the expanded canvas"
            );
            assert_eq!(editor.project.annotations.len(), 1);
            assert!(editor.canvas.flatten_after_restart);
        });

        // The expand's renderer starts (`renderer_restarted`).
        fixture.editor.update_in(cx, |editor, window, cx| {
            if std::mem::take(&mut editor.canvas.flatten_after_restart) {
                editor.flatten_annotations(window, cx);
            }
        });
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            assert!(editor.project.annotations.is_empty(), "the flatten ran");
            let base = editor
                .canvas
                .info
                .as_ref()
                .and_then(|info| info.edit.base.clone());
            assert!(base.is_some_and(|name| fixture.bundle.join(name).exists()));
        });
        assert_eq!(fixture.renders(), 2, "the dropped flatten and the one kept");
        crate::store::set_test_tauri_store_path(None);
    }

    /// A reload that fails restarts no renderer, so a flatten waiting on it
    /// is dropped rather than left to run after some later edit.
    #[gpui::test]
    fn a_failed_reload_drops_the_flatten_waiting_on_it(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        fixture.editor.update_in(cx, |editor, window, cx| {
            let mut shape = redaction("box", 30.);
            shape.annotation_type = cap_project::AnnotationType::Rectangle;
            shape.mask_type = None;
            shape.mask_level = None;
            editor.project.annotations.push(shape);
            editor.canvas.info = Some(super::super::CanvasInfo {
                edit: super::super::model::CanvasEdit::default(),
                inset: 0,
                original: (200, 100),
                layer_sizes: Vec::new(),
                transform: super::super::model::Affine::IDENTITY,
            });
            let missing = super::super::model::CanvasEdit {
                base: Some("missing.png".into()),
                ..super::super::model::CanvasEdit::default()
            };
            editor.apply_canvas_edit(missing, false, window, cx);
            assert!(editor.canvas.reloading);
            editor.canvas.flatten_after_restart = true;
            editor.copy_output(window, cx);
            assert!(editor.canvas.output.queued_copy.is_some());
        });
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            assert!(editor.canvas.output.queued_copy.is_none());
            assert!(!editor.canvas.reloading);
            assert!(!editor.canvas.flatten_after_restart);
            assert_eq!(editor.project.annotations.len(), 1);
        });
        crate::store::set_test_tauri_store_path(None);
    }

    /// Save As Project during a canvas reload is drawn by the new renderer:
    /// it starts once the reload ends (`renderer_restarted` drains).
    #[gpui::test]
    fn a_project_copy_during_a_canvas_reload_waits_for_it(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, false);
        let dest_dir = tempfile::tempdir().unwrap();
        let dest = dest_dir.path().join("Copy.cap");
        let target = dest.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.reloading = true;
            editor.save_to(SaveFormat::Project, target, window, cx);
            editor.drain_queued_writes(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 0, "the copy waits for the reload");
        assert!(!dest.exists());

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.reloading = false;
            editor.drain_queued_writes(window, cx);
            editor.drain_queued_writes(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1, "it copies once");
        let project = fixture
            .editor
            .read_with(cx, |editor, _| editor.project.clone());
        let finished = image::open(edited_path(&dest)).unwrap().to_rgba8();
        assert_eq!(finished.as_raw(), &fixture.expected(&project));
        crate::store::set_test_tauri_store_path(None);
    }

    /// Closing while a Save As Project waits behind a render keeps the
    /// window until the copy is written, then closes it.
    #[gpui::test]
    fn a_close_during_a_queued_project_copy_waits_for_it(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        let dest_dir = tempfile::tempdir().unwrap();
        let dest = dest_dir.path().join("Copy.cap");
        let target = dest.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.with_output_image(window, cx, |_, _, _, _| {});
            editor.save_to(SaveFormat::Project, target, window, cx);
            editor.close_saving_edits(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1, "the window waits for the copy");
        assert!(!dest.exists());

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 2, "one render for the copy");
        assert!(edited_path(&dest).is_file(), "the copy is written");
        assert!(cx.windows().is_empty(), "then the window closes");
        crate::store::set_test_tauri_store_path(None);
    }

    /// A turn while the copy renders rewrites the bundle's canvas file; the
    /// copy keeps the canvas its image was drawn with.
    #[gpui::test]
    fn a_project_copy_keeps_the_canvas_it_was_drawn_with(cx: &mut gpui::TestAppContext) {
        use super::super::model::CanvasEdit;

        let (fixture, cx) = save_fixture(cx, true);
        let drawn = CanvasEdit {
            quarter_turns: 1,
            ..CanvasEdit::default()
        };
        drawn.save(&fixture.bundle).unwrap();
        let dest_dir = tempfile::tempdir().unwrap();
        let dest = dest_dir.path().join("Copy.cap");
        let target = dest.clone();
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.save_to(SaveFormat::Project, target, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1, "the copy is rendering");
        CanvasEdit {
            quarter_turns: 2,
            ..CanvasEdit::default()
        }
        .save(&fixture.bundle)
        .unwrap();

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert!(edited_path(&dest).is_file());
        assert_eq!(CanvasEdit::load(&dest).quarter_turns, drawn.quarter_turns);
        crate::store::set_test_tauri_store_path(None);
    }

    /// Two Save As Project requests while a render holds the output: both
    /// copies are made, in order, once each.
    #[gpui::test]
    fn two_project_copies_during_a_render_both_save(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        let dest_dir = tempfile::tempdir().unwrap();
        let first = dest_dir.path().join("First.cap");
        let second = dest_dir.path().join("Second.cap");
        let targets = (first.clone(), second.clone());
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.with_output_image(window, cx, |_, _, _, _| {});
            editor.save_to(SaveFormat::Project, targets.0, window, cx);
            editor.save_to(SaveFormat::Project, targets.1, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 1, "both copies wait for the render");

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 3, "one render for each copy");
        assert!(edited_path(&first).is_file(), "the first copy is saved");
        assert!(edited_path(&second).is_file(), "and the second");
        let modified = |path: &Path| std::fs::metadata(path).unwrap().modified().unwrap();
        assert!(modified(&edited_path(&first)) <= modified(&edited_path(&second)));
        crate::store::set_test_tauri_store_path(None);
    }

    /// Two Save As Project requests for one place, queued behind a render:
    /// the second starts only once the first copy has ended, both complete,
    /// and nothing of either is left beside the copy.
    #[gpui::test]
    fn queued_project_copies_run_one_at_a_time(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        let (fixture, cx) = save_fixture(cx, true);
        let most = Rc::new(Cell::new(0));
        let seen = most.clone();
        let _observer = cx.update(|_, cx| {
            cx.observe(&fixture.editor, move |editor, cx| {
                let running = editor.read(cx).canvas.output.projects_running;
                seen.set(seen.get().max(running));
            })
        });
        let dest_dir = tempfile::tempdir().unwrap();
        let dest = dest_dir.path().join("Copy.cap");
        let targets = (dest.clone(), dest.clone());
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.with_output_image(window, cx, |_, _, _, _| {});
            editor.save_to(SaveFormat::Project, targets.0, window, cx);
            editor.save_to(SaveFormat::Project, targets.1, window, cx);
        });
        cx.run_until_parked();

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 3, "one render for each copy");
        assert_eq!(most.get(), 1, "never two copies at once");
        assert!(edited_path(&dest).is_file());
        assert!(cap_project::ProjectConfiguration::load(&dest).is_ok());
        let left: Vec<_> = std::fs::read_dir(dest_dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["Copy.cap"]);
        fixture.editor.read_with(cx, |editor, _| {
            assert!(!editor.project_copy_pending());
        });
        crate::store::set_test_tauri_store_path(None);
    }

    /// Done while two Save As Project copies wait behind a render: the edit
    /// is saved, both copies complete, then the window closes.
    #[gpui::test]
    fn done_during_queued_project_copies_closes_after_them(cx: &mut gpui::TestAppContext) {
        let (fixture, cx) = save_fixture(cx, true);
        let dest_dir = tempfile::tempdir().unwrap();
        let first = dest_dir.path().join("First.cap");
        let second = dest_dir.path().join("Second.cap");
        let targets = (first.clone(), second.clone());
        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.with_output_image(window, cx, |_, _, _, _| {});
            editor.save_to(SaveFormat::Project, targets.0, window, cx);
            editor.save_to(SaveFormat::Project, targets.1, window, cx);
            editor.save_and_close(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        assert!(!first.exists() && !second.exists());

        fixture.release.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(fixture.renders(), 4, "the copies and Done's write");
        assert!(
            edited_path(&fixture.bundle).is_file(),
            "Done saved the edit"
        );
        assert!(edited_path(&first).is_file(), "the first copy is saved");
        assert!(edited_path(&second).is_file(), "and the second");
        assert!(cx.windows().is_empty(), "then the window closes");
        crate::store::set_test_tauri_store_path(None);
    }

    /// A copy over a saved project that fails part way leaves that project
    /// as it was, and nothing of the attempt beside it.
    #[cfg(unix)]
    #[test]
    fn a_failed_project_copy_keeps_the_project_it_would_replace() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("original.png"), b"new").unwrap();
        let unreadable = bundle.join("unreadable.png");
        std::fs::write(&unreadable, b"x").unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&unreadable).is_ok() {
            // Running as root: nothing here can fail to read.
            return;
        }
        let dest = dir.path().join("Saved.cap");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("original.png"), b"old").unwrap();

        let project = cap_project::ProjectConfiguration::default();
        assert!(copy_bundle(&bundle, &dest, &project, &Default::default(), &plain_edit()).is_err());
        assert_eq!(std::fs::read(dest.join("original.png")).unwrap(), b"old");
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(left.is_empty(), "{left:?}");

        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o644)).unwrap();
        copy_bundle(&bundle, &dest, &project, &Default::default(), &plain_edit()).unwrap();
        assert_eq!(std::fs::read(dest.join("original.png")).unwrap(), b"new");
        let left = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, 2, "only the capture and its copy");
    }

    /// The folders built beside a copy stay within the 255-byte name limit
    /// however long the project's name is, and stay unique.
    #[test]
    fn a_project_copy_with_a_name_at_the_length_limit_saves() {
        let wide = Path::new("/tmp").join(format!("{}.cap", "é".repeat(125)));
        for purpose in ["saving", "replaced"] {
            let name = sibling(&wide, purpose);
            let name = name.file_name().unwrap().to_str().unwrap();
            assert!(name.len() <= 255, "{name}");
            assert!(name.starts_with(".éé") && name.contains(purpose), "{name}");
        }
        assert_ne!(sibling(&wide, "saving"), sibling(&wide, "saving"));

        // Windows paths stop at 260 characters, before a name this long fits.
        if cfg!(windows) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("original.png"), b"png").unwrap();
        let dest = dir.path().join(format!("{}.cap", "a".repeat(251)));
        let (project, edit) = (cap_project::ProjectConfiguration::default(), plain_edit());
        copy_bundle(&bundle, &dest, &project, &Default::default(), &edit).unwrap();
        copy_bundle(&bundle, &dest, &project, &Default::default(), &edit).unwrap();
        assert_eq!(std::fs::read(dest.join("original.png")).unwrap(), b"png");
        let left = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, 2, "only the capture and its copy");
    }

    /// The copy cannot move into place: the project it replaces goes back,
    /// and when that is refused too the error says where it was left.
    #[test]
    fn a_previous_project_that_cannot_be_put_back_is_named() {
        let refused =
            || -> std::io::Result<()> { Err(std::io::ErrorKind::PermissionDenied.into()) };
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let dest = dir.path().join("Saved.cap");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("original.png"), b"old").unwrap();

        let failed = replace_with(&staging, &dest, |from, to| {
            if from == staging {
                refused()
            } else {
                std::fs::rename(from, to)
            }
        })
        .unwrap_err();
        assert!(failed.kept_at.is_none());
        assert_eq!(std::fs::read(dest.join("original.png")).unwrap(), b"old");

        let failed = replace_with(&staging, &dest, |from, to| {
            if to == dest {
                refused()
            } else {
                std::fs::rename(from, to)
            }
        })
        .unwrap_err();
        let kept_at = failed
            .kept_at
            .expect("the error names where the project is");
        assert_eq!(kept_at.parent(), dest.parent());
        assert_eq!(std::fs::read(kept_at.join("original.png")).unwrap(), b"old");
        assert!(!dest.exists());
    }

    #[test]
    fn the_copy_fade_follows_the_reference_spring() {
        assert_eq!(close_fade_progress(0.), 0.);
        let at = |ms: f64| close_fade_progress(ms / 1000.);
        let t5 = (0..400).map(f64::from).find(|ms| at(*ms) >= 0.05).unwrap();
        let t95 = (0..400).map(f64::from).find(|ms| at(*ms) >= 0.95).unwrap();
        // Reference: about 108 ms from 5% to 95%, settled by about 120-150 ms.
        assert!((t95 - t5 - 108.).abs() <= 16., "{t5} {t95}");
        let end = (0..400).map(f64::from).find(|ms| at(*ms) >= CLOSE_FADE_END).unwrap();
        assert!(end <= 170., "{end}");
        assert!((1..400).all(|ms| at(f64::from(ms)) >= at(f64::from(ms - 1))));
    }

    #[test]
    fn unique_names_count_up() {
        let dir = tempfile::tempdir().unwrap();
        let first = unique_path(dir.path(), "Shot", "png");
        assert_eq!(first.file_name().unwrap(), "Shot.png");
        std::fs::write(&first, b"").unwrap();
        assert_eq!(unique_path(dir.path(), "Shot", "png").file_name().unwrap(), "Shot 2.png");
    }

    #[test]
    fn same_named_captures_never_share_a_temporary_image() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (
            dir.path().join("a").join("Shot.cap"),
            dir.path().join("b").join("Shot.cap"),
        );
        let red = RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let blue = RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 255, 255]));
        let first_file = write_temp_png(&red, &first, "Shot", "drag").unwrap();
        let second_file = write_temp_png(&blue, &second, "Shot", "drag").unwrap();
        assert_ne!(first_file, second_file);
        assert_eq!(
            first_file.file_name().unwrap(),
            "Shot.png",
            "the drop keeps the capture's name"
        );
        assert_eq!(image::open(&first_file).unwrap().to_rgba8(), red);
        assert_eq!(image::open(&second_file).unwrap().to_rgba8(), blue);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn temporary_images_never_land_in_the_shared_temp_folder() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shared.cap");
        let red = RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let file = write_temp_png(&red, &bundle, "Shot", "drag").unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let folder = file.parent().unwrap();
        let (dir_mode, root_mode) = (mode(folder), mode(folder.parent().unwrap()));
        let shared = file.starts_with(std::env::temp_dir());
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(file.parent().unwrap());
        assert!(!shared, "{} is in the shared temp folder", file.display());
        assert_eq!((dir_mode, root_mode), (0o700, 0o700));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_newer_temporary_image_replaces_the_one_before() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let bundle = root.path().join("Shot.cap");
        let red = RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let blue = RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 255, 255]));
        let first = write_temp_png_in(root.path(), &red, &bundle, "Shot", "drag").unwrap();
        let print = write_temp_png_in(root.path(), &red, &bundle, "Shot", "print").unwrap();
        let second = write_temp_png_in(root.path(), &blue, &bundle, "Shot", "drag").unwrap();
        assert_ne!(first.parent(), second.parent());
        assert_eq!(second.file_name().unwrap(), "Shot.png");
        assert!(!first.exists() && !first.parent().unwrap().exists());
        assert!(print.exists(), "another purpose keeps its file");
        assert_eq!(image::open(&second).unwrap().to_rgba8(), blue);
    }

    #[test]
    fn apple_colours_scale_to_eight_bits() {
        assert_eq!(parse_apple_color("65535, 0, 32896\n"), Some([255, 0, 128]));
        assert_eq!(parse_apple_color(""), None);
        assert_eq!(parse_apple_color("1, 2"), None);
    }

    #[gpui::test]
    fn escape_dismisses_menu_selection_and_tool_before_closing_and_flushing(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, cx) = save_fixture(cx, false);
        let escape = || gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse("escape").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };

        fixture.editor.update_in(cx, |editor, window, cx| {
            editor.canvas.background_open = false;
            editor.project.annotations.push(redaction("only", 40.));
            editor.history.record(&editor.project);
            editor.select_tool(crate::screenshot_annotations::Tool::Arrow, cx);
            editor.selected_annotation = Some("only".into());
            editor.toggle_canvas_menu(
                super::super::CanvasMenu::Zoom,
                super::super::CanvasAnchor::Zoom,
                window,
                cx,
            );
            assert!(editor.canvas.menu.is_some());
            assert!(editor.canvas_key_down(&escape(), window, cx));
        });
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            assert!(editor.canvas.menu.is_none());
            assert_eq!(editor.selected_annotation.as_deref(), Some("only"));
            assert_eq!(editor.tool, crate::screenshot_annotations::Tool::Arrow);
        });
        assert_eq!(cx.windows().len(), 1);
        assert!(!edited_path(&fixture.bundle).is_file());

        fixture.editor.update_in(cx, |editor, window, cx| {
            assert!(editor.canvas_key_down(&escape(), window, cx));
        });
        cx.run_until_parked();
        fixture.editor.read_with(cx, |editor, _| {
            assert!(editor.selected_annotation.is_none());
            assert_eq!(editor.tool, crate::screenshot_annotations::Tool::Select);
        });
        assert_eq!(cx.windows().len(), 1);
        assert!(!edited_path(&fixture.bundle).is_file());

        let expected = fixture
            .editor
            .read_with(cx, |editor, _| fixture.expected(&editor.project));
        fixture.editor.update_in(cx, |editor, window, cx| {
            assert!(editor.canvas_key_down(&escape(), window, cx));
        });
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert!(edited_path(&fixture.bundle).is_file());
        let saved = image::open(edited_path(&fixture.bundle)).unwrap().to_rgba8();
        assert_eq!(saved.as_raw(), &expected);
        crate::store::set_test_tauri_store_path(None);
    }
}
