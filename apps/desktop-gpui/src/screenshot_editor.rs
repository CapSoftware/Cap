//! The screenshot editor window -- `screenshot_editor.rs` +
//! `routes/screenshot-editor/` in the Tauri app, natively.
//!
//! The Tauri editor styles a still PNG through the same GPU renderer the
//! video editor uses: one `DecodedFrame`, `preserve_screen_alpha: true`, no
//! camera, re-rendered whenever `ProjectConfiguration` changes and pushed to
//! the webview over a websocket (`screenshot_editor.rs:316-476` over there).
//! Here the loop is the same -- `FrameRenderer::render_immediate` on a
//! `tokio::sync::watch` of config revisions -- and the frame skips the
//! websocket: it is un-padded by the pump, kept once as tight RGBA (which is
//! what the Phase 2 mask overlay resamples) and once BGRA-swapped for gpui's
//! atlas.
//!
//! The chrome is `Editor.tsx`'s: a 56px `Header.tsx` whose centre cluster
//! carries the aspect select, the crop button, `AnnotationTools.tsx` and the
//! five styling popovers; `LayersPanel.tsx` on the left; `Preview.tsx` filling
//! the rest with its checkerboard, its zoom HUD and its pan/zoom maths. The
//! annotation engine itself lives behind the seam in
//! [`crate::screenshot_annotations`]; sharing and the crop dialog are Phase 3.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cap_project::{
    BackgroundSource, BorderConfiguration, CornerStyle, ProjectConfiguration, RecordingMeta,
    RecordingMetaInner, ShadowConfiguration, StudioRecordingMeta,
};
use cap_rendering::{
    DecodedFrame, DecodedSegmentFrames, FrameRenderer, ProjectUniforms, RenderOptions,
    RenderVideoConstants, RenderedFrame, RendererLayers, ZoomTransformTimeline,
};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, Render, RenderImage,
    StatefulInteractiveElement as _, Styled, StyledImage as _, Window, WindowHandle, canvas, div,
    img, linear_color_stop, linear_gradient, prelude::FluentBuilder as _, px, svg,
};

use crate::editor_edits::ProjectHistory;
use crate::editor_sidebar::{
    self, BACKGROUND_COLORS, BACKGROUND_IMAGE_EXTENSIONS, BACKGROUND_THEMES, DEFAULT_COLOR,
    DEFAULT_GRADIENT_ANGLE, DEFAULT_GRADIENT_FROM, DEFAULT_GRADIENT_TO, GRADIENT_PRESETS,
    color_to_hsla, hex_to_rgb,
};
use crate::i18n::tr;
use crate::screenshot_annotations::{self as annotations, AnnotationState, Tool};
use crate::theme::LocaleFont as _;
use crate::theme::Theme;
use crate::ui;

/// `ShowCapWindow::ScreenshotEditor`: 1240x800 when the image size is unknown; min 990x420.
pub const SCREENSHOT_EDITOR_WIDTH: f32 = 1240.;
pub const SCREENSHOT_EDITOR_HEIGHT: f32 = 800.;
pub const SCREENSHOT_EDITOR_MIN_WIDTH: f32 = 990.;
pub const SCREENSHOT_EDITOR_MIN_HEIGHT: f32 = 420.;

/// `MAX_DIMENSION` (`screenshot_editor.rs:38` over there).
const MAX_DIMENSION: u32 = 16_384;

/// `saveConfig`'s debounce (`context.tsx:427-438`) -- 1000ms, not the video
/// editor's 250.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(1000);

/// `Header.tsx:112` -- `h-14`.
const HEADER_HEIGHT: f32 = 52.;
pub const TRAFFIC_LIGHTS: Point<Pixels> = gpui::point(px(16.), px((HEADER_HEIGHT - 14.) / 2.));
const WINDOW_BUTTON_SPACE: f32 = 68.;
/// `AnnotationConfig.tsx:44` -- `h-11`.
const CONFIG_BAR_HEIGHT: f32 = 44.;
/// `LayersPanel.tsx:203` -- `w-56`.
const LAYERS_PANEL_WIDTH: f32 = 224.;
/// `Preview.tsx:52`.
const PREVIEW_PADDING: f32 = 20.;
/// `clampZoom` (`Preview.tsx:193`).
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 8.;
/// `DEFAULT_BACKGROUND_SHADOW` (`BackgroundSettingsPopover.tsx:29`).
const DEFAULT_BACKGROUND_SHADOW: f32 = 73.6;
/// `solid-toast`'s default duration.
pub(crate) const TOAST_DURATION: Duration = Duration::from_millis(3500);

struct LoadedScreenshot {
    config: ProjectConfiguration,
    image_size: (u32, u32),
    config_tx: tokio::sync::watch::Sender<ConfigUpdate>,
    export_tx: tokio::sync::mpsc::Sender<ExportRequest>,
}
/// The checkerboard tile: 24 cells of 10px, so it repeats seamlessly.
const CHECKER_TILE: u32 = 240;
const CHECKER_CELL: u32 = 10;

/// The `.cap` bundle a screenshot path belongs to: the directory itself, or
/// the parent of `original.png` -- `create_standalone_instance`'s cap_dir
/// resolution (`screenshot_editor.rs:205-215` over there).
pub fn resolve_bundle(path: &Path) -> Option<PathBuf> {
    if path.extension().and_then(|ext| ext.to_str()) == Some("cap") {
        return Some(path.to_path_buf());
    }
    let parent = path.parent()?;
    (parent.extension().and_then(|ext| ext.to_str()) == Some("cap")).then(|| parent.to_path_buf())
}

// ---------------------------------------------------------------------------
// Source loading
// ---------------------------------------------------------------------------

/// Everything the window and the renderer need off disk.
pub struct LoadedSource {
    pub rgba: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub config: ProjectConfiguration,
    pub meta: RecordingMeta,
    pub studio_meta: StudioRecordingMeta,
    pub project_lost: bool,
    pub(crate) project_missing: bool,
}

/// The bundle's source PNG: `original.png`, or the first PNG the directory
/// scan finds -- `create_standalone_instance`'s resolution. Shared with the
/// crop dialog, whose cropper draws this exact file.
/// Tests: with `Some`, Get Link records the bytes it would upload instead of
/// uploading them.
#[cfg(test)]
thread_local! {
    pub(crate) static TEST_UPLOADS: std::cell::RefCell<Option<Vec<Vec<u8>>>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn bundle_image_path(bundle: &Path) -> Option<PathBuf> {
    let original = bundle.join("original.png");
    if original.exists() {
        return Some(original);
    }
    crate::library::legacy_screenshot_png(bundle)
}

/// Read `original.png` (or the first PNG in the bundle), the recording meta
/// and the project config -- the disk half of `create_standalone_instance`.
pub fn load_source(bundle: &Path) -> Result<LoadedSource, String> {
    load_source_with_inset(bundle, None)
}

/// [`load_source`], with the background inset taken from the caller instead
/// of the saved config (an inset edit reloads before its debounced save).
pub fn load_source_with_inset(bundle: &Path, inset: Option<u32>) -> Result<LoadedSource, String> {
    load_canvas_source(bundle, inset, None)
}

pub(crate) fn load_canvas_source(
    bundle: &Path,
    inset: Option<u32>,
    expected: Option<&str>,
) -> Result<LoadedSource, String> {
    let image_path = bundle_image_path(bundle)
        .ok_or_else(|| tr::screenshot_editor::error::no_image(bundle.display()))?;

    let image = image::open(&image_path).map_err(tr::screenshot_editor::error::open_image)?;
    if image.width() > MAX_DIMENSION || image.height() > MAX_DIMENSION {
        return Err(tr::screenshot_editor::error::too_large(image.width(), image.height()));
    }

    let meta =
        RecordingMeta::load_for_project(bundle).map_err(tr::screenshot_editor::error::load_meta)?;
    let studio_meta = match &meta.inner {
        RecordingMetaInner::Studio(inner) => (**inner).clone(),
        RecordingMetaInner::Instant(_) => {
            return Err(tr::screenshot_editor::error::not_screenshot().to_string());
        }
    };
    let before = expected
        .map(|expected| {
            let bytes = std::fs::read(bundle.join("project-config.json"))
                .map_err(|error| error.to_string())?;
            if crate::screenshot_canvas::output::digest(&bytes) != expected {
                return Err("The screenshot project changed".to_string());
            }
            Ok(bytes)
        })
        .transpose()?;
    let loaded = ProjectConfiguration::load(bundle);
    if let Some(before) = before {
        let project = loaded.as_ref().map_err(|error| error.to_string())?;
        let current = std::fs::read(bundle.join("project-config.json"))
            .map_err(|error| error.to_string())?;
        if current != before {
            // Loading legacy settings can rewrite the project before the canvas opens.
            let migrated = project.to_file_json().map_err(|error| error.to_string())?;
            let old: ProjectConfiguration =
                serde_json::from_slice(&before).map_err(|error| error.to_string())?;
            let annotations = |config: &ProjectConfiguration| {
                serde_json::to_value(&config.annotations).map_err(|error| error.to_string())
            };
            if current != migrated.as_bytes() || annotations(&old)? != annotations(project)? {
                return Err("The screenshot project changed".into());
            }
        }
    }
    if !crate::screenshot_canvas::stale_edit::inverse_project_matches(bundle, &loaded) {
        return Err("The screenshot project changed".into());
    }
    let project_lost = crate::screenshot_canvas::stale_edit::project_lost(bundle, &loaded);
    let missing = loaded.is_err() && !project_lost;
    let mut config = loaded.unwrap_or_default();
    let adopted = !project_lost
        && crate::screenshot_canvas::window_shot::adopt_bare_window(bundle, &mut config);
    crate::screenshot_canvas::background::open_unstyled_as_none(&mut config);
    let image = crate::screenshot_canvas::apply_canvas(
        bundle,
        image,
        inset.unwrap_or(config.background.inset),
    )?;
    if crate::screenshot_canvas::stale_edit::pending_inverse(bundle)
        && !crate::screenshot_canvas::stale_edit::editor_source_matches(
            bundle,
            crate::screenshot_canvas::canvas_info(bundle)
                .as_ref()
                .map(|info| &info.edit),
            false,
        )
    {
        return Err("The canvas edit did not load".into());
    }
    let (width, height) = (image.width(), image.height());

    Ok(LoadedSource {
        rgba: Arc::new(image.into_rgba8().into_raw()),
        width,
        height,
        config,
        meta,
        studio_meta,
        project_lost,
        project_missing: missing && !adopted,
    })
}

// ---------------------------------------------------------------------------
// The still renderer
// ---------------------------------------------------------------------------

/// One config revision for the render loop. The revision rides along so a
/// frame can be matched back to the edit that produced it.
#[derive(Clone)]
pub struct ConfigUpdate {
    pub revision: u64,
    pub config: ProjectConfiguration,
}

/// A one-off render on the loop's GPU device -- `render_screenshot_png` in
/// the Tauri app, which rebuilds the whole device per export because it is a
/// stateless command; here the loop already owns one. The reply is the raw
/// styled frame; the annotation composite (`crate::screenshot_export`) runs on
/// the caller's background executor, the way the webview's canvas pass runs
/// outside the Tauri command.
pub enum ExportRequest {
    Render {
        config: ProjectConfiguration,
        reply: tokio::sync::oneshot::Sender<Result<crate::screenshot_export::RawFrame, String>>,
    },
}

fn unstyled_capture_stride(
    source: &DecodedFrame,
    config: &ProjectConfiguration,
    limit: u32,
) -> Option<u32> {
    let width = source.width();
    let height = source.height();
    if width == 0
        || height == 0
        || width.max(height) > limit
        || source.format() != cap_rendering::PixelFormat::Rgba
        || !config.annotations.is_empty()
        || !crate::screenshot_output::is_unstyled(config)
    {
        return None;
    }
    let stride = width.checked_mul(4)?;
    if source.y_stride() != stride
        || source.data().len() != (stride as usize).checked_mul(height as usize)?
    {
        return None;
    }
    // Canvas edits are already in the source. Even aligned stills lose low-alpha
    // colors in an 8-bit premultiplied round trip through the renderer.
    Some(stride)
}

fn unstyled_capture_pixels(
    source: &DecodedFrame,
    config: &ProjectConfiguration,
    limit: u32,
) -> Option<crate::screenshot_export::RawFrame> {
    unstyled_capture_stride(source, config, limit)?;
    let width = source.width();
    let height = source.height();
    Some(crate::screenshot_export::RawFrame {
        rgba: source.data().to_vec(),
        width,
        height,
        base_width: width,
        base_height: height,
    })
}

/// The render loop, on the tokio runtime: build the GPU constants, then
/// re-render the still whenever the config changes and serve export requests
/// on the same device. Ends when the window goes away (both senders drop).
pub async fn run_still_renderer(
    source: LoadedSource,
    mut config_rx: tokio::sync::watch::Receiver<ConfigUpdate>,
    mut export_rx: tokio::sync::mpsc::Receiver<ExportRequest>,
    frame_tx: flume::Sender<(StillFrame, u64)>,
    setup_tx: flume::Sender<Result<(), String>>,
) {
    let options = RenderOptions {
        screen_size: cap_project::XY::new(source.width, source.height),
        camera_size: None,
        preserve_screen_alpha: true,
    };

    let constants = match match crate::app_windows::shared_wgpu_device().await {
        Some(shared) => Ok(RenderVideoConstants::from_shared_device(
            shared,
            options,
            source.studio_meta,
            source.meta,
            Arc::new(cap_rendering::BackgroundTextureCache::default()),
        )),
        None => {
            RenderVideoConstants::new_with_options(options, source.meta, source.studio_meta).await
        }
    } {
        Ok(constants) => constants,
        Err(error) => {
            let _ = setup_tx.send(Err(tr::screenshot_editor::error::renderer_failed(error)));
            return;
        }
    };
    let _ = setup_tx.send(Ok(()));

    let decoded = DecodedFrame::new_with_arc(source.rgba.clone(), source.width, source.height);
    let limit = constants.device.limits().max_texture_dimension_2d;

    let mut frame_renderer = FrameRenderer::new(&constants);
    let mut layers = RendererLayers::new_with_options(
        &constants.device,
        &constants.queue,
        constants.is_software_adapter,
    );

    #[cfg(target_os = "macos")]
    let mut on_gpu = !constants.is_software_adapter;
    let mut dirty = true;
    loop {
        if dirty {
            dirty = false;
            let update = config_rx.borrow_and_update().clone();
            let preview =
                if let Some(stride) = unstyled_capture_stride(&decoded, &update.config, limit) {
                    Ok(StillFrame::Rows(RenderedFrame {
                        data: source.rgba.clone(),
                        width: source.width,
                        height: source.height,
                        padded_bytes_per_row: stride,
                        frame_number: 0,
                        target_time_ns: 0,
                    }))
                } else {
                    #[cfg(target_os = "macos")]
                    let rendered = render_preview(
                        &constants,
                        &mut frame_renderer,
                        &mut layers,
                        &decoded,
                        &update.config,
                        &mut on_gpu,
                    )
                    .await;
                    #[cfg(not(target_os = "macos"))]
                    let rendered = render_still(
                        &constants,
                        &mut frame_renderer,
                        &mut layers,
                        &decoded,
                        &update.config,
                        None,
                    )
                    .await
                    .map(StillFrame::Rows);
                    rendered
                };
            match preview {
                Ok(frame) => {
                    if frame_tx.send_async((frame, update.revision)).await.is_err() {
                        break;
                    }
                }
                Err(error) => tracing::error!("screenshot render failed: {error}"),
            }
        }

        tokio::select! {
            changed = config_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                dirty = true;
            }
            request = export_rx.recv() => {
                let Some(ExportRequest::Render { config, reply }) = request else {
                    break;
                };
                if let Some(raw) = unstyled_capture_pixels(&decoded, &config, limit) {
                    let _ = reply.send(Ok(raw));
                    continue;
                }
                let result = render_export_rgba(
                    &constants,
                    &mut frame_renderer,
                    &mut layers,
                    &decoded,
                    &config,
                )
                .await;
                let _ = reply.send(result);
            }
        }
    }
}

/// One `render_immediate` of the still -- the body of the Tauri loop
/// (`screenshot_editor.rs:385-430` over there): frame 0 at 30fps, empty
/// cursor events, a zoom timeline precomputed to one frame. The preview
/// renders at the config's base size; an export passes the upscaled
/// `resolution_base`.
async fn render_still(
    constants: &RenderVideoConstants,
    frame_renderer: &mut FrameRenderer<'_>,
    layers: &mut RendererLayers,
    source: &DecodedFrame,
    config: &ProjectConfiguration,
    resolution_base: Option<cap_project::XY<u32>>,
) -> Result<RenderedFrame, String> {
    fits_one_texture(constants, source)?;
    let (segment_frames, uniforms) = still_inputs(constants, source, config, resolution_base);
    let mut frame = frame_renderer
        .render_immediate(
            segment_frames,
            uniforms,
            &cap_project::CursorEvents::default(),
            true,
            layers,
        )
        .await
        .map_err(|e| e.to_string())?;
    restore_still_alpha(&mut frame, &config.background.source);
    Ok(frame)
}

/// The macOS preview's render: the still stays on the GPU, drawn into an
/// IOSurface the window composites as it is, so no frame is read back,
/// demultiplied or uploaded again per edit. The first time that path fails,
/// `on_gpu` turns off and this preview reads its frames back from then on,
/// rather than retrying the surface on every edit.
#[cfg(target_os = "macos")]
async fn render_preview(
    constants: &RenderVideoConstants,
    frame_renderer: &mut FrameRenderer<'_>,
    layers: &mut RendererLayers,
    source: &DecodedFrame,
    config: &ProjectConfiguration,
    on_gpu: &mut bool,
) -> Result<StillFrame, String> {
    if *on_gpu {
        fits_one_texture(constants, source)?;
        let (segment_frames, uniforms) = still_inputs(constants, source, config, None);
        match frame_renderer
            .render_immediate_bgra_surface(
                segment_frames,
                uniforms,
                &cap_project::CursorEvents::default(),
                true,
                layers,
            )
            .await
        {
            Ok(frame) => {
                return Ok(StillFrame::Surface(SurfaceShot {
                    frame: Arc::new(frame),
                    premultiplied: renders_premultiplied(&config.background.source),
                }));
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "screenshot preview left the GPU surface path; this editor reads frames back from now on"
                );
                *on_gpu = false;
            }
        }
    }
    render_still(constants, frame_renderer, layers, source, config, None)
        .await
        .map(StillFrame::Rows)
}

/// The source becomes one texture: past the device's limit wgpu fails the
/// allocation and the frame's readback panics, so refuse it here instead.
fn fits_one_texture(constants: &RenderVideoConstants, source: &DecodedFrame) -> Result<(), String> {
    let limit = constants.device.limits().max_texture_dimension_2d;
    crate::screenshot_canvas::note_gpu_texture_limit(limit);
    if source.width() > limit || source.height() > limit {
        return Err(tr::screenshot_editor::error::too_large(
            source.width(),
            source.height(),
        ));
    }
    Ok(())
}

/// What one render of the still draws from: the source as frame 0 at 30fps
/// with no cursor and a zoom timeline precomputed to that one frame.
fn still_inputs(
    constants: &RenderVideoConstants,
    source: &DecodedFrame,
    config: &ProjectConfiguration,
    resolution_base: Option<cap_project::XY<u32>>,
) -> (DecodedSegmentFrames, ProjectUniforms) {
    let segment_frames = DecodedSegmentFrames {
        screen_size: cap_project::XY::new(source.width(), source.height()),
        screen_frame: Some(source.clone()),
        camera_frame: None,
        segment_time: 0.0,
        recording_time: 0.0,
        segment_has_camera: false,
        display_placeholder: false,
    };

    let resolution_base = resolution_base.unwrap_or_else(|| {
        let (base_w, base_h) = ProjectUniforms::get_base_size(&constants.options, config);
        cap_project::XY::new(base_w, base_h)
    });
    let cursor_events = cap_project::CursorEvents::default();
    let mut zoom_timeline = ZoomTransformTimeline::from_project(
        config,
        &cursor_events,
        0.0,
        constants.options.screen_size,
    );
    zoom_timeline.ensure_precomputed_until(1.0 / 30.0);

    let uniforms = ProjectUniforms::new(
        constants,
        &Arc::new(config.clone()),
        0,
        30,
        resolution_base,
        &cursor_events,
        &segment_frames,
        0.0,
        &zoom_timeline,
    );
    (segment_frames, uniforms)
}

/// The display blends into premultiplied color or clear targets. Real image
/// backgrounds are copied as straight RGBA and cannot use this conversion.
fn renders_premultiplied(source: &BackgroundSource) -> bool {
    match source {
        BackgroundSource::Color { alpha, .. } => *alpha < 255,
        BackgroundSource::Image { path } | BackgroundSource::Wallpaper { path } => {
            path.as_deref().is_none_or(str::is_empty)
        }
        BackgroundSource::Gradient { .. } | BackgroundSource::AnimatedGradient { .. } => false,
    }
}

fn restore_still_alpha(frame: &mut RenderedFrame, source: &BackgroundSource) {
    let premultiplied = renders_premultiplied(source);
    let stride = frame.padded_bytes_per_row as usize;
    let row_bytes = frame.width as usize * 4;
    if !premultiplied || row_bytes == 0 || stride < row_bytes {
        return;
    }
    for row in Arc::make_mut(&mut frame.data)
        .chunks_exact_mut(stride)
        .take(frame.height as usize)
    {
        cap_gpui_kernels::screenshot::demultiply(&mut row[..row_bytes]);
    }
}

/// The export render -- `render_screenshot_png`'s upscale + unpad
/// (`screenshot_editor.rs:1618-1742` over there): scale the output so a crop
/// is not downsampled, align the dimensions the way the exporter does, and
/// strip the wgpu row padding into tight straight-alpha RGBA. The preview's
/// own dimensions for the same config ride along, because that is the space
/// the annotations live in and the compositor's scale denominator.
pub(crate) async fn render_export_rgba(
    constants: &RenderVideoConstants,
    frame_renderer: &mut FrameRenderer<'_>,
    layers: &mut RendererLayers,
    source: &DecodedFrame,
    config: &ProjectConfiguration,
) -> Result<crate::screenshot_export::RawFrame, String> {
    let (base_width, base_height) = ProjectUniforms::get_base_size(&constants.options, config);
    let display_size = ProjectUniforms::display_size(
        &constants.options,
        config,
        cap_project::XY::new(base_width, base_height),
    )
    .coord;
    let crop = ProjectUniforms::get_crop(&constants.options, config);
    let export_scale = f64::max(
        f64::max(
            crop.size.x as f64 / f64::max(display_size.x, 1.0),
            crop.size.y as f64 / f64::max(display_size.y, 1.0),
        ),
        1.0,
    );

    let (width, height) = export_resolution(
        (base_width, base_height),
        export_scale,
        constants.device.limits().max_texture_dimension_2d,
    );
    let resolution_base = cap_project::XY::new(width, height);

    let frame = render_still(
        constants,
        frame_renderer,
        layers,
        source,
        config,
        Some(resolution_base),
    )
    .await?;

    let row_bytes = frame.width as usize * 4;
    let padded = frame.padded_bytes_per_row as usize;
    if padded < row_bytes || frame.data.len() < padded * frame.height as usize {
        return Err(format!(
            "Invalid export buffer: {} bytes, stride {} for {}x{}",
            frame.data.len(),
            padded,
            frame.width,
            frame.height
        ));
    }
    let rgba =
        cap_gpui_kernels::frame::unpad_rows(&frame.data, row_bytes, padded, frame.height as usize)
            .ok_or_else(|| "Invalid export buffer rows".to_string())?;

    // What the preview renders this config at: `get_base_size`, then the
    // uniforms' own alignment -- `get_output_size` at scale 1. That is what
    // `latestFrame()`'s width/height would be after `waitForSyncedPreview`,
    // and the compositor's `canvas.width / frame.width` denominator.
    let preview = ProjectUniforms::get_output_size(
        &constants.options,
        config,
        cap_project::XY::new(base_width, base_height),
    );

    Ok(crate::screenshot_export::RawFrame {
        rgba,
        width: frame.width,
        height: frame.height,
        base_width: preview.0,
        base_height: preview.1,
    })
}

/// The export's render size: the base size at `export_scale`, aligned the
/// way the exporter aligns it, and scaled down (aspect kept) to fit the
/// device's texture limit rather than failing the save.
fn export_resolution(base: (u32, u32), export_scale: f64, limit: u32) -> (u32, u32) {
    let (base_width, base_height) = (f64::from(base.0.max(1)), f64::from(base.1.max(1)));
    let fit = f64::from(limit & !3) / base_width;
    let fit = fit.min(f64::from(limit & !1) / base_height);
    let scale = export_scale.min(fit);
    (
        ((((base_width * scale).ceil() as u32) + 3) & !3).clamp(4, (limit & !3).max(4)),
        ((((base_height * scale).ceil() as u32) + 1) & !1).clamp(2, (limit & !1).max(2)),
    )
}

/// The Phase 1/2 export shape -- the styled frame straight to PNG, no
/// annotation composite. Nothing in the shipping window calls it any more
/// (every destination composites first), but the seam stays callable for
/// probes that want the renderer's own output, hence the allow.
#[allow(dead_code)]
async fn render_export_png(
    constants: &RenderVideoConstants,
    frame_renderer: &mut FrameRenderer<'_>,
    layers: &mut RendererLayers,
    source: &DecodedFrame,
    config: &ProjectConfiguration,
) -> Result<Vec<u8>, String> {
    let raw = render_export_rgba(constants, frame_renderer, layers, source, config).await?;
    crate::screenshot_export::encode_rgba_png(&raw.rgba, raw.width, raw.height)
}

// ---------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------

/// The debounced `project-config.json` write -- the same shape the video
/// editor's `PendingProjectSave` has, kept separate because that one lives on
/// `EditorWindow` and this window has no reason to share its cell.
#[derive(Default)]
pub struct PendingConfigSave {
    pub(crate) written: Option<String>,
    pub(crate) interrupted: Option<crate::screenshot_canvas::output::InterruptedProject>,
    pub(crate) project_missing: bool,
    pub(crate) path: Option<PathBuf>,
    config: Option<ProjectConfiguration>,
}

pub(crate) enum ProjectState {
    Current,
    Unavailable,
    Replaced,
}

impl PendingConfigSave {
    /// Drop a scheduled write without performing it -- the delete path, where
    /// the bundle the write would land in is already gone.
    pub fn discard(&mut self) {
        self.config = None;
    }

    /// Writes `config` now; `false` when it is not on disk.
    pub(crate) fn save_now(&mut self, config: &ProjectConfiguration) -> bool {
        if self.project_appeared() {
            return false;
        }
        self.replace_project(config)
    }

    pub(crate) fn replace_project(&mut self, config: &ProjectConfiguration) -> bool {
        self.config = Some(config.clone());
        self.write();
        self.config.is_none()
    }

    pub(crate) fn has_pending_write(&self) -> bool {
        self.config.is_some()
    }

    pub(crate) fn project_state(&self) -> ProjectState {
        let Some(path) = self.path.as_deref() else {
            return ProjectState::Current;
        };
        let expected = match &self.interrupted {
            Some(saved) => saved.expected.as_deref(),
            None if self.written.is_some() || self.project_missing => self.written.as_deref(),
            None => return ProjectState::Current,
        };
        match std::fs::read(path.join("project-config.json")) {
            Ok(bytes) if expected == Some(crate::screenshot_canvas::output::digest(&bytes).as_str()) => {
                ProjectState::Current
            }
            Ok(_) => ProjectState::Replaced,
            Err(error) if expected.is_none() && error.kind() == std::io::ErrorKind::NotFound => {
                if crate::screenshot_canvas::stale_edit::needs_saved_project(
                    &crate::screenshot_canvas::output::edited_path(path),
                ) {
                    ProjectState::Replaced
                } else {
                    ProjectState::Current
                }
            }
            Err(_) => ProjectState::Unavailable,
        }
    }

    pub(crate) fn project_appeared(&self) -> bool {
        !matches!(self.project_state(), ProjectState::Current)
    }

    pub fn flush(&mut self) {
        if !self.project_appeared() {
            self.write();
        }
    }

    pub(crate) fn pending_inverse(&self) -> bool {
        self.config.is_some()
            && self
                .path
                .as_deref()
                .is_some_and(crate::screenshot_canvas::stale_edit::pending_inverse)
    }

    fn write(&mut self) {
        let (Some(path), Some(config)) = (self.path.as_ref(), self.config.as_ref()) else {
            return;
        };
        match crate::screenshot_canvas::stale_edit::write_project(path, config) {
            Ok(()) => {
                self.written = config
                    .to_file_json()
                    .ok()
                    .map(|json| crate::screenshot_canvas::output::digest(json.as_bytes()));
                self.config = None;
                self.project_missing = false;
                self.interrupted = None;
                tracing::debug!(path = %path.display(), "screenshot config written");
            }
            Err(error) => {
                tracing::error!(path = %path.display(), "failed to persist screenshot config: {error}")
            }
        }
    }
}

/// The background popover's source tabs, in `BACKGROUND_SOURCES_LIST` order
/// (`BackgroundSettingsPopover.tsx:48-53`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum BgTab {
    Wallpaper,
    Image,
    Color,
    Gradient,
}

impl BgTab {
    const ALL: [Self; 4] = [Self::Wallpaper, Self::Image, Self::Color, Self::Gradient];

