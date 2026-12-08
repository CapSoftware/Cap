
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, Context, Global, Window};

use super::model::{self, CanvasLayer, Side};
use crate::app_windows::AppWindows;
use crate::i18n::tr;
use crate::screenshot_editor::ScreenshotEditorWindow;
use crate::ui;

const PENDING_CAPTURE_TTL: Duration = Duration::from_secs(120);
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

pub fn next_layer_name(bundle: &Path, taken: &[CanvasLayer]) -> String {
    (1..)
        .map(|n| format!("layer-{n}.png"))
        .find(|name| !bundle.join(name).exists() && !taken.iter().any(|layer| &layer.file == name))
        .unwrap_or_else(|| "layer.png".into())
}

fn import_layer(source: &Path, dest: &Path) -> Result<(u32, u32), String> {
    let image = cap_gpui_kernels::codec::open_image(source)
        .map_err(|error| format!("Could not open the image: {error}"))?
        .into_rgba8();
    let (width, height) = image.dimensions();
    if width > model::MAX_CANVAS || height > model::MAX_CANVAS {
        return Err(tr::screenshot_editor::error::too_large(width, height));
    }
    super::output::write_image(
        &image,
        super::output::SaveFormat::Png,
        dest,
        &Default::default(),
    )?;
    Ok((width, height))
}

struct PendingCapture {
    bundle: PathBuf,
    started: Instant,
}

impl Global for PendingCapture {}

pub fn cancel_pending_capture(cx: &mut App) {
    if cx.has_global::<PendingCapture>() {
        cx.remove_global::<PendingCapture>();
    }
}

pub fn claim_capture(png: Option<&Path>, cx: &mut App) -> bool {
    let Some(pending) = cx.try_global::<PendingCapture>() else {
        return false;
    };
    let Some(png) = png else {
        cx.remove_global::<PendingCapture>();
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
            view.add_image_layer(png, Some(captured_bundle), Side::Bottom, window, cx);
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

    pub(crate) fn add_image_from_capture(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.reloading {
            return;
        }
        cx.set_global(PendingCapture {
            bundle: self.bundle.clone(),
            started: Instant::now(),
        });
        cx.defer(|cx| {
            crate::app_windows::arm_screenshot_picker(crate::main_window::TargetType::Area, cx);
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
            this.update_in(cx, |this, window, cx| this.add_image_layer(path, None, Side::Bottom, window, cx))
                .ok();
        })
        .detach();
    }

    pub(crate) fn add_dropped_files(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let side = self
            .canvas
            .file_drag
            .take()
            .and_then(|point| self.drop_side_at(point))
            .unwrap_or(Side::Bottom);
        let Some(path) = paths.iter().find(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        }) else {
            return;
        };
        self.add_image_layer(path.clone(), None, side, window, cx);
    }

    /// The drop zone under `point` while a file is dragged over the canvas.
    pub(crate) fn drop_side_at(&self, point: gpui::Point<gpui::Pixels>) -> Option<Side> {
        let area = self.preview_area.get()?;
        drop_side(
            (
                f32::from(area.origin.x),
                f32::from(area.origin.y),
                f32::from(area.size.width),
                f32::from(area.size.height),
            ),
            (f32::from(point.x), f32::from(point.y)),
        )
    }

    pub(crate) fn add_image_layer(
        &mut self,
        source: PathBuf,
        remove_after: Option<PathBuf>,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas.reloading || self.canvas.importing || self.canvas.crop.is_some() {
            return;
        }
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        self.canvas.importing = true;
        let bundle = self.bundle.clone();
        let name = next_layer_name(&bundle, &info.edit.layers);
        cx.spawn_in(window, async move |this, cx| {
            let dest = bundle.join(&name);
            let imported = cx
                .background_executor()
                .spawn(async move {
                    let size = import_layer(&source, &dest);
                    if size.is_ok()
                        && let Some(capture) = remove_after
                        && let Err(error) = crate::library::delete_screenshot(&capture)
                    {
                        tracing::warn!("removing the capture after combining failed: {error}");
                    }
                    size
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.canvas.importing = false;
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
                let side = model::unoriented_side(
                    side,
                    info.edit.quarter_turns,
                    info.edit.flip_horizontal,
                    info.edit.flip_vertical,
                );
                let (x, y) = model::place_beside(bounds, size, side);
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

/// Which side a file dropped at `point` goes to: the band along the nearest
/// edge of the canvas (a quarter of its height or width), else none.
pub fn drop_side(area: (f32, f32, f32, f32), point: (f32, f32)) -> Option<Side> {
    let (x, y, w, h) = area;
    if w <= 0. || h <= 0. {
        return None;
    }
    let nx = (point.0 - x) / w;
    let ny = (point.1 - y) / h;
    if !(0. ..=1.).contains(&nx) || !(0. ..=1.).contains(&ny) {
        return None;
    }
    let edges = [
        (ny, Side::Top),
        (1. - ny, Side::Bottom),
        (nx, Side::Left),
        (1. - nx, Side::Right),
    ];
    let (distance, side) = edges
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or((1., Side::Bottom));
    (distance <= DROP_BAND).then_some(side)
}

/// Each zone reaches a quarter of the way into the canvas.
pub const DROP_BAND: f32 = 0.25;

pub fn drop_zone_label(side: Side) -> &'static str {
    match side {
        Side::Top => tr::screenshot_canvas::add::place_top(),
        Side::Bottom => tr::screenshot_canvas::add::place_bottom(),
        Side::Left => tr::screenshot_canvas::add::place_left(),
        Side::Right => tr::screenshot_canvas::add::place_right(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_near_an_edge_go_to_that_side() {
        let area = (100., 50., 800., 400.);
        assert_eq!(drop_side(area, (500., 60.)), Some(Side::Top));
        assert_eq!(drop_side(area, (500., 440.)), Some(Side::Bottom));
        assert_eq!(drop_side(area, (110., 250.)), Some(Side::Left));
        assert_eq!(drop_side(area, (890., 250.)), Some(Side::Right));
        assert_eq!(drop_side(area, (500., 250.)), None, "the middle keeps the default");
        assert_eq!(drop_side(area, (10., 250.)), None, "outside the canvas");
    }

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
