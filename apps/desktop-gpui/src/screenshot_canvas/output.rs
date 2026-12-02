//! Getting the finished image out: Done (save and close), Save as with a
//! format, Copy, Upload, Pin, Share, Drag Me, and the close prompt.

use std::path::{Path, PathBuf};

use gpui::{App, AsyncWindowContext, Context, Global, Window};
use image::RgbaImage;

use crate::i18n::tr;
use crate::screenshot_editor::{ExportDestination, ExportRequest, ScreenshotEditorWindow};
use crate::ui;

/// Saves a finished image the way the screenshot output settings say
/// (location, name, format). Returns where it went, or `None` if the user
/// backed out.
pub type SaveImageHook =
    fn(RgbaImage, Option<PathBuf>, &mut App) -> gpui::Task<Result<Option<PathBuf>, String>>;
/// Pins an image file to the screen.
pub type PinHook = fn(PathBuf, &mut App);

#[derive(Default)]
struct OutputHooks {
    save: Option<SaveImageHook>,
    pin: Option<PinHook>,
}

impl Global for OutputHooks {}

/// Route Done and quick saves through the screenshot output settings.
/// Registered at startup by the output settings module.
#[allow(dead_code)]
pub fn register_save_hook(hook: SaveImageHook, cx: &mut App) {
    cx.default_global::<OutputHooks>().save = Some(hook);
}

/// Turn on the bottom bar's Pin button. Registered at startup by the pin
/// module.
#[allow(dead_code)]
pub fn register_pin_hook(hook: PinHook, cx: &mut App) {
    cx.default_global::<OutputHooks>().pin = Some(hook);
}

fn save_hook(cx: &App) -> Option<SaveImageHook> {
    cx.try_global::<OutputHooks>().and_then(|hooks| hooks.save)
}

pub(crate) fn pin_hook(cx: &App) -> Option<PinHook> {
    cx.try_global::<OutputHooks>().and_then(|hooks| hooks.pin)
}

/// Window state for the output actions.
#[derive(Default)]
pub struct OutputState {
    pub(crate) prompt_open: bool,
    pub(crate) busy: bool,
    /// A rendered copy for Drag Me, and the project revision it shows.
    pub(crate) drag_file: Option<(u64, PathBuf)>,
    pub(crate) drag_task: Option<gpui::Task<()>>,
}

/// Save as formats, in menu order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFormat {
    /// The editable bundle: annotations and styling stay live.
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

pub fn save_as_menu_items() -> Vec<ui::MenuItem> {
    SaveFormat::all()
        .into_iter()
        .map(|format| ui::MenuItem::new(format.label(), format == SaveFormat::Png))
        .collect()
}

/// `name.ext` beside nothing else of that name in `dir`: `name 2.ext`, ...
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
    image::RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0;
        let a = u16::from(a);
        let over = |c: u8| ((u16::from(c) * a + 255 * (255 - a)) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

/// Encode `image` as `format` (not Project) into `path`.
pub fn write_image(image: &RgbaImage, format: SaveFormat, path: &Path) -> Result<(), String> {
    match format {
        SaveFormat::Png => {
            let bytes = crate::screenshot_export::encode_rgba_png(image.as_raw(), image.width(), image.height())?;
            std::fs::write(path, bytes).map_err(|error| error.to_string())
        }
        SaveFormat::Jpeg => {
            let file = std::fs::File::create(path).map_err(|error| error.to_string())?;
            let mut writer = std::io::BufWriter::new(file);
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, 92)
                .encode_image(&flatten_onto_white(image))
                .map_err(|error| error.to_string())
        }
        SaveFormat::WebP => {
            let file = std::fs::File::create(path).map_err(|error| error.to_string())?;
            let writer = std::io::BufWriter::new(file);
            image::codecs::webp::WebPEncoder::new_lossless(writer)
                .encode(image.as_raw(), image.width(), image.height(), image::ExtendedColorType::Rgba8)
                .map_err(|error| error.to_string())
        }
        SaveFormat::Heic => write_heic(image, path),
        SaveFormat::Project => Err("A project is not an image".into()),
    }
}