    fn id(self) -> &'static str {
        match self {
            Self::Wallpaper => "Wallpaper",
            Self::Image => "Image",
            Self::Color => "Color",
            Self::Gradient => "Gradient",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Wallpaper => tr::screenshot_editor::background::wallpaper(),
            Self::Image => tr::screenshot_editor::background::image(),
            Self::Color => tr::screenshot_editor::background::color(),
            Self::Gradient => tr::screenshot_editor::background::gradient(),
        }
    }

    fn for_source(source: &BackgroundSource) -> Self {
        match source {
            BackgroundSource::Color { .. } => Self::Color,
            BackgroundSource::Gradient { .. } | BackgroundSource::AnimatedGradient { .. } => {
                Self::Gradient
            }
            BackgroundSource::Wallpaper { .. } => Self::Wallpaper,
            BackgroundSource::Image { .. } => Self::Image,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Popover {
    Background,
    Shadow,
    Rounding,
    Border,
}

impl Popover {
    const STYLE_OPTIONS: [Self; 4] = [Self::Background, Self::Shadow, Self::Rounding, Self::Border];

    fn width(self) -> f32 {
        match self {
            Self::Background => 400.,
            Self::Rounding => 240.,
            Self::Shadow | Self::Border => 280.,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Background => tr::screenshot_editor::style::background(),
            Self::Shadow => tr::screenshot_editor::style::advanced_shadow(),
            Self::Rounding => tr::screenshot_editor::style::corner_rounding(),
            Self::Border => tr::screenshot_editor::style::border(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Anchor {
    Style,
    CornerStyle,
}

impl Anchor {
    const ALL: [Anchor; 2] = [Anchor::Style, Anchor::CornerStyle];
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuKind {
    Style,
    CornerStyle,
}

/// The screenshot editor's border fallback -- `BorderPopover.tsx:42-45`,
/// black at 50%, not `BorderConfiguration::default()`'s white at 80%.
const BORDER_FALLBACK: BorderConfiguration = BorderConfiguration {
    enabled: false,
    width: 5.0,
    color: [0, 0, 0],
    opacity: 50.0,
};

/// `{ size: 50, opacity: 18, blur: 50 }` -- what `ShadowPopover.tsx:41-45`
/// seeds the advanced block with, and what its three sliders read through when
/// the block is absent.
const ADVANCED_SHADOW_FALLBACK: ShadowConfiguration = ShadowConfiguration {
    size: 50.,
    opacity: 18.,
    blur: 50.,
};

/// Every slider in the chrome, with the popovers' exact ranges.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum StyleSlider {
    Blur,
    Padding,
    Rounding,
    Shadow,
    ShadowSize,
    ShadowOpacity,
    ShadowBlur,
    BorderWidth,
    BorderOpacity,
    /// The preview's zoom HUD. Window state only -- it never touches the
    /// project, so `apply` is never called for it.
    Zoom,
}

impl StyleSlider {
    const ALL: [StyleSlider; 10] = [
        StyleSlider::Blur,
        StyleSlider::Padding,
        StyleSlider::Rounding,
        StyleSlider::Shadow,
        StyleSlider::ShadowSize,
        StyleSlider::ShadowOpacity,
        StyleSlider::ShadowBlur,
        StyleSlider::BorderWidth,
        StyleSlider::BorderOpacity,
        StyleSlider::Zoom,
    ];

    /// `(min, max, step)` -- `BackgroundSettingsPopover` blur,
    /// `PaddingPopover`, `RoundingPopover`, `ShadowPopover` + `ShadowSettings`,
    /// `BorderPopover`, and `Preview.tsx`'s HUD.
    fn range(self) -> (f32, f32, f32) {
        match self {
            Self::Padding | Self::Rounding | Self::Shadow => (0., 100., 1.),
            Self::Blur | Self::ShadowSize | Self::ShadowOpacity | Self::ShadowBlur => {
                (0., 100., 0.1)
            }
            Self::BorderWidth => (1., 20., 0.1),
            Self::BorderOpacity => (0., 100., 0.1),
            Self::Zoom => (MIN_ZOOM, MAX_ZOOM, 0.1),
        }
    }

    fn value(self, project: &ProjectConfiguration) -> f32 {
        let background = &project.background;
        let advanced = background
            .advanced_shadow
            .as_ref()
            .unwrap_or(&ADVANCED_SHADOW_FALLBACK);
        match self {
            Self::Blur => background.blur as f32,
            Self::Padding => background.padding as f32,
            Self::Rounding => background.rounding as f32,
            Self::Shadow => background.shadow,
            Self::ShadowSize => advanced.size,
            Self::ShadowOpacity => advanced.opacity,
            Self::ShadowBlur => advanced.blur,
            Self::BorderWidth => background
                .border
                .as_ref()
                .map_or(BORDER_FALLBACK.width, |border| border.width),
            Self::BorderOpacity => background
                .border
                .as_ref()
                .map_or(BORDER_FALLBACK.opacity, |border| border.opacity),
            // Never read: the HUD reads `self.zoom` directly.
            Self::Zoom => 1.,
        }
    }

    fn apply(self, project: &mut ProjectConfiguration, value: f32) -> bool {
        let background = &mut project.background;
        match self {
            Self::Blur => {
                if background.blur == value as f64 {
                    return false;
                }
                background.blur = value as f64;
            }
            Self::Padding => {
                if background.padding == value as f64 {
                    return false;
                }
                // `handlePaddingChange` (`PaddingPopover.tsx:25-46`): padding
                // over an invisible background would render as nothing, so the
                // first non-zero value also lights the background up.
                if value > 0. && has_no_visible_background(&background.source) {
                    background.source = BackgroundSource::Color {
                        value: [255, 255, 255],
                        alpha: 255,
                    };
                }
                background.padding = value as f64;
            }
            Self::Rounding => {
                if background.rounding == value as f64 {
                    return false;
                }
                background.rounding = value as f64;
            }
            Self::Shadow => {
                if background.shadow == value {
                    return false;
                }
                background.shadow = value;
                // `ShadowPopover.tsx:37-48` seeds the advanced block in the
                // same batch, so the first drag off zero has something to
                // shape the shadow with.
                if value > 0. && background.advanced_shadow.is_none() {
                    background.advanced_shadow = Some(ADVANCED_SHADOW_FALLBACK);
                }
            }
            Self::ShadowSize | Self::ShadowOpacity | Self::ShadowBlur => {
                let shadow = background
                    .advanced_shadow
                    .get_or_insert(ADVANCED_SHADOW_FALLBACK);
                let field = match self {
                    Self::ShadowSize => &mut shadow.size,
                    Self::ShadowOpacity => &mut shadow.opacity,
                    _ => &mut shadow.blur,
                };
                if *field == value {
                    return false;
                }
                *field = value;
            }
            Self::BorderWidth => {
                let border = background.border.get_or_insert(BorderConfiguration {
                    enabled: true,
                    ..BORDER_FALLBACK
                });
                if border.width == value {
                    return false;
                }
                border.width = value;
            }
            Self::BorderOpacity => {
                let border = background.border.get_or_insert(BorderConfiguration {
                    enabled: true,
                    ..BORDER_FALLBACK
                });
                if border.opacity == value {
                    return false;
                }
                border.opacity = value;
            }
            Self::Zoom => return false,
        }
        true
    }
}

/// `hasNoVisibleBackground` (`context.tsx:30-42`) -- also what the export
/// compositor's white fill and transparency scan key off
/// (`screenshotExport.ts:15-27`).
pub(crate) fn has_no_visible_background(source: &BackgroundSource) -> bool {
    match source {
        BackgroundSource::Color { alpha, .. } => *alpha == 0,
        BackgroundSource::Wallpaper { path } | BackgroundSource::Image { path } => path.is_none(),
        BackgroundSource::Gradient { .. } | BackgroundSource::AnimatedGradient { .. } => false,
    }
}

/// The four `RgbInput`s the popovers carry (`ColorPicker.tsx:27-103`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum HexTarget {
    BackgroundColor,
    GradientFrom,
    GradientTo,
    BorderColor,
}

impl HexTarget {
    const ALL: [HexTarget; 4] = [
        HexTarget::BackgroundColor,
        HexTarget::GradientFrom,
        HexTarget::GradientTo,
        HexTarget::BorderColor,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::BackgroundColor => "screenshot-hex-background",
            Self::GradientFrom => "screenshot-hex-gradient-from",
            Self::GradientTo => "screenshot-hex-gradient-to",
            Self::BorderColor => "screenshot-hex-border",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum ExportDestination {
    Clipboard,
    File,
    /// `CAP_GPUI_AUTO_SCREENSHOT_EXPORT=<path>`: the harness destination --
    /// the same GPU export, written straight to the path (a save panel
    /// cannot be driven without Accessibility).
    Harness(PathBuf),
}

/// `exportStatus` (`useScreenshotExport.ts`), which is what the Share button's
/// tooltip reads. Copy and Save walk Rendering -> Encoding; only the share
/// flow reaches Uploading.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportStatus {
    Idle,
    Rendering,
    Encoding,
    Uploading,
}

/// One `solid-toast` bubble. `Loading` is the share flow's
/// (`useScreenshotExport.ts:153-239` posts one and updates it in place);
/// copy and save go straight to a success bubble.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Loading,
    Success,
    Error,
}

struct Toast {
    id: u64,
    kind: ToastKind,
    message: String,
}

/// A live pan drag on the preview (`Preview.tsx:402-442`).
#[derive(Clone, Copy)]
struct PanDrag {
    start: Point<Pixels>,
    origin: (f32, f32),
    button: MouseButton,
}

/// The measured geometry `Preview.tsx` derives from the container's bounds.
/// Recomputed each frame from last frame's prepaint, which is the same
/// one-frame lag `createElementBounds` has on a resize.
#[derive(Clone, Copy)]
pub(crate) struct PreviewGeometry {
    /// The letterboxed viewport, centred in the area.
    pub(crate) size: (f32, f32),
    pub(crate) fit_scale: f32,
    pub(crate) scaled: (f32, f32),
    pub(crate) content: (f32, f32),
}

/// Whether a pinch over the editor's notice goes on to the image: only with
/// the preview up (crop mode draws its own canvas there, which does not
/// zoom) and only where the notice sits over the preview, not a side panel.
fn notice_pinch_reaches_image(
    crop_mode: bool,
    preview: Option<Bounds<Pixels>>,
    position: Point<Pixels>,
) -> bool {
    !crop_mode && preview.is_some_and(|area| area.contains(&position))
}

/// `handleWheel`'s pan arm (`Preview.tsx:317-320`), in gpui's sign convention.
/// The webview's `deltaY` is AppKit's `scrollingDeltaY` negated, so the
/// source's `pan - delta` is `pan + delta` here: an AppKit-positive delta --
/// fingers sweeping down/right on a natural-scroll trackpad -- carries the
/// content down/right with them.
fn wheel_pan(pan: (f32, f32), delta: (f32, f32)) -> (f32, f32) {
    (pan.0 + delta.0, pan.1 + delta.1)
}

/// The ctrl+wheel arm's zoom step (`Preview.tsx:303-315`), sign-flipped for
/// the same reason: wheel-up is DOM-negative but AppKit-positive, and either
/// way it zooms in. The 8px floor keeps a gentle tick moving, and 0.005 is
/// the source's `zoomStep`.
fn ctrl_wheel_zoom_step(delta_y: f32) -> f32 {
    delta_y.signum() * delta_y.abs().max(8.) * 0.005
}

type BoundsCell = Rc<Cell<Option<Bounds<Pixels>>>>;

pub struct ScreenshotEditorWindow {
    pub(crate) theme: Theme,
    pub(crate) bundle: PathBuf,
    pub(crate) error: Option<String>,
    /// The live config, published to the render loop on every edit.
    pub(crate) project: ProjectConfiguration,
    /// `projectHistory` (`context.tsx:549-659`), reusing the video editor's.
    pub(crate) history: ProjectHistory,
    pub(crate) revision: u64,
    /// The edit the capture's `edited.png` was last written from here, as
    /// `screenshot_canvas::output::edit_key`.
    pub(crate) written_edit: Option<u64>,
    pub(crate) render_gate: RenderInputGate,
    pub(crate) config_tx: Option<tokio::sync::watch::Sender<ConfigUpdate>>,
    pub(crate) export_tx: Option<tokio::sync::mpsc::Sender<ExportRequest>>,
    /// One export at a time: the copy/save buttons grey out while the GPU
    /// renders.
    pub(crate) exporting: bool,
    pub(crate) export_status: ExportStatus,
    pub(crate) frame: Option<ShownFrame>,
    preview: gpui::StreamingImage,
    pub(crate) mask_frame_revision: u64,
    pub(crate) frame_size: (f32, f32),
    /// `originalImageSize` -- the source PNG's dimensions, which the crop
    /// button gates on and the frame-space transform needs.
    pub(crate) image_size: Option<(u32, u32)>,
    /// `prevState` in the resize effect (`context.tsx:465-472`).
    pub(crate) previous_transform: Option<((f32, f32), annotations::ImageTransform)>,
    /// The layout each recent revision sent to the renderer was laid out in,
    /// so a frame is known by the layout it was drawn for.
    pub(crate) published_layouts: Vec<(u64, ((f32, f32), annotations::ImageTransform))>,
    /// The layout the shown frame was drawn for: where the capture sits in
    /// its pixels.
    pub(crate) shown_layout: Option<((f32, f32), annotations::ImageTransform)>,
    /// `isRenderReady`: the skeleton stands in until the first frame lands.
    pub(crate) ready: bool,
    pending_save: Rc<RefCell<PendingConfigSave>>,
    save_task: Option<gpui::Task<()>>,

    // -- Chrome state --------------------------------------------------------
    pub(crate) tool: Tool,
    pub(crate) selected_annotation: Option<String>,
    /// Everything the annotation engine keeps ([`crate::screenshot_annotations`]).
    pub(crate) annotation_state: AnnotationState,
    layers_panel_open: bool,
    /// The crop dialog ([`crate::screenshot_crop`]). `None` means closed.
    pub(crate) crop: Option<crate::screenshot_crop::ScreenshotCropDialog>,
    pub(crate) active_popover: Option<Popover>,
    pub(crate) menu: Option<(MenuKind, ui::MenuState)>,
    anchors: HashMap<Anchor, BoundsCell>,
    bg_tab: BgTab,
    wallpaper_theme: usize,
    wallpapers: HashMap<&'static str, Arc<RenderImage>>,
    wallpaper_task: Option<gpui::Task<()>>,
    /// The Image tab's `h-48` preview, decoded off-thread and keyed by path.
    bg_image: Option<(String, Arc<RenderImage>)>,
    bg_image_task: Option<gpui::Task<()>>,
    border_body: ui::CollapsibleState,
    hex_inputs: HashMap<HexTarget, Entity<ui::TextInputState>>,
    color_picker: Option<(HexTarget, ui::ColorPickerSnapshot)>,
    color_drag: Option<editor_sidebar::ColorPickerDrag>,
    pub(crate) text_subscriptions: Vec<gpui::Subscription>,
    slider_tracks: HashMap<StyleSlider, ui::SliderTrack>,
    active_slider: Option<StyleSlider>,

    // -- Preview state -------------------------------------------------------
    pub(crate) zoom: f32,
    pub(crate) pan: (f32, f32),
    pub(crate) preview_area: BoundsCell,
    pub(crate) viewport: BoundsCell,
    panning: Option<PanDrag>,
    /// The one cached checkerboard tile the preview paints under everything.
    checker: Option<Arc<RenderImage>>,

    toasts: Vec<Toast>,
    next_toast: u64,
    pub(crate) notice: Option<gpui::SharedString>,
    toast_tasks: HashMap<u64, gpui::Task<()>>,
    pub(crate) focus: gpui::FocusHandle,
    pub(crate) canvas: crate::screenshot_canvas::CanvasUi,
}

impl ScreenshotEditorWindow {
    pub(crate) fn export_in_flight(&self) -> bool {
        self.exporting
    }

    pub fn new(bundle: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let close_bundle = bundle.clone();
        let close_view = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            // Edits save as the window closes ([`Self::close_saving_edits`]).
            let saves = close_view
                .upgrade()
                .is_some_and(|view| view.read(cx).closing_saves_edits());
            if saves && let Some(handle) = window.window_handle().downcast::<Self>() {
                cx.defer(move |cx| {
                    handle
                        .update(cx, |view, window, cx| view.close_saving_edits(window, cx))
                        .ok();
                });
                return false;
            }
            let bundle = close_bundle.clone();
            cx.defer(move |cx| crate::app_windows::screenshot_editor_closed(&bundle, cx));
            true
        });

        let mut this = Self {
            theme: Theme::for_window(window, cx, false),
            bundle,
            error: None,
            project: ProjectConfiguration::default(),
            history: ProjectHistory::new(ProjectConfiguration::default()),
            revision: 0,
            written_edit: None,
            render_gate: RenderInputGate::default(),
            config_tx: None,
            export_tx: None,
            exporting: false,
            export_status: ExportStatus::Idle,
            frame: None,
            preview: gpui::StreamingImage::new(gpui::StreamingImageFormat::Rgba8),
            mask_frame_revision: 0,
            frame_size: (1., 1.),
            image_size: None,
            previous_transform: None,
            published_layouts: Vec::new(),
            shown_layout: None,
            ready: false,
            pending_save: Rc::new(RefCell::new(PendingConfigSave::default())),
            save_task: None,

            tool: Tool::Select,
            selected_annotation: None,
            annotation_state: AnnotationState::default(),
            // `makePersisted(createSignal(false), { name:
            // "screenshotEditorLayersPanelOpen" })` -- localStorage over
            // there, `store.rs` here.
            // The toolbar has no Layers button any more (the reference has
            // none), so the panel always starts closed.
            layers_panel_open: false,
            crop: None,
            active_popover: None,
            menu: None,
            anchors: Anchor::ALL
                .into_iter()
                .map(|anchor| (anchor, BoundsCell::default()))
                .collect(),
            bg_tab: BgTab::Color,
            wallpaper_theme: 0,
            wallpapers: HashMap::new(),
            wallpaper_task: None,
            bg_image: None,
            bg_image_task: None,
            border_body: ui::CollapsibleState::new(false),
            hex_inputs: HashMap::new(),
            color_picker: None,
            color_drag: None,
            text_subscriptions: Vec::new(),
            slider_tracks: StyleSlider::ALL
                .into_iter()
                .map(|slider| (slider, ui::SliderTrack::default()))
                .collect(),
            active_slider: None,

            zoom: 1.,
            pan: (0., 0.),
            preview_area: BoundsCell::default(),
            viewport: BoundsCell::default(),
            panning: None,
            checker: Some(checkerboard_tile()),

            toasts: Vec::new(),
            next_toast: 0,
            notice: None,
            toast_tasks: HashMap::new(),
            focus: cx.focus_handle(),
            canvas: crate::screenshot_canvas::CanvasUi::new(),
        };

        for target in HexTarget::ALL {
            let input = cx.new(|cx| ui::TextInputState::single_line(window, cx));
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| {
                    this.on_hex_event(target, event, window, cx);
                },
            );
            this.text_subscriptions.push(subscription);
            this.hex_inputs.insert(target, input);
        }
        this.init_annotation_inputs(window, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                let mut changed = this.color_picker.is_some();
                this.close_color_picker();
                if let Some(dialog) = this.crop.as_mut()
                    && dialog.state.keys.release()
                {
                    changed = true;
                }
                if std::mem::take(&mut this.canvas.space_held) {
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }
        })
        .detach();
        // Every shortcut (Cmd+C included) is a key listener on the root div,
        // and with nothing focused gpui dispatches keys to the root view only,
        // so the editor ignored the keyboard until something in it was clicked.
        window.focus(&this.focus, cx);

        this
    }

    pub fn set_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message);
        self.ready = true;
        cx.notify();
    }

    fn set_loaded(
        &mut self,
        loaded: LoadedScreenshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let LoadedScreenshot {
            config,
            image_size,
            config_tx,
            export_tx,
        } = loaded;
        self.bg_tab = BgTab::for_source(&config.background.source);
        self.border_body
            .set_open(config.background.border.as_ref().is_some_and(|b| b.enabled));
        self.history = ProjectHistory::new(config.clone());
        self.project = config;
        self.render_gate = RenderInputGate::published(&mut self.project);
        self.image_size = Some(image_size);
        // The layout the annotations are placed for, before any frame: an
        // edit made before the first frame arrives moves them from it.
        let layout = laid_out(image_size, &self.project);
        self.frame_size = layout.0;
        self.previous_transform = Some(layout);
        self.published_layouts = vec![(0, layout)];
        self.config_tx = Some(config_tx);
        self.export_tx = Some(export_tx);
        self.pending_save.borrow_mut().path = Some(self.bundle.clone());
        if self.bg_tab == BgTab::Wallpaper {
            self.ensure_wallpapers(cx);
        }
        self.ensure_background_image(window, cx);
        if let Ok(dest) = std::env::var("CAP_GPUI_AUTO_SCREENSHOT_EXPORT")
            && !dest.trim().is_empty()
        {
            self.export_image(ExportDestination::Harness(PathBuf::from(dest)), window, cx);
        }
        // `CAP_GPUI_AUTO_SCREENSHOT_SAVE=1` / `CAP_GPUI_AUTO_SCREENSHOT_COPY=1`:
        // the header's Save or Copy, through the output settings, for the
        // harness that cannot click.
        if std::env::var("CAP_GPUI_AUTO_SCREENSHOT_SAVE").is_ok_and(|value| value == "1") {
            self.export_image(ExportDestination::File, window, cx);
        } else if std::env::var("CAP_GPUI_AUTO_SCREENSHOT_COPY").is_ok_and(|value| value == "1") {
            self.export_image(ExportDestination::Clipboard, window, cx);
        }
        // `CAP_GPUI_AUTO_SCREENSHOT_CROP=1`: open the crop dialog once the
        // image size is known -- the same reason as `CAP_GPUI_AUTO_CROP` on
        // the video editor: unprivileged synthetic clicks are dropped, and the
        // dialog has to be up before a real drag inside it can be posted.
        if std::env::var("CAP_GPUI_AUTO_SCREENSHOT_CROP").is_ok_and(|value| value == "1") {
            self.open_crop_dialog(window, cx);
        }
        self.canvas_loaded(window, cx);
        cx.notify();
    }

    fn renderer_restarted(
        &mut self,
        loaded: LoadedScreenshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let LoadedScreenshot {
            image_size,
            config_tx,
            export_tx,
            ..
        } = loaded;
        self.image_size = Some(image_size);
        self.config_tx = Some(config_tx);
        self.export_tx = Some(export_tx);
        self.render_gate = RenderInputGate::published(&mut self.project);
        // The new renderer starts from the project as it is, at revision 0.
        self.published_layouts = vec![(0, laid_out(image_size, &self.project))];
        self.schedule_save(window, cx);
        if std::mem::take(&mut self.canvas.flatten_after_restart) {
            self.flatten_annotations(window, cx);
        }
        if std::mem::take(&mut self.canvas.close_after_reload) {
            self.close_saving_edits(window, cx);
        }
        // Writes waiting on the reload draw with this renderer.
        self.drain_queued_writes(window, cx);
        cx.notify();
    }

    /// A new editor that already has its image: its first frame is drawn
    /// with it, so the window opens complete.
    pub(crate) fn prime_first_frame(
        &mut self,
        rows: FrameRows,
        size: (u32, u32),
        config: ProjectConfiguration,
    ) {
        self.project = config;
        self.image_size = Some(size);
        self.frame_size = (size.0.max(1) as f32, size.1.max(1) as f32);
        self.ready = self.show_frame(rows, size);
    }

    pub(crate) fn show_frame(&mut self, frame: impl Into<PreviewFrame>, size: (u32, u32)) -> bool {
        match present(&self.preview, frame.into(), size) {
            Ok(shown) => {
                self.frame = Some(shown);
                true
            }
            Err(error) => {
                tracing::warn!(%error, "a screenshot frame could not be shown");
                false
            }
        }
    }

    pub(crate) fn frame_arrived(
        &mut self,
        frame: impl Into<PreviewFrame>,
        size: (u32, u32),
        revision: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = (size.0.max(1) as f32, size.1.max(1) as f32);
        let drawn_for = self
            .published_layouts
            .iter()
            .rev()
            .find(|(published, _)| *published == revision)
            .map(|(_, layout)| *layout);
        // A frame still drawn for an older layout replaces one already on
        // screen, but the annotations and the space pointer input maps into
        // stay on the layout the project has ([`Self::follow_layout`]).
        let current = match (drawn_for, self.image_size) {
            (Some(drawn), Some(image_size)) => {
                same_layout(&drawn, &laid_out(image_size, &self.project))
            }
            _ => self.frame_fits_layout(next),
        };
        // Before the first frame there is no overlay to keep over an older
        // one: the skeleton stays until the frame for this layout.
        if (!current && self.frame.is_none()) || !self.show_frame(frame, size) {
            return;
        }
        let moved = current && self.rescale_annotations_for(next);
        if current {
            self.frame_size = next;
            self.shown_layout = self.previous_transform;
        } else {
            self.shown_layout = drawn_for;
        }
        self.mask_frame_revision = self
            .mask_frame_revision
            .checked_add(1)
            .expect("frame revision");
        self.ready = true;
        // The content rect moves with the frame, so every mask is re-clipped
        // into it (`AnnotationLayer.tsx:88-141`) before the overlays resample.
        // A new frame never deletes one: a saved redaction stays saved.
        // The project file keeps the annotations where they now are, so a
        // reopened capture draws them on the same pixels.
        if self.clamp_masks_keeping() {
            self.publish();
            self.schedule_save(window, cx);
        } else if moved {
            self.schedule_save(window, cx);
        }
        self.refresh_mask_overlays(window, cx);
        cx.notify();
    }

    pub fn pending_save(&self) -> Rc<RefCell<PendingConfigSave>> {
        self.pending_save.clone()
    }

    /// Whether a frame of `size` is drawn for the project's own layout: always
    /// before the first frame, when there is no layout to follow yet.
    fn frame_fits_layout(&self, size: (f32, f32)) -> bool {
        let (Some(image_size), Some(_)) = (self.image_size, self.previous_transform) else {
            return true;
        };
        let (frame, _) = crate::screenshot_canvas::apply::frame_layout(image_size, &self.project);
        (frame.0 - size.0).abs() <= 1. && (frame.1 - size.1).abs() <= 1.
    }

    /// The context's resize effect (`context.tsx:474-547`): a frame whose
    /// content rect differs from the one the annotations sit in moves every
    /// annotation across to it. `true` when annotations moved.
    fn rescale_annotations_for(&mut self, frame_size: (f32, f32)) -> bool {
        let Some(image_size) = self.image_size else {
            return false;
        };
        let current = content_transform(frame_size, image_size, &self.project);
        let moved = self.move_annotations(current);
        self.previous_transform = Some((frame_size, current));
        moved
    }

    fn move_annotations(&mut self, current: annotations::ImageTransform) -> bool {
        let Some((_, previous)) = self.previous_transform else {
            return false;
        };
        if self.project.annotations.is_empty() || same_rect(&previous, &current) {
            return false;
        }
        annotations::rescale_annotations(&mut self.project.annotations, &previous, &current);
        true
    }

    /// A layout edit (background, padding, aspect, alignment, a preset)
    /// moves the annotations into the content rect of the frame it lays out,
    /// and the frame size pointer input, clamps and canvas edits map through
    /// becomes that frame's, in the same step. The project never pairs a new
    /// layout with annotations placed for the old one, so whatever renders it
    /// next, a write or the preview, hides the same image pixels; the shown
    /// image catches up when the renderer's frame arrives.
    fn follow_layout(&mut self) {
        let (Some(image_size), Some(_)) = (self.image_size, self.previous_transform) else {
            return;
        };
        let (frame, current) = laid_out(image_size, &self.project);
        self.move_annotations(current);
        self.previous_transform = Some((frame, current));
        self.frame_size = frame;
    }

    /// Every project edit funnels through here: mutate, record one history
    /// entry, publish to the renderer, schedule the debounced write --
    /// `updateScreenshotConfig`'s throttled-render + debounced-save pair.
    /// `ProjectHistory::record` is a no-op while a drag holds the pause, so a
    /// slider's sixty intermediate values still collapse into one entry.
    pub(crate) fn edit_project(
        &mut self,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !change(&mut self.project) {
            return;
        }
        // The panel's alignment places the capture for the edited layout in
        // the same step, so history only ever holds a placed layout.
        self.align_display();
        self.follow_layout();
        // Padding, crop and aspect all move the content rect underneath the
        // masks; the clamp rides along in the same history entry.
        self.clamp_masks();
        self.history.record(&self.project);
        self.publish();
        self.schedule_save(window, cx);
        self.refresh_mask_overlays(window, cx);
        cx.notify();
    }

    pub(crate) fn publish(&mut self) {
        let Some(config_tx) = &self.config_tx else {
            return;
        };
        if !self.render_gate.admit(&mut self.project) {
            return;
        }
        self.revision += 1;
        let _ = config_tx.send(ConfigUpdate {
            revision: self.revision,
            config: self.project.clone(),
        });
        if let Some(image_size) = self.image_size {
            if self.published_layouts.len() >= 32 {
                self.published_layouts.remove(0);
            }
            self.published_layouts
                .push((self.revision, laid_out(image_size, &self.project)));
        }
    }

    pub(crate) fn project_unavailable(&self) -> bool {
        self.canvas.output.project_unavailable || self.pending_save.borrow().project_appeared()
    }

    pub(crate) fn schedule_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.output.project_unavailable {
            return;
        }
        self.pending_save.borrow_mut().config = Some(self.project.clone());
        let pending = self.pending_save.clone();
        self.save_task = Some(cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let mut pending = pending.borrow_mut();
            if !pending.pending_inverse() {
                pending.flush();
            }
        }));
    }

    fn sync_appearance(&mut self, window: &Window, cx: &gpui::App) {
        self.theme.refresh(window, cx, false);
    }

    pub(crate) fn header_menu_open(&self) -> bool {
        self.active_popover.is_some() || self.menu.is_some()
    }

    // -- History ---------------------------------------------------------------

    pub(crate) fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.reloading {
            return;
        }
        self.close_color_picker();
        self.end_slider(cx);
        self.finish_annotation_history_edit(window, cx);
        let Some(config) = self.history.undo().cloned() else {
            return;
        };
        self.apply_history(config, false, window, cx);
    }

    pub(crate) fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.reloading {
            return;
        }
        self.close_color_picker();
        self.end_slider(cx);
        self.finish_annotation_history_edit(window, cx);
        let Some(config) = self.history.redo().cloned() else {
            return;
        };
        self.apply_history(config, true, window, cx);
    }

    fn apply_history(
        &mut self,
        config: ProjectConfiguration,
        redo: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let restored = config
            .annotations
            .iter()
            .find(|annotation| {
                !self
                    .project
                    .annotations
                    .iter()
                    .any(|existing| existing.id == annotation.id)
            })
            .map(|annotation| annotation.id.clone());
        self.project = config;
        // Every entry holds its annotations where its own layout puts them
        // ([`Self::follow_layout`]): they stay, and the next frame moves
        // nothing.
        if let (Some(image_size), Some(_)) = (self.image_size, self.previous_transform) {
            let layout = laid_out(image_size, &self.project);
            self.frame_size = layout.0;
            self.previous_transform = Some(layout);
        }
        self.sync_alignment();
        if restored.is_some() {
            self.selected_annotation = restored;
        }
        self.bg_tab = BgTab::for_source(&self.project.background.source);
        if let Some(id) = &self.selected_annotation
            && !self
                .project
                .annotations
                .iter()
                .any(|annotation| &annotation.id == id)
        {
            self.selected_annotation = None;
        }
        self.ensure_background_image(window, cx);
        self.publish();
        self.schedule_save(window, cx);
        self.refresh_mask_overlays(window, cx);
        self.canvas_history_applied(redo, window, cx);
        cx.notify();
    }

    // -- Toasts -----------------------------------------------------------------

    /// `toast.loading(..)` -- the bubble the share flow posts before it starts
    /// rendering and updates in place as the upload progresses.
    #[allow(dead_code)]
    fn toast_loading(&mut self, message: impl Into<String>, cx: &mut Context<Self>) -> u64 {
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast {
            id,
            kind: ToastKind::Loading,
            message: message.into(),
        });
        cx.notify();
        id
    }

    /// `toast.success(msg, { id })` -- replace a loading bubble in place.
    /// Success and error bubbles then time out; the loading one persists until
    /// it is updated.
    #[allow(dead_code)]
    fn toast_update(
        &mut self,
        id: u64,
        kind: ToastKind,
        message: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = message.into();
        match self.toasts.iter_mut().find(|toast| toast.id == id) {
            Some(toast) => {
                toast.kind = kind;
                toast.message = message;
            }
            None => self.toasts.push(Toast { id, kind, message }),
        }
        if kind != ToastKind::Loading {
            self.dismiss_after(id, window, cx);
        }
        cx.notify();
    }

    fn close_notice(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
    }

    fn show_notice(&mut self, message: impl Into<gpui::SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(message.into());
        cx.notify();
    }

    /// Over the top of the preview, clear of the toolbar and the bottom bar's
    /// buttons, for as long as the editor is open.
    fn render_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = self.notice.clone()?;
        let theme = self.theme;
        Some(
            div()
                .absolute()
                .top(px(12.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        // Presses on it never reach the preview under it;
                        // scrolls do, and it hands its pinches on, so the
                        // image still pans and zooms under the pointer.
                        .id("screenshot-editor-notice")
                        .block_mouse_except_scroll()
                        .on_pinch(cx.listener(|this, event: &gpui::PinchEvent, window, cx| {
                            if notice_pinch_reaches_image(
                                this.canvas.crop.is_some(),
                                this.preview_area.get(),
                                event.position,
                            ) {
                                this.preview_pinch(event, window, cx);
                            }
                        }))
                        .w(px(360.))
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(15.))
                        .border_1()
                        .border_color(theme.gray_200_legacy)
                        .bg(theme.gray_1)
                        .shadow(vec![gpui::BoxShadow {
                            color: Theme::with_alpha(gpui::rgb(0x000000), 0.12),
                            offset: gpui::point(px(0.), px(4.)),
                            blur_radius: px(14.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                        .text_size(px(14.))
                        .text_color(theme.gray_12)
                        .child(
                            svg()
                                .path("icons/info.svg")
                                .size(px(16.))
                                .mt(px(1.))
                                .flex_shrink_0()
                                .text_color(theme.gray_11),
                        )
                        .child(div().flex_1().min_w(px(0.)).child(message))
                        .child(
                            div()
                                .id("screenshot-editor-notice-close")
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .size(px(24.))
                                .mt(px(-3.))
                                .mr(px(-4.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.gray_3))
                                .child(
                                    svg()
                                        .path("icons/x.svg")
                                        .size(px(14.))
                                        .text_color(theme.gray_11),
                                )
                                .tooltip(move |_window, cx| {
                                    ui::Tooltip::new(&theme, tr::common::close()).view(cx)
                                })
                                .on_click(cx.listener(|this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.close_notice(cx);
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn toast_success(
        &mut self,
        message: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast {
            id,
            kind: ToastKind::Success,
            message: message.into(),
        });
        self.dismiss_after(id, window, cx);
        cx.notify();
    }

    pub(crate) fn toast_error(
        &mut self,
        message: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = message.into();
        // A retried write that fails again shows one toast, not a stack.
        if self
            .toasts
            .iter()
            .any(|toast| toast.kind == ToastKind::Error && toast.message == message)
        {
            return;
        }
        let id = self.next_toast;
        self.next_toast += 1;
        self.toasts.push(Toast {
            id,
            kind: ToastKind::Error,
            message,
        });
        self.dismiss_after(id, window, cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn error_toasts(&self) -> usize {
        self.toasts
            .iter()
            .filter(|toast| matches!(toast.kind, ToastKind::Error))
            .count()
    }

    fn dismiss_after(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            this.update(cx, |this, cx| {
                this.toasts.retain(|toast| toast.id != id);
                this.toast_tasks.remove(&id);
                cx.notify();
            })
            .ok();
        });
        self.toast_tasks.insert(id, task);
    }

    // -- Styling ----------------------------------------------------------------

    pub(crate) fn anchor(&self, anchor: Anchor) -> BoundsCell {
        self.anchors.get(&anchor).cloned().unwrap_or_default()
    }

    pub(crate) fn track(&self, slider: StyleSlider) -> ui::SliderTrack {
        self.slider_tracks.get(&slider).cloned().unwrap_or_default()
    }

    /// A slider press or drag move: map the pointer to the slider's value and
    /// apply it.
    fn apply_slider(
        &mut self,
        slider: StyleSlider,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let track = self.track(slider);
        let (min, max, step) = slider.range();
        let Some(value) = ui::slider_value_at(&track, position, min, max, step) else {
            return;
        };
        if slider == StyleSlider::Zoom {
            // The HUD's slider sets zoom outright and leaves the pan alone
            // (`Preview.tsx:484-492`).
            if self.zoom != value {
                self.zoom = value;
                cx.notify();
            }
            return;
        }
        self.edit_project(move |project| slider.apply(project, value), window, cx);
    }

    pub(crate) fn style_slider_value(&self, slider: StyleSlider) -> f32 {
        slider.value(&self.project)
    }

    /// Set a style slider outright (a typed value), clamped to its range.
    pub(crate) fn set_style_value(
        &mut self,
        slider: StyleSlider,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (min, max, _) = slider.range();
        let value = value.clamp(min, max);
        self.edit_project(move |project| slider.apply(project, value), window, cx);
    }

    pub(crate) fn begin_slider(
        &mut self,
        slider: StyleSlider,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_slider.is_none() {
            self.history.pause();
        }
        self.active_slider = Some(slider);
        self.apply_slider(slider, position, window, cx);
        cx.notify();
    }

    pub(crate) fn end_slider(&mut self, cx: &mut Context<Self>) {
        if self.active_slider.take().is_some() {
            self.history.resume(&self.project);
        }
        cx.notify();
    }

    /// A collapsible's height animation has no frame loop of its own -- gpui
    /// only repaints on demand -- so a toggle pumps the ~220ms transition, the
    /// same way `editor_sidebar::animate_collapsibles` does.
    fn animate_collapsibles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        window.refresh();
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..14 {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                if this
                    .update_in(cx, |_, window, cx| {
                        cx.notify();
                        window.refresh();
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    /// `ensurePaddingForBackground` (`BackgroundSettingsPopover.tsx:205-223`):
    /// picking a visible background with everything at zero would render as a
    /// bare screenshot, so the first pick also gives it padding, a corner
    /// radius and a shadow -- as one history entry.
    pub(crate) fn ensure_padding_for_background(project: &mut ProjectConfiguration) {
        let background = &mut project.background;
        let padding_zero = background.padding == 0.;
        let rounding_zero = background.rounding == 0.;
        if padding_zero {
            background.padding = 10.;
        }
        if padding_zero && rounding_zero {
            background.rounding = 8.;
        }
        if background.shadow == 0. {
            background.shadow = DEFAULT_BACKGROUND_SHADOW;
        }
    }

    /// Decode the current theme's wallpaper tiles that are not cached yet --
    /// `ensure_wallpapers` on the video editor, against this window's own map.
    fn ensure_wallpapers(&mut self, cx: &mut Context<Self>) {
        let theme_name = BACKGROUND_THEMES[self.wallpaper_theme].0;
        let wanted: Vec<&'static str> = editor_sidebar::wallpapers_for_theme(theme_name)
            .into_iter()
            .filter(|id| !self.wallpapers.contains_key(id))
            .collect();
        if wanted.is_empty() {
            return;
        }
        self.wallpaper_task = Some(cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    wanted
                        .into_iter()
                        .filter_map(|id| {
                            editor_sidebar::decode_wallpaper_thumbnail(id).map(|image| (id, image))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                for (id, image) in decoded {
                    this.wallpapers.insert(id, image);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// The Image tab's `h-48` preview. Decoded off-thread and cached by path,
    /// so switching tabs does not re-read the file.
    fn ensure_background_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let BackgroundSource::Image { path: Some(path) } = &self.project.background.source else {
            if let Some((_, previous)) = self.bg_image.take() {
                let _ = window.drop_image(previous);
            }
            return;
        };
        if self
            .bg_image
            .as_ref()
            .is_some_and(|(cached, _)| cached == path)
        {
            return;
        }
        let path = path.clone();
        self.bg_image_task = Some(cx.spawn_in(window, async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { decode_preview_image(Path::new(&path)) }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                let next = decoded.map(|image| (path, image));
                if let Some((_, previous)) = std::mem::replace(&mut this.bg_image, next) {
                    let _ = window.drop_image(previous);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(crate) fn pick_background_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "linux")]
            let picked = crate::platform::open_file_panel_async(
                &[(
                    tr::screenshot_editor::background::image_files(),
                    &BACKGROUND_IMAGE_EXTENSIONS[..],
                )],
                None,
                cx,
            )
            .await;
            #[cfg(not(target_os = "linux"))]
            let picked = crate::platform::open_image_panel(&BACKGROUND_IMAGE_EXTENSIONS);
            let Some(path) = picked else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let path = path.to_string_lossy().to_string();
                this.edit_project(
                    move |project| {
                        project.background.source = BackgroundSource::Image { path: Some(path) };
                        Self::ensure_padding_for_background(project);
                        true
                    },
                    window,
                    cx,
                );
                this.ensure_background_image(window, cx);
            })
            .ok();
        })
        .detach();
    }

    // -- Hex fields -------------------------------------------------------------

    fn hex_color(&self, target: HexTarget) -> Option<cap_project::Color> {
        match (target, &self.project.background.source) {
            (HexTarget::BackgroundColor, BackgroundSource::Color { value, .. }) => Some(*value),
            (HexTarget::GradientFrom, BackgroundSource::Gradient { from, .. }) => Some(*from),
            (HexTarget::GradientTo, BackgroundSource::Gradient { to, .. }) => Some(*to),
            (HexTarget::BorderColor, _) => Some(
                self.project
                    .background
                    .border
                    .as_ref()
                    .map_or(BORDER_FALLBACK.color, |border| border.color),
            ),
            _ => None,
        }
    }

    fn pick_background_color(
        &mut self,
        value: cap_project::Color,
        alpha: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = BackgroundSource::Color { value, alpha };
        let background = &self.project.background;
        if alpha != 0
            && (has_no_visible_background(&background.source)
                || (background.padding == 0. && self.project.aspect_ratio.is_none()))
        {
            self.pick_source(source, None, window, cx);
        } else if !matches!(
            background.source,
            BackgroundSource::Color { value: current, alpha: opacity }
                if current == value && opacity == alpha
        ) {
            self.edit_project(
                move |project| {
                    project.background.source = source;
                    true
                },
                window,
                cx,
            );
        }
    }

    fn set_hex_color(
        &mut self,
        target: HexTarget,
        color: cap_project::Color,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target == HexTarget::BackgroundColor {
            let alpha = match &self.project.background.source {
                BackgroundSource::Color { alpha, .. } if *alpha != 0 => *alpha,
                _ => 255,
            };
            self.pick_background_color(color, alpha, window, cx);
            return;
        }
        if self.hex_color(target) == Some(color) {
            return;
        }
        self.edit_project(
            move |project| {
                match (target, &mut project.background.source) {
                    (HexTarget::GradientFrom, BackgroundSource::Gradient { from, .. }) => {
                        *from = color;
                    }
                    (HexTarget::GradientTo, BackgroundSource::Gradient { to, .. }) => *to = color,
                    (HexTarget::BorderColor, _) => {
                        let border = project
                            .background
                            .border
                            .get_or_insert(BorderConfiguration {
                                enabled: true,
                                ..BORDER_FALLBACK
                            });
                        border.color = color;
                    }
                    _ => return false,
                }
                true
            },
            window,
            cx,
        );
    }

    /// `createWritableMemo(() => rgbToHex(props.value))`: the field re-derives
    /// from the colour whenever it moves underneath -- a preset, an undo -- but
    /// never while it has focus, or it would fight what is being typed. Runs
    /// from `render`, where the focus is knowable.
    fn sync_hex_inputs(&mut self, window: &Window, cx: &mut Context<Self>) {
        for target in HexTarget::ALL {
            let Some(value) = self.hex_color(target) else {
                continue;
            };
            let Some(input) = self.hex_inputs.get(&target).cloned() else {
                continue;
            };
            if input.read(cx).focus_handle().is_focused(window) {
                continue;
            }
            let hex = editor_sidebar::rgb_to_hex(value);
            if input.read(cx).text() != hex {
                input.update(cx, |input, cx| input.set_text(hex, cx));
            }
        }
    }

    /// `RgbInput`'s three handlers (`ColorPicker.tsx:35-100`): a complete 6- or
    /// 8-digit value commits live, Enter and blur commit whatever is in the
    /// box, and anything that does not parse snaps back.
    fn on_hex_event(
        &mut self,
        target: HexTarget,
        event: &ui::TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ui::TextInputEvent::Changed => {
                let Some(input) = self.hex_inputs.get(&target) else {
                    return;
                };
                let text = input.read(cx).text().to_string();
                let digits = editor_sidebar::hex_digit_count(&text);
                if digits != 6 && digits != 8 {
                    return;
                }
                let Some(rgba) = hex_to_rgb(text.trim()) else {
                    return;
                };
                let color = [rgba[0] as u16, rgba[1] as u16, rgba[2] as u16];
                self.set_hex_color(target, color, window, cx);
            }
            ui::TextInputEvent::Confirmed | ui::TextInputEvent::Cancelled => {
                self.commit_hex(target, window, cx);
                let focus = self.focus.clone();
                window.focus(&focus, cx);
            }
            ui::TextInputEvent::Blurred => self.commit_hex(target, window, cx),
        }
    }

    fn commit_hex(&mut self, target: HexTarget, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.hex_inputs.get(&target).cloned() else {
            return;
        };
        let text = input.read(cx).text().to_string();
        match hex_to_rgb(text.trim()) {
            Some(rgba) => {
                let color = [rgba[0] as u16, rgba[1] as u16, rgba[2] as u16];
                if self.hex_color(target) != Some(color) {
                    self.set_hex_color(target, color, window, cx);
                }
                input.update(cx, |input, cx| {
                    input.set_text(editor_sidebar::rgb_to_hex(color), cx)
                });
            }
            None => {
                if let Some(value) = self.hex_color(target) {
                    input.update(cx, |input, cx| {
                        input.set_text(editor_sidebar::rgb_to_hex(value), cx)
                    });
                }
            }
        }
    }

    // -- Preview geometry -------------------------------------------------------

    /// `Preview.tsx:88-139`: letterbox the frame into the padded area, cap it
    /// at the frame's native size (no upscale past 100%), then place the
    /// content wrapper inside the centred viewport.
    pub(crate) fn preview_geometry(&self) -> Option<PreviewGeometry> {
        let area = self.preview_area.get()?;
        let available_width = (f32::from(area.size.width) - PREVIEW_PADDING * 2.).max(0.);
        let available_height = (f32::from(area.size.height) - PREVIEW_PADDING * 2.).max(0.);
        if available_width <= 0. || available_height <= 0. {
            return None;
        }
        let container_aspect = available_width / available_height;
        let (frame_width, frame_height) = self.frame_size;
        let content_aspect = if frame_width == 0. || frame_height == 0. {
            container_aspect
        } else {
            frame_width / frame_height
        };

        let (mut width, mut height) = if content_aspect < container_aspect {
            (available_height * content_aspect, available_height)
        } else {
            (available_width, available_width / content_aspect)
        };
        width = width.min(frame_width);
        height = height.min(frame_height);

        let fit_scale = if frame_width == 0. {
            1.
        } else {
            width / frame_width
        };
        // `cssScale` (`Preview.tsx:129-131`).
        let css_scale = fit_scale * self.zoom;
        let scaled = (frame_width * css_scale, frame_height * css_scale);
        Some(PreviewGeometry {
            size: (width, height),
            fit_scale,
            scaled,
            content: (
                (width - scaled.0) / 2. + self.pan.0 + self.canvas_slide_offset(),
                (height - scaled.1) / 2. + self.pan.1,
            ),
        })
    }

    pub(crate) fn clamp_zoom(zoom: f32) -> f32 {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    }

    /// `zoomAtPoint` (`Preview.tsx:221-264`), with `bounds.x`/`bounds.y` zero
    /// because the preview's content bounds are always the whole frame here.
    /// `pointer` is relative to the viewport's top-left.
    pub(crate) fn zoom_at_point(&mut self, pointer: (f32, f32), new_zoom: f32, cx: &mut Context<Self>) {
        let Some(geometry) = self.preview_geometry() else {
            self.zoom = new_zoom;
            cx.notify();
            return;
        };
        let current_scale = geometry.fit_scale * self.zoom;
        let next_scale = geometry.fit_scale * new_zoom;
        if current_scale > 0. && next_scale > 0. && geometry.size.0 > 0. && geometry.size.1 > 0. {
            let content_x =
                (pointer.0 - (geometry.size.0 - geometry.size.0 * self.zoom) / 2. - self.pan.0)
                    / current_scale;
            let content_y =
                (pointer.1 - (geometry.size.1 - geometry.size.1 * self.zoom) / 2. - self.pan.1)
                    / current_scale;
            self.pan = (
                pointer.0
                    - (geometry.size.0 - geometry.size.0 * new_zoom) / 2.
                    - content_x * next_scale,
                pointer.1
                    - (geometry.size.1 - geometry.size.1 * new_zoom) / 2.
                    - content_y * next_scale,
            );
        }
        self.zoom = new_zoom;
        cx.notify();
    }

    /// `zoomIn` / `zoomOut` (`Preview.tsx:183-191`): a tenth either way, and
    /// the pan resets.
    fn nudge_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.zoom = Self::clamp_zoom(self.zoom + delta);
        self.pan = (0., 0.);
        cx.notify();
    }

    /// `handleWheel` (`Preview.tsx:300-322`): a plain scroll pans, ctrl+scroll
    /// zooms at the pointer. gpui's `Lines` delta is the browser's
    /// `deltaMode === 1`, so it takes the same x16 -- but gpui hands AppKit's
    /// `scrollingDelta` through unchanged, and AppKit's sign convention is the
    /// DOM's negated, so both of the source's uses of `delta` flip sign here
    /// ([`wheel_pan`], [`ctrl_wheel_zoom_step`]).
    fn preview_wheel(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (delta_x, delta_y) = match event.delta {
            gpui::ScrollDelta::Pixels(delta) => (f32::from(delta.x), f32::from(delta.y)),
            gpui::ScrollDelta::Lines(delta) => (delta.x * 16., delta.y * 16.),
        };
        if event.modifiers.control {
            if delta_y == 0. {
                return;
            }
            let zoom = Self::clamp_zoom(self.zoom + ctrl_wheel_zoom_step(delta_y));
            let pointer = self.viewport_pointer(event.position);
            self.zoom_at_point(pointer, zoom, cx);
            return;
        }
        self.pan = wheel_pan(self.pan, (delta_x, delta_y));
        cx.notify();
    }

    /// The trackpad pinch the webview would have delivered as `gesturechange`
    /// (`Preview.tsx:341-350`): `delta` is already the fractional scale change.
    fn preview_pinch(
        &mut self,
        event: &gpui::PinchEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let zoom = Self::clamp_zoom(self.zoom * (1. + event.delta));
        let pointer = self.viewport_pointer(event.position);
        self.zoom_at_point(pointer, zoom, cx);
    }

    /// A window-space pointer, made viewport-local -- `getBoundingClientRect`'s
    /// job over there.
    fn viewport_pointer(&self, position: Point<Pixels>) -> (f32, f32) {
        match self.viewport.get() {
            Some(bounds) => (
                f32::from(position.x - bounds.origin.x),
                f32::from(position.y - bounds.origin.y),
            ),
            None => (f32::from(position.x), f32::from(position.y)),
        }
    }

    fn preview_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The image surface hands the press to the annotation layer first; a
        // press it does not want falls through to the pan, which is what
        // `onBackgroundMouseDown` does over there.
        if event.button == MouseButton::Left
            && !self.canvas_wants_pan(event)
            && self.annotation_mouse_down(event, window, cx)
        {
            // `onMouseDown={dismissActivePopover}` sits on the viewport itself
            // (`Preview.tsx:711`), so a press that draws still closes whatever
            // styling popover was open.
            if self.active_popover.take().is_some() {
                cx.notify();
            }
            return;
        }
        if event.button != MouseButton::Left && event.button != MouseButton::Middle {
            return;
        }
        self.active_popover = None;
        self.panning = Some(PanDrag {
            start: event.position,
            origin: self.pan,
            button: event.button,
        });
        cx.notify();
    }

    fn preview_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.annotation_mouse_move(event.position, window, cx) {
            return;
        }
        let Some(drag) = self.panning else {
            return;
        };
        self.pan = (
            drag.origin.0 + f32::from(event.position.x - drag.start.x),
            drag.origin.1 + f32::from(event.position.y - drag.start.y),
        );
        cx.notify();
    }

    fn preview_mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_mouse_up(window, cx);
        if self.panning.take().is_some() {
            cx.notify();
        }
    }

    // -- Export actions -------------------------------------------------------

    /// Render at export resolution, bake the annotations in
    /// (`renderScreenshotExportCanvas` -- `crate::screenshot_export`), and hand
    /// the encoded bytes to their destination -- `exportImage`'s Copy and Save
    /// arms (`useScreenshotExport.ts:139-253`). The composite and the encode
    /// both run on the background executor.
    pub(crate) fn export_image(
        &mut self,
        destination: ExportDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.exporting {
            return;
        }
        if self.project_unavailable() {
            self.toast_error(tr::screenshot_editor::project_lost(), window, cx);
            self.canvas_export_settled(window, cx);
            return;
        }
        let Some(export_tx) = self.export_tx.clone() else {
            return;
        };
        let copy = (destination == ExportDestination::Clipboard)
            .then(crate::screenshot_output::clipboard::begin_copy);
        self.exporting = true;
        self.export_status = ExportStatus::Rendering;
        cx.notify();

        let config = self.project.clone();
        let bundle = self.bundle.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            let request = ExportRequest::Render {
                config: config.clone(),
                reply: reply_tx,
            };
            let rendered = if export_tx.send(request).await.is_ok() {
                match reply_rx.await {
                    Ok(result) => result,
                    Err(_) => Err(tr::screenshot_editor::error::renderer_stopped().into()),
                }
            } else {
                Err(tr::screenshot_editor::error::renderer_not_running().into())
            };

            // The canvas pass counts as "rendering" over there too
            // (`setExportStatus("encoding")` only lands after
            // `renderExportCanvas` returns).
            let composited = match rendered {
                Ok(raw) => {
                    let composite_config = config.clone();
                    Ok(cx
                        .background_executor()
                        .spawn(async move {
                            crate::screenshot_export::composite(&raw, &composite_config)
                        })
                        .await)
                }
                Err(error) => Err(error),
            };

            if matches!(
                destination,
                ExportDestination::Clipboard | ExportDestination::File
            ) {
                let for_clipboard = copy.is_some();
                let copy_config = config.clone();
                let image = match composited {
                    Ok(out) => {
                        cx.background_executor()
                            .spawn(async move {
                                let out = if for_clipboard {
                                    crate::screenshot_export::for_copy(out, &copy_config)
                                } else {
                                    out
                                };
                                image::RgbaImage::from_raw(out.width, out.height, out.rgba)
                                    .ok_or_else(|| "The rendered screenshot has the wrong size".to_string())
                            })
                            .await
                    }
                    Err(error) => Err(error),
                };
                let done = match image {
                    Ok(image) => {
                        let bundle = Some(bundle);
                        if let Some(copy) = copy {
                            match this.update_in(cx, |_, _, cx| {
                                crate::screenshot_output::copy_image(image, bundle, copy, cx)
                            }) {
                                Ok(task) => task.await,
                                Err(_) => return,
                            }
                        } else {
                            match this.update_in(cx, |_, _, cx| {
                                crate::screenshot_output::save_image(image, bundle, cx)
                            }) {
                                Ok(task) => task.await.map(|saved| saved.is_some()),
                                Err(_) => return,
                            }
                        }
                    }
                    Err(error) => Err(error),
                };
                this.update_in(cx, |this, window, cx| {
                    match done {
                        Ok(true) if for_clipboard => {
                            this.canvas.output.copy_succeeded = true;
                            this.toast_success(tr::screenshot_editor::toast::copied(), window, cx)
                        }
                        Ok(true) => this.toast_success(tr::screenshot_editor::toast::saved(), window, cx),
                        Ok(false) => {}
                        Err(error) => {
                            tracing::error!(for_clipboard, "screenshot output failed: {error}");
                            this.toast_error(error, window, cx);
                        }
                    }
                    this.exporting = false;
                    this.export_status = ExportStatus::Idle;
                    // A copy that closes the editor fades it out from here.
                    this.canvas_export_settled(window, cx);
                    cx.notify();
                })
                .ok();
                return;
            }

            // Only the harness gets here: a straight PNG to its path.
            let result = match composited {
                Ok(out) => {
                    this.update_in(cx, |this, _window, cx| {
                        this.export_status = ExportStatus::Encoding;
                        cx.notify();
                    })
                    .ok();
                    cx.background_executor()
                        .spawn(async move { crate::screenshot_export::encode_for_save(&out) })
                        .await
                }
                Err(error) => Err(error),
            };

            match (result, destination) {
                (Ok(bytes), ExportDestination::Harness(dest)) => match std::fs::write(&dest, &bytes) {
                    Ok(()) => tracing::info!(path = %dest.display(), "harness export written"),
                    Err(error) => tracing::error!("harness export failed: {error}"),
                },
                (Ok(_), _) => {}
                (Err(error), _) => {
                    tracing::error!("screenshot export failed: {error}");
                    this.update_in(cx, |this, window, cx| this.toast_error(error, window, cx))
                        .ok();
                }
            }

            this.update_in(cx, |this, window, cx| {
                this.exporting = false;
                this.export_status = ExportStatus::Idle;
                this.canvas_export_settled(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// One step of the share flow's status ladder: the header tooltip's
    /// `exportStatus` and the one loading toast, updated in place.
    fn share_progress(
        &mut self,
        toast: u64,
        status: ExportStatus,
        message: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.export_status = status;
        self.toast_update(toast, ToastKind::Loading, message, window, cx);
    }

    fn finish_share_error(
        &mut self,
        toast: u64,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::error!("screenshot share failed: {message}");
        self.toast_update(toast, ToastKind::Error, message, window, cx);
        self.exporting = false;
        self.export_status = ExportStatus::Idle;
        self.drain_queued_writes(window, cx);
        self.run_after_export(window, cx);
        cx.notify();
    }

    pub(crate) fn link_edit(&self) -> Result<Option<u64>, String> {
        if self.write_pending() || self.canvas.reloading || !self.edits_on_disk() {
            return Err(tr::screenshot_card::editor_busy().to_string());
        }
        Ok(self.written_edit)
    }

    /// `copy_screenshot_share_link`: the link onto the clipboard, the loading
    /// toast flipped to "Link copied to clipboard".
    fn finish_share_success(
        &mut self,
        toast: u64,
        link: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(link));
        crate::app_sounds::play_notification();
        self.toast_update(
            toast,
            ToastKind::Success,
            tr::screenshot_editor::toast::link_copied(),
            window,
            cx,
        );
        self.exporting = false;
        self.export_status = ExportStatus::Idle;
        self.drain_queued_writes(window, cx);
        self.run_after_export(window, cx);
        cx.notify();
    }

    /// Get Link: the project goes into the bundle as Done writes it (the
    /// window stays open), then the capture takes its turn in the same upload step
    /// the card and pin use (`screenshot_card::share_link`). Uploads of one
    /// capture never overlap, and a link is handed out or saved only while it
    /// shows the edit the bundle holds.
    pub(crate) fn share_screenshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An upload still running does not drop this one: its write queues
        // behind it, so the newest edit is the one on disk and shared next.
        if self.export_tx.is_none() {
            return;
        }
        // Always from the project as it stands: a reopened capture has no
        // changes yet, but its saved edits (a redaction) may be newer than
        // the `edited.png` on disk, or that file may be missing.
        // The upload waits for an export or upload still running.
        self.write_edit(false, window, cx, |this, _, window, cx| {
            this.after_export(window, cx, |this, window, cx| this.share_bundle(window, cx));
        });
    }

    /// What the rules after an upload hand out: the edit as shown, written
    /// first (a change made while the upload ran included). `None` when it
    /// could not be written.
    pub(crate) fn shown_for_rules(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Option<PathBuf>> {
        let written = self.save_edits_in_place(window, cx);
        let bundle = self.bundle.clone();
        cx.background_executor().spawn(async move {
            if written.await == Ok(true) {
                crate::screenshot_canvas::output::display_image(&bundle)
            } else {
                None
            }
        })
    }

    fn share_bundle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let bundle = self.bundle.clone();
        let Some(shown) = crate::screenshot_canvas::output::display_image(&bundle) else {
            return;
        };
        self.exporting = true;
        self.export_status = ExportStatus::Uploading;
        let toast = self.toast_loading(tr::screenshot_editor::share::uploading(), cx);
        cx.notify();
        #[cfg(test)]
        if TEST_UPLOADS.with(|uploads| uploads.borrow().is_some()) {
            let bytes = std::fs::read(&shown).unwrap_or_default();
            TEST_UPLOADS.with(|uploads| {
                if let Some(all) = uploads.borrow_mut().as_mut() {
                    all.push(bytes);
                }
            });
            self.finish_share_superseded(toast, window, cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let shared =
                crate::screenshot_card::share_link(bundle.clone(), shown.clone(), cx).await;
            let shared_edit = this.update(cx, |this, _| this.written_edit).ok().flatten();
            let image = if matches!(&shared, Ok(Some(_))) {
                let shown = this
                    .update_in(cx, |this, window, cx| this.shown_for_rules(window, cx))
                    .ok();
                match shown {
                    Some(shown) => shown.await,
                    None => None,
                }
            } else {
                None
            };
            let handled = this.update_in(cx, |this, window, cx| match (&shared, image) {
                (Ok(Some(share)), Some(_))
                    if shared_edit.is_some()
                        && this.link_edit() == Ok(shared_edit)
                        && share.run_rules(&bundle) =>
                {
                    this.finish_share_success(toast, share.link.clone(), window, cx)
                }
                (Ok(Some(_)), _) => this.finish_share_error(
                    toast,
                    tr::screenshot_card::editor_busy().to_string(),
                    window,
                    cx,
                ),
                (Ok(None), _) => this.finish_share_superseded(toast, window, cx),
                (Err(error), _) => this.finish_share_error(toast, error.clone(), window, cx),
            });
            if handled.is_err()
                && let Ok(Some(share)) = shared
                && !gpui::AsyncApp::update(cx, |cx| {
                    crate::app_windows::screenshot_editor_open(&bundle, cx)
                })
            {
                share.run_rules(&bundle);
            }
        })
        .detach();
    }

    /// A newer Get link for the same capture took over; it hands out the link.
    /// (Tests also end a recorded upload here.)
    fn finish_share_superseded(&mut self, toast: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.toasts.retain(|existing| existing.id != toast);
        self.exporting = false;
        self.export_status = ExportStatus::Idle;
        self.drain_queued_writes(window, cx);
        self.run_after_export(window, cx);
        cx.notify();
    }

    /// The header's Delete: confirm, remove the bundle, close this window --
    /// `Header.tsx`'s delete (`remove(path)` then close).
    const CORNER_STYLES: [CornerStyle; 2] = [CornerStyle::Squircle, CornerStyle::Rounded];

    fn corner_style_name(style: CornerStyle) -> &'static str {
        match style {
            CornerStyle::Squircle => tr::screenshot_editor::corner::squircle(),
            CornerStyle::Rounded => tr::screenshot_editor::corner::rounded(),
        }
    }

    fn corner_style_label(&self) -> &'static str {
        Self::corner_style_name(self.project.background.rounding_type)
    }

    fn menu_items(&self, kind: MenuKind) -> Vec<ui::MenuItem> {
        match kind {
            MenuKind::Style => Popover::STYLE_OPTIONS
                .into_iter()
                .map(|option| ui::MenuItem::new(option.label(), false))
                .collect(),
            MenuKind::CornerStyle => Self::CORNER_STYLES
                .iter()
                .map(|style| {
                    ui::MenuItem::new(
                        Self::corner_style_name(*style),
                        *style == self.project.background.rounding_type,
                    )
                })
                .collect(),
        }
    }

    fn commit_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, _)) = self.menu else {
            return;
        };
        match kind {
            MenuKind::Style => {
                if let Some(&option) = Popover::STYLE_OPTIONS.get(index) {
                    self.toggle_popover(option, window, cx);
                }
            }
            MenuKind::CornerStyle => {
                self.menu = None;
                let Some(style) = Self::CORNER_STYLES.get(index) else {
                    return;
                };
                let style = *style;
                self.edit_project(
                    move |project| {
                        if project.background.rounding_type == style {
                            return false;
                        }
                        project.background.rounding_type = style;
                        true
                    },
                    window,
                    cx,
                );
            }
        }
    }

    /// Open a menu under `anchor`, or close it if it is already the open one.
    pub(crate) fn toggle_menu(
        &mut self,
        kind: MenuKind,
        anchor: Anchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.menu.as_ref().is_some_and(|(open, _)| *open == kind) {
            self.menu = None;
            cx.notify();
            return;
        }
        let items = self.menu_items(kind);
        let state = match self.anchor(anchor).get() {
            Some(bounds) => ui::MenuState::anchored(bounds, &items),
            None => ui::MenuState::new(gpui::point(px(16.), px(HEADER_HEIGHT)), &items),
        };
        self.menu = Some((kind, state));
        // The corner-style select lives *inside* the rounding popover, so it
        // is the one menu that must not close what it is standing on.
        if kind != MenuKind::CornerStyle {
            self.active_popover = None;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Close the styling popover and any chrome menu -- what opening a modal
    /// (the crop dialog) does to the layers beneath it.
    pub(crate) fn dismiss_chrome_popups(&mut self) {
        self.active_popover = None;
        self.menu = None;
    }

    pub(crate) fn toggle_popover(&mut self, popover: Popover, window: &mut Window, cx: &mut Context<Self>) {
        self.active_popover = if self.active_popover == Some(popover) {
            None
        } else {
            self.menu = None;
            if popover == Popover::Background {
                self.bg_tab = BgTab::for_source(&self.project.background.source);
                if self.bg_tab == BgTab::Wallpaper {
                    self.ensure_wallpapers(cx);
                }
                self.ensure_background_image(window, cx);
            }
            window.focus(&self.focus, cx);
            Some(popover)
        };
        cx.notify();
    }

    fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.select_tool(tool, cx);
    }

    fn toggle_layers_panel(&mut self, cx: &mut Context<Self>) {
        self.layers_panel_open = !self.layers_panel_open;
        let open = self.layers_panel_open;
        cx.background_executor()
            .spawn(async move {
                crate::store::update(|state| state.screenshot_layers_panel_open = Some(open));
            })
            .detach();
        cx.notify();
    }

    // -- Keyboard ---------------------------------------------------------------

    /// `Editor.tsx:56-176` plus `Header.tsx:49-82` and `Preview.tsx:195-219`,
    /// which are three `window` listeners over there and one handler here.
    fn on_key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.is_held {
            return;
        }
        if self.color_picker.is_some() {
            if event.keystroke.key == "escape" || event.keystroke.key == "enter" {
                self.close_color_picker();
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        // Every one of the three listeners bails on a focused input first.
        if ui::text_input_has_focus(window, cx) {
            return;
        }
        if self.crop.is_none() && self.canvas_key_down(event, window, cx) {
            cx.stop_propagation();
            return;
        }

        // The crop dialog is modal: it takes its own keys (the options menu,
        // Escape, the arrow nudge) and everything else stops at it -- no tool
        // switching or popover toggling under the overlay.
        if self.crop.is_some() {
            if self.crop_dialog_key_down(event, window, cx) {
                cx.stop_propagation();
            }
            return;
        }

        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let modified = modifiers.platform || modifiers.control;
        if self.menu.is_none() && self.annotation_key_down(key, modifiers, window, cx) {
            cx.stop_propagation();
            return;
        }

        // An open menu takes its own keys -- arrows, Home/End, Enter, Escape.
        if self.menu.is_some() {
            let action = self
                .menu
                .as_mut()
                .map(|(_, state)| state.on_key(key))
                .unwrap_or(ui::MenuKey::Ignored);
            match action {
                ui::MenuKey::Moved => {
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                ui::MenuKey::Commit(index) => {
                    cx.stop_propagation();
                    self.commit_menu(index, window, cx);
                    return;
                }
                ui::MenuKey::Dismiss => {
                    cx.stop_propagation();
                    self.menu = None;
                    cx.notify();
                    return;
                }
                ui::MenuKey::Ignored => {}
            }
        }

        if modified {
            match key {
                "z" => {
                    cx.stop_propagation();
                    if modifiers.shift {
                        self.redo(window, cx);
                    } else {
                        self.undo(window, cx);
                    }
                }
                "y" => {
                    cx.stop_propagation();
                    self.redo(window, cx);
                }
                "c" => {
                    cx.stop_propagation();
                    if !self.copy_selected_annotation(cx) {
                        self.commit_open_edits(window, cx);
                        self.export_image(ExportDestination::Clipboard, window, cx);
                    }
                }
                "v" => {
                    cx.stop_propagation();
                    self.paste_annotation(window, cx);
                }
                "s" => {
                    cx.stop_propagation();
                    self.export_image(ExportDestination::File, window, cx);
                }
                "-" => {
                    cx.stop_propagation();
                    self.nudge_zoom(-0.1, cx);
                }
                "=" | "+" => {
                    cx.stop_propagation();
                    self.nudge_zoom(0.1, cx);
                }
                _ => {}
            }
            return;
        }
        if modifiers.shift || modifiers.alt {
            return;
        }

        match key {
            // 'o' for oval, the same alias `Editor.tsx:134-138` carries.
            "o" => self.set_tool(Tool::Circle, cx),
            "s" => {
                self.set_tool(Tool::Select, cx);
                self.selected_annotation = None;
                cx.notify();
            }
            "escape" => {
                if self.active_popover.take().is_some() || self.menu.take().is_some() {
                    cx.notify();
                    return;
                }
                self.set_tool(Tool::Select, cx);
                self.selected_annotation = None;
                cx.notify();
            }
            "b" => self.toggle_popover(Popover::Background, window, cx),
            "backspace" | "delete" => self.delete_selected_annotation(window, cx),
            _ => {}
        }
    }

    // -- Header -----------------------------------------------------------------

    /// The shared-cell capture every anchored trigger wraps itself in. gpui has
    /// no `getBoundingClientRect`; this is the same shape `ui::Slider` uses for
    /// its track and `editor_crop` for its crop box.
    fn anchored(&self, anchor: Anchor, child: impl IntoElement) -> impl IntoElement {
        let cell = self.anchor(anchor);
        div()
            .relative()
            .flex_shrink_0()
            .child(
                canvas(
                    move |bounds, _window, _cx| cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(child)
    }

    /// `AnnotationTools.tsx:20-75`: the layers toggle, a divider, then the
    /// seven tool buttons.
    fn render_annotation_tools(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(self.render_tool_group(window, cx))
    }

    /// `Header.tsx:109-216`.
    fn render_header(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let crop_enabled = self.image_size.is_some();
        let exporting = self.exporting;

        // The reference's toolbar, left to right: Crop & Resize, Add
        // screenshot, Add background, the tools and the current tool's
        // controls. It flows from the left so the controls stay in view at
        // the default window width.
        let tools = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(
                ui::EditorButton::plain(&theme, "screenshot-crop")
                    .left_icon("icons/crop.svg")
                    .icon_size(px(16.))
                    .disabled(!crop_enabled)
                    .pressed(self.canvas.crop.is_some())
                    .tooltip(&theme, tr::screenshot_canvas::header::crop_resize())
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.enter_crop_mode(window, cx);
                    })),
            )
            .children(self.render_canvas_header_buttons(cx))
            .child(self.render_annotation_tools(window, cx));
        let tools = div()
            .id("screenshot-header-tools")
            .flex()
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .overflow_x_scroll()
            .when(cfg!(target_os = "windows"), |row| row.occlude())
            // Above the title bar's drag layer, so the tools take clicks.
            .child(crate::screenshot_canvas::anchored(
                self.canvas.anchor(crate::screenshot_canvas::CanvasAnchor::Tools),
                tools.flex_shrink_0().occlude(),
            ));

        let client_caption = ui::needs_client_caption_controls(window);
        let header = div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(HEADER_HEIGHT))
            .px(px(16.))
            .when(client_caption, |header| header.pr_0().gap(px(8.)))
            .when(cfg!(target_os = "windows"), |header| {
                header.window_control_area(gpui::WindowControlArea::Drag)
            })
            .flex_shrink_0()
            .border_b_1()
            .border_color(crate::screenshot_canvas::chrome_line(&theme))
            .bg(crate::screenshot_canvas::chrome_bg(&theme))
            .when(!cfg!(target_os = "windows"), |header| {
                header.child(crate::screenshot_canvas::window::title_drag_layer())
            })
            .when(cfg!(target_os = "macos"), |header| {
                header.child(div().w(px(WINDOW_BUTTON_SPACE)).flex_shrink_0())
            })
            // `absolute left-1/2 -translate-x-1/2` -- a full-width centred row
            // is the same placement without a transform, and it is not
            // interactive itself, so the right cluster painted after it still
            // takes its own clicks.
            .child(tools)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .h_full()
                    .pr(px(8.))
                    .when(client_caption, |actions| {
                        actions.h(px(32.)).flex_shrink_0().occlude()
                    })
                    .when(!client_caption, |actions| actions.occlude())
                    .children(self.render_save_buttons(exporting, cx)),
            )
            .when(client_caption, |header| {
                header.child(ui::windows_caption_controls(
                    theme,
                    window.is_window_active(),
                    window.is_maximized(),
                    true,
                    true,
                ))
            });

        header
    }

    // -- Layers panel -----------------------------------------------------------

    /// `LayersPanel.tsx:202-325`.
    fn render_layers_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .h_full()
            .w(px(LAYERS_PANEL_WIDTH))
            .flex_shrink_0()
            .border_r_1()
            .border_color(crate::screenshot_canvas::chrome_line(&theme))
            .bg(crate::screenshot_canvas::chrome_bg(&theme))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .h(px(40.))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(theme.gray_3)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.gray_12)
                            .child(
                                svg()
                                    .path("icons/layers.svg")
                                    .size(px(16.))
                                    .text_color(theme.gray_12),
                            )
                            .child(tr::screenshot_editor::layers::title()),
                    )
                    .child(
                        div()
                            .id("screenshot-layers-close")
                            .flex()
                            .items_center()
                            .justify_center()
                            .p(px(4.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.gray_3))
                            .child(
                                svg()
                                    .path("icons/x.svg")
                                    .size(px(16.))
                                    .text_color(theme.gray_11),
                            )
                            .on_click(cx.listener(|this, _, _window, cx| {
                                cx.stop_propagation();
                                this.toggle_layers_panel(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .id("screenshot-layers-list")
                    .flex_1()
                    .min_h_0()
                    .py(px(4.))
                    .overflow_y_scroll()
                    .child(self.render_layer_rows(cx)),
            )
            .child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(theme.gray_3)
                    .text_size(px(10.))
                    .text_color(theme.gray_9)
                    .child(tr::screenshot_editor::layers::reorder_hint()),
            )
    }

    fn chrome_top(&self) -> f32 {
        if self.properties_row_visible() {
            HEADER_HEIGHT + crate::screenshot_annotations::PROPERTIES_ROW_HEIGHT
        } else {
            HEADER_HEIGHT
        }
    }

    /// `AnnotationConfig.tsx:38-168` -- Phase 1 draws the bar and its Done
    /// button; the per-type controls come with the engine.
    fn render_annotation_config_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.annotation_config_bar_visible() {
            return None;
        }
        let theme = self.theme;
        Some(
            div()
                // The bar floats over the preview, and gpui hitboxes do not
                // occlude by default: without this a press on a swatch would
                // also land on the annotation underneath it.
                .occlude()
                .absolute()
                .top(px(self.chrome_top()))
                .left(px(if self.layers_panel_open {
                    LAYERS_PANEL_WIDTH
                } else {
                    0.
                }))
                .right_0()
                .h(px(CONFIG_BAR_HEIGHT))
                .border_b_1()
                .border_color(crate::screenshot_canvas::chrome_line(&theme))
                .bg(crate::screenshot_canvas::chrome_bg(&theme))
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(24.))
                .px(px(16.))
                .children(self.render_annotation_config_controls(cx))
                .child(divider(&theme, 20.))
                .child(
                    div()
                        .id("screenshot-annotation-done")
                        .cursor_pointer()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.blue_11)
                        .hover(|style| style.text_color(theme.blue_9))
                        .child(tr::screenshot_editor::annotation::done())
                        .on_click(cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.selected_annotation = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    // -- Popovers ---------------------------------------------------------------

    pub(crate) fn slider(
        &self,
        slider: StyleSlider,
        width: Option<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let (min, max, _) = slider.range();
        let value = if slider == StyleSlider::Zoom {
            self.zoom
        } else {
            slider.value(&self.project)
        };
        let fraction = ((value - min) / (max - min)).clamp(0., 1.);
        let track = self.track(slider);

        ui::Slider::new(
            gpui::SharedString::from(format!("screenshot-slider-{}", slider_id(slider))),
            fraction,
            track,
        )
        .when(width.is_none(), |this| this.flex())
        .when_some(width, |this, width| this.row_width(width))
        .track(px(4.), theme.gray_4.into())
        .fill(theme.blue_9.into())
        .thumb(px(14.), gpui::white(), Some(theme.gray_6.into()))
        .on_drag_start(
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.begin_slider(slider, event.position, window, cx);
            }),
        )
    }

    /// The `text-xs font-medium text-gray-11` caption every popover slider
    /// carries, with the live value on the right -- gpui's tooltip is
    /// hover-driven only, so the readout is a label rather than a bubble
    /// (the same substitution `ui::Tooltip` documents).
    pub(crate) fn slider_row(
        &self,
        label: &'static str,
        slider: StyleSlider,
        suffix: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let value = slider.value(&self.project);
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.gray_11)
                    .child(label)
                    .child(format!("{}{suffix}", value.round() as i64)),
            )
            .child(self.slider(slider, None, cx))
    }

    fn close_color_picker(&mut self) {
        self.end_color_drag();
        self.color_picker = None;
    }

    fn end_color_drag(&mut self) {
        if self.color_drag.take().is_some() {
            self.history.resume(&self.project);
        }
    }

    fn move_color_picker(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some((target, picker)), Some(drag)) = (&mut self.color_picker, self.color_drag) else {
            return;
        };
        match drag {
            editor_sidebar::ColorPickerDrag::Field => {
                (picker.sat, picker.val) = ui::sv_from_point(picker.origin, position);
            }
            editor_sidebar::ColorPickerDrag::Hue => {
                picker.hue = ui::hue_from_point(picker.origin, position);
            }
        }
        let (target, rgb) = (*target, picker.rgb().map(u16::from));
        self.set_hex_color(target, rgb, window, cx);
        cx.notify();
    }

    fn render_color_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (target, snapshot) = self.color_picker?;
        let down = |drag| {
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                if this.color_drag.replace(drag).is_none() {
                    this.history.pause();
                }
                this.move_color_picker(event.position, window, cx);
            })
        };
        let color = self
            .hex_color(target)
            .unwrap_or_else(|| snapshot.rgb().map(u16::from));
        let picker = ui::ColorPicker::new(&self.theme, snapshot)
            .hex_field(
                div()
                    .child(editor_sidebar::rgb_to_hex(color))
                    .into_any_element(),
            )
            .on_sv_down(down(editor_sidebar::ColorPickerDrag::Field))
            .on_hue_down(down(editor_sidebar::ColorPickerDrag::Hue));
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("screenshot-picker-backdrop")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_color_picker();
                            cx.notify();
                        })),
                )
                .child(picker)
                .when(self.color_drag.is_some(), |layer| {
                    layer.child(ui::Slider::drag_layer(
                        "screenshot-picker-drag",
                        cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                            this.move_color_picker(event.position, window, cx);
                        }),
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.end_color_drag();
                            cx.notify();
                        }),
                    ))
                })
                .into_any_element(),
        )
    }

    fn render_rgb_input(
        &self,
        target: HexTarget,
        value: cap_project::Color,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .id(("screenshot-swatch", target as usize))
                    .debug_selector(|| format!("{}-swatch", target.id()))
                    .tab_index(0)
                    .role(gpui::Role::Button)
                    .aria_label(tr::screenshot_editor::style::color())
                    .cursor_pointer()
                    .size(px(32.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.gray_4)
                    .bg(color_to_hsla(value))
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            let snapshot = ui::ColorPickerSnapshot::place(
                                event.position(),
                                window.viewport_size(),
                                value.map(|c| c.min(255) as u8),
                            );
                            this.color_picker = Some((target, snapshot));
                            cx.notify();
                            cx.stop_propagation();
                        }),
                    ),
            )
            .children(self.hex_inputs.get(&target).map(|input| {
                ui::TextInput::plain(&theme, target.id(), input)
                    .width(px(73.6))
                    .padding_x(px(6.))
                    .padding_y(px(6.))
                    .height(px(30.))
                    .radius(px(8.))
                    .bg(Hsla::from(theme.gray_1))
                    .border(Hsla::from(theme.gray_12))
                    .text_size(px(13.))
                    .text_color(Hsla::from(theme.gray_12))
            }))
    }

    /// `KTabs.List` (`BackgroundSettingsPopover.tsx:296-309`).
    fn render_bg_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let current = self.bg_tab;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .children(BgTab::ALL.map(|tab| {
                let selected = tab == current;
                div()
                    .id(gpui::SharedString::from(format!(
                        "screenshot-bg-tab-{}",
                        tab.id()
                    )))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_center()
                    .py(px(10.))
                    .px(px(8.))
                    .rounded(px(10.))
                    .border_1()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(selected, |this| {
                        this.bg(theme.gray_3)
                            .border_color(theme.gray_3)
                            .text_color(theme.gray_12)
                    })
                    .when(!selected, |this| {
                        this.border_color(gpui::transparent_black())
                            .text_color(theme.gray_11)
                            .hover(|style| style.border_color(theme.gray_7))
                    })
                    .child(div().truncate().child(tab.label()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.choose_bg_tab(tab, window, cx);
                    }))
            }))
    }

    /// `KTabs`' `onChange` (`BackgroundSettingsPopover.tsx:256-294`): a tab
    /// switch installs a default source of that type unless the current source
    /// already is one, and the three visible kinds also light the frame up.
    fn choose_bg_tab(&mut self, tab: BgTab, window: &mut Window, cx: &mut Context<Self>) {
        // `KTabs.onChange` does not fire for the tab already in force, so
        // re-clicking it must not seed padding or push a history entry.
        if self.bg_tab == tab {
            return;
        }
        self.bg_tab = tab;
        self.canvas.panel.tab = None;
        if tab == BgTab::Wallpaper {
            self.ensure_wallpapers(cx);
        }
        let fallback_wallpaper = (tab == BgTab::Wallpaper)
            .then(|| editor_sidebar::default_wallpaper(BACKGROUND_THEMES[self.wallpaper_theme].0))
            .flatten();
        self.edit_project(
            move |project| {
                if BgTab::for_source(&project.background.source) != tab {
                    project.background.source = match tab {
                        BgTab::Wallpaper => BackgroundSource::Wallpaper {
                            path: fallback_wallpaper.clone(),
                        },
                        BgTab::Image => BackgroundSource::Image { path: None },
                        BgTab::Color => BackgroundSource::Color {
                            value: DEFAULT_COLOR,
                            alpha: 255,
                        },
                        BgTab::Gradient => BackgroundSource::Gradient {
                            from: DEFAULT_GRADIENT_FROM,
                            to: DEFAULT_GRADIENT_TO,
                            angle: DEFAULT_GRADIENT_ANGLE,
                            noise_intensity: None,
                            noise_scale: None,
                            animated: None,
                            animation_speed: None,
                        },
                    };
                }
                if matches!(tab, BgTab::Wallpaper | BgTab::Image | BgTab::Gradient) {
                    Self::ensure_padding_for_background(project);
                }
                true
            },
            window,
            cx,
        );
        self.ensure_background_image(window, cx);
    }

    fn render_wallpaper_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let current = match &self.project.background.source {
            BackgroundSource::Wallpaper { path: Some(path) } => {
                editor_sidebar::wallpaper_id_for_path(path)
            }
            _ => None,
        };
        let theme_name = BACKGROUND_THEMES[self.wallpaper_theme].0;

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .children(
                        BACKGROUND_THEMES
                            .iter()
                            .enumerate()
                            .map(|(index, (_, label))| {
                                let selected = index == self.wallpaper_theme;
                                div()
                                    .id(("screenshot-wallpaper-theme", index))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .px(px(16.))
                                    .py(px(8.))
                                    .rounded(px(8.))
                                    .border_1()
                                    .cursor_pointer()
                                    .when(selected, |this| {
                                        this.bg(theme.gray_3)
                                            .border_color(theme.gray_3)
                                            .text_color(theme.gray_12)
                                    })
                                    .when(!selected, |this| {
                                        this.border_color(gpui::transparent_black())
                                            .text_color(theme.gray_11)
                                            .hover(|style| style.border_color(theme.gray_7))
                                    })
                                    .child(*label)
                                    .on_click(cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.wallpaper_theme = index;
                                        this.ensure_wallpapers(cx);
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
            .child(
                // `grid grid-cols-7 gap-2` over the first 21 tiles
                // (`BackgroundSettingsPopover.tsx:356-358`).
                div().flex().flex_row().flex_wrap().gap(px(8.)).children(
                    editor_sidebar::wallpapers_for_theme(theme_name)
                        .into_iter()
                        .take(21)
                        .enumerate()
                        .map(|(index, id)| {
                            let selected = current == Some(id);
                            div()
                                .id(("screenshot-wallpaper", index))
                                .size(px(44.))
                                .rounded(px(8.))
                                .overflow_hidden()
                                .cursor_pointer()
                                .bg(theme.gray_3)
                                .when(selected, |this| {
                                    this.border_2().border_color(theme.gray_500_legacy)
                                })
                                .when(!selected, |this| {
                                    this.border_2()
                                        .border_color(gpui::transparent_black())
                                        .hover(|style| style.border_color(theme.gray_8))
                                })
                                .when_some(self.wallpapers.get(id).cloned(), |this, image| {
                                    this.child(
                                        img(image).size_full().object_fit(gpui::ObjectFit::Cover),
                                    )
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    let Some(path) = editor_sidebar::wallpaper_path(id) else {
                                        tracing::error!(id, "wallpaper asset not found");
                                        return;
                                    };
                                    let path = path.to_string_lossy().into_owned();
                                    this.edit_project(
                                        move |project| {
                                            project.background.source =
                                                BackgroundSource::Wallpaper { path: Some(path) };
                                            Self::ensure_padding_for_background(project);
                                            true
                                        },
                                        window,
                                        cx,
                                    );
                                }))
                        }),
                ),
            )
            .into_any_element()
    }

    fn render_image_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let path = match &self.project.background.source {
            BackgroundSource::Image { path } => path.clone(),
            _ => None,
        };

        let Some(_) = path else {
            return div()
                .id("screenshot-bg-image-pick")
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .w_full()
                .p(px(24.))
                .rounded(px(8.))
                .border_1()
                .border_dashed()
                .border_color(theme.gray_5)
                .bg(theme.gray_2)
                .cursor_pointer()
                .hover(|style| style.bg(theme.gray_3))
                .child(
                    svg()
                        .path("icons/image.svg")
                        .size(px(24.))
                        .text_color(theme.gray_11),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(theme.gray_12)
                        .child(tr::screenshot_editor::background::choose_image()),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.pick_background_image(window, cx);
                }))
                .into_any_element();
        };

        div()
            .relative()
            .w_full()
            .h(px(192.))
            .rounded(px(6.))
            .overflow_hidden()
            .border_1()
            .border_color(theme.gray_3)
            .bg(theme.gray_2)
            .when_some(
                self.bg_image.as_ref().map(|(_, image)| image.clone()),
                |this, image| this.child(img(image).size_full().object_fit(gpui::ObjectFit::Cover)),
            )
            .child(
                div()
                    .id("screenshot-bg-image-clear")
                    .absolute()
                    .top(px(8.))
                    .right(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(32.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(Theme::with_alpha(gpui::rgb(0x000000), 0.5))
                    .hover(|style| style.bg(Theme::with_alpha(gpui::rgb(0x000000), 0.7)))
                    .child(
                        svg()
                            .path("icons/circle-x.svg")
                            .size(px(16.))
                            .text_color(gpui::white()),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.edit_project(
                            |project| {
                                project.background.source = BackgroundSource::Image { path: None };
                                true
                            },
                            window,
                            cx,
                        );
                        this.ensure_background_image(window, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_color_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let current = match &self.project.background.source {
            BackgroundSource::Color { value, alpha } => Some((*value, *alpha)),
            _ => None,
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.render_rgb_input(
                HexTarget::BackgroundColor,
                current.map_or(DEFAULT_COLOR, |(value, _)| value),
                cx,
            ))
            .child(
                div().flex().flex_row().flex_wrap().gap(px(8.)).children(
                    BACKGROUND_COLORS
                        .iter()
                        .enumerate()
                        .filter_map(|(index, hex)| {
                            let rgba = hex_to_rgb(hex)?;
                            let value = [rgba[0] as u16, rgba[1] as u16, rgba[2] as u16];
                            let alpha = rgba[3];
                            let selected = current == Some((value, alpha));
                            Some(
                                div()
                                    .id(("screenshot-bg-color", index))
                                    .size(px(32.))
                                    .rounded(px(8.))
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .when(selected, |this| {
                                        this.border_2().border_color(theme.gray_500_legacy)
                                    })
                                    .when(!selected, |this| {
                                        this.border_2().border_color(gpui::transparent_black())
                                    })
                                    // The transparent swatch reads as a
                                    // checkerboard, not as nothing.
                                    .when(alpha == 0, |this| this.children(mini_checker()))
                                    .when(alpha != 0, |this| this.bg(color_to_hsla(value)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.pick_background_color(value, alpha, window, cx);
                                    })),
                            )
                        }),
                ),
            )
            .into_any_element()
    }

    fn render_gradient_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        if matches!(
            self.project.background.source,
            BackgroundSource::AnimatedGradient { .. }
        ) {
            return div()
                .text_size(px(12.))
                .text_color(theme.gray_11)
                .child(tr::screenshot_editor::background::animated_gradient())
                .into_any_element();
        }
        let (from, to, angle) = match &self.project.background.source {
            BackgroundSource::Gradient {
                from, to, angle, ..
            } => (*from, *to, *angle),
            _ => (
                DEFAULT_GRADIENT_FROM,
                DEFAULT_GRADIENT_TO,
                DEFAULT_GRADIENT_ANGLE,
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(20.))
                    .child(self.render_rgb_input(HexTarget::GradientFrom, from, cx))
                    .child(self.render_rgb_input(HexTarget::GradientTo, to, cx)),
            )
            .child(
                div().flex().flex_row().flex_wrap().gap(px(8.)).children(
                    GRADIENT_PRESETS
                        .iter()
                        .enumerate()
                        .map(|(index, (preset_from, preset_to))| {
                            let (preset_from, preset_to) = (*preset_from, *preset_to);
                            let selected = (from, to) == (preset_from, preset_to);
                            div()
                                .id(("screenshot-bg-gradient", index))
                                .size(px(32.))
                                .rounded(px(8.))
                                .cursor_pointer()
                                .when(selected, |this| {
                                    this.border_2().border_color(theme.gray_500_legacy)
                                })
                                .when(!selected, |this| {
                                    this.border_2().border_color(gpui::transparent_black())
                                })
                                .bg(linear_gradient(
                                    f32::from(angle),
                                    linear_color_stop(color_to_hsla(preset_from), 0.),
                                    linear_color_stop(color_to_hsla(preset_to), 1.),
                                ))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.edit_project(
                                        move |project| {
                                            project.background.source =
                                                BackgroundSource::Gradient {
                                                    from: preset_from,
                                                    to: preset_to,
                                                    angle,
                                                    noise_intensity: None,
                                                    noise_scale: None,
                                                    animated: None,
                                                    animation_speed: None,
                                                };
                                            Self::ensure_padding_for_background(project);
                                            true
                                        },
                                        window,
                                        cx,
                                    );
                                }))
                        }),
                ),
            )
            .into_any_element()
    }

    /// `BackgroundSettingsPopover.tsx:245-570`.
    fn render_background_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let tab_content = match self.bg_tab {
            BgTab::Wallpaper => self.render_wallpaper_tab(cx),
            BgTab::Image => self.render_image_tab(cx),
            BgTab::Color => self.render_color_tab(cx),
            BgTab::Gradient => self.render_gradient_tab(cx),
        };

        div()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                ui::Field::plain(&theme, tr::screenshot_editor::background::image_title())
                    .icon("icons/image.svg")
                    .icon_size(px(16.))
                    .child(self.render_bg_tabs(cx))
                    .child(
                        div()
                            .my(px(20.))
                            .w_full()
                            .border_t_1()
                            .border_dashed()
                            .border_color(theme.gray_5),
                    )
                    .child(tab_content),
            )
            .child(
                ui::Field::plain(&theme, tr::screenshot_editor::background::blur_title())
                    .icon("icons/bg-blur.svg")
                    .icon_size(px(16.))
                    .child(self.slider_row(
                        tr::screenshot_editor::style::blur(),
                        StyleSlider::Blur,
                        "%",
                        cx,
                    )),
            )
            .into_any_element()
    }

    fn render_rounding_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        div()
            .p(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.gray_11)
                            .child(tr::screenshot_editor::corner::style()),
                    )
                    .child(
                        self.anchored(
                            Anchor::CornerStyle,
                            div()
                                .id("screenshot-corner-style")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .px(px(8.))
                                .w_full()
                                .h(px(32.))
                                .rounded(px(8.))
                                .cursor_pointer()
                                .bg(theme.gray_3)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(14.))
                                        .text_color(theme.gray_500_legacy)
                                        .child(self.corner_style_label()),
                                )
                                .child(
                                    svg()
                                        .path("icons/chevron-down.svg")
                                        .size(px(16.))
                                        .flex_shrink_0()
                                        .text_color(theme.gray_500_legacy),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_menu(
                                        MenuKind::CornerStyle,
                                        Anchor::CornerStyle,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_shadow_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(self.slider_row(
                tr::screenshot_editor::style::size_label(),
                StyleSlider::ShadowSize,
                "%",
                cx,
            ))
            .child(self.slider_row(
                tr::screenshot_editor::style::opacity(),
                StyleSlider::ShadowOpacity,
                "%",
                cx,
            ))
            .child(self.slider_row(
                tr::screenshot_editor::style::blur(),
                StyleSlider::ShadowBlur,
                "%",
                cx,
            ))
            .into_any_element()
    }

    fn render_border_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let enabled = self
            .project
            .background
            .border
            .as_ref()
            .is_some_and(|border| border.enabled);
        let color = self
            .project
            .background
            .border
            .as_ref()
            .map_or(BORDER_FALLBACK.color, |border| border.color);

        let body = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                ui::Field::plain(&theme, tr::screenshot_editor::style::width())
                    .icon("icons/enlarge.svg")
                    .icon_size(px(16.))
                    .child(self.slider(StyleSlider::BorderWidth, None, cx)),
            )
            .child(
                ui::Field::plain(&theme, tr::screenshot_editor::style::color())
                    .icon("icons/image.svg")
                    .icon_size(px(16.))
                    .child(self.render_rgb_input(HexTarget::BorderColor, color, cx)),
            )
            .child(
                ui::Field::plain(&theme, tr::screenshot_editor::style::opacity())
                    .icon("icons/shadow.svg")
                    .icon_size(px(16.))
                    .child(self.slider(StyleSlider::BorderOpacity, None, cx)),
            )
            .into_any_element();

        div()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.gray_11)
                            .child(tr::screenshot_editor::style::border()),
                    )
                    .child(
                        ui::Toggle::plain(&theme, "screenshot-border-toggle", enabled).on_click(
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.border_body.set_open(!enabled);
                                this.animate_collapsibles(window, cx);
                                this.edit_project(
                                    move |project| {
                                        let border = project
                                            .background
                                            .border
                                            .get_or_insert(BORDER_FALLBACK);
                                        border.enabled = !enabled;
                                        true
                                    },
                                    window,
                                    cx,
                                );
                            }),
                        ),
                    ),
            )
            .child(editor_sidebar::collapsible(&self.border_body, body))
            .into_any_element()
    }

    fn render_popover(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popover = self.active_popover?;
        let theme = self.theme;
        let viewport = window.viewport_size();
        let anchor = self
            .canvas
            .background_open
            .then(|| self.anchor(Anchor::Style).get())
            .flatten();
        let origin = anchor.map_or(gpui::point(px(16.), px(HEADER_HEIGHT + 8.)), |bounds| {
            gpui::point(bounds.right() + px(22.), bounds.top())
        });

        let body = match popover {
            Popover::Background => self.render_background_popover(cx),
            Popover::Rounding => self.render_rounding_popover(cx),
            Popover::Shadow => self.render_shadow_popover(cx),
            Popover::Border => self.render_border_popover(cx),
        };

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("screenshot-popover-backdrop")
                        .occlude()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.active_popover = None;
                            cx.notify();
                        })),
                )
                .child(
                    gpui::anchored()
                        .position(origin)
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            div()
                                .id("screenshot-style-popover")
                                .occlude()
                                .w(px(popover.width()))
                                .max_h((viewport.height - px(16.)).max(px(0.)))
                                .overflow_y_scroll()
                                .rounded(px(12.))
                                .border_1()
                                .border_color(theme.gray_3)
                                .bg(theme.gray_1)
                                .shadow(vec![gpui::BoxShadow {
                                    color: Theme::with_alpha(gpui::rgb(0x000000), 0.18),
                                    offset: gpui::point(px(0.), px(10.)),
                                    blur_radius: px(30.),
                                    spread_radius: px(0.),
                                    inset: false,
                                }])
                                .child(body),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (kind, state) = self.menu.as_ref()?;
        let items = self.menu_items(*kind);
        Some(
            ui::Menu::plain(&self.theme, "screenshot-menu", items, state)
                .min_width(px(200.))
                .on_select(cx.listener(|this, index: &usize, window, cx| {
                    this.commit_menu(*index, window, cx);
                }))
                .on_dismiss(cx.listener(|this, _, _window, cx| {
                    this.menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    // -- Preview ----------------------------------------------------------------

    /// `Preview.tsx:467-794`.
    fn render_preview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let geometry = self.preview_geometry();
        let shown = self.frame.is_some();
        let painted = (self.frame.clone(), self.preview.clone());
        let checker = self.checker.clone();
        let area_cell = self.preview_area.clone();
        let viewport_cell = self.viewport.clone();
        let entity = cx.entity().downgrade();
        let zoom = self.zoom;
        // Combined images and transparent expansions leave see-through
        // canvas, which the frame shadow would grey out.
        let canvas_gaps = self.canvas_has_transparent_gaps();
        let panning = self.panning.is_some();
        let image_rect = annotations::image_rect(
            (self.frame_size.0 as f64, self.frame_size.1 as f64),
            self.image_size
                .map(|(width, height)| (width as f64, height as f64)),
            annotations::Padding::of(&self.project.background),
            self.project.background.crop.as_ref(),
            self.project.aspect_ratio.as_ref(),
        );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .bg(crate::screenshot_canvas::canvas_color(&theme))
            .child(
                div()
                    .id("screenshot-preview-area")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .when(panning, |this| this.cursor(gpui::CursorStyle::ClosedHand))
                    .when(!panning, |this| this.cursor(gpui::CursorStyle::OpenHand))
                    // The checkerboard, and the area's own measurement. Both
                    // come off one canvas: prepaint writes the rect the layout
                    // maths reads next frame, paint tiles the cached tile.
                    .child(
                        canvas(
                            move |bounds, _window, cx| {
                                if area_cell.get() != Some(bounds) {
                                    area_cell.set(Some(bounds));
                                    if let Some(entity) = entity.upgrade() {
                                        cx.defer(move |cx| {
                                            entity.update(cx, |_, cx| cx.notify());
                                        });
                                    }
                                }
                                bounds
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.preview_mouse_down(event, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.preview_mouse_down(event, window, cx);
                        }),
                    )
                    .on_scroll_wheel(cx.listener(
                        |this, event: &gpui::ScrollWheelEvent, window, cx| {
                            this.preview_wheel(event, window, cx);
                        },
                    ))
                    .on_pinch(cx.listener(|this, event: &gpui::PinchEvent, window, cx| {
                        this.preview_pinch(event, window, cx);
                    }))
                    .children(match (&self.error, shown, geometry) {
                        (Some(message), _, _) => Some(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.gray_11)
                                .child(message.clone())
                                .into_any_element(),
                        ),
                        (None, true, Some(geometry)) => Some(
                            // The `size`d viewport, centred, with the content
                            // wrapper placed inside it (`Preview.tsx:700-788`).
                            div()
                                .relative()
                                .w(px(geometry.size.0))
                                .h(px(geometry.size.1))
                                .child(
                                    canvas(
                                        move |bounds, _window, _cx| viewport_cell.set(Some(bounds)),
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .size_full(),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(geometry.content.0))
                                        .top(px(geometry.content.1))
                                        .w(px(geometry.scaled.0))
                                        .h(px(geometry.scaled.1))
                                        .overflow_hidden()
                                        .rounded(px(4.))
                                        // `imageShadow()` -- dropped past 100%,
                                        // where the picture is bigger than its
                                        // viewport and the shadow would smear.
                                        .when(zoom <= 1. && !canvas_gaps, |this| {
                                            this.shadow(vec![
                                                gpui::BoxShadow {
                                                    color: Theme::with_alpha(
                                                        gpui::rgb(0x000000),
                                                        0.15,
                                                    ),
                                                    offset: gpui::point(px(0.), px(4.)),
                                                    blur_radius: px(20.),
                                                    spread_radius: px(0.),
                                                    inset: false,
                                                },
                                                gpui::BoxShadow {
                                                    color: Theme::with_alpha(
                                                        gpui::rgb(0x000000),
                                                        0.10,
                                                    ),
                                                    offset: gpui::point(px(0.), px(2.)),
                                                    blur_radius: px(8.),
                                                    spread_radius: px(0.),
                                                    inset: false,
                                                },
                                            ])
                                        })
                                        // The checkerboard shows only where
                                        // the image itself is see-through.
                                        .child(
                                            canvas(
                                                |_, _, _| {},
                                                move |bounds, _, window, _cx| {
                                                    if let Some(tile) = checker.clone() {
                                                        paint_checkerboard(window, bounds, tile);
                                                    }
                                                },
                                            )
                                            .absolute()
                                            .size_full(),
                                        )
                                        .child(
                                            canvas(
                                                |_, _, _| {},
                                                move |bounds, _, window, _cx| {
                                                    let (frame, preview) = &painted;
                                                    paint_preview(
                                                        frame.as_ref(),
                                                        preview,
                                                        bounds,
                                                        window,
                                                    );
                                                },
                                            )
                                            .size_full(),
                                        )
                                        .children(self.render_annotation_layer(
                                            geometry.scaled,
                                            image_rect,
                                            cx,
                                        )),
                                )
                                .into_any_element(),
                        ),
                        // `fallback={<div class="text-gray-11">Loading
                        // preview...</div>}` (`Preview.tsx:503`).
                        (None, _, _) => Some(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.gray_11)
                                .child(tr::screenshot_editor::loading_preview())
                                .into_any_element(),
                        ),
                    }),
            )
    }

    /// `Preview.tsx:476-500` -- `absolute left-4 bottom-4`. Replaced by the
    /// bottom bar's zoom menu; kept for the zoom slider it drew.
    #[allow(dead_code)]
    fn render_zoom_hud(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id("screenshot-zoom-hud")
            .absolute()
            .left(px(16.))
            .bottom(px(16.))
            // The pan surface is a *sibling* of the HUD over there
            // (`absolute inset-0 z-0`, `Preview.tsx:693-699`), so a press on
            // the HUD never starts a drag. Here the pan listener is on the
            // area itself, so the HUD has to stop the press reaching it.
            .on_mouse_down(MouseButton::Left, |_, _window, cx| cx.stop_propagation())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.gray_4)
            .bg(if theme.is_dark() {
                theme.gray_3
            } else {
                theme.gray_1
            })
            .shadow(vec![gpui::BoxShadow {
                color: Theme::with_alpha(gpui::rgb(0x000000), 0.05),
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(2.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(kbd_tooltip(
                &theme,
                tr::screenshot_editor::zoom_out(),
                &["meta", "-"],
                ui::EditorButton::plain(&theme, "screenshot-zoom-out")
                    .left_icon("icons/zoom-out.svg")
                    .icon_size(px(16.))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.nudge_zoom(-0.1, cx);
                    })),
            ))
            .child(self.slider(StyleSlider::Zoom, Some(px(80.)), cx))
            .child(kbd_tooltip(
                &theme,
                tr::screenshot_editor::zoom_in(),
                &["meta", "+"],
                ui::EditorButton::plain(&theme, "screenshot-zoom-in")
                    .left_icon("icons/zoom-in.svg")
                    .icon_size(px(16.))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.nudge_zoom(0.1, cx);
                    })),
            ))
    }

    // -- Toasts -----------------------------------------------------------------

    fn render_toasts(&self) -> Option<AnyElement> {
        if self.toasts.is_empty() {
            return None;
        }
        let theme = self.theme;
        Some(
            div()
                .absolute()
                .right(px(16.))
                .bottom(px(16.))
                .flex()
                .flex_col()
                .items_end()
                .gap(px(8.))
                .children(self.toasts.iter().map(|toast| {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(15.))
                        .border_1()
                        .border_color(theme.gray_200_legacy)
                        .bg(theme.gray_1)
                        .shadow(vec![gpui::BoxShadow {
                            color: Theme::with_alpha(gpui::rgb(0x000000), 0.12),
                            offset: gpui::point(px(0.), px(4.)),
                            blur_radius: px(14.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                        .text_size(px(16.))
                        .text_color(match toast.kind {
                            ToastKind::Loading => theme.gray_11,
                            _ => theme.gray_12,
                        })
                        .child(match toast.kind {
                            ToastKind::Success => svg()
                                .path("icons/check.svg")
                                .size(px(16.))
                                .flex_shrink_0()
                                .text_color(gpui::rgb(0x22c55e))
                                .into_any_element(),
                            ToastKind::Error => svg()
                                .path("icons/x.svg")
                                .size(px(16.))
                                .flex_shrink_0()
                                .text_color(theme.red_11)
                                .into_any_element(),
                            ToastKind::Loading => div()
                                .size(px(10.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(theme.gray_9)
                                .into_any_element(),
                        })
                        .child(toast.message.clone())
                }))
                .into_any_element(),
        )
    }

    /// `ScreenshotEditorSkeleton` (`screenshot-editor-skeleton.tsx`): the
    /// header's three clusters as `rounded-lg` placeholders, and the Cap logo
    /// spinning over a flat preview.
    fn render_skeleton(&self, _window: &Window) -> impl IntoElement {
        let theme = self.theme;
        let block = move |width: f32| {
            div()
                .h(px(36.))
                .w(px(width))
                .rounded(px(8.))
                .bg(if theme.is_dark() {
                    theme.gray_4
                } else {
                    theme.gray_3
                })
        };

        let tools = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(block(96.))
            .child(block(36.))
            .child(divider(&theme, 24.))
            .children((0..5).map(|_| block(36.)))
            .child(divider(&theme, 24.))
            .children((0..5).map(|_| block(36.)));
        #[cfg(not(target_os = "windows"))]
        let tools = tools.absolute().top_0().left_0().size_full();
        #[cfg(target_os = "windows")]
        let tools = div()
            .id("screenshot-skeleton-tools")
            .flex()
            .flex_1()
            .min_w_0()
            .h(px(36.))
            .overflow_x_scroll()
            .occlude()
            .child(tools.flex_shrink_0().mx_auto());

        let client_caption = ui::needs_client_caption_controls(_window);
        let header = div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(HEADER_HEIGHT))
            .px(px(16.))
            .when(client_caption, |header| header.pr_0().gap(px(8.)))
            .when(cfg!(target_os = "windows"), |header| {
                header.window_control_area(gpui::WindowControlArea::Drag)
            })
            .flex_shrink_0()
            .border_b_1()
            .border_color(crate::screenshot_canvas::chrome_line(&theme))
            .bg(crate::screenshot_canvas::chrome_bg(&theme))
            .when(!cfg!(target_os = "windows"), |header| {
                header.child(crate::screenshot_canvas::window::title_drag_layer())
            })
            .when(cfg!(target_os = "macos"), |header| {
                header.child(div().w(px(WINDOW_BUTTON_SPACE)).flex_shrink_0())
            })
            .child(tools)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .pr(px(8.))
                    .when(client_caption, |actions| actions.flex_shrink_0())
                    .child(divider(&theme, 24.))
                    .children((0..3).map(|_| block(36.))),
            )
            .when(client_caption, |header| {
                header.child(ui::windows_caption_controls(
                    theme,
                    _window.is_window_active(),
                    _window.is_maximized(),
                    true,
                    true,
                ))
            });

        div().size_full().flex().flex_col().child(header).child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .bg(crate::screenshot_canvas::canvas_color(&theme))
                .child(
                    div()
                        .absolute()
                        .left(px(16.))
                        .bottom(px(16.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .p(px(4.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(theme.gray_4)
                        .bg(if theme.is_dark() {
                            theme.gray_3
                        } else {
                            theme.gray_1
                        })
                        .child(block(36.))
                        .child(div().w(px(80.)).h(px(8.)).rounded_full().bg(theme.gray_4))
                        .child(block(36.)),
                )
                .child(spinning_logo()),
        )
    }
}

impl Render for ScreenshotEditorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_appearance(window, cx);
        self.sync_hex_inputs(window, cx);
        self.sync_annotation_inputs(window, cx);
        self.sync_crop_dialog_container(window);
        self.sync_crop_field_inputs(window, cx);
        self.canvas_render_tick(window, cx);
        let theme = self.theme;

        let root = div()
            .id("screenshot-editor-root")
            .track_focus(&self.focus)
            .key_context("ScreenshotEditor")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                this.on_key(event, window, cx);
            }))
            // Key-up only matters to the crop dialog's held-arrow nudge.
            .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _window, cx| {
                this.crop_dialog_key_up(event, cx);
                this.canvas_key_up(event, cx);
            }))
            .on_modifiers_changed(cx.listener(
                |this, event: &gpui::ModifiersChangedEvent, _window, _cx| {
                    this.annotation_modifiers_changed(&event.modifiers);
                },
            ))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .font_weight(FontWeight::MEDIUM)
            .bg(crate::screenshot_canvas::chrome_bg(&theme))
            .text_color(theme.gray_12);

        if !self.ready {
            return root.child(self.render_skeleton(window));
        }

        let crop_mode = self.canvas.crop.is_some();
        root.on_drag_move(cx.listener(
            |this, event: &gpui::DragMoveEvent<gpui::ExternalPaths>, _window, cx| {
                if this.canvas.file_drag != Some(event.event.position) {
                    this.canvas.file_drag = Some(event.event.position);
                    cx.notify();
                }
            },
        ))
        .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
            this.add_dropped_files(paths.paths(), window, cx);
        }))
        .child(if crop_mode {
            self.render_crop_toolbar(window, cx)
        } else {
            self.render_header(window, cx).into_any_element()
        })
        // The crop toolbar replaces the header and its properties row.
        .children((!crop_mode).then(|| self.render_properties_row(cx)).flatten())
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .when(self.canvas.background_open && !crop_mode, |this| {
                        this.child(self.render_background_panel(cx))
                    })
                    .when(!self.canvas.background_open && !crop_mode, |this| {
                        this.children(self.render_closing_panel(cx))
                    })
                    .when(self.layers_panel_open && !crop_mode, |this| {
                        this.child(self.render_layers_panel(cx))
                    })
                    .child(if crop_mode {
                        self.render_crop_canvas(cx)
                    } else {
                        self.render_preview(cx).into_any_element()
                    })
                    .children(self.render_notice(cx)),
            )
            .children((!crop_mode).then(|| self.render_annotation_config_bar(cx)).flatten())
            .child(self.render_bottom_bar(window, cx))
            .children(self.render_annotation_overlays(window, cx))
            .children(self.render_popover(window, cx))
            .children(self.render_color_picker(cx))
            .children(self.render_menu(cx))
            .children(self.render_canvas_overlays(cx))
            .children(self.render_canvas_menu(cx))
            // The crop dialog is a modal over everything except the toasts
            // (`solid-toast` floats over Kobalte's dialog too).
            .children(self.render_crop_dialog_overlay(cx))
            .children(self.render_crop_dialog_drag_layer(cx))
            .children(self.render_toasts())
            .when_some(self.active_slider, |root, slider| {
                root.child(ui::Slider::drag_layer(
                    "screenshot-slider-drag",
                    cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                        this.apply_slider(slider, event.position, window, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                        this.end_slider(cx);
                    }),
                ))
            })
            .when_some(self.panning.map(|drag| drag.button), |root, button| {
                root.child(ui::Slider::drag_layer_for(
                    "screenshot-pan-drag",
                    button,
                    cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.preview_mouse_move(event, window, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, window, cx| {
                        this.preview_mouse_up(window, cx);
                    }),
                ))
            })
    }
}

