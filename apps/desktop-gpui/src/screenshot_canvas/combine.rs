//! Combining images: Add screenshot (take a new one, or choose a file), a
//! file dropped on the editor, and moving the added image to any side. Each
//! added image is copied into the bundle and placed in the canvas edit; the
//! canvas grows to hold it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, Context, Global, Window};

use super::model::{self, CanvasLayer, Side};
use crate::app_windows::AppWindows;
use crate::i18n::tr;
use crate::screenshot_editor::ScreenshotEditorWindow;
use crate::ui;

/// How long a "Take Screenshot" waits for its capture.
const PENDING_CAPTURE_TTL: Duration = Duration::from_secs(300);
const IMAGE_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

pub fn add_menu_items() -> Vec<ui::MenuItem> {
    vec![
        ui::MenuItem::new(
            format!("{}    ⇧⌘I", tr::screenshot_canvas::add::take_screenshot()),
            false,
        ),
        ui::MenuItem::new(
            format!("{}    ⌘I", tr::screenshot_canvas::add::choose_file()),
            false,
        ),
    ]
}

pub fn move_menu_items() -> Vec<ui::MenuItem> {
    Side::ALL
        .into_iter()
        .map(|side| ui::MenuItem::new(side_label(side), false))
        .collect()
}

fn side_label(side: Side) -> &'static str {
    match side {
        Side::Top => tr::screenshot_canvas::add::move_top(),
        Side::Bottom => tr::screenshot_canvas::add::move_bottom(),
        Side::Left => tr::screenshot_canvas::add::move_left(),
        Side::Right => tr::screenshot_canvas::add::move_right(),
    }
}

/// The next free `layer-N.png` in the bundle.
pub fn next_layer_name(bundle: &Path, taken: &[CanvasLayer]) -> String {
    (1..)
        .map(|n| format!("layer-{n}.png"))
        .find(|name| !bundle.join(name).exists() && !taken.iter().any(|layer| &layer.file == name))
        .unwrap_or_else(|| "layer.png".into())
}

/// Decode `source` and write it into the bundle as PNG. Returns its size.
fn import_layer(source: &Path, dest: &Path) -> Result<(u32, u32), String> {
    let image = cap_gpui_kernels::codec::open_image(source)
        .map_err(|error| format!("Could not open the image: {error}"))?
        .into_rgba8();
    let (width, height) = image.dimensions();
    if width > model::MAX_CANVAS || height > model::MAX_CANVAS {
        return Err(tr::screenshot_editor::error::too_large(width, height));
    }
    super::output::write_image(&image, super::output::SaveFormat::Png, dest)?;
    Ok((width, height))
}

/// A "Take Screenshot" in flight: the editor its capture belongs to.
struct PendingCapture {
    bundle: PathBuf,
    started: Instant,
}

impl Global for PendingCapture {}

/// Called first thing when a capture finishes: if an editor asked for it,
/// the image goes into that editor instead of becoming its own screenshot.
pub fn claim_capture(png: &Path, cx: &mut App) -> bool {
    let Some(pending) = cx.try_global::<PendingCapture>() else {
        return false;
    };
    let bundle = pending.bundle.clone();
    let fresh = pending.started.elapsed() < PENDING_CAPTURE_TTL;
    cx.remove_global::<PendingCapture>();
    if !fresh {
        return false;
    }
    let handle = cx
        .global::<AppWindows>()
        .screenshot_editors
        .iter()
        .find(|(_, handle)| {
            handle
                .read_with(&*cx, |view, _| view.bundle == bundle)
                .unwrap_or(false)
        })
        .map(|(_, handle)| *handle);
    let Some(handle) = handle else {
        return false;
    };
    let Some(captured_bundle) = crate::screenshot_editor::resolve_bundle(png) else {
        return false;
    };
    {
        let windows = cx.global_mut::<AppWindows>();
        windows.main_hidden_for_picker = false;
        windows.main_visible_before_picker = false;
    }
    let png = png.to_path_buf();
    handle
        .update(cx, |view, window, cx| {
            view.add_image_layer(png, Some(captured_bundle), window, cx);
            window.activate_window();
        })
        .ok();
    cx.activate(true);
    true
}