/// HEIC through the system's own encoder (`sips`), from a PNG.
#[cfg(target_os = "macos")]
fn write_heic(image: &RgbaImage, path: &Path) -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let png = dir.path().join("image.png");
    write_image(image, SaveFormat::Png, &png)?;
    let status = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "heic"])
        .arg(&png)
        .arg("--out")
        .arg(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|error| error.to_string())?;
    if status.success() && path.exists() {
        Ok(())
    } else {
        Err("HEIC encoding failed".into())
    }
}

#[cfg(not(target_os = "macos"))]
fn write_heic(_image: &RgbaImage, _path: &Path) -> Result<(), String> {
    Err("HEIC is only available on macOS".into())
}

/// Copy the bundle directory to `dest` (a `.cap` folder), so it opens in the
/// editor with every annotation still editable.
pub fn copy_bundle(bundle: &Path, dest: &Path) -> Result<(), String> {
    if dest.starts_with(bundle) {
        return Err("Cannot save a project inside itself".into());
    }
    if dest.exists() {
        std::fs::remove_dir_all(dest).map_err(|error| error.to_string())?;
    }
    copy_dir(bundle, dest).map_err(|error| error.to_string())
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

/// The system colour picker, where there is one (macOS). Off the UI thread.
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

/// `"65535, 0, 32896"` (16-bit channels) to 8-bit RGB.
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
    fn output_name(&self) -> String {
        self.bundle
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("Screenshot")
            .to_string()
    }

    /// Render the finished image (styled, annotations baked in) and hand it
    /// to `then` on the UI thread.
    pub(crate) fn with_output_image(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, RgbaImage, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.canvas.output.busy || self.exporting {
            return;
        }
        let Some(export_tx) = self.export_tx.clone() else {
            return;
        };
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
                        this.toast_error(error, window, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -- Done and Save as ---------------------------------------------------

    /// Done / Cmd+S: save the way the output settings say, then close.
    pub(crate) fn save_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.output_name();
        let bundle = self.bundle.clone();
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let saved = match cx.update(|_, cx| save_hook(cx)).ok().flatten() {
                    Some(hook) => match cx.update(|_, cx| hook(image, Some(bundle), cx)) {
                        Ok(task) => task.await.map(|path| path.is_some()),
                        Err(_) => return,
                    },
                    None => save_with_panel(image, SaveFormat::Png, &name, cx).await,
                };
                this.update_in(cx, |this, window, cx| match saved {
                    Ok(true) => this.close_editor(window, cx),
                    Ok(false) => {}
                    Err(error) => {
                        tracing::error!("saving the screenshot failed: {error}");
                        this.toast_error(error, window, cx);
                    }
                })
                .ok();
            })
            .detach();
        });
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
        // Option on the click (or the shortcut) skips the dialog.
        if window.modifiers().alt {
            self.save_as_quick(format, window, cx);
        } else {
            self.save_as(format, window, cx);
        }
    }

    /// Save as `format` through the save panel.
    pub(crate) fn save_as(&mut self, format: SaveFormat, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.output_name();
        if format == SaveFormat::Project {
            let bundle = self.bundle.clone();
            // Write the pending config first so the copy has every edit.
            self.pending_save().borrow_mut().flush();
            cx.spawn_in(window, async move |this, cx| {
                let Some(dest) = crate::platform::save_file_panel_async(&format!("{name}.cap"), &["cap"], cx).await else {
                    return;
                };
                let dest = if dest.extension().is_some_and(|ext| ext == "cap") {
                    dest
                } else {
                    dest.with_extension("cap")
                };
                let copied = cx
                    .background_executor()
                    .spawn(async move { copy_bundle(&bundle, &dest) })
                    .await;
                this.update_in(cx, |this, window, cx| match copied {
                    Ok(()) => this.toast_success(tr::screenshot_editor::toast::saved(), window, cx),
                    Err(error) => this.toast_error(error, window, cx),
                })
                .ok();
            })
            .detach();
            return;
        }
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let saved = save_with_panel(image, format, &name, cx).await;
                this.update_in(cx, |this, window, cx| match saved {
                    Ok(true) => this.toast_success(tr::screenshot_editor::toast::saved(), window, cx),
                    Ok(false) => {}
                    Err(error) => this.toast_error(error, window, cx),
                })
                .ok();
            })
            .detach();
        });
    }

    /// Option held: save straight to the default place, no dialog.
    pub(crate) fn save_as_quick(&mut self, format: SaveFormat, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.output_name();
        let bundle = self.bundle.clone();
        let hook = save_hook(cx).filter(|_| format == SaveFormat::Png);
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let saved = match hook {
                    Some(hook) => match cx.update(|_, cx| hook(image, Some(bundle), cx)) {
                        Ok(task) => task.await,
                        Err(_) => return,
                    },
                    None => {
                        let dir = dirs::desktop_dir()
                            .or_else(dirs::home_dir)
                            .unwrap_or_else(std::env::temp_dir);
                        cx.background_executor()
                            .spawn(async move {
                                let format = if format == SaveFormat::Project { SaveFormat::Png } else { format };
                                let path = unique_path(&dir, &name, format.extension());
                                write_image(&image, format, &path).map(|()| Some(path))
                            })
                            .await
                    }
                };
                this.update_in(cx, |this, window, cx| match saved {
                    Ok(Some(_)) => this.toast_success(tr::screenshot_editor::toast::saved(), window, cx),
                    Ok(None) => {}
                    Err(error) => this.toast_error(error, window, cx),
                })
                .ok();
            })
            .detach();
        });
    }

    // -- Copy, Upload, Pin, Share -------------------------------------------

    /// Shift+Cmd+C and the bottom bar's Copy: the existing clipboard export.
    pub(crate) fn copy_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.export_image(ExportDestination::Clipboard, window, cx);
    }

    /// Cmd+U and the bottom bar's Upload: Cap's share link.
    pub(crate) fn upload_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.share_screenshot(window, cx);
    }

    pub(crate) fn pin_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hook) = pin_hook(cx) else {
            return;
        };
        let name = self.output_name();
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let written = cx
                    .background_executor()
                    .spawn(async move { write_temp_png(&image, &name, "pin") })
                    .await;
                match written {
                    Ok(path) => {
                        cx.update(|_, cx| hook(path, cx)).ok();
                    }
                    Err(error) => {
                        this.update_in(cx, |this, window, cx| this.toast_error(error, window, cx))
                            .ok();
                    }
                }
            })
            .detach();
        });
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn share_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.output_name();
        let anchor = self.canvas.anchor_bounds(super::CanvasAnchor::Share);
        self.with_output_image(window, cx, move |_this, image, window, cx| {
            cx.spawn_in(window, async move |this, cx| {
                let written = cx
                    .background_executor()
                    .spawn(async move { write_temp_png(&image, &name, "share") })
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

    // -- Drag Me -----------------------------------------------------------

    /// Hovering the handle renders the file a drag will carry, so the press
    /// can start the drag at once.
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
        self.with_output_image(window, cx, move |this, image, window, cx| {
            this.canvas.output.drag_task = Some(cx.spawn_in(window, async move |this, cx| {
                let written = cx
                    .background_executor()
                    .spawn(async move { write_temp_png(&image, &name, "drag") })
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

    /// The press on Drag Me: start an AppKit file drag of the rendered copy.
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
                if !crate::platform::begin_file_drag(window, &path) {
                    tracing::warn!("the drag-out session did not start");
                }
            }
            None => self.prepare_drag_file(window, cx),
        }
    }

    // -- Closing -------------------------------------------------------------

    /// Escape with nothing else to dismiss asks whether to save first.
    pub(crate) fn escape_to_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.active_popover.is_some()
            || self.menu.is_some()
            || self.canvas.menu.is_some()
            || self.selected_annotation.is_some()
            || self.tool != crate::screenshot_annotations::Tool::Select
        {
            return false;
        }
        if self.canvas.background_open {
            self.canvas.background_open = false;
            cx.notify();
            return true;
        }
        self.canvas.output.prompt_open = true;
        let answer = window.prompt(
            gpui::PromptLevel::Info,
            tr::screenshot_canvas::close::title(),
            Some(tr::screenshot_canvas::close::detail()),
            &[
                gpui::PromptButton::Ok(tr::common::save().into()),
                gpui::PromptButton::Other(tr::common::close().into()),
                gpui::PromptButton::Cancel(tr::common::cancel().into()),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let choice = answer.await.ok();
            this.update_in(cx, |this, window, cx| {
                this.canvas.output.prompt_open = false;
                match choice {
                    Some(0) => this.save_and_close(window, cx),
                    Some(1) => this.close_editor(window, cx),
                    _ => {}
                }
            })
            .ok();
        })
        .detach();
        true
    }
}

/// One export render plus the annotation composite, as straight RGBA.
async fn render_output(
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

/// Ask where, then write. `Ok(false)` when the user cancelled.
async fn save_with_panel(
    image: RgbaImage,
    format: SaveFormat,
    name: &str,
    cx: &mut AsyncWindowContext,
) -> Result<bool, String> {
    let extension = format.extension();
    let Some(dest) =
        crate::platform::save_file_panel_async(&format!("{name}.{extension}"), &[extension], cx).await
    else {
        return Ok(false);
    };
    cx.background_executor()
        .spawn(async move { write_image(&image, format, &dest) })
        .await
        .map(|()| true)
}

/// A PNG in the temp folder named after the screenshot, for drags, pins and
/// shares that need a file.
fn write_temp_png(image: &RgbaImage, name: &str, purpose: &str) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("cap-screenshot-output").join(purpose);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let safe: String = name
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':') { '-' } else { c })
        .collect();
    let path = dir.join(format!("{safe}.png"));
    write_image(image, SaveFormat::Png, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn every_image_format_writes_a_readable_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut image = RgbaImage::from_pixel(8, 4, image::Rgba([200, 10, 10, 255]));
        image.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        for format in [SaveFormat::Png, SaveFormat::Jpeg, SaveFormat::WebP] {
            let path = dir.path().join(format!("out.{}", format.extension()));
            write_image(&image, format, &path).unwrap();
            let read = image::open(&path).unwrap();
            assert_eq!((read.width(), read.height()), (8, 4), "{format:?}");
        }
        // JPEG has no alpha: clear pixels land on white.
        let clear = RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 0]));
        let clear_path = dir.path().join("clear.jpg");
        write_image(&clear, SaveFormat::Jpeg, &clear_path).unwrap();
        let jpeg = image::open(&clear_path).unwrap().to_rgb8();
        assert!(jpeg.pixels().all(|p| p.0.iter().all(|c| *c > 245)));
        assert!(write_image(&image, SaveFormat::Project, &dir.path().join("x")).is_err());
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
        copy_bundle(&bundle, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("original.png")).unwrap(), b"png");
        assert!(dest.join("sub").join("x").exists());
        assert!(copy_bundle(&bundle, &bundle.join("inner.cap")).is_err());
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
    fn apple_colours_scale_to_eight_bits() {
        assert_eq!(parse_apple_color("65535, 0, 32896\n"), Some([255, 0, 128]));
        assert_eq!(parse_apple_color(""), None);
        assert_eq!(parse_apple_color("1, 2"), None);
    }
}