// ---------------------------------------------------------------------------
// Chrome helpers
// ---------------------------------------------------------------------------

/// `<div class="w-px h-N bg-gray-4 mx-1" />`.
fn divider(theme: &Theme, height: f32) -> impl IntoElement {
    div()
        .w(px(1.))
        .h(px(height))
        .mx(px(4.))
        .flex_shrink_0()
        .bg(theme.gray_4)
}

/// `Tooltip`'s `kbd` prop (`components/Tooltip.tsx`). `ui::EditorButton`'s own
/// `tooltip` builder carries a label only, so a trigger that needs key chips
/// wears the tooltip on a wrapper instead.
fn kbd_tooltip(
    theme: &Theme,
    label: &'static str,
    keys: &'static [&'static str],
    child: impl IntoElement,
) -> impl IntoElement {
    let theme = *theme;
    div()
        // gpui hangs tooltips off `StatefulInteractiveElement`, so the wrapper
        // needs an id of its own; the label is unique across the chrome.
        .id(gpui::SharedString::from(format!("{label}-tooltip")))
        .flex_shrink_0()
        .child(child)
        .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
        .tooltip(move |_window, cx| ui::Tooltip::new(&theme, label).keys(keys).view(cx))
}


/// The transparent swatch's mini checkerboard -- four 16px quarters, which is
/// what the CSS pattern reduces to at `size-8`.
fn mini_checker() -> Vec<AnyElement> {
    let light: Hsla = gpui::white();
    let dark: Hsla = gpui::rgb(0xf0f0f0).into();
    [
        (0., 0., light),
        (16., 0., dark),
        (0., 16., dark),
        (16., 16., light),
    ]
    .into_iter()
    .map(|(x, y, fill)| {
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .size(px(16.))
            .bg(fill)
            .into_any_element()
    })
    .collect()
}

