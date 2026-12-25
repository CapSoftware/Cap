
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
    if let Err(error) = super::output::write_image(
        &image,
        super::output::SaveFormat::Png,
        dest,
        &Default::default(),
    ) {
        let _ = std::fs::remove_file(dest);
        return Err(error);
    }
    Ok((width, height))
}

/// A layer added to the canvas whose edit has not loaded yet. The capture it
/// came from stays in the library until the combined edit has saved and
/// loaded; if that fails the layer file goes instead.
pub(crate) struct PendingCombine {
    pub(crate) layer: PathBuf,
    pub(crate) capture: Option<PathBuf>,
}

impl PendingCombine {
    /// Settle off the main thread, then refresh the screenshot lists: a
    /// capture taken from the Add menu skips the usual post-capture refresh.
    pub(crate) fn settle_then_refresh<T: 'static>(self, loaded: bool, cx: &mut Context<T>) {
        let settled = cx.background_executor().spawn(async move { self.settle(loaded) });
        cx.spawn(async move |_, cx| {
            settled.await;
            cx.update(crate::app_windows::refresh_screenshot_surfaces);
        })
        .detach();
    }

    pub(crate) fn settle(self, loaded: bool) {
        if loaded {
            if let Some(capture) = self.capture
                && let Err(error) = crate::library::delete_screenshot(&capture)
            {
                tracing::warn!("removing the capture after combining failed: {error}");
            }
        } else if let Err(error) = std::fs::remove_file(&self.layer)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("removing the unused layer failed: {error}");
        }
    }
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
            let layer = dest.clone();
            let imported = cx
                .background_executor()
                .spawn(async move { import_layer(&source, &dest) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.canvas.importing = false;
                let size = match imported {
                    Ok(size) => size,
                    Err(error) => {
                        this.toast_error(error, window, cx);
                        if remove_after.is_some() {
                            crate::app_windows::refresh_screenshot_surfaces(cx);
                        }
                        return;
                    }
                };
                let pending = PendingCombine {
                    layer,
                    capture: remove_after,
                };
                let info = match this.canvas.info.clone() {
                    Some(info) if !this.canvas.reloading => info,
                    _ => {
                        pending.settle_then_refresh(false, cx);
                        return;
                    }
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
                this.canvas.pending_combine = Some(pending);
                this.apply_canvas_edit(next, false, window, cx);
                if let Some(pending) = this.canvas.pending_combine.take() {
                    pending.settle_then_refresh(false, cx);
                }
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

    mod adding_a_capture {
        use super::*;
        use gpui::AppContext as _;

        struct Shell(gpui::Entity<ScreenshotEditorWindow>);

        impl gpui::Render for Shell {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                use gpui::{ParentElement as _, Styled as _};
                gpui::div().size_full().child(self.0.clone())
            }
        }

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Twist {
            None,
            UnreadableCapture,
            ReloadStartsDuringImport,
        }

        struct Fixture {
            editor: gpui::Entity<ScreenshotEditorWindow>,
            bundle: PathBuf,
            capture: PathBuf,
            /// Screenshot list refreshes after the capture was handed over.
            refreshes: usize,
            _store: tempfile::TempDir,
            _project: tempfile::TempDir,
        }

        fn write_bundle(bundle: &Path, size: (u32, u32)) {
            std::fs::create_dir_all(bundle).unwrap();
            image::RgbaImage::from_pixel(size.0, size.1, image::Rgba([10, 20, 30, 255]))
                .save(bundle.join("original.png"))
                .unwrap();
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
        }

        fn listed(capture: &Path) -> bool {
            crate::library::list_screenshots()
                .iter()
                .any(|item| item.bundle == capture)
        }

        /// An editor on a capture of `original`, then a new capture of
        /// `added` taken from its Add menu, as `claim_capture` hands it over.
        fn add_capture<'a>(
            cx: &'a mut gpui::TestAppContext,
            name: &str,
            original: (u32, u32),
            added: (u32, u32),
            twist: Twist,
        ) -> (Fixture, &'a mut gpui::VisualTestContext) {
            let store = tempfile::tempdir().unwrap();
            let store_path = store.path().join("store.json");
            std::fs::write(&store_path, "{}").unwrap();
            crate::store::set_test_tauri_store_path(Some(store_path));

            let project = tempfile::tempdir().unwrap();
            let bundle = project.path().join("Editing.cap");
            write_bundle(&bundle, original);
            crate::screenshot_editor::load_source(&bundle).unwrap();
            let info = crate::screenshot_canvas::canvas_info(&bundle).unwrap();

            let capture = crate::library::screenshots_dir().join(format!("{name}.cap"));
            write_bundle(&capture, added);
            if twist == Twist::UnreadableCapture {
                std::fs::write(capture.join("original.png"), b"not a png").unwrap();
            }
            assert!(listed(&capture));

            let path = bundle.clone();
            let (shell, cx) = cx.add_window_view(move |window, cx| {
                Shell(cx.new(|cx| ScreenshotEditorWindow::new(path.clone(), window, cx)))
            });
            let editor = shell.read_with(cx, |shell, _| shell.0.clone());
            let png = capture.join("original.png");
            let from = capture.clone();
            let refreshes = || crate::app_windows::SCREENSHOT_SURFACE_REFRESHES.with(|count| count.get());
            let before = refreshes();
            editor.update_in(cx, |editor, window, cx| {
                editor.canvas.info = Some(info);
                editor.add_image_layer(png, Some(from), Side::Bottom, window, cx);
                if twist == Twist::ReloadStartsDuringImport {
                    editor.canvas.reloading = true;
                }
            });
            cx.run_until_parked();
            let fixture = Fixture {
                editor,
                bundle,
                capture,
                refreshes: refreshes() - before,
                _store: store,
                _project: project,
            };
            (fixture, cx)
        }

        /// A capture that takes the combined canvas past `MAX_CANVAS` cannot
        /// load: the edit goes back, and the capture stays in the library
        /// with no stray layer left in the edited bundle.
        #[gpui::test]
        fn a_combine_that_cannot_load_keeps_the_capture(cx: &mut gpui::TestAppContext) {
            let tall = model::MAX_CANVAS / 2 + 100;
            let (fixture, cx) = add_capture(cx, "too-tall", (100, tall), (100, tall), Twist::None);

            assert!(fixture.capture.join("original.png").is_file(), "the capture was deleted");
            assert!(listed(&fixture.capture), "the library no longer lists the capture");
            assert!(
                !fixture.bundle.join("layer-1.png").exists(),
                "the unused layer file was left behind"
            );
            assert!(model::CanvasEdit::load(&fixture.bundle).layers.is_empty());
            fixture.editor.read_with(cx, |editor, _| {
                assert!(!editor.canvas.reloading && !editor.canvas.importing);
                assert!(editor.canvas.pending_combine.is_none());
                assert!(editor.canvas.info.as_ref().unwrap().edit.layers.is_empty());
            });
            assert!(fixture.refreshes > 0, "the open screenshot lists were not refreshed");
            crate::library::delete_screenshot(&fixture.capture).unwrap();
            crate::store::set_test_tauri_store_path(None);
        }

        #[gpui::test]
        fn a_capture_that_cannot_be_imported_stays_listed(cx: &mut gpui::TestAppContext) {
            let (fixture, cx) = add_capture(cx, "unreadable", (200, 100), (200, 50), Twist::UnreadableCapture);

            assert!(listed(&fixture.capture), "the library no longer lists the capture");
            assert!(!fixture.bundle.join("layer-1.png").exists());
            fixture.editor.read_with(cx, |editor, _| {
                assert!(!editor.canvas.importing);
            });
            assert!(fixture.refreshes > 0, "the open screenshot lists were not refreshed");
            crate::library::delete_screenshot(&fixture.capture).unwrap();
            crate::store::set_test_tauri_store_path(None);
        }

        /// An edit that started reloading while the capture imported wins;
        /// the capture is kept rather than dropped with its layer.
        #[gpui::test]
        fn a_combine_skipped_for_a_running_reload_keeps_the_capture(cx: &mut gpui::TestAppContext) {
            let (fixture, cx) = add_capture(cx, "busy", (200, 100), (200, 50), Twist::ReloadStartsDuringImport);

            assert!(fixture.capture.join("original.png").is_file(), "the capture was deleted");
            assert!(listed(&fixture.capture));
            assert!(!fixture.bundle.join("layer-1.png").exists(), "the unused layer file was left behind");
            fixture.editor.read_with(cx, |editor, _| {
                assert!(editor.canvas.pending_combine.is_none());
            });
            assert!(fixture.refreshes > 0, "the open screenshot lists were not refreshed");
            crate::library::delete_screenshot(&fixture.capture).unwrap();
            crate::store::set_test_tauri_store_path(None);
        }

        #[gpui::test]
        fn a_combine_that_loads_moves_the_capture_into_the_canvas(cx: &mut gpui::TestAppContext) {
            let (fixture, cx) = add_capture(cx, "fits", (200, 100), (200, 50), Twist::None);

            assert!(!fixture.capture.exists(), "the capture should leave the library");
            assert!(!listed(&fixture.capture));
            assert!(fixture.bundle.join("layer-1.png").is_file());
            let saved = model::CanvasEdit::load(&fixture.bundle);
            assert_eq!(saved.layers.len(), 1);
            assert_eq!(saved.layers[0].file, "layer-1.png");
            fixture.editor.read_with(cx, |editor, _| {
                assert!(editor.canvas.pending_combine.is_none());
                assert_eq!(editor.canvas.info.as_ref().unwrap().layer_sizes, vec![(200, 50)]);
            });
            crate::store::set_test_tauri_store_path(None);
        }
    }
}