impl ScreenshotEditorWindow {
    pub(crate) fn commit_add_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match index {
            0 => self.add_image_from_capture(window, cx),
            1 => self.add_image_from_file(window, cx),
            _ => {}
        }
    }

    pub(crate) fn commit_move_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(side) = Side::ALL.get(index).copied() else {
            return;
        };
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        let mut next = info.edit.clone();
        if !model::move_last_layer(info.original, &info.layer_sizes, &mut next, side) {
            return;
        }
        next.crop = None;
        next.resize = None;
        self.apply_canvas_edit(next, false, window, cx);
    }

    /// Take a new area screenshot and add it to this one.
    pub(crate) fn add_image_from_capture(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.reloading {
            return;
        }
        cx.set_global(PendingCapture {
            bundle: self.bundle.clone(),
            started: Instant::now(),
        });
        cx.defer(|cx| {
            crate::app_windows::set_recording_mode(crate::main_window::Mode::Screenshot, cx);
            crate::app_windows::arm_target_mode(crate::main_window::TargetType::Area, cx);
        });
    }

    pub(crate) fn add_image_from_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.reloading {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "linux")]
            let picked = crate::platform::open_file_panel_async(
                &[(tr::screenshot_editor::background::image_files(), &IMAGE_EXTENSIONS[..])],
                None,
                cx,
            )
            .await;
            #[cfg(not(target_os = "linux"))]
            let picked = crate::platform::open_image_panel(&IMAGE_EXTENSIONS);
            let Some(path) = picked else {
                return;
            };
            this.update_in(cx, |this, window, cx| this.add_image_layer(path, None, window, cx))
                .ok();
        })
        .detach();
    }

    /// Files dropped on the editor: the first image becomes a new layer.
    pub(crate) fn add_dropped_files(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = paths.iter().find(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        }) else {
            return;
        };
        self.add_image_layer(path.clone(), None, window, cx);
    }

    /// Copy `source` into the bundle and place it below everything else.
    /// `remove_after` is a capture bundle made only to carry the image.
    pub(crate) fn add_image_layer(
        &mut self,
        source: PathBuf,
        remove_after: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas.reloading || self.canvas.crop.is_some() {
            return;
        }
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        let bundle = self.bundle.clone();
        let name = next_layer_name(&bundle, &info.edit.layers);
        cx.spawn_in(window, async move |this, cx| {
            let dest = bundle.join(&name);
            let imported = cx
                .background_executor()
                .spawn(async move {
                    let size = import_layer(&source, &dest);
                    if let Some(capture) = remove_after
                        && let Err(error) = crate::library::delete_screenshot(&capture)
                    {
                        tracing::warn!("removing the capture after combining failed: {error}");
                    }
                    size
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                crate::app_windows::refresh_screenshot_surfaces(cx);
                let size = match imported {
                    Ok(size) => size,
                    Err(error) => {
                        this.toast_error(error, window, cx);
                        return;
                    }
                };
                let Some(info) = this.canvas.info.clone() else {
                    return;
                };
                let placed: Vec<((u32, u32), i64, i64)> = info
                    .edit
                    .layers
                    .iter()
                    .zip(&info.layer_sizes)
                    .map(|(layer, size)| (*size, layer.x, layer.y))
                    .collect();
                let bounds = model::composed_bounds(info.original, &placed);
                let (x, y) = model::place_beside(bounds, size, Side::Bottom);
                let mut next = info.edit.clone();
                next.layers.push(CanvasLayer { file: name, x, y });
                next.crop = None;
                next.resize = None;
                this.apply_canvas_edit(next, false, window, cx);
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_names_skip_taken_ones() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(next_layer_name(dir.path(), &[]), "layer-1.png");
        std::fs::write(dir.path().join("layer-1.png"), b"").unwrap();
        let taken = vec![CanvasLayer {
            file: "layer-2.png".into(),
            x: 0,
            y: 0,
        }];
        assert_eq!(next_layer_name(dir.path(), &taken), "layer-3.png");
    }

    #[test]
    fn an_imported_image_is_stored_as_png() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("in.jpg");
        image::RgbImage::from_pixel(10, 6, image::Rgb([1, 2, 3]))
            .save(&source)
            .unwrap();
        let dest = dir.path().join("layer-1.png");
        assert_eq!(import_layer(&source, &dest).unwrap(), (10, 6));
        assert_eq!(image::image_dimensions(&dest).unwrap(), (10, 6));
        assert!(import_layer(&dir.path().join("missing.png"), &dest).is_err());
    }

    #[test]
    fn the_add_menu_offers_capture_then_file() {
        let items = add_menu_items();
        assert_eq!(items.len(), 2);
        assert_eq!(move_menu_items().len(), 4);
    }
}