/// The skeleton's `<div class="animate-spin"><IconCapLogo /></div>`: the glass
/// mark at the skeleton's opacity, drawn still (README deviation).
fn spinning_logo() -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .child(img("icons/logo-mark.svg").size(px(40.)).opacity(0.5))
}

/// The preview's checkerboard: `background-color: white` under `#f0f0f0`
/// squares on a 20px period (`Preview.tsx:24-31`), identical in both
/// appearances because the Tauri style is hardcoded.
fn checkerboard_tile() -> Arc<RenderImage> {
    let mut tile = image::RgbaImage::new(CHECKER_TILE, CHECKER_TILE);
    for (x, y, pixel) in tile.enumerate_pixels_mut() {
        let dark = ((x / CHECKER_CELL) + (y / CHECKER_CELL)).is_multiple_of(2);
        *pixel = if dark {
            image::Rgba([240, 240, 240, 255])
        } else {
            image::Rgba([255, 255, 255, 255])
        };
    }
    crate::library::rgba_to_render_image(tile)
}

/// The frame drawn the way `img` drew it: contained in `bounds`, centred.
fn paint_preview(
    frame: Option<&ShownFrame>,
    preview: &gpui::StreamingImage,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let Some(frame) = frame else {
        return;
    };
    let fitted = gpui::ObjectFit::Contain.get_bounds(bounds, frame.size());
    match frame {
        ShownFrame::Rows(_) => {
            let _ = window.paint_streaming_image_fitted(
                fitted,
                fitted,
                gpui::Corners::default(),
                preview,
                false,
            );
        }
        #[cfg(target_os = "macos")]
        ShownFrame::Surface(shot) => window.paint_surface_with_alpha(
            fitted,
            fitted,
            gpui::Corners::default(),
            shot.pixel_buffer(),
            shot.alpha(),
        ),
    }
}

/// Tile the cached checkerboard across `bounds`. One `paint_image` per tile,
/// clipped by a content mask so the edges are cropped rather than squashed.
fn paint_checkerboard(window: &mut Window, bounds: Bounds<Pixels>, tile: Arc<RenderImage>) {
    let size = CHECKER_TILE as f32;
    let columns = (f32::from(bounds.size.width) / size).ceil() as i32;
    let rows = (f32::from(bounds.size.height) / size).ceil() as i32;
    if columns <= 0 || rows <= 0 {
        return;
    }
    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
        for row in 0..rows {
            for column in 0..columns {
                let origin = gpui::point(
                    bounds.origin.x + px(column as f32 * size),
                    bounds.origin.y + px(row as f32 * size),
                );
                let cell = Bounds {
                    origin,
                    size: gpui::size(px(size), px(size)),
                };
                let _ = window.paint_image(cell, gpui::Corners::default(), tile.clone(), 0, false);
            }
        }
    });
}

/// A stable element-id fragment per slider.
fn slider_id(slider: StyleSlider) -> &'static str {
    match slider {
        StyleSlider::Blur => "blur",
        StyleSlider::Padding => "padding",
        StyleSlider::Rounding => "rounding",
        StyleSlider::Shadow => "shadow",
        StyleSlider::ShadowSize => "shadow-size",
        StyleSlider::ShadowOpacity => "shadow-opacity",
        StyleSlider::ShadowBlur => "shadow-blur",
        StyleSlider::BorderWidth => "border-width",
        StyleSlider::BorderOpacity => "border-opacity",
        StyleSlider::Zoom => "zoom",
    }
}

fn decode_large_preview_jpeg(bytes: &[u8]) -> Option<(image::DynamicImage, u32, u32)> {
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    if info.width.max(info.height) <= 1536 {
        return None;
    }
    crate::jpeg_thumbnail::decode_jpeg_thumbnail(bytes, |width, height| {
        let scale = (768. / width.max(height) as f32).min(1.);
        (
            ((width as f32 * scale) as u32).max(1),
            ((height as f32 * scale) as u32).max(1),
        )
    })
}

/// The Image tab's `h-48` preview, at 2x.
fn decode_preview_image(path: &Path) -> Option<Arc<RenderImage>> {
    let bytes = std::fs::read(path).ok()?;
    let format = image::guess_format(&bytes).ok()?;
    let scaled_jpeg = if format == image::ImageFormat::Jpeg {
        decode_large_preview_jpeg(&bytes)
    } else {
        None
    };
    let has_scaled_jpeg = scaled_jpeg.is_some();
    let (decoded, width, height) = scaled_jpeg.or_else(|| {
        let decoded = image::load_from_memory_with_format(&bytes, format).ok()?;
        let dimensions = (decoded.width().max(1), decoded.height().max(1));
        Some((decoded, dimensions.0, dimensions.1))
    })?;
    let scale = (768. / width.max(height) as f32).min(1.);
    let scaled = if scale < 1. {
        let target_width = ((width as f32 * scale) as u32).max(1);
        let target_height = ((height as f32 * scale) as u32).max(1);
        if has_scaled_jpeg {
            decoded
                .resize(
                    target_width,
                    target_height,
                    image::imageops::FilterType::Triangle,
                )
                .into_rgba8()
        } else {
            decoded.thumbnail(target_width, target_height).into_rgba8()
        }
    } else {
        decoded.into_rgba8()
    };
    Some(crate::library::rgba_to_render_image(scaled))
}

// ---------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------

/// The alignment's move of the capture in a frame of `frame`
/// (`ProjectUniforms::display_layout`'s `display_position` delta).
pub(crate) fn display_shift(project: &ProjectConfiguration, frame: (f32, f32)) -> (f64, f64) {
    project
        .background
        .display_position
        .as_ref()
        .map_or((0., 0.), |position| {
            (
                (position.x.clamp(0., 1.) - 0.5) * f64::from(frame.0),
                (position.y.clamp(0., 1.) - 0.5) * f64::from(frame.1),
            )
        })
}

/// Where the renderer draws the capture inside a frame of `frame` for
/// `project`: `calculateImageTransform`'s rect, moved by the alignment.
pub(crate) fn content_transform(
    frame: (f32, f32),
    image_size: (u32, u32),
    project: &ProjectConfiguration,
) -> annotations::ImageTransform {
    let mut transform = annotations::calculate_image_transform(
        (f64::from(frame.0), f64::from(frame.1)),
        (f64::from(image_size.0), f64::from(image_size.1)),
        annotations::Padding::of(&project.background),
        project.background.crop.as_ref(),
        project.aspect_ratio.as_ref(),
    );
    let shift = display_shift(project, frame);
    transform.offset.0 += shift.0;
    transform.offset.1 += shift.1;
    transform
}

/// The frame the renderer lays `project` out in, and where the capture sits
/// in it.
pub(crate) fn laid_out(
    image_size: (u32, u32),
    project: &ProjectConfiguration,
) -> ((f32, f32), annotations::ImageTransform) {
    let (frame, _) = crate::screenshot_canvas::apply::frame_layout(image_size, project);
    (frame, content_transform(frame, image_size, project))
}

/// Two layouts that put the capture in the same place.
pub(crate) fn same_layout(
    a: &((f32, f32), annotations::ImageTransform),
    b: &((f32, f32), annotations::ImageTransform),
) -> bool {
    (a.0.0 - b.0.0).abs() <= 1. && (a.0.1 - b.0.1).abs() <= 1. && same_rect(&a.1, &b.1)
}

fn same_rect(a: &annotations::ImageTransform, b: &annotations::ImageTransform) -> bool {
    let close = |x: f64, y: f64| (x - y).abs() <= 1e-9;
    close(a.offset.0, b.offset.0)
        && close(a.offset.1, b.offset.1)
        && close(a.size.0, b.size.0)
        && close(a.size.1, b.size.1)
}

/// Lets a config through to the still renderer only when something the
/// renderer reads has changed. Annotations are left out of the comparison
/// because the renderer never draws them: the editor paints them as gpui
/// overlays and `screenshot_export::composite` burns them into exports, so an
/// edit that only touches annotations would otherwise re-render, read back and
/// re-upload an identical full-resolution frame.
#[derive(Default)]
pub(crate) struct RenderInputGate {
    published: Option<Vec<u8>>,
}

impl RenderInputGate {
    pub(crate) fn published(project: &mut ProjectConfiguration) -> Self {
        Self {
            published: render_input_key(project),
        }
    }

    fn admit(&mut self, project: &mut ProjectConfiguration) -> bool {
        let key = render_input_key(project);
        if key.is_some() && key == self.published {
            return false;
        }
        self.published = key;
        true
    }
}

fn render_input_key(project: &mut ProjectConfiguration) -> Option<Vec<u8>> {
    let annotations = std::mem::take(&mut project.annotations);
    let key = serde_json::to_vec(&*project);
    project.annotations = annotations;
    let mut key = key.ok()?;
    key.extend(
        project
            .hidden_text_segments
            .iter()
            .flat_map(|index| index.to_le_bytes()),
    );
    Some(key)
}

/// Only the newest queued frame is ever shown, so older ones are dropped
/// before the copy rather than converted and replaced.
fn latest_frame<T>(frame: T, frames: &flume::Receiver<T>) -> T {
    frames.drain().last().unwrap_or(frame)
}

/// Read the bundle, start the still renderer on tokio, pump frames back --
/// `load_editor_project`'s shape, without the playback half.
/// Starts reading and decoding the bundle's image straight away, so it runs
/// while the editor window is still being built.
pub fn start_source_load(bundle: PathBuf, cx: &App) -> gpui::Task<Result<LoadedSource, String>> {
    cx.background_executor().spawn(async move {
        let _held = crate::screenshot_canvas::turn::hold(&bundle);
        load_source(&bundle)
    })
}

/// The decoded source to show as a new editor's first frame, when the
/// still's render is that image itself.
pub fn first_frame_source(source: &LoadedSource) -> Option<(Arc<Vec<u8>>, (u32, u32))> {
    renders_as_source(&source.config).then(|| (source.rgba.clone(), (source.width, source.height)))
}

pub enum StillFrame {
    /// Straight RGBA rows: the source itself, or a render read back.
    Rows(RenderedFrame),
    /// A render left on the GPU, which the window draws as it is.
    #[cfg(target_os = "macos")]
    Surface(SurfaceShot),
}

impl StillFrame {
    fn path(&self) -> &'static str {
        match self {
            Self::Rows(_) => "rows",
            #[cfg(target_os = "macos")]
            Self::Surface(_) => "surface",
        }
    }

    fn size(&self) -> (u32, u32) {
        match self {
            Self::Rows(frame) => (frame.width, frame.height),
            #[cfg(target_os = "macos")]
            Self::Surface(shot) => shot.size(),
        }
    }
}

pub(crate) enum PreviewFrame {
    Rows(FrameRows),
    #[cfg(target_os = "macos")]
    Surface(SurfaceShot),
}

impl From<FrameRows> for PreviewFrame {
    fn from(rows: FrameRows) -> Self {
        Self::Rows(rows)
    }
}

impl From<StillFrame> for PreviewFrame {
    fn from(frame: StillFrame) -> Self {
        match frame {
            StillFrame::Rows(frame) => Self::Rows(FrameRows::rendered(frame)),
            #[cfg(target_os = "macos")]
            StillFrame::Surface(shot) => Self::Surface(shot),
        }
    }
}

/// The frame on screen. `Preview.tsx` reads the preview canvas back to
/// blur/pixelate mask regions (`:537-687`); the mask overlay, the color
/// picker and highlight snapping read these same pixels.
#[derive(Clone)]
pub(crate) enum ShownFrame {
    Rows(gpui::StreamFrame),
    #[cfg(target_os = "macos")]
    Surface(SurfaceShot),
}

impl ShownFrame {
    pub(crate) fn size(&self) -> gpui::Size<gpui::DevicePixels> {
        match self {
            Self::Rows(frame) => frame.size(),
            #[cfg(target_os = "macos")]
            Self::Surface(shot) => {
                let (width, height) = shot.size();
                gpui::size(
                    gpui::DevicePixels(i32::try_from(width).unwrap_or(i32::MAX)),
                    gpui::DevicePixels(i32::try_from(height).unwrap_or(i32::MAX)),
                )
            }
        }
    }

    pub(crate) fn rgb(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        self.with_pixels(|pixel| pixel(x, y)).flatten()
    }

    /// Runs `read` with a sampler of single pixels as straight `[r, g, b]`,
    /// `None` outside the frame. A surface stays locked for the whole read,
    /// so sampling many pixels locks it once.
    pub(crate) fn with_pixels<R>(
        &self,
        read: impl FnOnce(&dyn Fn(usize, usize) -> Option<[u8; 3]>) -> R,
    ) -> Option<R> {
        let size = self.size();
        let (width, height) = (size.width.0.max(0) as usize, size.height.0.max(0) as usize);
        let at = move |x: usize, y: usize, stride: usize| {
            (x < width && y < height)
                .then(|| y.checked_mul(stride)?.checked_add(x.checked_mul(4)?))
                .flatten()
        };
        match self {
            Self::Rows(frame) => {
                let (bytes, stride) = (frame.bytes(), frame.stride());
                Some(read(&|x, y| {
                    let start = at(x, y, stride)?;
                    let pixel = bytes.get(start..start + 3)?;
                    Some([pixel[0], pixel[1], pixel[2]])
                }))
            }
            #[cfg(target_os = "macos")]
            Self::Surface(shot) => shot.read(|bytes, stride| {
                Some(read(&|x, y| {
                    let start = at(x, y, stride)?;
                    let pixel = bytes.get(start..start + 4)?;
                    let mut rgba = [pixel[2], pixel[1], pixel[0], pixel[3]];
                    if shot.premultiplied {
                        cap_gpui_kernels::screenshot::demultiply(&mut rgba);
                    }
                    Some([rgba[0], rgba[1], rgba[2]])
                }))
            }),
        }
    }

    pub(crate) fn packed_rgba(&self) -> Option<std::borrow::Cow<'_, [u8]>> {
        let size = self.size();
        let (width, height) = (size.width.0.max(0) as usize, size.height.0.max(0) as usize);
        let row = width * 4;
        match self {
            Self::Rows(frame) if frame.stride() == row => frame
                .bytes()
                .get(..row * height)
                .map(std::borrow::Cow::Borrowed),
            Self::Rows(frame) => {
                cap_gpui_kernels::frame::unpad_rows(frame.bytes(), row, frame.stride(), height)
                    .map(std::borrow::Cow::Owned)
            }
            #[cfg(target_os = "macos")]
            Self::Surface(shot) => shot.packed_rgba().map(std::borrow::Cow::Owned),
        }
    }
}

/// A render in a BGRA IOSurface. Its color is premultiplied over a
/// transparent background and straight over an image, as
/// [`renders_premultiplied`] says.
#[cfg(target_os = "macos")]
#[derive(Clone)]
pub struct SurfaceShot {
    frame: Arc<cap_rendering::SurfaceFrame>,
    premultiplied: bool,
}

#[cfg(target_os = "macos")]
impl SurfaceShot {
    fn size(&self) -> (u32, u32) {
        (self.frame.width, self.frame.height)
    }

    fn alpha(&self) -> gpui::SurfaceAlpha {
        if self.premultiplied {
            gpui::SurfaceAlpha::Premultiplied
        } else {
            gpui::SurfaceAlpha::Straight
        }
    }

    fn pixel_buffer(&self) -> core_video::pixel_buffer::CVPixelBuffer {
        use core_foundation::base::TCFType as _;
        use core_video::pixel_buffer::{CVPixelBuffer, CVPixelBufferRef};
        let raw =
            self.frame.pixel_buffer.as_ref() as *const cidre::cv::PixelBuf as CVPixelBufferRef;
        unsafe { CVPixelBuffer::wrap_under_get_rule(raw) }
    }

    /// Runs `read` over the surface's BGRA rows and their stride while the
    /// buffer is locked for reading.
    fn read<R>(&self, read: impl FnOnce(&[u8], usize) -> Option<R>) -> Option<R> {
        use core_video::pixel_buffer::{kCVPixelBufferLock_ReadOnly, kCVPixelFormatType_32BGRA};
        let buffer = self.pixel_buffer();
        let (width, height) = (buffer.get_width(), buffer.get_height());
        let stride = buffer.get_bytes_per_row();
        let required = height
            .checked_sub(1)?
            .checked_mul(stride)?
            .checked_add(width.checked_mul(4)?)?;
        if buffer.get_pixel_format() != kCVPixelFormatType_32BGRA
            || stride < width * 4
            || required > buffer.get_data_size()
            || buffer.lock_base_address(kCVPixelBufferLock_ReadOnly) != 0
        {
            return None;
        }
        let base = unsafe { buffer.get_base_address() }.cast::<u8>();
        let result = if base.is_null() {
            None
        } else {
            let bytes = unsafe { std::slice::from_raw_parts(base, required) };
            read(bytes, stride)
        };
        if buffer.unlock_base_address(kCVPixelBufferLock_ReadOnly) != 0 {
            return None;
        }
        result
    }

    fn packed_rgba(&self) -> Option<Vec<u8>> {
        let (width, height) = self.size();
        self.read(|data, stride| {
            let mut rgba = cap_gpui_kernels::frame::unpad_rows(
                data,
                (width as usize).checked_mul(4)?,
                stride,
                height as usize,
            )?;
            cap_gpui_kernels::frame::swap_red_blue(&mut rgba);
            if self.premultiplied {
                cap_gpui_kernels::screenshot::demultiply(&mut rgba);
            }
            Some(rgba)
        })
    }
}

/// Straight RGBA rows, `stride` bytes apart: a rendered frame's readback or
/// the decoded source, shown as they are.
pub(crate) struct FrameRows {
    pub(crate) data: Arc<Vec<u8>>,
    pub(crate) stride: usize,
}

impl FrameRows {
    fn rendered(frame: RenderedFrame) -> Self {
        Self {
            stride: frame.padded_bytes_per_row as usize,
            data: frame.data,
        }
    }
}

/// [`first_frame_source`] as rows to show, when the source holds the whole
/// image.
pub fn first_frame_rows(rgba: Arc<Vec<u8>>, (width, height): (u32, u32)) -> Option<FrameRows> {
    let stride = (width as usize).checked_mul(4)?;
    let whole = stride.checked_mul(height as usize)?;
    (whole > 0 && rgba.len() >= whole).then_some(FrameRows { data: rgba, stride })
}

/// Puts `frame` on screen: rows go to the preview's streaming texture, and a
/// surface replaces them, so the texture lets its last rows go.
fn present(
    preview: &gpui::StreamingImage,
    frame: PreviewFrame,
    size: (u32, u32),
) -> anyhow::Result<ShownFrame> {
    match frame {
        PreviewFrame::Rows(rows) => {
            use anyhow::Context as _;
            stream_rows(preview, rows, size)?;
            preview
                .current()
                .map(ShownFrame::Rows)
                .context("the streamed frame is not current")
        }
        #[cfg(target_os = "macos")]
        PreviewFrame::Surface(shot) => {
            preview.clear();
            Ok(ShownFrame::Surface(shot))
        }
    }
}

/// Hands `rows` to the preview texture: moved when nothing else holds them,
/// copied when the source shares them.
fn stream_rows(
    stream: &gpui::StreamingImage,
    rows: FrameRows,
    (width, height): (u32, u32),
) -> anyhow::Result<()> {
    let size = gpui::size(
        gpui::DevicePixels(i32::try_from(width)?),
        gpui::DevicePixels(i32::try_from(height)?),
    );
    match Arc::try_unwrap(rows.data) {
        Ok(data) => stream.set_frame(size, rows.stride, data).map(drop),
        Err(data) => stream.copy_frame(size, rows.stride, &data),
    }
}

pub fn load_screenshot_project(
    source: Result<LoadedSource, String>,
    handle: WindowHandle<ScreenshotEditorWindow>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        tracing::info!("screenshot editor source ready");
        let source = match source {
            Ok(source) => source,
            Err(message) => {
                handle
                    .update(cx, |view, _window, cx| view.set_error(message, cx))
                    .ok();
                return;
            }
        };
        run_renderer(source, handle, false, cx).await;
    })
    .detach();
}

/// Whether the still renders as the source image itself: no background,
/// framing or annotations that would change a pixel or the frame's size.
fn renders_as_source(config: &ProjectConfiguration) -> bool {
    let background = &config.background;
    config.aspect_ratio.is_none()
        && config.annotations.is_empty()
        && background.padding == 0.
        && has_no_visible_background(&background.source)
        && background.rounding == 0.
        && background.inset == 0
        && background.crop.is_none()
        && background.shadow == 0.
        && !background.border.as_ref().is_some_and(|border| border.enabled)
        && !background.frame.as_ref().is_some_and(|frame| frame.is_active())
        && !background.notch.as_ref().is_some_and(|notch| notch.enabled)
}

/// `restart` keeps the window's project and history (a canvas edit changed
/// the pixels underneath); a newer start ends this one's frame pump.
pub(crate) async fn run_renderer(
    mut source: LoadedSource,
    handle: WindowHandle<ScreenshotEditorWindow>,
    restart: bool,
    cx: &mut gpui::AsyncApp,
) {
    let Ok((generation, project, has_frame)) = handle.update(cx, |view, _window, _cx| {
        view.canvas.renderer_generation += 1;
        (view.canvas.renderer_generation, view.project.clone(), view.frame.is_some())
    }) else {
        return;
    };
    if restart {
        source.config = project;
    }

    let (config_tx, config_rx) = tokio::sync::watch::channel(ConfigUpdate {
        revision: 0,
        config: source.config.clone(),
    });
    let (export_tx, export_rx) = tokio::sync::mpsc::channel(1);
    // Bounded and latest-wins like the video pump; stills only re-render
    // on edits, so it never actually fills.
    let (frame_tx, frame_rx) = flume::bounded(2);
    let (setup_tx, setup_rx) = flume::bounded(1);

    let image_size = (source.width, source.height);
    let project_lost = source.project_lost;
    if handle
        .update(cx, |view, window, cx| {
            let loaded = LoadedScreenshot {
                config: source.config.clone(),
                image_size,
                config_tx,
                export_tx,
            };
            if restart {
                view.renderer_restarted(loaded, window, cx);
            } else {
                view.canvas.output.project_unavailable = project_lost;
                view.pending_save.borrow_mut().project_missing = source.project_missing;
                view.set_loaded(loaded, window, cx);
                if project_lost {
                    view.show_notice(tr::screenshot_editor::project_lost(), cx);
                }
            }
        })
        .is_err()
    {
        return;
    }

    let placeholder = if restart || has_frame {
        None
    } else {
        first_frame_source(&source)
    };
    cx.update(|cx| {
        gpui_tokio::Tokio::spawn(
            cx,
            run_still_renderer(source, config_rx, export_rx, frame_tx, setup_tx),
        )
        .detach();
    });

    // The renderer's first frame takes a while (its pipelines are built per
    // window). Where that frame is the source image itself, the decoded
    // source shows first, so the editor appears with its final layout at
    // once; the rendered frame then replaces it at the same size.
    if let Some((rows, size)) =
        placeholder.and_then(|(rgba, size)| Some((first_frame_rows(rgba, size)?, size)))
    {
        handle
            .update(cx, |view, window, cx| {
                if view.canvas.renderer_generation == generation && view.frame.is_none() {
                    tracing::info!("screenshot editor showing the source while it renders");
                    view.frame_arrived(rows, size, 0, window, cx);
                }
            })
            .ok();
    }

    if let Ok(Err(message)) = setup_rx.recv_async().await {
        handle
            .update(cx, |view, _window, cx| view.set_error(message, cx))
            .ok();
        return;
    }

    while let Ok(frame) = frame_rx.recv_async().await {
        let (frame, revision) = latest_frame(frame, &frame_rx);
        let size = frame.size();
        tracing::debug!(
            revision,
            width = size.0,
            height = size.1,
            path = frame.path(),
            "screenshot frame"
        );
        let current = handle.update(cx, |view, window, cx| {
            if view.canvas.renderer_generation != generation {
                return false;
            }
            view.frame_arrived(frame, size, revision, window, cx);
            true
        });
        if !matches!(current, Ok(true)) {
            return;
        }
    }
}

/// `AspectRatio` derives no `PartialEq`; same discriminant comparison the
/// video editor's `aspect_ratio_eq` uses.
#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn the_first_custom_colour_is_visible_and_undo_restores_the_plain_capture(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let (editor, cx) = cx.add_window_view(|window, cx| {
            ScreenshotEditorWindow::new(temp.path().into(), window, cx)
        });
        cx.simulate_resize(gpui::size(px(1024.), px(768.)));
        editor.update(cx, |editor, cx| {
            editor.ready = true;
            editor.active_popover = Some(Popover::Background);
            editor.bg_tab = BgTab::Color;
            editor.project = crate::screenshot_output::capture_config();
            editor.history = ProjectHistory::new(editor.project.clone());
            cx.notify();
        });
        cx.run_until_parked();
        let swatch = cx.debug_bounds("screenshot-hex-background-swatch").unwrap();
        cx.simulate_click(swatch.center(), Default::default());
        let origin = editor.read_with(cx, |editor, _| editor.color_picker.unwrap().1.origin);
        cx.simulate_click(origin + gpui::point(px(132.), px(92.)), Default::default());
        editor.update_in(cx, |editor, window, cx| {
            assert!(matches!(
                editor.project.background.source,
                BackgroundSource::Color {
                    value: [128, 64, 64],
                    alpha: 255
                }
            ));
            assert!(editor.project.background.padding > 0.);
            editor.undo(window, cx);
            assert!(crate::screenshot_output::is_unstyled(&editor.project));
            let target = HexTarget::BackgroundColor;
            editor.sync_hex_inputs(window, cx);
            editor.on_hex_event(target, &ui::TextInputEvent::Blurred, window, cx);
            assert!(crate::screenshot_output::is_unstyled(&editor.project));
            editor.on_hex_event(target, &ui::TextInputEvent::Changed, window, cx);
            assert!(matches!(
                editor.project.background.source,
                BackgroundSource::Color {
                    value: [255, 255, 255],
                    alpha: 255
                }
            ));
            assert!(editor.project.background.padding > 0.);
        });
    }

    #[gpui::test]
    fn clicking_a_swatch_opens_the_picker_over_the_style_popover(cx: &mut gpui::TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (editor, cx) = cx.add_window_view(|window, cx| {
            ScreenshotEditorWindow::new(temp.path().into(), window, cx)
        });
        cx.simulate_resize(gpui::size(px(1024.), px(768.)));
        editor.update(cx, |editor, cx| {
            editor.ready = true;
            editor.active_popover = Some(Popover::Background);
            editor.bg_tab = BgTab::Color;
            editor.project.background.source = BackgroundSource::Color {
                value: [255, 0, 0],
                alpha: 81,
            };
            cx.notify();
        });
        cx.run_until_parked();
        let swatch = cx.debug_bounds("screenshot-hex-background-swatch").unwrap();
        cx.simulate_click(swatch.center(), Default::default());
        let origin = editor.read_with(cx, |editor, _| editor.color_picker.unwrap().1.origin);
        cx.simulate_click(origin + gpui::point(px(132.), px(92.)), Default::default());
        editor.read_with(cx, |editor, _| {
            assert!(editor.color_picker.is_some());
            assert!(editor.color_drag.is_none());
            assert!(matches!(
                editor.project.background.source,
                BackgroundSource::Color {
                    value: [128, 64, 64],
                    alpha: 81
                }
            ));
        });
        cx.simulate_keystrokes("escape");
        editor.read_with(cx, |editor, _| {
            assert!(editor.color_picker.is_none());
            assert!(editor.active_popover == Some(Popover::Background));
        });
    }

    #[gpui::test]
    fn swatches_edit_each_target_and_undo_each_drag(cx: &mut gpui::TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let (editor, cx) = cx.add_window_view(|window, cx| {
            ScreenshotEditorWindow::new(temp.path().into(), window, cx)
        });
        editor.update_in(cx, |editor, window, cx| {
            for target in HexTarget::ALL {
                editor.project.background.source = match target {
                    HexTarget::BackgroundColor | HexTarget::BorderColor => {
                        BackgroundSource::Color {
                            value: [17, 23, 19],
                            alpha: 81,
                        }
                    }
                    _ => BackgroundSource::Gradient {
                        from: [12, 21, 20],
                        to: [42, 24, 11],
                        angle: 45,
                        noise_intensity: None,
                        noise_scale: None,
                        animated: None,
                        animation_speed: None,
                    },
                };
                editor.history = ProjectHistory::new(editor.project.clone());
                let before = editor.hex_color(target).unwrap();
                let picker = ui::ColorPickerSnapshot::new(gpui::point(px(0.), px(0.)), [255, 0, 0]);
                editor.color_picker = Some((target, picker));
                editor.color_drag = Some(editor_sidebar::ColorPickerDrag::Field);
                editor.history.pause();
                for x in [30., 120., 500.] {
                    editor.move_color_picker(gpui::point(px(x), px(0.)), window, cx);
                }
                editor.close_color_picker();
                assert_eq!(editor.hex_color(target), Some([255, 0, 0]));
                editor.sync_hex_inputs(window, cx);
                assert_eq!(
                    editor.hex_inputs[&target].read(cx).text(),
                    editor_sidebar::rgb_to_hex([255, 0, 0])
                );
                editor.undo(window, cx);
                assert_eq!(editor.hex_color(target), Some(before));
                editor.redo(window, cx);
                assert_eq!(editor.hex_color(target), Some([255, 0, 0]));
            }
        });
    }

    #[test]
    fn plain_aligned_capture_keeps_low_alpha_colors_without_bypassing_styles() {
        let pixels = [17, 30, 77, 1, 201, 91, 13, 37].repeat(4);
        let source = DecodedFrame::new(pixels.clone(), 4, 2);
        let plain = crate::screenshot_output::capture_config();
        let raw = unstyled_capture_pixels(&source, &plain, 8192).unwrap();
        assert_eq!(raw.rgba, pixels);
        assert!(unstyled_capture_pixels(&source, &plain, 3).is_none());

        let mut graded = plain.clone();
        graded.color_correction.screen.exposure = 0.5;
        let mut cropped = plain.clone();
        cropped.background.crop = Some(cap_project::Crop {
            position: cap_project::XY::new(1, 0),
            size: cap_project::XY::new(2, 2),
        });
        let mut resized = plain.clone();
        resized.aspect_ratio = Some(cap_project::AspectRatio::Square);
        let mut painted = plain;
        painted.background.source = BackgroundSource::Color {
            value: [12, 45, 67],
            alpha: 255,
        };
        for config in [graded, cropped, resized, painted] {
            assert!(unstyled_capture_pixels(&source, &config, 8192).is_none());
        }
    }

    #[test]
    fn still_readback_restores_straight_alpha_and_leaves_row_padding_alone() {
        let bytes = vec![37, 37, 0, 37, 8, 3, 2, 9, 64, 16, 32, 128, 1, 2, 3, 4];
        let mut frame = RenderedFrame {
            data: Arc::new(bytes.clone()),
            width: 1,
            height: 2,
            padded_bytes_per_row: 8,
            frame_number: 0,
            target_time_ns: 0,
        };
        restore_still_alpha(
            &mut frame,
            &BackgroundSource::Image {
                path: Some("background.png".into()),
            },
        );
        assert_eq!(*frame.data, bytes);
        restore_still_alpha(
            &mut frame,
            &crate::screenshot_output::capture_config().background.source,
        );
        assert_eq!(
            frame.data.as_slice(),
            [255, 255, 0, 37, 8, 3, 2, 9, 128, 32, 64, 128, 1, 2, 3, 4]
        );
    }

    #[test]
    fn plain_odd_capture_keeps_exact_pixels_without_bypassing_edits() {
        let pixels: Vec<u8> = (0..60).collect();
        let source = DecodedFrame::new(pixels.clone(), 5, 3);
        let plain = crate::screenshot_output::capture_config();
        let raw = unstyled_capture_pixels(&source, &plain, 8192).unwrap();
        let out = crate::screenshot_export::composite(&raw, &plain);
        assert_eq!((out.width, out.height), (5, 3));
        assert_eq!(out.rgba, pixels);
        assert!(unstyled_capture_pixels(&source, &plain, 4).is_none());

        let mut styled = plain.clone();
        styled.background.padding = 4.;
        assert!(unstyled_capture_pixels(&source, &styled, 8192).is_none());
        let mut redacted = plain;
        let mut mask = arrow("redaction", 4.);
        mask.annotation_type = cap_project::AnnotationType::Mask;
        mask.mask_type = Some(cap_project::MaskType::Pixelate);
        redacted.annotations.push(mask);
        assert!(unstyled_capture_pixels(&source, &redacted, 8192).is_none());
    }

    /// A padded canvas whose export wanted 36104 x 28880 (past the 8192 px
    /// texture limit) is saved scaled down to fit, aspect kept; a normal one
    /// keeps the size it always had.
    #[test]
    fn the_export_size_fits_the_texture_limit() {
        let (width, height) = export_resolution((9026, 7220), 4.0, 8192);
        assert!(width <= 8192 && height <= 8192, "{width}x{height}");
        assert_eq!(width, 8192);
        let aspect = f64::from(width) / f64::from(height);
        assert!((aspect - 9026. / 7220.).abs() < 0.01, "aspect {aspect}");

        let (width, height) = export_resolution((4152, 11024), 1.0, 8192);
        assert_eq!(height, 8192);
        assert!(width <= 8192 && width % 4 == 0, "{width}");

        assert_eq!(export_resolution((3024, 1964), 1.0, 8192), (3024, 1964));
        assert_eq!(export_resolution((3026, 1965), 1.5, 8192), (4540, 2948));
    }

    /// A pinch over the notice zooms the image only in the normal editor and
    /// only where the notice sits over the preview: crop mode's canvas does
    /// not zoom, and a side panel is not the image.
    #[test]
    fn a_notice_pinch_reaches_the_image_only_over_the_preview_outside_crop() {
        let preview = Some(Bounds {
            origin: gpui::point(px(250.), px(110.)),
            size: gpui::size(px(550.), px(400.)),
        });
        let over = gpui::point(px(400.), px(140.));
        assert!(notice_pinch_reaches_image(false, preview, over));
        assert!(
            !notice_pinch_reaches_image(true, preview, over),
            "crop mode"
        );
        assert!(
            !notice_pinch_reaches_image(false, preview, gpui::point(px(230.), px(140.))),
            "over the side panel"
        );
        assert!(
            !notice_pinch_reaches_image(false, None, over),
            "no preview drawn"
        );
    }

    #[test]
    fn only_an_unstyled_still_shows_its_source_before_the_first_render() {
        // What a new capture saves (`screenshot.rs`): defaults, a clear
        // background and no shadow.
        let mut plain = ProjectConfiguration::default();
        plain.background.source = BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 0,
        };
        plain.background.shadow = 0.;
        assert!(renders_as_source(&plain));

        let styled: [fn(&mut ProjectConfiguration); 5] = [
            |config| config.background.padding = 10.,
            |config| config.background.rounding = 8.,
            |config| config.background.shadow = 28.,
            |config| config.aspect_ratio = Some(cap_project::AspectRatio::Wide),
            |config| {
                config.background.source = BackgroundSource::Color {
                    value: [10, 20, 30],
                    alpha: 255,
                }
            },
        ];
        for change in styled {
            let mut config = plain.clone();
            change(&mut config);
            assert!(!renders_as_source(&config));
        }
    }

    #[test]
    fn the_source_placeholder_streams_the_sources_own_rows() {
        let mut source = synthetic_source(2, 1);
        assert!(first_frame_source(&source).is_none());
        source.config.annotations.clear();
        source.rgba = Arc::new(vec![10, 20, 30, 255, 40, 50, 60, 128]);
        let (rgba, size) = first_frame_source(&source).unwrap();
        assert!(Arc::ptr_eq(&rgba, &source.rgba));
        let rows = first_frame_rows(rgba, size).unwrap();
        assert_eq!(rows.stride, 8);
        assert!(Arc::ptr_eq(&rows.data, &source.rgba));

        let stream = gpui::StreamingImage::new(gpui::StreamingImageFormat::Rgba8);
        stream_rows(&stream, rows, size).unwrap();
        let shown = stream.current().unwrap();
        assert_eq!(
            shown.size(),
            gpui::size(gpui::DevicePixels::from(2), gpui::DevicePixels::from(1))
        );
        assert_eq!(shown.bytes(), &[10, 20, 30, 255, 40, 50, 60, 128]);
        assert_eq!(source.rgba.as_slice(), &[10, 20, 30, 255, 40, 50, 60, 128]);
        assert!(first_frame_rows(Arc::new(vec![0; 4]), size).is_none());
    }

    #[test]
    fn a_rendered_frame_streams_its_padded_rows_without_a_copy() {
        let (width, height, stride) = (3u32, 2u32, 256u32);
        let data: Vec<u8> = (0..stride as usize * height as usize)
            .map(|index| index as u8)
            .collect();
        let address = data.as_ptr();
        let frame = RenderedFrame {
            data: Arc::new(data),
            width,
            height,
            padded_bytes_per_row: stride,
            frame_number: 0,
            target_time_ns: 0,
        };
        let stream = gpui::StreamingImage::new(gpui::StreamingImageFormat::Rgba8);
        stream_rows(&stream, FrameRows::rendered(frame), (width, height)).unwrap();
        let shown = stream.current().unwrap();
        assert_eq!(shown.stride(), stride as usize);
        assert_eq!(shown.bytes().as_ptr(), address);
    }

    #[test]
    fn background_preview_jpeg_scaling_starts_above_the_size_boundary() {
        let root = tempfile::tempdir().unwrap();
        for (width, height, expected) in [
            (768, 384, (768, 384)),
            (1536, 768, (768, 384)),
            (1537, 769, (767, 384)),
            (769, 1537, (384, 767)),
        ] {
            let path = root.path().join("preview.bin");
            image::RgbImage::from_pixel(width, height, image::Rgb([40, 120, 200]))
                .save_with_format(&path, image::ImageFormat::Jpeg)
                .unwrap();
            let bytes = std::fs::read(&path).unwrap();
            let scaled = decode_large_preview_jpeg(&bytes);
            if width.max(height) <= 1536 {
                assert!(scaled.is_none());
            } else {
                let (decoded, source_width, source_height) = scaled.unwrap();
                assert_eq!((source_width, source_height), (width, height));
                assert!(decoded.width() < width && decoded.height() < height);
            }
            let preview = decode_preview_image(&path).unwrap();
            let size = preview.size(0);
            assert_eq!(
                size,
                gpui::size(
                    gpui::DevicePixels::from(expected.0),
                    gpui::DevicePixels::from(expected.1)
                )
            );

            for pixel in preview.as_bytes(0).unwrap().chunks_exact(4) {
                assert!(pixel[0].abs_diff(200) <= 4);
                assert!(pixel[1].abs_diff(120) <= 4);
                assert!(pixel[2].abs_diff(40) <= 4);
                assert_eq!(pixel[3], 255);
            }
        }
    }

    #[test]
    fn background_preview_large_grayscale_jpeg_remains_opaque() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("preview.jpg");
        image::GrayImage::from_pixel(2048, 1024, image::Luma([90]))
            .save(&path)
            .unwrap();
        let preview = decode_preview_image(&path).unwrap();
        for pixel in preview.as_bytes(0).unwrap().chunks_exact(4) {
            assert!(pixel[..3].iter().all(|channel| channel.abs_diff(90) <= 1));
            assert_eq!(pixel[3], 255);
        }
    }

    #[test]
    fn background_preview_fallback_matches_the_existing_decode_and_resize() {
        let root = tempfile::tempdir().unwrap();
        for (format, width) in [
            (image::ImageFormat::Png, 1601),
            (image::ImageFormat::Jpeg, 767),
            (image::ImageFormat::Jpeg, 1536),
        ] {
            let path = root.path().join("preview.bin");
            let original =
                image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(width, 7, |x, y| {
                    image::Rgba([(x % 256) as u8, (y * 20) as u8, 90, (x % 255) as u8])
                }));
            if format == image::ImageFormat::Jpeg {
                original.to_rgb8().save_with_format(&path, format).unwrap();
            } else {
                original.save_with_format(&path, format).unwrap();
            }
            let decoded =
                image::load_from_memory_with_format(&std::fs::read(&path).unwrap(), format)
                    .unwrap();
            let scale = (768. / width as f32).min(1.);
            let mut expected = decoded
                .thumbnail((width as f32 * scale) as u32, (7. * scale) as u32)
                .into_rgba8();
            let size = expected.dimensions();
            cap_gpui_kernels::frame::swap_red_blue(&mut expected);
            let preview = decode_preview_image(&path).unwrap();
            assert_eq!(preview.as_bytes(0).unwrap(), expected.as_raw());
            assert_eq!(
                preview.size(0),
                gpui::size(
                    gpui::DevicePixels::from(size.0),
                    gpui::DevicePixels::from(size.1)
                )
            );
        }
    }

    #[test]
    fn background_preview_rejects_missing_and_malformed_images() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("preview.jpg");
        assert!(decode_preview_image(&path).is_none());
        for bytes in [b"not an image".as_slice(), &[0xff, 0xd8, 0xff, 0xd9]] {
            std::fs::write(&path, bytes).unwrap();
            assert!(decode_preview_image(&path).is_none());
        }
    }

    /// The checkerboard is one 240x240 tile of 10px cells -- an even number of
    /// cells per axis, so tiling it leaves no seam.
    #[test]
    fn the_checkerboard_tile_repeats_without_a_seam() {
        assert_eq!(CHECKER_TILE % (CHECKER_CELL * 2), 0);
    }

    #[test]
    fn the_displayed_frame_matches_unpadding_then_swapping_a_copy() {
        for (width, height) in [(1u32, 1u32), (3, 5), (7, 2), (33, 9), (1001, 3)] {
            let row_bytes = width * 4;
            for stride in [row_bytes, row_bytes + 4, row_bytes.next_multiple_of(256)] {
                let frame = RenderedFrame {
                    data: Arc::new(
                        (0..stride as usize * height as usize)
                            .map(|index| (index * 7 + index / 251) as u8)
                            .collect(),
                    ),
                    width,
                    height,
                    padded_bytes_per_row: stride,
                    frame_number: 0,
                    target_time_ns: 0,
                };
                let rgba = cap_gpui_kernels::frame::unpad_rows(
                    &frame.data,
                    row_bytes as usize,
                    stride as usize,
                    height as usize,
                )
                .unwrap();
                let mut bgra = rgba.clone();
                cap_gpui_kernels::frame::swap_red_blue(&mut bgra);

                let image = crate::editor_window::frame_image(&frame).unwrap();
                assert_eq!(
                    image.size(0),
                    gpui::size(
                        gpui::DevicePixels::from(width),
                        gpui::DevicePixels::from(height)
                    )
                );
                assert_eq!(image.as_bytes(0).unwrap(), bgra.as_slice());
            }
        }
    }

    #[test]
    fn only_the_newest_queued_frame_is_converted() {
        let (frame_tx, frame_rx) = flume::bounded(2);
        assert_eq!(latest_frame(1, &frame_rx), 1);
        frame_tx.send(2).unwrap();
        frame_tx.send(3).unwrap();
        assert_eq!(latest_frame(1, &frame_rx), 3);
        assert!(frame_rx.is_empty());
    }

    /// `PaddingPopover`'s guard (`context.tsx:30-42`).
    #[test]
    fn an_invisible_background_is_one_with_nothing_to_show() {
        assert!(has_no_visible_background(&BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 0
        }));
        assert!(!has_no_visible_background(&BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 255
        }));
        assert!(has_no_visible_background(&BackgroundSource::Wallpaper {
            path: None
        }));
        assert!(!has_no_visible_background(&BackgroundSource::Image {
            path: Some("/tmp/a.png".into())
        }));
    }

    /// `ensurePaddingForBackground` only fills in what is still at zero, and
    /// leaves a rounding the user already chose alone.
    #[test]
    fn choosing_a_background_seeds_padding_rounding_and_shadow() {
        let mut project = ProjectConfiguration::default();
        project.background.padding = 0.;
        project.background.rounding = 0.;
        project.background.shadow = 0.;
        ScreenshotEditorWindow::ensure_padding_for_background(&mut project);
        assert_eq!(project.background.padding, 10.);
        assert_eq!(project.background.rounding, 8.);
        assert_eq!(project.background.shadow, DEFAULT_BACKGROUND_SHADOW);

        let mut kept = ProjectConfiguration::default();
        kept.background.padding = 0.;
        kept.background.rounding = 24.;
        kept.background.shadow = 5.;
        ScreenshotEditorWindow::ensure_padding_for_background(&mut kept);
        assert_eq!(kept.background.padding, 10.);
        assert_eq!(kept.background.rounding, 24.);
        assert_eq!(kept.background.shadow, 5.);
    }

    /// `ShadowPopover.tsx:37-48`: the first drag off zero seeds the advanced
    /// block in the same edit.
    #[test]
    fn the_first_shadow_seeds_the_advanced_block() {
        let mut project = ProjectConfiguration::default();
        project.background.shadow = 0.;
        project.background.advanced_shadow = None;
        assert!(StyleSlider::Shadow.apply(&mut project, 40.));
        assert_eq!(
            project.background.advanced_shadow.map(|shadow| (
                shadow.size,
                shadow.opacity,
                shadow.blur
            )),
            Some((50., 18., 50.))
        );
    }

    /// `handlePaddingChange`: padding over an invisible background lights it up
    /// first, and padding back to zero leaves the colour alone.
    #[test]
    fn padding_over_an_invisible_background_makes_it_white() {
        let mut project = ProjectConfiguration::default();
        project.background.source = BackgroundSource::Color {
            value: [0, 0, 0],
            alpha: 0,
        };
        project.background.padding = 0.;
        assert!(StyleSlider::Padding.apply(&mut project, 20.));
        assert!(matches!(
            project.background.source,
            BackgroundSource::Color {
                value: [255, 255, 255],
                alpha: 255
            }
        ));
    }

    #[test]
    fn the_zoom_slider_never_writes_the_project() {
        let mut project = ProjectConfiguration::default();
        assert!(!StyleSlider::Zoom.apply(&mut project, 2.));
    }

    /// gpui hands AppKit's `scrollingDelta` through unchanged, and AppKit's
    /// sign convention is the DOM's negated -- so the source's `pan - delta`
    /// has to be `pan + delta` here for the content to follow the fingers.
    #[test]
    fn a_wheel_pan_carries_the_content_with_the_fingers() {
        // Fingers sweep down-right on a natural-scroll trackpad: AppKit
        // reports positive deltas, and the content moves down-right too.
        assert_eq!(wheel_pan((0., 0.), (12., 7.)), (12., 7.));
        assert_eq!(wheel_pan((100., -20.), (-4., -6.)), (96., -26.));
    }

    /// The same flip on the ctrl+wheel arm: wheel-up is DOM-negative but
    /// AppKit-positive, and either way it zooms in.
    #[test]
    fn ctrl_wheel_up_zooms_in() {
        assert!(ctrl_wheel_zoom_step(10.) > 0.);
        assert!(ctrl_wheel_zoom_step(-10.) < 0.);
        // The 8px floor keeps a gentle tick moving (`Preview.tsx:306`).
        assert_eq!(ctrl_wheel_zoom_step(1.), 8. * 0.005);
        assert_eq!(ctrl_wheel_zoom_step(-1.), -8. * 0.005);
    }

    #[test]
    fn failed_screenshot_save_keeps_edits_for_the_close_time_retry() {
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("project-config.json");
        let original = ProjectConfiguration::default();
        original.write(root.path()).unwrap();
        let mut edited = original.clone();
        edited.background.padding = 42.;
        let mut pending = PendingConfigSave {
            written: None,
            interrupted: None,
            path: Some(root.path().to_path_buf()),
            config: Some(edited.clone()),
            project_missing: false,
        };
        let backup = root.path().join("saved-config.json");
        std::fs::rename(&config_path, &backup).unwrap();
        std::fs::create_dir(&config_path).unwrap();

        pending.flush();
        assert!(pending.config.is_some(), "failed saves must stay pending");
        assert_eq!(
            serde_json::to_value(pending.config.as_ref().unwrap()).unwrap(),
            serde_json::to_value(&edited).unwrap()
        );
        assert_eq!(
            std::fs::read(&backup).unwrap(),
            serde_json::to_vec_pretty(&original).unwrap()
        );

        std::fs::remove_dir(&config_path).unwrap();
        std::fs::rename(&backup, &config_path).unwrap();
        pending.flush();
        assert!(pending.config.is_none());
        assert_eq!(
            std::fs::read(&config_path).unwrap(),
            serde_json::to_vec_pretty(&edited).unwrap()
        );
    }

    fn new_screenshot_config() -> ProjectConfiguration {
        let mut config = ProjectConfiguration::default();
        config.background.source = BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 0,
        };
        config.background.shadow = 0.0;
        config
    }

    fn arrow(id: &str, stroke_width: f64) -> cap_project::Annotation {
        cap_project::Annotation {
            id: id.into(),
            annotation_type: cap_project::AnnotationType::Arrow,
            x: 120.,
            y: 80.,
            width: 300.,
            height: 160.,
            stroke_color: "#F05656".into(),
            stroke_width,
            fill_color: "transparent".into(),
            opacity: 1.,
            rotation: 0.,
            text: None,
            mask_type: None,
            mask_level: None,
            points: None,
            style: None,
        }
    }

    #[test]
    fn annotation_only_edits_never_reach_the_still_renderer() {
        let mut project = new_screenshot_config();
        let mut gate = RenderInputGate::published(&mut project);

        project.annotations.push(arrow("a", 4.));
        assert!(!gate.admit(&mut project));
        for width in 5..60 {
            project.annotations[0].stroke_width = width as f64;
            assert!(!gate.admit(&mut project));
        }
        project.annotations[0].stroke_color = "#2E7DF6".into();
        project.annotations.push(arrow("b", 8.));
        assert!(!gate.admit(&mut project));
        project.annotations.clear();
        assert!(!gate.admit(&mut project));
        assert_eq!(project.annotations.len(), 0);
    }

    #[test]
    fn renderer_inputs_still_reach_the_still_renderer() {
        let mut project = new_screenshot_config();
        project.annotations.push(arrow("a", 4.));
        let mut gate = RenderInputGate::published(&mut project);

        project.background.padding = 12.;
        assert!(gate.admit(&mut project));
        assert!(!gate.admit(&mut project));

        project.background.rounding = 8.;
        project.annotations[0].stroke_width = 9.;
        assert!(gate.admit(&mut project));
        assert_eq!(project.annotations[0].stroke_width, 9.);

        project.background.source = BackgroundSource::Color {
            value: [10, 20, 30],
            alpha: 255,
        };
        assert!(gate.admit(&mut project));

        project.hidden_text_segments.push(0);
        assert!(gate.admit(&mut project));
    }

    #[test]
    fn an_unloaded_editor_publishes_its_first_config() {
        let mut project = new_screenshot_config();
        assert!(RenderInputGate::default().admit(&mut project));
    }

    #[cfg(unix)]
    fn cpu_secs() -> f64 {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
        let usage = unsafe { usage.assume_init() };
        let secs = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1_000_000.0;
        secs(usage.ru_utime) + secs(usage.ru_stime)
    }

    #[cfg(windows)]
    fn cpu_secs() -> f64 {
        use windows_sys::Win32::{
            Foundation::FILETIME,
            System::Threading::{GetCurrentProcess, GetProcessTimes},
        };

        let empty = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut creation, mut exit, mut kernel, mut user) = (empty, empty, empty, empty);
        unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        };
        let secs = |time: FILETIME| {
            ((u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)) as f64
                / 10_000_000.0
        };
        secs(kernel) + secs(user)
    }

    fn synthetic_source(width: u32, height: u32) -> LoadedSource {
        let mut rgba = vec![0u8; width as usize * height as usize * 4];
        for (index, pixel) in rgba.chunks_exact_mut(4).enumerate() {
            let x = (index % width as usize) as u32;
            let y = (index / width as usize) as u32;
            pixel.copy_from_slice(&[
                (x * 255 / width) as u8,
                (y * 255 / height) as u8,
                ((x ^ y) & 0xff) as u8,
                255,
            ]);
        }
        let studio_meta = StudioRecordingMeta::SingleSegment {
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
        };
        let meta = RecordingMeta {
            platform: Some(cap_project::Platform::default()),
            project_path: std::env::temp_dir().join("screenshot-annotation-bench.cap"),
            pretty_name: "bench".into(),
            sharing: None,
            inner: RecordingMetaInner::Studio(Box::new(studio_meta.clone())),
            upload: None,
        };
        let mut config = new_screenshot_config();
        config.annotations.push(arrow("a", 4.));
        LoadedSource {
            rgba: Arc::new(rgba),
            width,
            height,
            config,
            meta,
            studio_meta,
            project_lost: false,
            project_missing: false,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[cfg_attr(not(target_os = "macos"), ignore = "requires a wgpu adapter")]
    async fn still_preview_and_export_keep_opaque_and_translucent_edges() {
        let mut source = synthetic_source(640, 360);
        for (index, pixel) in Arc::make_mut(&mut source.rgba)
            .chunks_exact_mut(4)
            .enumerate()
        {
            let (x, y) = (index % 640, index / 640);
            if x == 0 || x == 639 || y == 0 || y == 359 {
                let alpha = ((x * 37 + y * 41) % 256) as u8;
                let color = match (alpha, (x + y) % 2) {
                    (0, _) => [0; 4],
                    (_, 0) => [255, 0, 0, alpha],
                    _ => [255, 255, 0, alpha],
                };
                pixel.copy_from_slice(&color);
            }
        }
        Arc::make_mut(&mut source.rgba)[..4].copy_from_slice(&[17, 30, 77, 1]);
        let expected = source.rgba.clone();
        let config = crate::screenshot_output::capture_config();
        source.config = config.clone();
        let (config_tx, config_rx) = tokio::sync::watch::channel(ConfigUpdate {
            revision: 0,
            config: config.clone(),
        });
        let (export_tx, export_rx) = tokio::sync::mpsc::channel(1);
        let (frame_tx, frame_rx) = flume::bounded(1);
        let (setup_tx, setup_rx) = flume::bounded(1);
        let renderer = tokio::spawn(run_still_renderer(
            source, config_rx, export_rx, frame_tx, setup_tx,
        ));
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            setup_rx.recv_async().await.unwrap().unwrap();
            let (frame, _) = frame_rx.recv_async().await.unwrap();
            let StillFrame::Rows(frame) = frame else {
                panic!("an unstyled capture is shown from its own rows");
            };
            assert_eq!((frame.width, frame.height), (640, 360));
            assert!(Arc::ptr_eq(&frame.data, &expected));
            let preview = cap_gpui_kernels::frame::unpad_rows(
                &frame.data,
                frame.width as usize * 4,
                frame.padded_bytes_per_row as usize,
                frame.height as usize,
            )
            .unwrap();
            let (reply, receive) = tokio::sync::oneshot::channel();
            export_tx
                .send(ExportRequest::Render {
                    config: config.clone(),
                    reply,
                })
                .await
                .expect("renderer stopped before export");
            let raw = receive.await.unwrap().unwrap();
            let saved = crate::screenshot_export::composite(&raw, &config);
            assert_eq!((saved.width, saved.height), (640, 360));
            for (stage, data) in [("preview", &preview[..]), ("export", &saved.rgba[..])] {
                assert_eq!(data.len(), expected.len());
                if let Some((i, (actual, original))) = data
                    .chunks_exact(4)
                    .zip(expected.chunks_exact(4))
                    .enumerate()
                    .find(|(_, (a, b))| a != b)
                {
                    panic!(
                        "{stage} pixel ({}, {}) was {actual:?}, expected {original:?}",
                        i % 640,
                        i / 640
                    );
                }
            }
            let mut styled = config;
            styled.background.source = BackgroundSource::Color {
                value: [0, 0, 0],
                alpha: 0,
            };
            config_tx
                .send(ConfigUpdate {
                    revision: 1,
                    config: styled,
                })
                .unwrap();
            let (frame, revision) = frame_rx.recv_async().await.unwrap();
            assert_eq!(revision, 1);
            assert!(
                !matches!(&frame, StillFrame::Rows(rows) if Arc::ptr_eq(&rows.data, &expected))
            );
            assert_eq!(&still_rgba(frame)[4..8], &expected[4..8]);
            drop(export_tx);
            renderer.await.unwrap();
        })
        .await
        .expect("screenshot renderer timed out");
    }

    /// The macOS preview draws the still from an IOSurface instead of reading
    /// it back. What the editor reads from that surface -- masks, the color
    /// picker, highlight snapping -- is the readback's pixels exactly, for
    /// premultiplied, straight and opaque renders alike.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_surface_preview_reads_the_same_pixels_as_the_readback() {
        let mut source = synthetic_source(321, 203);
        for (index, pixel) in Arc::make_mut(&mut source.rgba)
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            pixel[3] = ((index * 13) % 256) as u8;
        }
        let options = RenderOptions {
            screen_size: cap_project::XY::new(source.width, source.height),
            camera_size: None,
            preserve_screen_alpha: true,
        };
        let constants = RenderVideoConstants::from_shared_device(
            crate::app_windows::shared_wgpu_device().await.unwrap(),
            options,
            source.studio_meta.clone(),
            source.meta.clone(),
            Arc::new(cap_rendering::BackgroundTextureCache::default()),
        );
        let decoded = DecodedFrame::new_with_arc(source.rgba.clone(), source.width, source.height);
        let mut frame_renderer = FrameRenderer::new(&constants);
        let mut layers = RendererLayers::new_with_options(
            &constants.device,
            &constants.queue,
            constants.is_software_adapter,
        );
        for background in [
            BackgroundSource::Color {
                value: [255, 255, 255],
                alpha: 0,
            },
            BackgroundSource::Color {
                value: [40, 90, 200],
                alpha: 128,
            },
            BackgroundSource::Color {
                value: [40, 90, 200],
                alpha: 255,
            },
            BackgroundSource::Gradient {
                from: [10, 20, 30],
                to: [200, 100, 50],
                angle: 45,
                noise_intensity: None,
                noise_scale: None,
                animated: None,
                animation_speed: None,
            },
        ] {
            let mut config = source.config.clone();
            config.background.source = background.clone();
            config.background.padding = 12.;
            config.background.rounding = 30.;
            let read_back = render_still(
                &constants,
                &mut frame_renderer,
                &mut layers,
                &decoded,
                &config,
                None,
            )
            .await
            .unwrap();
            let (width, height) = (read_back.width, read_back.height);
            let mut on_gpu = true;
            let preview = render_preview(
                &constants,
                &mut frame_renderer,
                &mut layers,
                &decoded,
                &config,
                &mut on_gpu,
            )
            .await
            .unwrap();
            assert!(on_gpu);
            let StillFrame::Surface(shot) = preview else {
                panic!("the macOS preview stays on the GPU");
            };
            assert_eq!(shot.size(), (width, height));
            let rows = still_rgba(StillFrame::Rows(read_back));
            let shown = ShownFrame::Surface(shot);
            assert_eq!(
                shown.packed_rgba().unwrap().as_ref(),
                rows.as_slice(),
                "{background:?}"
            );
            for (x, y) in [(0, 0), (width as usize / 2, height as usize / 2), (40, 17)] {
                let at = (y * width as usize + x) * 4;
                assert_eq!(
                    shown.rgb(x, y),
                    Some([rows[at], rows[at + 1], rows[at + 2]]),
                    "{background:?} at {x},{y}"
                );
            }
            assert_eq!(shown.rgb(width as usize, 0), None);
        }
    }

    /// A long annotation drag keeps the preview on the GPU while the editor
    /// holds more frames than it ever does at once: the shown frame, the one
    /// an older element tree still paints, a mask build's read and three
    /// GPU frames in flight. The renderer's pool is never exhausted, so no
    /// frame falls back to readback.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_long_drag_holding_shown_frames_never_leaves_the_surface_path() {
        const HELD: usize = 6;
        const EDITS: usize = 300;
        let source = synthetic_source(1920, 1080);
        let mut project = source.config.clone();
        let (config_tx, config_rx) = tokio::sync::watch::channel(ConfigUpdate {
            revision: 0,
            config: project.clone(),
        });
        let (_export_tx, export_rx) = tokio::sync::mpsc::channel(1);
        let (frame_tx, frame_rx) = flume::bounded(2);
        let (setup_tx, setup_rx) = flume::bounded(1);
        let renderer = tokio::spawn(run_still_renderer(
            source, config_rx, export_rx, frame_tx, setup_tx,
        ));
        setup_rx.recv_async().await.unwrap().unwrap();
        let preview = gpui::StreamingImage::new(gpui::StreamingImageFormat::Rgba8);
        let mut held = std::collections::VecDeque::new();
        let mut surfaces = 0;
        for edit in 1..=EDITS {
            project.annotations[0].stroke_width = 4. + (edit % 40) as f64;
            config_tx
                .send(ConfigUpdate {
                    revision: edit as u64,
                    config: project.clone(),
                })
                .unwrap();
            let (frame, _) = frame_rx.recv_async().await.unwrap();
            assert_eq!(frame.path(), "surface", "edit {edit} fell back to readback");
            surfaces += 1;
            let size = frame.size();
            held.push_back(present(&preview, frame.into(), size).unwrap());
            if held.len() > HELD {
                held.pop_front();
            }
        }
        assert_eq!(surfaces, EDITS);
        drop(held);
        drop(config_tx);
        renderer.await.unwrap();
    }

    /// A surface whose rows are padded past the image, as Core Video
    /// allocates them for widths off its alignment, reads the same as packed
    /// rows: the padding, the last row's included, is never part of a pixel.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_padded_surface_reads_its_pixels_without_the_padding() {
        let (width, height) = (5usize, 3usize);
        for premultiplied in [false, true] {
            let pixel_buffer =
                cidre::cv::PixelBuf::new(width, height, cidre::cv::PixelFormat::_32_BGRA, None)
                    .unwrap();
            let shot = SurfaceShot {
                frame: Arc::new(cap_rendering::SurfaceFrame {
                    pixel_buffer,
                    width: width as u32,
                    height: height as u32,
                    frame_number: 0,
                    target_time_ns: 0,
                }),
                premultiplied,
            };
            let buffer = shot.pixel_buffer();
            let stride = buffer.get_bytes_per_row();
            assert!(
                stride > width * 4,
                "the rows must be padded: stride {stride}"
            );
            let mut expected = Vec::new();
            assert_eq!(buffer.lock_base_address(0), 0);
            let base = unsafe { buffer.get_base_address() }.cast::<u8>();
            for y in 0..height {
                let row = unsafe { std::slice::from_raw_parts_mut(base.add(y * stride), stride) };
                row.fill(0xab);
                for x in 0..width {
                    let alpha = (40 + 50 * x + 20 * y) as u8;
                    let red = (alpha as usize * (x + 1) / 6) as u8;
                    let green = (alpha as usize * (y + 1) / 4) as u8;
                    row[x * 4..x * 4 + 4].copy_from_slice(&[7, green, red, alpha]);
                    let mut rgba = [red, green, 7, alpha];
                    if premultiplied {
                        cap_gpui_kernels::screenshot::demultiply(&mut rgba);
                    }
                    expected.extend_from_slice(&rgba);
                }
            }
            assert_eq!(buffer.unlock_base_address(0), 0);

            let shown = ShownFrame::Surface(shot);
            assert_eq!(shown.packed_rgba().unwrap().as_ref(), expected.as_slice());
            let at = ((height - 1) * width + width - 1) * 4;
            assert_eq!(
                shown.rgb(width - 1, height - 1),
                Some([expected[at], expected[at + 1], expected[at + 2]])
            );
            assert_eq!(shown.rgb(width, 0), None);
        }
    }

    fn still_rgba(frame: StillFrame) -> Vec<u8> {
        match frame {
            StillFrame::Rows(frame) => cap_gpui_kernels::frame::unpad_rows(
                &frame.data,
                frame.width as usize * 4,
                frame.padded_bytes_per_row as usize,
                frame.height as usize,
            )
            .unwrap(),
            #[cfg(target_os = "macos")]
            StillFrame::Surface(shot) => shot.packed_rgba().unwrap(),
        }
    }

    struct DragResult {
        renders: usize,
        cpu_ms: f64,
        render_ms: Vec<f64>,
    }

    /// Drives the real `run_still_renderer` and frame pump with a 60 Hz
    /// stroke-width slider drag, publishing every tick the way `publish` did
    /// before the gate (`gated == false`) or through `RenderInputGate`.
    async fn drag_stroke_width(width: u32, height: u32, ticks: usize, gated: bool) -> DragResult {
        let source = synthetic_source(width, height);
        let mut project = source.config.clone();
        let (config_tx, config_rx) = tokio::sync::watch::channel(ConfigUpdate {
            revision: 0,
            config: project.clone(),
        });
        let (_export_tx, export_rx) = tokio::sync::mpsc::channel(1);
        let (frame_tx, frame_rx) = flume::bounded(2);
        let (setup_tx, setup_rx) = flume::bounded(1);
        tokio::spawn(run_still_renderer(
            source, config_rx, export_rx, frame_tx, setup_tx,
        ));
        setup_rx.recv_async().await.unwrap().unwrap();
        let (first, _) = frame_rx.recv_async().await.unwrap();
        let preview = gpui::StreamingImage::new(gpui::StreamingImageFormat::Rgba8);
        let size = first.size();
        let mut shown = present(&preview, first.into(), size).unwrap();

        let renders = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let render_ms = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sent_at = Arc::new(std::sync::Mutex::new(
            HashMap::<u64, std::time::Instant>::new(),
        ));
        let pump = {
            let (renders, render_ms, sent_at) =
                (renders.clone(), render_ms.clone(), sent_at.clone());
            tokio::spawn(async move {
                while let Ok((frame, revision)) = frame_rx.recv_async().await {
                    let size = frame.size();
                    shown = present(&preview, frame.into(), size).unwrap();
                    if let Some(sent) = sent_at.lock().unwrap().remove(&revision) {
                        render_ms
                            .lock()
                            .unwrap()
                            .push(sent.elapsed().as_secs_f64() * 1000.0);
                    }
                    renders.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                drop(shown);
            })
        };

        let mut gate = RenderInputGate::published(&mut project);
        let mut revision = 0;
        let cpu_start = cpu_secs();
        let mut interval = tokio::time::interval(Duration::from_micros(16_667));
        for tick in 0..ticks {
            interval.tick().await;
            project.annotations[0].stroke_width = 4. + (tick % 40) as f64;
            if gated && !gate.admit(&mut project) {
                continue;
            }
            revision += 1;
            sent_at
                .lock()
                .unwrap()
                .insert(revision, std::time::Instant::now());
            config_tx
                .send(ConfigUpdate {
                    revision,
                    config: project.clone(),
                })
                .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(750)).await;
        let cpu_ms = (cpu_secs() - cpu_start) * 1000.0;
        drop(config_tx);
        pump.await.unwrap();

        let render_ms = render_ms.lock().unwrap().clone();
        DragResult {
            renders: renders.load(std::sync::atomic::Ordering::Relaxed),
            cpu_ms,
            render_ms,
        }
    }

    fn median(values: &mut [f64]) -> f64 {
        if values.is_empty() {
            return 0.;
        }
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    }

    /// `cargo test --bin cap-gpui benchmark_annotation_slider_drag -- --ignored --nocapture`
    #[test]
    #[ignore = "GPU benchmark"]
    fn benchmark_annotation_slider_drag() {
        const TICKS: usize = 120;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        println!("| still | mode | renders | process CPU | CPU / tick | median edit-to-frame |");
        println!("| --- | --- | ---: | ---: | ---: | ---: |");
        for (width, height) in [(1920, 1080), (3024, 1964), (3840, 2160)] {
            for gated in [false, true] {
                let mut result = runtime.block_on(drag_stroke_width(width, height, TICKS, gated));
                println!(
                    "| {width}x{height} | {} | {} | {:.0} ms | {:.2} ms | {:.1} ms |",
                    if gated { "gated" } else { "main" },
                    result.renders,
                    result.cpu_ms,
                    result.cpu_ms / TICKS as f64,
                    median(&mut result.render_ms),
                );
            }
        }
    }

    #[cfg(target_os = "linux")]
    /// A capture saved with a redaction reopens with it, exactly as saved,
    /// and the image Done writes from the reopened project is the masked
    /// render, never the original.
    #[test]
    fn a_reopened_capture_keeps_its_redaction_and_done_writes_it() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir_all(&bundle).unwrap();
        let (width, height) = (64u32, 40u32);
        let original = image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([(x * 4) as u8, (y * 6) as u8, ((x ^ y) * 5) as u8, 255])
        });
        original.save(bundle.join("original.png")).unwrap();
        RecordingMeta {
            platform: Some(cap_project::Platform::default()),
            project_path: bundle.clone(),
            pretty_name: "Shot".into(),
            sharing: None,
            inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::SingleSegment {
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
            })),
            upload: None,
        }
        .save_for_project()
        .unwrap();
        let mut saved = new_screenshot_config();
        saved.background.padding = 0.;
        saved.background.rounding = 0.;
        saved.background.inset = 0;
        let mut mask = arrow("redaction", 4.);
        mask.annotation_type = cap_project::AnnotationType::Mask;
        (mask.x, mask.y, mask.width, mask.height) = (8., 6., 40., 24.);
        mask.mask_type = Some(cap_project::MaskType::Pixelate);
        mask.mask_level = Some(16.);
        saved.annotations.push(mask);
        saved.write(&bundle).unwrap();

        let reopened = load_source(&bundle).unwrap();
        assert_eq!(
            serde_json::to_value(&reopened.config.annotations).unwrap(),
            serde_json::to_value(&saved.annotations).unwrap(),
            "the redaction comes back exactly as saved"
        );

        let raw = crate::screenshot_export::RawFrame {
            rgba: Arc::unwrap_or_clone(reopened.rgba),
            width,
            height,
            base_width: width,
            base_height: height,
        };
        let done = crate::screenshot_export::composite(&raw, &reopened.config);
        let mut clear = reopened.config.clone();
        clear.annotations.clear();
        let unmasked = crate::screenshot_export::composite(&raw, &clear);
        assert_eq!((done.width, done.height), (width, height));
        assert_eq!((unmasked.width, unmasked.height), (width, height));
        let pixel = |image: &crate::screenshot_export::Composited, x: u32, y: u32| {
            let at = (y * width + x) as usize * 4;
            image.rgba[at..at + 4].to_vec()
        };
        let (mut inside, mut changed) = (0, 0);
        for y in 0..height {
            for x in 0..width {
                let in_mask = (8..48).contains(&x) && (6..30).contains(&y);
                if in_mask {
                    inside += 1;
                    changed += usize::from(pixel(&done, x, y) != pixel(&unmasked, x, y));
                } else {
                    assert_eq!(pixel(&done, x, y), pixel(&unmasked, x, y), "outside the mask at {x},{y}");
                }
            }
        }
        assert!(changed * 2 > inside, "Done writes the redaction: {changed} of {inside} pixels changed");
    }

    /// A layout edit made before the renderer's first frame arrives moves the
    /// annotations with the capture, and the first frame, drawn for that
    /// layout, moves nothing.
    #[gpui::test]
    fn an_edit_before_the_first_frame_keeps_the_mask_on_its_pixels(cx: &mut gpui::TestAppContext) {
        use cap_rendering::{ProjectUniforms, RenderOptions};
        fn on_capture(project: &ProjectConfiguration) -> (f64, f64, f64, f64) {
            let options = RenderOptions {
                camera_size: None,
                screen_size: cap_project::XY::new(200, 100),
                preserve_screen_alpha: true,
            };
            let (width, height) = ProjectUniforms::get_base_size(&options, project);
            let base = cap_project::XY::new(width, height);
            let offset = ProjectUniforms::display_offset(&options, project, base).coord;
            let size = ProjectUniforms::display_size(&options, project, base).coord;
            let mask = &project.annotations[0];
            let scale = (200. / size.x, 100. / size.y);
            (
                (mask.x - offset.x) * scale.0,
                (mask.y - offset.y) * scale.1,
                mask.width * scale.0,
                mask.height * scale.1,
            )
        }

        let project = tempfile::tempdir().unwrap();
        let mut config = ProjectConfiguration::default();
        config.background.source = BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 255,
        };
        config.background.padding = 0.;
        let mut mask = arrow("redaction", 4.);
        mask.annotation_type = cap_project::AnnotationType::Mask;
        (mask.x, mask.y, mask.width, mask.height) = (40., 10., 60., 60.);
        mask.mask_type = Some(cap_project::MaskType::Pixelate);
        config.annotations.push(mask);
        let (config_tx, _config_rx) = tokio::sync::watch::channel(ConfigUpdate {
            revision: 0,
            config: config.clone(),
        });
        let (export_tx, _export_rx) = tokio::sync::mpsc::channel(1);
        let (editor, cx) = cx.add_window_view(|window, cx| {
            ScreenshotEditorWindow::new(project.path().into(), window, cx)
        });
        let (before, edited) = editor.update_in(cx, |editor, window, cx| {
            editor.set_loaded(
                LoadedScreenshot {
                    config,
                    image_size: (200, 100),
                    config_tx,
                    export_tx,
                },
                window,
                cx,
            );
            let before = on_capture(&editor.project);
            editor.edit_project(
                |project| {
                    project.background.padding = 20.;
                    true
                },
                window,
                cx,
            );
            (before, on_capture(&editor.project))
        });
        let close = |a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)| {
            [(a.0, b.0), (a.1, b.1), (a.2, b.2), (a.3, b.3)]
                .iter()
                .all(|(x, y)| (x - y).abs() < 1.1)
        };
        assert!(close(edited, before), "the edit moves the mask with the capture: {edited:?} vs {before:?}");

        let shown = editor.update_in(cx, |editor, window, cx| {
            let (frame, _) = crate::screenshot_canvas::apply::frame_layout((200, 100), &editor.project);
            let image = image::RgbaImage::new(frame.0 as u32, frame.1 as u32);
            let rows = FrameRows {
                data: Arc::new(image.into_raw()),
                stride: frame.0 as usize * 4,
            };
            let revision = editor.revision;
            editor.frame_arrived(rows, (frame.0 as u32, frame.1 as u32), revision, window, cx);
            on_capture(&editor.project)
        });
        assert!(close(shown, before), "the first frame moves nothing: {shown:?} vs {before:?}");
    }

    mod open_focus {
        use super::*;

        #[gpui::test]
        fn shortcuts_work_before_the_window_is_clicked(cx: &mut gpui::TestAppContext) {
            let project = tempfile::tempdir().unwrap();
            let (export_tx, _export_rx) = tokio::sync::mpsc::channel(1);
            let (editor, cx) = cx.add_window_view(|window, cx| {
                ScreenshotEditorWindow::new(project.path().into(), window, cx)
            });
            editor.update(cx, |editor, _| editor.export_tx = Some(export_tx));

            cx.simulate_keystrokes("c");
            editor.read_with(cx, |editor, _| {
                assert!(editor.tool == Tool::Counter);
            });

            cx.simulate_keystrokes("cmd-c");
            editor.read_with(cx, |editor, _| {
                assert!(editor.exporting);
                assert!(editor.export_status == ExportStatus::Rendering);
            });
        }
    }

    /// At the default window width (990 pt for a 600 x 300 capture) the tool
    /// row ends before Save as. Windows gives that width to its caption
    /// buttons instead.
    #[cfg(not(target_os = "windows"))]
    #[gpui::test]
    fn the_header_fits_at_the_default_width(cx: &mut gpui::TestAppContext) {
        use crate::screenshot_canvas::CanvasAnchor;
        use gpui::{AppContext as _, Render, size};

        struct Shell(Entity<ScreenshotEditorWindow>, tempfile::TempDir);

        impl Render for Shell {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }

        let project = tempfile::tempdir().unwrap();
        let path = project.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(move |window, cx| {
            let editor = cx.new(|cx| ScreenshotEditorWindow::new(path.clone(), window, cx));
            Shell(editor, project)
        });
        let editor = shell.read_with(cx, |shell, _| shell.0.clone());
        editor.update(cx, |editor, _| editor.ready = true);
        for (width, height) in [(990., 503.), (800., 600.)] {
            cx.simulate_resize(size(px(width), px(height)));
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });

            editor.read_with(cx, |editor, _| {
                let tools = editor
                    .canvas
                    .anchor(CanvasAnchor::Tools)
                    .get()
                    .expect("the tool row is laid out");
                let inset = if cfg!(target_os = "macos") { 84. } else { 16. };
                assert!(
                    tools.left() >= px(inset),
                    "the tools start inside the left header inset at {:?}",
                    tools.left()
                );
                if width == 990. {
                    let save_as = editor
                        .canvas
                        .anchor(CanvasAnchor::SaveAs)
                        .get()
                        .expect("Save as is laid out");
                    assert!(
                        tools.right() <= save_as.left(),
                        "the tools end at {:?}, past Save as at {:?}",
                        tools.right(),
                        save_as.left()
                    );
                }
            });
        }
    }

    #[cfg(target_os = "linux")]
    mod history_interruption {
        use super::*;
        use gpui::point;

        struct HistoryView {
            editor: Entity<ScreenshotEditorWindow>,
            _project: tempfile::TempDir,
        }

        impl Render for HistoryView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.editor.update(cx, |editor, cx| {
                    div()
                        .size_full()
                        .track_focus(&editor.focus)
                        .on_key_down(cx.listener(ScreenshotEditorWindow::on_key))
                })
            }
        }

        fn fixture(
            cx: &mut gpui::TestAppContext,
        ) -> (
            Entity<ScreenshotEditorWindow>,
            tokio::sync::watch::Receiver<ConfigUpdate>,
            &mut gpui::VisualTestContext,
        ) {
            let project = tempfile::tempdir().unwrap();
            let config = ProjectConfiguration {
                background: cap_project::BackgroundConfiguration {
                    source: BackgroundSource::Color {
                        value: [255, 255, 255],
                        alpha: 255,
                    },
                    rounding: 0.,
                    blur: 0.,
                    ..Default::default()
                },
                ..Default::default()
            };
            let (config_tx, config_rx) = tokio::sync::watch::channel(ConfigUpdate {
                revision: 0,
                config: config.clone(),
            });
            let (view, cx) = cx.add_window_view(move |window, cx| {
                let editor =
                    cx.new(|cx| ScreenshotEditorWindow::new(project.path().into(), window, cx));
                editor.update(cx, |editor, cx| {
                    editor.history = ProjectHistory::new(config.clone());
                    editor.project = config;
                    editor.render_gate = RenderInputGate::published(&mut editor.project);
                    editor.config_tx = Some(config_tx);
                    editor.track(StyleSlider::Rounding).set(Some(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: gpui::size(px(100.), px(4.)),
                    }));
                    window.focus(&editor.focus, cx);
                });
                HistoryView {
                    editor,
                    _project: project,
                }
            });
            (
                view.read_with(cx, |view, _| view.editor.clone()),
                config_rx,
                cx,
            )
        }

        fn assert_synchronized(
            editor: &ScreenshotEditorWindow,
            updates: &tokio::sync::watch::Receiver<ConfigUpdate>,
        ) {
            assert!(editor.active_slider.is_none());
            let expected = serde_json::to_value(&editor.project).unwrap();
            let pending = editor.pending_save.borrow();
            assert_eq!(
                serde_json::to_value(pending.config.as_ref().unwrap()).unwrap(),
                expected
            );
            let published = updates.borrow();
            assert_eq!(published.revision, editor.revision);
            assert!(published.revision > 0);
            assert_eq!(serde_json::to_value(&published.config).unwrap(), expected);
        }

        #[gpui::test]
        fn first_active_style_edit_undo_redo_updates_save_and_renderer(
            cx: &mut gpui::TestAppContext,
        ) {
            for (undo, redo) in [("ctrl-z", "ctrl-shift-z"), ("cmd-z", "cmd-y")] {
                let (editor, updates, cx) = fixture(cx);
                editor.update_in(cx, |editor, window, cx| {
                    editor.begin_slider(StyleSlider::Rounding, point(px(30.), px(0.)), window, cx);
                    editor.apply_slider(StyleSlider::Rounding, point(px(50.), px(0.)), window, cx);
                    assert!(!editor.history.can_undo());
                });
                cx.simulate_keystrokes(undo);
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.background.rounding, 0.);
                    assert!(editor.history.can_redo());
                    assert_synchronized(editor, &updates);
                });
                editor.update(cx, |editor, cx| editor.end_slider(cx));
                cx.simulate_keystrokes(redo);
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.background.rounding, 50.);
                    assert!(!editor.history.can_redo());
                    assert_synchronized(editor, &updates);
                });
            }
        }

        #[gpui::test]
        fn active_style_undo_preserves_prior_edit_and_noop_redo(cx: &mut gpui::TestAppContext) {
            for return_to_origin in [false, true] {
                let (editor, updates, cx) = fixture(cx);
                editor.update_in(cx, |editor, window, cx| {
                    editor.edit_project(
                        |project| StyleSlider::Rounding.apply(project, 20.),
                        window,
                        cx,
                    );
                    editor.begin_slider(StyleSlider::Rounding, point(px(60.), px(0.)), window, cx);
                });
                cx.simulate_keystrokes("ctrl-z");
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.background.rounding, 20.);
                    assert!(editor.history.can_redo());
                    assert_synchronized(editor, &updates);
                });
                editor.update_in(cx, |editor, window, cx| {
                    let start = if return_to_origin { 40. } else { 20. };
                    editor.begin_slider(
                        StyleSlider::Rounding,
                        point(px(start), px(0.)),
                        window,
                        cx,
                    );
                    editor.apply_slider(StyleSlider::Rounding, point(px(20.), px(0.)), window, cx);
                });
                cx.simulate_keystrokes("ctrl-y");
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.background.rounding, 60.);
                    assert_synchronized(editor, &updates);
                });
                editor.update_in(cx, |editor, window, cx| {
                    editor.end_slider(cx);
                    editor.end_slider(cx);
                    editor.edit_project(
                        |project| StyleSlider::Blur.apply(project, 12.),
                        window,
                        cx,
                    );
                });
                cx.simulate_keystrokes("ctrl-z");
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.project.background.rounding, 60.);
                    assert_eq!(editor.project.background.blur, 0.);
                    assert_synchronized(editor, &updates);
                });
            }
        }

        #[gpui::test]
        fn changed_active_style_edit_replaces_the_redo_branch(cx: &mut gpui::TestAppContext) {
            let (editor, updates, cx) = fixture(cx);
            editor.update_in(cx, |editor, window, cx| {
                editor.edit_project(
                    |project| StyleSlider::Rounding.apply(project, 20.),
                    window,
                    cx,
                );
            });
            cx.simulate_keystrokes("ctrl-z");
            editor.update_in(cx, |editor, window, cx| {
                editor.begin_slider(StyleSlider::Rounding, point(px(40.), px(0.)), window, cx);
            });
            cx.simulate_keystrokes("ctrl-shift-z");
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.background.rounding, 40.);
                assert!(!editor.history.can_redo());
                assert_synchronized(editor, &updates);
            });
            editor.update(cx, |editor, cx| editor.end_slider(cx));
            cx.simulate_keystrokes("ctrl-z");
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.project.background.rounding, 0.);
                assert!(editor.history.can_redo());
                assert_synchronized(editor, &updates);
            });
        }
    }

    /// The screenshot crop dialog's held-arrow nudge stops when the window
    /// loses focus, which is the only place its key-up would have come from.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn deactivating_the_window_releases_a_held_crop_dialog_nudge(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            ScreenshotEditorWindow::new(bundle.clone(), window, cx)
        });
        let raw_x = |editor: &ScreenshotEditorWindow| editor.crop.as_ref().unwrap().state.raw.x;
        editor.update_in(cx, |editor, window, cx| {
            window.activate_window();
            editor.image_size = Some((1920, 1080));
            editor.open_crop_dialog(window, cx);
            let dialog = editor.crop.as_mut().unwrap();
            dialog.state.raw.width /= 2.;
            dialog.state.raw.height /= 2.;
            let event = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("right").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            assert!(editor.crop_dialog_key_down(&event, window, cx));
        });
        let start = editor.read_with(cx, |editor, _| raw_x(editor));
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        let held = editor.read_with(cx, |editor, _| raw_x(editor));
        assert!(held > start, "the held arrow nudges while focused");

        cx.deactivate_window();
        let released = editor.read_with(cx, |editor, _| raw_x(editor));
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert!(editor.crop.as_ref().unwrap().state.keys.keys.is_empty());
            assert_eq!(
                raw_x(editor),
                released,
                "no nudges after the window lost focus"
            );
        });
        drop(project);
    }

    /// A pan follows and ends with the button that started it. The pan's
    /// drag layer only tracked left-button drags, so a middle-button pan never
    /// moved the image and stayed live until the next left release.
    #[cfg(target_os = "linux")]
    mod preview_pan {
        use super::*;
        use gpui::{Modifiers, VisualTestContext, point};

        fn draw(cx: &mut VisualTestContext) {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
        }

        #[gpui::test]
        fn a_pan_follows_and_ends_with_the_button_that_started_it(cx: &mut gpui::TestAppContext) {
            for button in [MouseButton::Left, MouseButton::Middle] {
                let project = tempfile::tempdir().unwrap();
                let bundle = project.path().to_path_buf();
                let (editor, cx) = cx.add_window_view(move |window, cx| {
                    ScreenshotEditorWindow::new(bundle.clone(), window, cx)
                });
                editor.update_in(cx, |editor, window, cx| {
                    // Past the loading skeleton, which has no drag layer.
                    editor.ready = true;
                    editor.preview_mouse_down(
                        &MouseDownEvent {
                            button,
                            position: point(px(100.), px(100.)),
                            modifiers: Modifiers::default(),
                            click_count: 1,
                            first_mouse: false,
                        },
                        window,
                        cx,
                    );
                });
                draw(cx);
                let origin = editor.read_with(cx, |editor, _| editor.pan);
                let moved = (origin.0 + 30., origin.1 - 10.);

                cx.simulate_mouse_move(point(px(130.), px(90.)), button, Modifiers::default());
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.pan, moved, "{button:?}");
                });

                cx.simulate_mouse_up(point(px(130.), px(90.)), button, Modifiers::default());
                editor.read_with(cx, |editor, _| {
                    assert!(editor.panning.is_none(), "{button:?} release");
                });
                draw(cx);
                cx.simulate_mouse_move(point(px(160.), px(120.)), None, Modifiers::default());
                editor.read_with(cx, |editor, _| {
                    assert_eq!(editor.pan, moved, "{button:?} after release");
                });
                drop(project);
            }
        }

        /// The notice over the image keeps presses off the image, so a
        /// click on it or its close button never draws or pans there, while
        /// scrolls and pinches over it still pan and zoom the image.
        #[gpui::test]
        fn the_notice_passes_scrolls_and_pinches_but_not_presses(cx: &mut gpui::TestAppContext) {
            let project = tempfile::tempdir().unwrap();
            let bundle = project.path().to_path_buf();
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                ScreenshotEditorWindow::new(bundle.clone(), window, cx)
            });
            editor.update_in(cx, |editor, _, cx| {
                editor.ready = true;
                editor.show_notice("notice", cx);
            });
            draw(cx);
            // The notice hangs 12 pt below the top of the stage, centred.
            let stage = editor
                .read_with(cx, |editor, _| editor.preview_area.get())
                .expect("the preview was drawn");
            let over = point(stage.center().x, stage.origin.y + px(24.));

            let pan = editor.read_with(cx, |editor, _| editor.pan);
            cx.simulate_event(gpui::ScrollWheelEvent {
                position: over,
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))),
                modifiers: Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
            });
            editor.read_with(cx, |editor, _| {
                assert_ne!(editor.pan, pan, "a scroll over the notice pans");
            });

            let zoom = editor.read_with(cx, |editor, _| editor.zoom);
            cx.simulate_event(gpui::PinchEvent {
                position: over,
                delta: 0.2,
                modifiers: Modifiers::default(),
                phase: gpui::TouchPhase::Moved,
            });
            editor.read_with(cx, |editor, _| {
                assert_ne!(editor.zoom, zoom, "a pinch over the notice zooms");
            });

            draw(cx);
            cx.simulate_mouse_down(over, MouseButton::Left, Modifiers::default());
            editor.read_with(cx, |editor, _| {
                assert!(
                    editor.panning.is_none(),
                    "a press on the notice stays on it"
                );
                assert!(editor.notice.is_some());
            });
            cx.simulate_mouse_up(over, MouseButton::Left, Modifiers::default());
            drop(project);
        }
    }

    #[gpui::test]
    fn keyboard_copy_commits_open_edits_before_exporting(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let path = bundle.clone();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            ScreenshotEditorWindow::new(path.clone(), window, cx)
        });
        let (export_tx, mut export_rx) = tokio::sync::mpsc::channel(4);
        editor.update_in(cx, |editor, window, cx| {
            editor.pending_save.borrow_mut().path = Some(bundle.clone());
            editor.export_tx = Some(export_tx);
            editor.edit_project(
                |project| {
                    project.background.rounding = 24.;
                    true
                },
                window,
                cx,
            );
            assert!(editor.pending_save.borrow().config.is_some());
            let event = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("cmd-c").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            editor.on_key(&event, window, cx);
            assert!(editor.pending_save.borrow().config.is_none());
        });
        let saved = ProjectConfiguration::load(&bundle).unwrap();
        assert_eq!(saved.background.rounding, 24.);
        cx.run_until_parked();
        match export_rx.try_recv() {
            Ok(ExportRequest::Render { config, .. }) => {
                assert_eq!(config.background.rounding, 24.);
            }
            Err(error) => panic!("expected export render request: {error}"),
        }
        drop(export_rx);
        drop(project);
    }

    #[gpui::test]
    fn keyboard_quick_save_commits_open_edits_before_rendering(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let path = bundle.clone();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            ScreenshotEditorWindow::new(path.clone(), window, cx)
        });
        let (export_tx, mut export_rx) = tokio::sync::mpsc::channel(4);
        editor.update_in(cx, |editor, window, cx| {
            editor.pending_save.borrow_mut().path = Some(bundle.clone());
            editor.export_tx = Some(export_tx);
            editor.edit_project(
                |project| {
                    project.background.rounding = 24.;
                    true
                },
                window,
                cx,
            );
            assert!(editor.pending_save.borrow().config.is_some());
            let event = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("cmd-shift-alt-s").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            editor.on_key(&event, window, cx);
            assert!(editor.pending_save.borrow().config.is_none());
            assert!(editor.canvas.output.busy);
        });
        let saved = ProjectConfiguration::load(&bundle).unwrap();
        assert_eq!(saved.background.rounding, 24.);
        cx.run_until_parked();
        match export_rx.try_recv() {
            Ok(ExportRequest::Render { config, .. }) => {
                assert_eq!(config.background.rounding, 24.);
            }
            Err(error) => panic!("expected export render request: {error}"),
        }
        drop(export_rx);
        drop(project);
    }

    #[gpui::test]
    fn deactivating_the_window_clears_space_held(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            ScreenshotEditorWindow::new(bundle.clone(), window, cx)
        });
        editor.update_in(cx, |editor, window, cx| {
            window.activate_window();
            let event = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("space").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            assert!(editor.canvas_key_down(&event, window, cx));
            assert!(editor.canvas.space_held);
        });
        cx.deactivate_window();
        editor.read_with(cx, |editor, _| {
            assert!(!editor.canvas.space_held);
        });
        drop(project);
    }
}
