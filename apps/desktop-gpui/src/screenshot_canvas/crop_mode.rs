
use std::sync::Arc;

use gpui::{
    AnyElement, AppContext as _, Bounds, Context, CursorStyle, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, RenderImage, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, div, img,
    prelude::FluentBuilder as _, px,
};
use image::RgbaImage;

use super::model::{self, CanvasEdit, CanvasFill, CropRatio, DragRules, Handle, IRect};
use super::{CanvasAnchor, CanvasMenu};
use crate::i18n::tr;
use crate::screenshot_editor::ScreenshotEditorWindow;
use crate::ui;

const IMAGE_SIZE_POPOVER_WIDTH: f32 = 392.;
const TOOLBAR_HEIGHT: f32 = 52.;
/// Room kept around the image in Crop & Resize: a 600 x 300 shot in the
/// reference's 990 x 399 crop canvas shows at 87 %.
const CANVAS_MARGIN: f32 = 69.;
const HANDLE_HIT: f32 = 16.;
const SNAP_SCREEN_DISTANCE: f64 = 8.;

const RATIO_ROWS: usize = 3 + CropRatio::PRESETS.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SizeField {
    CropWidth,
    CropHeight,
    ImageWidth,
    ImageHeight,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct CropDrag {
    handle: Option<Handle>,
    start_pointer: Point<Pixels>,
    start_rect: IRect,
    view: CropView,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CropView {
    origin: (f32, f32),
    scale: f32,
    fit_axis: (Pixels, u32),
}

impl CropView {
    fn to_screen(self, x: f64, y: f64) -> (f32, f32) {
        (
            self.origin.0 + x as f32 * self.scale,
            self.origin.1 + y as f32 * self.scale,
        )
    }

    fn device_rect(self, rect: IRect, scale_factor: f32) -> IRect {
        let (viewport, span) = self.fit_axis;
        let factor = f64::from(scale_factor);
        // At 125% the two margins total 172.5 px. Recover the snapped viewport
        // before subtracting them so f32 fit error cannot flip a half-pixel tie.
        let extent = (f64::from(f32::from(viewport)) * factor).round();
        let available = (extent - 2. * f64::from(CANVAS_MARGIN) * factor).max(40. * factor);
        let edge = |position: i64| {
            let distance = position.unsigned_abs() as f64;
            let drawn = (distance * available / f64::from(span)).min(distance * factor);
            position.signum() * (drawn - 0.5).ceil() as i64
        };
        let left = edge(rect.x);
        let top = edge(rect.y);
        IRect::new(
            left,
            top,
            (edge(rect.right()) - left).max(1) as u32,
            (edge(rect.bottom()) - top).max(1) as u32,
        )
    }

    fn device_size(self, image: (u32, u32), scale_factor: f32) -> (u32, u32) {
        let bounds = self.device_rect(IRect::of_size(image), scale_factor);
        (bounds.width, bounds.height)
    }

    fn preview_size(self, source: (u32, u32), scale_factor: f32) -> (u32, u32) {
        let (width, height) = self.device_size(source, scale_factor);
        (width.min(source.0), height.min(source.1))
    }
}

pub(crate) fn fit_view(area: Bounds<Pixels>, image: (u32, u32), rect: IRect) -> CropView {
    let union = IRect::of_size(image).union(&rect);
    let avail_w = (f32::from(area.size.width) - CANVAS_MARGIN * 2.).max(40.);
    let avail_h = (f32::from(area.size.height) - CANVAS_MARGIN * 2.).max(40.);
    let scale_x = avail_w / union.width.max(1) as f32;
    let scale_y = avail_h / union.height.max(1) as f32;
    let scale = scale_x.min(scale_y).min(1.);
    let fit_axis = if scale_x <= scale_y {
        (area.size.width, union.width.max(1))
    } else {
        (area.size.height, union.height.max(1))
    };
    let centre = (
        f32::from(area.origin.x) + f32::from(area.size.width) / 2.,
        f32::from(area.origin.y) + f32::from(area.size.height) / 2.,
    );
    let union_centre = (
        union.x as f32 + union.width as f32 / 2.,
        union.y as f32 + union.height as f32 / 2.,
    );
    CropView {
        origin: (
            centre.0 - union_centre.0 * scale,
            centre.1 - union_centre.1 * scale,
        ),
        scale,
        fit_axis,
    }
}

/// Pixels the crop preview samples on the CPU at the drawn size: the
/// renderer's frame when it holds the whole composition, or a composition
/// past the GPU texture limit.
#[derive(Clone)]
struct SampledPixels {
    rgba: Arc<Vec<u8>>,
    stride: u32,
    offset: usize,
    size: (u32, u32),
    turns: u8,
    flip_h: bool,
    flip_v: bool,
}

impl SampledPixels {
    fn composed(image: RgbaImage) -> Self {
        let size = image.dimensions();
        Self {
            rgba: Arc::new(image.into_raw()),
            stride: size.0,
            offset: 0,
            size,
            turns: 0,
            flip_h: false,
            flip_v: false,
        }
    }

    fn backdrop(&self) -> Hsla {
        let size = model::turned_size(self.size, self.turns);
        let transform = model::orient_affine(size, self.turns, self.flip_h, self.flip_v);
        backdrop_from_edge(model::edge_color_by(size, |x, y| {
            let (u, v) = transform.apply((f64::from(x) + 0.5, f64::from(y) + 0.5));
            let at = self.offset + (v as usize * self.stride as usize + u as usize) * 4;
            image::Rgba(self.rgba[at..at + 4].try_into().unwrap())
        }))
    }

    fn sample(&self, target: (u32, u32)) -> Option<RgbaImage> {
        let mut pixels = cap_gpui_kernels::screenshot::crop_preview_strided(
            self.rgba.get(self.offset..)?,
            self.stride,
            self.size,
            model::turned_size(target, self.turns),
        )?;
        if self.flip_h {
            image::imageops::flip_horizontal_in_place(&mut pixels);
        }
        if self.flip_v {
            image::imageops::flip_vertical_in_place(&mut pixels);
        }
        Some(match self.turns % 4 {
            1 => image::imageops::rotate270(&pixels),
            2 => image::imageops::rotate180(&pixels),
            3 => image::imageops::rotate90(&pixels),
            _ => pixels,
        })
    }
}

/// What Crop & Resize draws from, held for the whole session so a viewport,
/// DPI or orientation change never decodes the bundle again.
#[derive(Clone)]
enum CropSource {
    /// The composition, uploaded whole and scaled by the GPU.
    Full(Arc<RgbaImage>),
    Sampled(SampledPixels),
}

impl CropSource {
    fn within(composed: RgbaImage, texture_limit: u32) -> Self {
        if composed.width().max(composed.height()) > texture_limit {
            Self::Sampled(SampledPixels::composed(composed))
        } else {
            Self::Full(Arc::new(composed))
        }
    }

    fn backdrop(&self) -> Hsla {
        match self {
            Self::Full(composed) => backdrop_color(composed),
            Self::Sampled(pixels) => pixels.backdrop(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreviewRequest {
    size: (u32, u32),
    turns: u8,
    flip_h: bool,
    flip_v: bool,
}

pub(crate) struct CropMode {
    source: Option<CropSource>,
    requested: Option<PreviewRequest>,
    image: Option<Arc<RenderImage>>,
    displayed_turns: u8,
    /// The image's edge colour, which the canvas around it takes.
    backdrop: Option<Hsla>,
    image_task: Option<gpui::Task<()>>,
    composed_size: (u32, u32),
    quarter_turns: u8,
    flip_horizontal: bool,
    flip_vertical: bool,
    rect: IRect,
    ratio: CropRatio,
    fill: CanvasFill,
    resize: Option<(u32, u32)>,
    start: CanvasEdit,
    drag: Option<CropDrag>,
    area: super::BoundsCell,
    fields: Vec<(SizeField, Entity<ui::TextInputState>)>,
    image_size_open: bool,
    /// Image size popover: proportions locked, sizes in percent, and the
    /// resize it opened on, for Cancel.
    size_locked: bool,
    size_percent: bool,
    resize_before: Option<(u32, u32)>,
    /// Flatten Annotations was ticked for this crop.
    flatten: bool,
    /// The W and H boxes stay empty until the crop is first changed.
    touched: bool,
    _subscriptions: Vec<gpui::Subscription>,
}

impl CropMode {
    pub(crate) fn rect(&self) -> IRect {
        self.rect
    }

    pub(crate) fn image_size_is_open(&self) -> bool {
        self.image_size_open
    }

    /// Resize keeps what the popover set; Cancel puts back what it opened on.
    fn close_image_size(&mut self, keep: bool) {
        if !keep {
            self.resize = self.resize_before;
            self.flatten = false;
        }
        self.image_size_open = false;
    }

    pub(crate) fn set_rect(&mut self, rect: IRect) {
        self.rect = rect;
        self.touched = true;
        self.resize = None;
    }

    pub(crate) fn set_fill(&mut self, fill: CanvasFill) {
        self.fill = fill;
    }

    fn oriented_size(&self) -> (u32, u32) {
        model::turned_size(self.composed_size, self.quarter_turns)
    }

    fn view(&self) -> Option<CropView> {
        self.drag.map(|drag| drag.view).or_else(|| {
            self.area
                .get()
                .map(|area| fit_view(area, self.oriented_size(), self.rect))
        })
    }

    fn preview_request(&self, scale_factor: f32) -> Option<PreviewRequest> {
        let size = match self.source.as_ref()? {
            CropSource::Full(composed) => composed.dimensions(),
            CropSource::Sampled(_) => self.view()?.preview_size(self.composed_size, scale_factor),
        };
        Some(PreviewRequest {
            size,
            turns: self.quarter_turns,
            flip_h: self.flip_horizontal,
            flip_v: self.flip_vertical,
        })
    }

    fn display_preview(
        &mut self,
        request: PreviewRequest,
        image: Arc<RenderImage>,
        window: &mut Window,
    ) {
        if (self.quarter_turns, self.flip_horizontal, self.flip_vertical)
            == (request.turns, request.flip_h, request.flip_v)
        {
            self.displayed_turns = request.turns;
            if let Some(previous) = self.image.replace(image) {
                let _ = window.drop_image(previous);
            }
        }
    }

    fn preview_fit(&self) -> gpui::ObjectFit {
        if self.displayed_turns % 2 == self.quarter_turns % 2 {
            gpui::ObjectFit::Fill
        } else {
            gpui::ObjectFit::Contain
        }
    }

    fn output_size(&self) -> (u32, u32) {
        self.resize.unwrap_or((self.rect.width, self.rect.height))
    }

    fn edit(&self) -> CanvasEdit {
        let full = IRect::of_size(self.oriented_size());
        let crop = (self.rect != full).then_some(self.rect);
        let resize = self
            .resize
            .filter(|size| *size != (self.rect.width, self.rect.height));
        CanvasEdit {
            quarter_turns: self.quarter_turns % 4,
            flip_horizontal: self.flip_horizontal,
            flip_vertical: self.flip_vertical,
            crop,
            fill: self.fill,
            resize,
            ..self.start.without_geometry()
        }
    }

    fn is_original(&self) -> bool {
        let edit = self.edit();
        edit.without_geometry() == edit
    }
}

fn percent_of(value: u32, base: u32) -> String {
    if base == 0 {
        return "100".into();
    }
    let percent = f64::from(value) * 100. / f64::from(base);
    if (percent - percent.round()).abs() < 0.05 {
        format!("{}", percent.round() as i64)
    } else {
        format!("{percent:.1}")
    }
}

impl PreviewRequest {
    fn render(self, source: &CropSource) -> Option<Arc<RenderImage>> {
        let pixels = match source {
            CropSource::Full(composed) => (**composed).clone(),
            CropSource::Sampled(pixels) => pixels.sample(self.size)?,
        };
        let edit = CanvasEdit {
            quarter_turns: self.turns,
            flip_horizontal: self.flip_h,
            flip_vertical: self.flip_v,
            ..CanvasEdit::default()
        };
        let out = model::render(pixels, &[], &edit, 0).ok()?;
        Some(crate::library::rgba_to_render_image(out.image))
    }

    fn same_orientation(self, other: Self) -> bool {
        (self.turns, self.flip_h, self.flip_v) == (other.turns, other.flip_h, other.flip_v)
    }
}

fn load_composed(bundle: &std::path::Path, edit: &CanvasEdit) -> Option<RgbaImage> {
    let path = super::source_image_path(bundle)?;
    let original = cap_gpui_kernels::codec::open_image(&path).ok()?.into_rgba8();
    let mut layers = Vec::new();
    let mut kept = CanvasEdit::default();
    for layer in &edit.layers {
        if let Ok(decoded) = cap_gpui_kernels::codec::open_image(&bundle.join(&layer.file)) {
            layers.push((decoded.into_rgba8(), layer.x, layer.y));
            kept.layers.push(layer.clone());
        }
    }
    model::render(original, &layers, &kept, 0).ok().map(|out| out.image)
}

impl ScreenshotEditorWindow {
    pub(crate) fn enter_crop_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.crop.is_some() || self.canvas.reloading || self.canvas.importing {
            return;
        }
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        self.dismiss_chrome_popups();
        self.canvas.menu = None;

        let composed_size = model::composed_bounds(
            info.original,
            &info
                .edit
                .layers
                .iter()
                .zip(&info.layer_sizes)
                .map(|(layer, size)| (*size, layer.x, layer.y))
                .collect::<Vec<_>>(),
        );
        let composed_size = (composed_size.width, composed_size.height);
        let oriented = model::turned_size(composed_size, info.edit.quarter_turns);
        let legacy = self.project.background.crop.as_ref().map(|crop| {
            IRect::new(
                i64::from(crop.position.x),
                i64::from(crop.position.y),
                crop.size.x,
                crop.size.y,
            )
        });
        let rect = info
            .edit
            .crop
            .or(legacy)
            .unwrap_or_else(|| IRect::of_size(oriented));

        let mut fields = Vec::new();
        let mut subscriptions = Vec::new();
        for field in [
            SizeField::CropWidth,
            SizeField::CropHeight,
            SizeField::ImageWidth,
            SizeField::ImageHeight,
        ] {
            let input = cx.new(|cx| ui::TextInputState::single_line(window, cx));
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| {
                    match event {
                        ui::TextInputEvent::Changed => {}
                        ui::TextInputEvent::Confirmed
                        | ui::TextInputEvent::Cancelled
                        | ui::TextInputEvent::Blurred => {
                            this.commit_size_field(field, cx);
                            if !matches!(event, ui::TextInputEvent::Blurred) {
                                let focus = this.focus.clone();
                                window.focus(&focus, cx);
                            }
                        }
                    }
                },
            ));
            fields.push((field, input));
        }

        self.canvas.crop = Some(CropMode {
            source: None,
            requested: None,
            image: None,
            displayed_turns: info.edit.quarter_turns,
            backdrop: None,
            image_task: None,
            composed_size,
            quarter_turns: info.edit.quarter_turns,
            flip_horizontal: info.edit.flip_horizontal,
            flip_vertical: info.edit.flip_vertical,
            rect,
            ratio: CropRatio::Freeform,
            fill: info.edit.fill,
            resize: info.edit.resize,
            start: info.edit.clone(),
            drag: None,
            area: super::BoundsCell::default(),
            fields,
            image_size_open: false,
            size_locked: true,
            size_percent: false,
            resize_before: None,
            flatten: false,
            touched: false,
            _subscriptions: subscriptions,
        });
        self.load_crop_source(window, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn load_crop_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let renderer = self.crop_renderer_pixels();
        let Some(mode) = self.canvas.crop.as_mut() else {
            return;
        };
        if let Some(pixels) = renderer {
            mode.backdrop = Some(pixels.backdrop());
            mode.source = Some(CropSource::Sampled(pixels));
            return;
        }
        let bundle = self.bundle.clone();
        let edit = mode.start.clone();
        mode.image_task = Some(cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let source = CropSource::within(
                        load_composed(&bundle, &edit)?,
                        super::gpu_texture_limit(),
                    );
                    let backdrop = source.backdrop();
                    Some((source, backdrop))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                let Some(mode) = this.canvas.crop.as_mut() else {
                    return;
                };
                mode.image_task = None;
                if let Some((source, backdrop)) = loaded {
                    mode.source = Some(source);
                    mode.backdrop = Some(backdrop);
                }
                this.reorient_crop_image(window, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn release_crop_mode(&mut self, window: &mut Window) {
        if let Some(mut mode) = self.canvas.crop.take() {
            mode.image_task = None;
            if let Some(image) = mode.image.take() {
                let _ = window.drop_image(image);
            }
        }
    }

    pub(crate) fn cancel_crop_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_crop_mode(window);
        self.canvas.menu = None;
        cx.notify();
    }

    pub(crate) fn commit_crop_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self.canvas.crop.as_ref() else {
            return;
        };
        let edit = mode.edit();
        let flatten = mode.flatten;
        self.release_crop_mode(window);
        self.canvas.menu = None;
        self.apply_canvas_edit(edit, false, window, cx);
        if flatten {
            if self.canvas.reloading {
                self.canvas.flatten_after_restart = true;
            } else {
                self.flatten_annotations(window, cx);
            }
        }
        cx.notify();
    }

    fn revert_crop_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self.canvas.crop.as_mut() else {
            return;
        };
        let reorient = mode.quarter_turns != 0 || mode.flip_horizontal || mode.flip_vertical;
        mode.quarter_turns = 0;
        mode.flip_horizontal = false;
        mode.flip_vertical = false;
        mode.rect = IRect::of_size(mode.composed_size);
        mode.resize = None;
        mode.ratio = CropRatio::Freeform;
        if reorient {
            self.reorient_crop_image(window, cx);
        }
        cx.notify();
    }

    fn reorient_crop_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self.canvas.crop.as_mut() else {
            return;
        };
        let Some(request) = mode.preview_request(window.scale_factor()) else {
            return;
        };
        let Some(source) = mode.source.clone() else {
            return;
        };
        if mode.requested == Some(request)
            || mode.image_task.is_some()
                && mode
                    .requested
                    .is_some_and(|pending| pending.same_orientation(request))
        {
            return;
        }
        mode.requested = Some(request);
        mode.image_task = Some(cx.spawn_in(window, async move |this, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { request.render(&source) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let Some(mode) = this.canvas.crop.as_mut() else {
                    return;
                };
                mode.image_task = None;
                if let Some(image) = image {
                    mode.display_preview(request, image, window);
                }
                this.reorient_crop_image(window, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn crop_renderer_pixels(&self) -> Option<SampledPixels> {
        let mode = self.canvas.crop.as_ref()?;
        let info = self.canvas.info.as_ref()?;
        let (generation, pixels) = &self.canvas.renderer_pixels;
        let edit = &mode.start;
        let size = model::turned_size(mode.composed_size, edit.quarter_turns);
        let crop = edit.crop.unwrap_or_else(|| IRect::of_size(size));
        let (width, height) = self.image_size?;
        let border = info.inset.checked_mul(2)?;
        if *generation != self.canvas.renderer_generation
            || info.edit != *edit
            || edit.auto_balance
            || edit.resize.is_some_and(|s| s != (crop.width, crop.height))
            || crop.x > 0
            || crop.y > 0
            || crop.right() < i64::from(size.0)
            || crop.bottom() < i64::from(size.1)
            || width != crop.width.checked_add(border)?
            || height != crop.height.checked_add(border)?
        {
            return None;
        }
        let x = (i64::from(info.inset) - crop.x) as usize;
        let y = (i64::from(info.inset) - crop.y) as usize;
        let rgba = pixels.upgrade()?;
        if rgba.len()
            != (width as usize)
                .checked_mul(height as usize)?
                .checked_mul(4)?
        {
            return None;
        }
        Some(SampledPixels {
            rgba,
            stride: width,
            offset: (y * width as usize + x) * 4,
            size,
            turns: edit.quarter_turns,
            flip_h: edit.flip_horizontal,
            flip_v: edit.flip_vertical,
        })
    }

    pub(crate) fn harness_crop_action(&mut self, rotate: bool, window: &mut Window, cx: &mut Context<Self>) {
        if rotate {
            self.rotate_crop(false, window, cx);
        } else {
            self.flip_crop(true, window, cx);
        }
    }

    fn rotate_crop(&mut self, clockwise: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self.canvas.crop.as_mut() else {
            return;
        };
        let canvas = mode.oriented_size();
        let flipped_once = mode.flip_horizontal != mode.flip_vertical;
        let step: u8 = if clockwise != flipped_once { 1 } else { 3 };
        mode.rect = model::turn_rect(mode.rect, canvas, clockwise);
        mode.touched = true;
        mode.quarter_turns = (mode.quarter_turns + step) % 4;
        mode.resize = mode.resize.map(|(w, h)| (h, w));
        self.reorient_crop_image(window, cx);
        cx.notify();
    }

    fn flip_crop(&mut self, horizontal: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self.canvas.crop.as_mut() else {
            return;
        };
        let canvas = mode.oriented_size();
        mode.rect = model::flip_rect(mode.rect, canvas, horizontal);
        mode.touched = true;
        if horizontal {
            mode.flip_horizontal = !mode.flip_horizontal;
        } else {
            mode.flip_vertical = !mode.flip_vertical;
        }
        self.reorient_crop_image(window, cx);
        cx.notify();
    }

    pub(crate) fn crop_mode_key_down(
        &mut self,
        key: &str,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let command = modifiers.platform || modifiers.control;
        if let Some(mode) = self.canvas.crop.as_mut()
            && mode.image_size_open
            && matches!(key, "escape" | "enter")
        {
            mode.close_image_size(key == "enter");
            cx.notify();
            return true;
        }
        match key {
            "escape" => self.cancel_crop_mode(window, cx),
            "enter" => self.commit_crop_mode(window, cx),
            "k" if !command => self.cancel_crop_mode(window, cx),
            "left" | "right" | "up" | "down" => {
                let step = if modifiers.shift { 10 } else { 1 };
                if let Some(mode) = self.canvas.crop.as_mut() {
                    let (dx, dy) = match key {
                        "left" => (-step, 0),
                        "right" => (step, 0),
                        "up" => (0, -step),
                        _ => (0, step),
                    };
                    mode.rect.x += dx;
                    mode.rect.y += dy;
                    cx.notify();
                }
            }
            _ => return false,
        }
        true
    }


    pub(crate) fn crop_ratio_menu_items(&self) -> Vec<ui::MenuItem> {
        let current = self.canvas.crop.as_ref().map(|mode| mode.ratio);
        let mut items = vec![
            ui::MenuItem::new(tr::screenshot_canvas::crop::custom_ratio(), false),
            ui::MenuItem::new(
                tr::screenshot_canvas::crop::freeform(),
                current == Some(CropRatio::Freeform),
            ),
            ui::MenuItem::new(
                tr::screenshot_canvas::crop::original_ratio(),
                current == Some(CropRatio::Original),
            ),
        ];
        for (w, h) in CropRatio::PRESETS {
            let label = match (w, h) {
                (1, 1) => format!("1 : 1 ({})", tr::screenshot_canvas::crop::square()),
                (5, 4) => "5 : 4 (10 : 8)".to_string(),
                (3, 2) => "3 : 2 (6 : 4)".to_string(),
                _ => format!("{w} : {h}"),
            };
            items.push(ui::MenuItem::new(label, current == Some(CropRatio::Fixed(w, h))));
        }
        debug_assert_eq!(items.len(), RATIO_ROWS);
        items
    }

    pub(crate) fn size_unit_menu_items(&self) -> Vec<ui::MenuItem> {
        let percent = self.canvas.crop.as_ref().is_some_and(|mode| mode.size_percent);
        vec![
            ui::MenuItem::new(tr::screenshot_canvas::crop::pixels(), !percent),
            ui::MenuItem::new(tr::screenshot_canvas::crop::percent(), percent),
        ]
    }

    pub(crate) fn commit_size_unit(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(mode) = self.canvas.crop.as_mut() {
            mode.size_percent = index == 1;
        }
        cx.notify();
    }

    pub(crate) fn commit_crop_ratio(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(mode) = self.canvas.crop.as_mut() else {
            return;
        };
        let ratio = match index {
            0 => {
                CropRatio::Fixed(mode.rect.width.max(1), mode.rect.height.max(1))
            }
            1 => CropRatio::Freeform,
            2 => CropRatio::Original,
            other => match CropRatio::PRESETS.get(other - 3) {
                Some((w, h)) => CropRatio::Fixed(*w, *h),
                None => return,
            },
        };
        mode.ratio = ratio;
        mode.touched = true;
        if let Some(value) = ratio.value(mode.oriented_size()) {
            mode.rect = model::fit_ratio(mode.rect, value);
        }
        cx.notify();
    }

    pub(crate) fn crop_fill_menu_items(&self) -> Vec<ui::MenuItem> {
        let current = self.canvas.crop.as_ref().map(|mode| mode.fill);
        let mut items: Vec<ui::MenuItem> = CanvasFill::MENU
            .into_iter()
            .map(|fill| ui::MenuItem::new(fill_label(fill), current == Some(fill)))
            .collect();
        // Linux has no system colour panel to open (`output::pick_color`).
        if cfg!(not(target_os = "linux")) {
            items.push(ui::MenuItem::new(
                tr::screenshot_canvas::fill::custom(),
                matches!(current, Some(CanvasFill::Custom { .. })),
            ));
        }
        items
    }

    pub(crate) fn commit_crop_fill(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(fill) = CanvasFill::MENU.get(index).copied() {
            if let Some(mode) = self.canvas.crop.as_mut() {
                mode.fill = fill;
            }
            cx.notify();
            return;
        }
        let start = self
            .canvas
            .crop
            .as_ref()
            .and_then(|mode| match mode.fill {
                CanvasFill::Custom { rgba } => Some([rgba[0], rgba[1], rgba[2]]),
                _ => None,
            })
            .unwrap_or([255, 255, 255]);
        cx.spawn_in(window, async move |this, cx| {
            let executor = cx.background_executor().clone();
            let Some(rgb) = super::output::pick_color(start, executor).await else {
                return;
            };
            this.update(cx, |this, cx| {
                if let Some(mode) = this.canvas.crop.as_mut() {
                    mode.fill = CanvasFill::Custom {
                        rgba: [rgb[0], rgb[1], rgb[2], 255],
                    };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }


    fn commit_size_field(&mut self, field: SizeField, cx: &mut Context<Self>) {
        let Some(mode) = self.canvas.crop.as_mut() else {
            return;
        };
        let Some(input) = mode
            .fields
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, input)| input.clone())
        else {
            return;
        };
        let typed = input
            .read(cx)
            .text()
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value > 0.);
        let percent = mode.size_percent
            && matches!(field, SizeField::ImageWidth | SizeField::ImageHeight);
        let value = typed
            .filter(|value| percent || *value >= 1.)
            .map(|value| if percent { value.min(f64::from(model::MAX_CANVAS)) } else { value });
        if let Some(value) = value {
            let whole = (value.round() as u32).clamp(1, model::MAX_CANVAS);
            mode.touched = true;
            match field {
                SizeField::CropWidth | SizeField::CropHeight => {
                    let (mut w, mut h) = (mode.rect.width, mode.rect.height);
                    let ratio = mode.ratio.value(mode.oriented_size());
                    if field == SizeField::CropWidth {
                        w = whole;
                        if let Some(ratio) = ratio {
                            h = ((f64::from(w) / ratio).round() as u32).max(1);
                        }
                    } else {
                        h = whole;
                        if let Some(ratio) = ratio {
                            w = ((f64::from(h) * ratio).round() as u32).max(1);
                        }
                    }
                    let cx_ = mode.rect.x + i64::from(mode.rect.width) / 2;
                    let cy_ = mode.rect.y + i64::from(mode.rect.height) / 2;
                    mode.rect = IRect::new(cx_ - i64::from(w) / 2, cy_ - i64::from(h) / 2, w, h);
                    mode.resize = None;
                }
                SizeField::ImageWidth | SizeField::ImageHeight => {
                    let width = field == SizeField::ImageWidth;
                    let base = if width { mode.rect.width } else { mode.rect.height };
                    let pixels = if percent {
                        ((f64::from(base) * value / 100.).round() as u32).clamp(1, model::MAX_CANVAS)
                    } else {
                        whole
                    };
                    let (out_w, out_h) = mode.output_size();
                    mode.resize = Some(match (mode.size_locked, width) {
                        (true, true) => model::locked_size((mode.rect.width, mode.rect.height), Some(pixels), None),
                        (true, false) => model::locked_size((mode.rect.width, mode.rect.height), None, Some(pixels)),
                        (false, true) => (pixels, out_h),
                        (false, false) => (out_w, pixels),
                    });
                }
            }
        }
        cx.notify();
    }

    fn sync_size_fields(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(mode) = self.canvas.crop.as_ref() else {
            return;
        };
        let (out_w, out_h) = mode.output_size();
        let fields = mode.fields.clone();
        let rect = mode.rect;
        let touched = mode.touched;
        let percent = mode.size_percent;
        for (field, input) in fields {
            if input.read(cx).focus_handle().is_focused(window) {
                continue;
            }
            let expected = match field {
                SizeField::CropWidth if !touched => String::new(),
                SizeField::CropHeight if !touched => String::new(),
                SizeField::CropWidth => rect.width.to_string(),
                SizeField::CropHeight => rect.height.to_string(),
                SizeField::ImageWidth if percent => percent_of(out_w, rect.width),
                SizeField::ImageHeight if percent => percent_of(out_h, rect.height),
                SizeField::ImageWidth => out_w.to_string(),
                SizeField::ImageHeight => out_h.to_string(),
            };
            if input.read(cx).text() != expected {
                input.update(cx, |input, cx| input.set_text(expected, cx));
            }
        }
    }


    fn begin_crop_drag(
        &mut self,
        handle: Option<Handle>,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(mode) = self.canvas.crop.as_mut() else {
            return;
        };
        let Some(area) = mode.area.get() else {
            return;
        };
        let view = fit_view(area, mode.oriented_size(), mode.rect);
        mode.drag = Some(CropDrag {
            handle,
            start_pointer: event.position,
            start_rect: mode.rect,
            view,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn crop_drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let snap_default = self.canvas.settings.snap_to_edges;
        let Some(mode) = self.canvas.crop.as_mut() else {
            return;
        };
        let Some(drag) = mode.drag else {
            return;
        };
        let scale = f64::from(drag.view.scale.max(0.0001));
        let delta = (
            f64::from(f32::from(event.position.x - drag.start_pointer.x)) / scale,
            f64::from(f32::from(event.position.y - drag.start_pointer.y)) / scale,
        );
        let image = mode.oriented_size();
        let snapping = snap_default != (event.modifiers.platform || event.modifiers.control);
        let rules = DragRules {
            ratio: if event.modifiers.shift && mode.ratio == CropRatio::Freeform {
                Some(f64::from(drag.start_rect.width) / f64::from(drag.start_rect.height.max(1)))
            } else {
                mode.ratio.value(image)
            },
            snap_to: snapping.then_some(image),
            snap_distance: SNAP_SCREEN_DISTANCE / scale,
            max_expand: image,
            image,
        };
        mode.touched = true;
        mode.rect = match drag.handle {
            Some(handle) => model::drag_handle(drag.start_rect, handle, delta, rules),
            None => model::move_crop(drag.start_rect, delta, rules),
        };
        mode.resize = None;
        cx.notify();
    }

    fn end_crop_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(mode) = self.canvas.crop.as_mut()
            && mode.drag.take().is_some()
        {
            cx.notify();
        }
    }


    pub(crate) fn render_crop_toolbar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_size_fields(window, cx);
        let theme = self.theme;
        let Some(mode) = self.canvas.crop.as_ref() else {
            return div().into_any_element();
        };
        let ratio_label: SharedString = match mode.ratio {
            CropRatio::Freeform => tr::screenshot_canvas::crop::freeform().into(),
            CropRatio::Original => tr::screenshot_canvas::crop::original_ratio().into(),
            CropRatio::Fixed(w, h) => format!("{w} : {h}").into(),
        };
        let (out_w, out_h) = mode.output_size();
        let fill_swatch = match mode.fill {
            CanvasFill::Transparent | CanvasFill::Auto => None,
            fill => fill.swatch(),
        };
        let field = |kind: SizeField| -> AnyElement {
            match mode.fields.iter().find(|(f, _)| *f == kind) {
                Some((_, input)) => ui::TextInput::plain(
                    &theme,
                    SharedString::from(format!("screenshot-canvas-size-{kind:?}")),
                    input,
                )
                .width(px(44.))
                .padding_x(px(6.))
                .height(px(22.))
                .radius(px(5.))
                .text_size(px(12.))
                .bg(Hsla::from(theme.gray_4))
                .border(Hsla::from(theme.gray_4))
                .into_any_element(),
                None => div().into_any_element(),
            }
        };
        let separator = || div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(theme.gray_5);

        let ratio_cell = self.canvas.anchor(CanvasAnchor::CropRatio);
        let fill_cell = self.canvas.anchor(CanvasAnchor::CropFill);
        let size_cell = self.canvas.anchor(CanvasAnchor::ImageSize);
        let hide_tips = self.canvas_tooltips_hidden();

        // Tight enough that the longest locale's labels fit beside Cancel and
        // Crop at the 990 pt minimum width.
        let left = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.))
            .child(
                ui::EditorButton::plain(&theme, "screenshot-canvas-crop-toggle")
                    .left_icon("icons/crop.svg")
                    .icon_size(px(16.))
                    .width(px(36.))
                    .height(px(28.))
                    .pressed(true)
                    .accent(&theme)
                    .when(!hide_tips, |button| button.tooltip(&theme, tr::screenshot_canvas::header::crop_resize()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.cancel_crop_mode(window, cx);
                    })),
            )
            .child(super::anchored(
                ratio_cell,
                super::dropdown(
                    &theme,
                    "screenshot-canvas-crop-ratio",
                    ratio_label,
                    (114., 26.),
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_canvas_menu(CanvasMenu::CropRatio, CanvasAnchor::CropRatio, window, cx);
                    }),
                ),
            ))
            .child(field(SizeField::CropWidth))
            .child(
                gpui::svg()
                    .path("icons/arrow-left-right.svg")
                    .size(px(14.))
                    .text_color(theme.gray_10),
            )
            .child(field(SizeField::CropHeight))
            .child(super::anchored(
                fill_cell,
                super::pill(
                    &theme,
                    ui::EditorButton::plain(&theme, "screenshot-canvas-crop-fill")
                        .left_icon(if fill_swatch.is_some() {
                            "icons/circle.svg"
                        } else {
                            "icons/palette.svg"
                        })
                        .right_icon("icons/chevron-down.svg")
                        .icon_size(px(12.))
                        .padding_x(px(5.))
                        .width(px(40.))
                        .height(px(26.))
                        .when(!hide_tips, |button| {
                            button.tooltip(&theme, tr::screenshot_canvas::crop::fill())
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_canvas_menu(
                                CanvasMenu::CropFill,
                                CanvasAnchor::CropFill,
                                window,
                                cx,
                            );
                        })),
                ),
            ))
            .child(separator())
            .child(super::pill(
                &theme,
                ui::EditorButton::plain(&theme, "screenshot-canvas-rotate")
                    .left_icon("icons/rotate-ccw.svg")
                    .icon_size(px(16.))
                    .width(px(36.))
                    .height(px(26.))
                    .when(!hide_tips, |button| button.tooltip(&theme, tr::screenshot_canvas::crop::rotate()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.rotate_crop(false, window, cx);
                    })),
            ))
            .child(super::pill(
                &theme,
                ui::EditorButton::plain(&theme, "screenshot-canvas-flip-h")
                    .left_icon("icons/flip-horizontal-2.svg")
                    .icon_size(px(16.))
                    .width(px(36.))
                    .height(px(26.))
                    .when(!hide_tips, |button| button.tooltip(&theme, tr::screenshot_canvas::crop::flip_horizontal()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.flip_crop(true, window, cx);
                    })),
            ))
            .child(separator())
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.gray_11)
                    .child(tr::screenshot_canvas::crop::image_size_label()),
            )
            .child(super::anchored(
                size_cell,
                super::pill(&theme, ui::EditorButton::plain(&theme, "screenshot-canvas-image-size")
                    .label(tr::screenshot_canvas::crop::image_size(out_w, out_h))
                    .right_icon("icons/chevron-down.svg")
                    .icon_size(px(12.))
                    .height(px(26.))
                    .pressed(mode.image_size_open)
                    .on_click(cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        if let Some(mode) = this.canvas.crop.as_mut() {
                            if mode.image_size_open {
                                mode.close_image_size(false);
                            } else {
                                mode.image_size_open = true;
                                mode.resize_before = mode.resize;
                            }
                        }
                        this.canvas.menu = None;
                        cx.notify();
                    }))),
            ));

        let right = div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .ml(px(12.))
            .child(
                ui::Button::plain(&theme, "screenshot-canvas-crop-cancel", ui::ButtonVariant::Gray, ui::ButtonSize::Sm)
                    .label(tr::common::cancel())
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.cancel_crop_mode(window, cx);
                    })),
            )
            .child(
                ui::Button::plain(&theme, "screenshot-canvas-crop-commit", ui::ButtonVariant::Blue, ui::ButtonSize::Sm)
                    .label(tr::screenshot_canvas::crop::crop())
                    .disabled(self.canvas.reloading)
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.commit_crop_mode(window, cx);
                    })),
            );

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(TOOLBAR_HEIGHT))
            .px(px(12.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(crate::screenshot_canvas::chrome_line(&theme))
            .bg(crate::screenshot_canvas::chrome_bg(&theme))
            .when(cfg!(target_os = "macos"), |bar| bar.pl(px(96.)))
            .relative()
            .child(super::window::title_drag_layer())
            .child(left.occlude())
            .child(right.occlude())
            .into_any_element()
    }

    pub(crate) fn render_crop_canvas(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let Some(mode) = self.canvas.crop.as_ref() else {
            return div().flex_1().into_any_element();
        };
        let area_cell = mode.area.clone();
        let requested = mode.requested;
        let sampled = matches!(mode.source, Some(CropSource::Sampled(_)));
        let source = mode.composed_size;
        let entity = cx.entity().downgrade();
        let image_size = mode.oriented_size();
        let view = mode.view();

        let mut root = div()
            .id("screenshot-canvas-crop")
            .relative()
            .flex_1()
            .min_w_0()
            .size_full()
            .overflow_hidden()
            .bg(mode.backdrop.unwrap_or_else(|| gpui::rgb(0x111111).into()))
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        let changed = area_cell.get() != Some(bounds);
                        if changed
                            || sampled
                                && requested.map(|request| request.size)
                                    != view.map(|view| {
                                        view.preview_size(source, window.scale_factor())
                                    })
                        {
                            area_cell.set(Some(bounds));
                            if let Some(entity) = entity.upgrade() {
                                window.defer(cx, move |window, cx| {
                                    entity.update(cx, |this, cx| {
                                        this.reorient_crop_image(window, cx);
                                        if changed {
                                            cx.notify();
                                        }
                                    });
                                });
                            }
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );

        let Some(view) = view else {
            return root.into_any_element();
        };
        let Some(area) = mode.area.get() else {
            return root.into_any_element();
        };
        let factor = window.scale_factor();
        let (x, y) = view.to_screen(0., 0.);
        let ix = f32::from(window.pixel_snap(px(x) - area.origin.x));
        let iy = f32::from(window.pixel_snap(px(y) - area.origin.y));
        let (iw, ih) = view.device_size(image_size, factor);
        let frame = view.device_rect(mode.rect, factor);
        let rx = ix + frame.x as f32 / factor;
        let ry = iy + frame.y as f32 / factor;
        let rw = frame.width as f32 / factor;
        let rh = frame.height as f32 / factor;

        let fill = match mode.fill {
            CanvasFill::Transparent => None,
            CanvasFill::Auto => Some(Hsla::from(theme.gray_6)),
            other => other.swatch().map(|[r, g, b, _]| {
                Hsla::from(gpui::Rgba {
                    r: f32::from(r) / 255.,
                    g: f32::from(g) / 255.,
                    b: f32::from(b) / 255.,
                    a: 1.,
                })
            }),
        };
        root = root.child(
            div()
                .absolute()
                .left(px(rx))
                .top(px(ry))
                .w(px(rw))
                .h(px(rh))
                .when_some(fill, |this, fill| this.bg(fill))
                .when(fill.is_none(), |this| this.bg(gpui::hsla(0., 0., 0.5, 0.25))),
        );
        if let Some(image) = mode.image.clone() {
            root = root.child(
                img(image)
                    .object_fit(mode.preview_fit())
                    .absolute()
                    .left(px(ix))
                    .top(px(iy))
                    .w(px(iw as f32 / factor))
                    .h(px(ih as f32 / factor)),
            );
        }
        let dim = gpui::hsla(0., 0., 0., 0.55);
        let (aw, ah) = (f32::from(area.size.width), f32::from(area.size.height));
        for (x, y, w, h) in [
            (0., 0., aw, ry.max(0.)),
            (0., ry + rh, aw, (ah - ry - rh).max(0.)),
            (0., ry, rx.max(0.), rh),
            (rx + rw, ry, (aw - rx - rw).max(0.), rh),
        ] {
            root = root.child(div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h)).bg(dim));
        }
        root = root.child(
            div()
                .absolute()
                .left(px(rx))
                .top(px(ry))
                .w(px(rw))
                .h(px(rh))
                .bg(gpui::hsla(0., 0., 0., 0.35)),
        );
        let line = gpui::hsla(0., 0., 1., 0.6);
        root = root.child(
            div()
                .id("screenshot-canvas-crop-rect")
                .absolute()
                .left(px(rx))
                .top(px(ry))
                .w(px(rw))
                .h(px(rh))
                .border_1()
                .border_color(gpui::white())
                .cursor(CursorStyle::OpenHand)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                        this.begin_crop_drag(None, event, cx);
                    }),
                )
                .children((1..3).map(|i| {
                    div()
                        .absolute()
                        .left(px(rw * i as f32 / 3.))
                        .top_0()
                        .h_full()
                        .w(px(1.))
                        .bg(line)
                }))
                .children((1..3).map(|i| {
                    div()
                        .absolute()
                        .top(px(rh * i as f32 / 3.))
                        .left_0()
                        .w_full()
                        .h(px(1.))
                        .bg(line)
                })),
        );
        for handle in Handle::ALL {
            let (fx, fy) = handle.anchor();
            let (hx, hy) = (rx + rw * fx as f32, ry + rh * fy as f32);
            let cursor = match (handle.left || handle.right, handle.top || handle.bottom) {
                (true, true) if handle.left == handle.top => CursorStyle::ResizeUpLeftDownRight,
                (true, true) => CursorStyle::ResizeUpRightDownLeft,
                (true, false) => CursorStyle::ResizeLeftRight,
                _ => CursorStyle::ResizeUpDown,
            };
            let glyph = handle_glyph(handle);
            root = root.child(
                div()
                    .id(SharedString::from(format!(
                        "screenshot-canvas-crop-handle-{}{}{}{}",
                        handle.left as u8, handle.top as u8, handle.right as u8, handle.bottom as u8
                    )))
                    .absolute()
                    .left(px(hx - HANDLE_HIT))
                    .top(px(hy - HANDLE_HIT))
                    .w(px(HANDLE_HIT * 2.))
                    .h(px(HANDLE_HIT * 2.))
                    .cursor(cursor)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            this.begin_crop_drag(Some(handle), event, cx);
                        }),
                    )
                    .children(glyph.into_iter().map(|(x, y, w, h)| {
                        div()
                            .absolute()
                            .left(px(HANDLE_HIT + x))
                            .top(px(HANDLE_HIT + y))
                            .w(px(w))
                            .h(px(h))
                            .bg(gpui::white())
                    })),
            );
        }
        root.into_any_element()
    }

    pub(crate) fn render_crop_bottom(&self, cx: &mut Context<Self>) -> Option<(AnyElement, Option<AnyElement>)> {
        let mode = self.canvas.crop.as_ref()?;
        let theme = self.theme;
        let snap = self.canvas.settings.snap_to_edges;
        let snap_toggle = div()
            .id("screenshot-canvas-snap")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _window, cx| {
                this.canvas.settings.snap_to_edges = !this.canvas.settings.snap_to_edges;
                let snap = this.canvas.settings.snap_to_edges;
                super::settings::update(move |settings| settings.snap_to_edges = snap, cx);
                cx.notify();
            }))
            .child(super::checkbox(&theme, snap))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.gray_12)
                    .child(tr::screenshot_canvas::crop::snap_to_edges()),
            )
            .child(
                div()
                    .ml(px(2.))
                    .text_size(px(11.))
                    .text_color(theme.gray_10)
                    .child(super::editor_hints(cfg!(target_os = "macos")).snap),
            )
            .into_any_element();
        let revert = (!mode.is_original()).then(|| {
            ui::EditorButton::plain(&theme, "screenshot-canvas-revert")
                .label(tr::screenshot_canvas::crop::revert())
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.revert_crop_mode(window, cx);
                }))
                .into_any_element()
        });
        Some((snap_toggle, revert))
    }

    pub(crate) fn render_crop_overlays(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut overlays = Vec::new();
        let Some(mode) = self.canvas.crop.as_ref() else {
            return overlays;
        };
        let theme = self.theme;
        if mode.image_size_open {
            let anchor = self.canvas.anchor_bounds(CanvasAnchor::ImageSize);
            let (left, top) = anchor
                .map(|b| {
                    let centre = f32::from(b.origin.x) + f32::from(b.size.width) / 2.;
                    (
                        (centre - IMAGE_SIZE_POPOVER_WIDTH / 2.).max(8.),
                        f32::from(b.origin.y + b.size.height) + 6.,
                    )
                })
                .unwrap_or((200., TOOLBAR_HEIGHT + 6.));
            let field = |kind: SizeField| -> AnyElement {
                match mode.fields.iter().find(|(f, _)| *f == kind) {
                    Some((_, input)) => ui::TextInput::plain(
                        &theme,
                        SharedString::from(format!("screenshot-canvas-image-{kind:?}")),
                        input,
                    )
                    .width(px(100.))
                    .padding_x(px(8.))
                    .height(px(22.))
                    .radius(px(5.))
                    .text_size(px(13.))
                    .bg(Hsla::from(theme.gray_4))
                    .border(Hsla::from(theme.gray_4))
                    .into_any_element(),
                    None => div().into_any_element(),
                }
            };
            let label = |text: &'static str| {
                div()
                    .w(px(64.))
                    .flex()
                    .justify_end()
                    .text_size(px(13.))
                    .text_color(theme.gray_12)
                    .child(text)
            };
            let locked = mode.size_locked;
            let flatten = mode.flatten;
            let unit_cell = self.canvas.anchor(CanvasAnchor::SizeUnit);
            let unit_label = if mode.size_percent {
                tr::screenshot_canvas::crop::percent()
            } else {
                tr::screenshot_canvas::crop::pixels()
            };
            let lock = ui::EditorButton::plain(&theme, "screenshot-canvas-image-size-lock")
                .left_icon(if locked { "icons/lock.svg" } else { "icons/lock-open.svg" })
                .icon_size(px(12.))
                .width(px(24.))
                .height(px(24.))
                .padding_x(px(0.))
                .tooltip(&theme, tr::screenshot_canvas::crop::keeps_ratio())
                .on_click(cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    if let Some(mode) = this.canvas.crop.as_mut() {
                        mode.size_locked = !mode.size_locked;
                    }
                    cx.notify();
                }));
            let bracket = div()
                .w(px(6.))
                .h(px(40.))
                .border_t_1()
                .border_b_1()
                .border_r_1()
                .rounded_r(px(3.))
                .border_color(theme.gray_8);
            let checkbox = div()
                .id("screenshot-canvas-image-size-flatten")
                .flex()
                .flex_row()
                .items_start()
                .gap(px(6.))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    if let Some(mode) = this.canvas.crop.as_mut() {
                        mode.flatten = !mode.flatten;
                    }
                    cx.notify();
                }))
                .child(div().pt(px(2.)).child(super::checkbox(&theme, flatten)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(theme.gray_12)
                        .child(tr::screenshot_canvas::crop::flatten()),
                );
            overlays.push(
                div()
                    .absolute()
                    .inset_0()
                    .child(
                        div()
                            .id("screenshot-canvas-image-size-backdrop")
                            .absolute()
                            .inset_0()
                            .occlude()
                            .on_click(cx.listener(|this, _, _window, cx| {
                                if let Some(mode) = this.canvas.crop.as_mut() {
                                    mode.close_image_size(false);
                                }
                                this.canvas.menu = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        gpui::anchored()
                            .position(gpui::point(px(left), px(top)))
                            .snap_to_window_with_margin(px(8.))
                            .child(div()
                            .occlude()
                            .w(px(IMAGE_SIZE_POPOVER_WIDTH))
                            .flex()
                            .flex_col()
                            .rounded(px(12.))
                            .border_1()
                            .border_color(theme.gray_4)
                            .bg(theme.gray_2)
                            .child(
                                div()
                                    .px(px(20.))
                                    .pt(px(18.))
                                    .pb(px(14.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(11.))
                                                    .child(div().flex().items_center().gap(px(8.)).child(label(tr::screenshot_canvas::crop::width())).child(field(SizeField::ImageWidth)))
                                                    .child(div().flex().items_center().gap(px(8.)).child(label(tr::screenshot_canvas::crop::height())).child(field(SizeField::ImageHeight))),
                                            )
                                            .child(bracket)
                                            .child(lock)
                                            .child(div().ml(px(10.)).child(super::anchored(
                                                unit_cell,
                                                super::dropdown(
                                                    &theme,
                                                    "screenshot-canvas-image-size-unit",
                                                    unit_label,
                                                    (116., 24.),
                                                    cx.listener(|this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        this.toggle_canvas_menu(CanvasMenu::SizeUnit, CanvasAnchor::SizeUnit, window, cx);
                                                    }),
                                                ),
                                            ))),
                                    )
                                    .child(div().w_full().pl(px(72.)).child(checkbox)),
                            )
                            .child(div().h(px(1.)).w_full().bg(theme.gray_4))
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap(px(10.))
                                    .px(px(14.))
                                    .py(px(12.))
                                    .child(
                                        ui::Button::plain(&theme, "screenshot-canvas-image-size-cancel", ui::ButtonVariant::Gray, ui::ButtonSize::Sm)
                                            .label(tr::common::cancel())
                                            .on_click(cx.listener(|this, _, _window, cx| {
                                                cx.stop_propagation();
                                                if let Some(mode) = this.canvas.crop.as_mut() {
                                                    mode.close_image_size(false);
                                                }
                                                this.canvas.menu = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        ui::Button::plain(&theme, "screenshot-canvas-image-size-resize", ui::ButtonVariant::Blue, ui::ButtonSize::Sm)
                                            .label(tr::screenshot_canvas::crop::resize())
                                            .on_click(cx.listener(|this, _, _window, cx| {
                                                cx.stop_propagation();
                                                if let Some(mode) = this.canvas.crop.as_mut() {
                                                    mode.close_image_size(true);
                                                    mode.touched = true;
                                                }
                                                this.canvas.menu = None;
                                                cx.notify();
                                            })),
                                    ),
                            )),
                    )
                    .into_any_element(),
            );
        }
        if mode.drag.is_some() {
            overlays.push(
                ui::Slider::drag_layer(
                    "screenshot-canvas-crop-drag",
                    cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                        this.crop_drag_move(event, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                        this.end_crop_drag(cx);
                    }),
                )
                .into_any_element(),
            );
        }
        overlays
    }
}

const HANDLE_ARM: f32 = 15.;
const HANDLE_THICK: f32 = 3.;
const HANDLE_BAR: f32 = 16.;

/// The white bars a handle draws, relative to the crop corner or edge midpoint
/// it sits on: an L at corners, a short bar on edges.
pub(crate) fn handle_glyph(handle: Handle) -> Vec<(f32, f32, f32, f32)> {
    let half = HANDLE_THICK / 2.;
    if handle.is_corner() {
        let x = if handle.left { -half } else { half - HANDLE_ARM };
        let y = if handle.top { -half } else { half - HANDLE_ARM };
        let vertical_x = if handle.left { -half } else { half - HANDLE_THICK };
        let horizontal_y = if handle.top { -half } else { half - HANDLE_THICK };
        vec![
            (x, horizontal_y, HANDLE_ARM, HANDLE_THICK),
            (vertical_x, y, HANDLE_THICK, HANDLE_ARM),
        ]
    } else if handle.left || handle.right {
        vec![(-half, -HANDLE_BAR / 2., HANDLE_THICK, HANDLE_BAR)]
    } else {
        vec![(-HANDLE_BAR / 2., -half, HANDLE_BAR, HANDLE_THICK)]
    }
}

/// The crop canvas around the image: the image's own edge colour, opaque, so
/// the 55% dim over it reads like the dimmed image beside it.
fn backdrop_color(image: &RgbaImage) -> Hsla {
    backdrop_from_edge(model::edge_color(image))
}

fn backdrop_from_edge(image::Rgba([r, g, b, a]): image::Rgba<u8>) -> Hsla {
    let alpha = f32::from(a) / 255.;
    let channel = |value: u8| f32::from(value) / 255. * alpha + (0x11 as f32 / 255.) * (1. - alpha);
    Hsla::from(gpui::Rgba {
        r: channel(r),
        g: channel(g),
        b: channel(b),
        a: 1.,
    })
}

pub(crate) fn fill_label(fill: CanvasFill) -> &'static str {
    match fill {
        CanvasFill::Transparent => tr::screenshot_canvas::fill::transparent(),
        CanvasFill::Auto => tr::screenshot_canvas::fill::auto(),
        CanvasFill::White => tr::screenshot_canvas::fill::white(),
        CanvasFill::Gray => tr::screenshot_canvas::fill::gray(),
        CanvasFill::Black => tr::screenshot_canvas::fill::black(),
        CanvasFill::Custom { .. } => tr::screenshot_canvas::fill::custom(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(
            gpui::point(px(0.), px(0.)),
            gpui::size(px(width), px(height)),
        )
    }

    #[test]
    fn preview_matches_drawn_device_pixels() {
        let viewport = area(1280., 800.);
        for (source, single, retina) in [
            ((8192, 4096), (1142, 571), (2284, 1142)),
            ((1440, 8000), (119, 662), (238, 1324)),
            ((8000, 1440), (1142, 206), (2284, 411)),
            ((4097, 2161), (1142, 602), (2284, 1205)),
            ((1, 8191), (1, 662), (1, 1324)),
            ((321, 233), (321, 233), (321, 233)),
        ] {
            let view = fit_view(viewport, source, IRect::of_size(source));
            assert_eq!(view.preview_size(source, 1.), single);
            assert_eq!(view.preview_size(source, 2.), retina);
        }
        let source = (4096, 2048);
        let rotated = fit_view(viewport, (2048, 4096), IRect::of_size((2048, 4096)));
        assert_eq!(rotated.preview_size(source, 1.), (662, 331));
        let expanded = fit_view(viewport, source, IRect::new(-2048, 0, 8192, 2048));
        assert_eq!(expanded.preview_size(source, 1.), (571, 285));
        assert_eq!(expanded.preview_size(source, 2.), (1142, 571));
    }

    #[test]
    fn fractional_scale_keeps_the_preview_aligned_with_the_drawn_image() {
        let source = (2560, 1440);
        for (factor, expected) in [(1., (1635, 920)), (1.25, (1600, 900)), (1.5, (1566, 881))] {
            let viewport = area(1773. / factor, 1200. / factor);
            let view = fit_view(viewport, source, IRect::of_size(source));
            assert_eq!(view.preview_size(source, factor), expected);
            assert_eq!(view.device_size(source, factor), expected);
        }

        let rotated = (1440, 2560);
        let view = fit_view(area(960., 1418.4), rotated, IRect::of_size(rotated));
        let request = PreviewRequest {
            size: view.preview_size(source, 1.25),
            turns: 1,
            flip_h: false,
            flip_v: false,
        };
        let image = request
            .render(&sampled(&RgbaImage::new(2560, 1440)))
            .unwrap();
        let size = image.size(0);
        assert_eq!(view.device_size(rotated, 1.25), (900, 1600));
        assert_eq!((u32::from(size.width), u32::from(size.height)), (900, 1600));
    }

    #[test]
    fn fractional_crop_edges_share_the_preview_pixel_grid() {
        let source = (2560, 1440);
        let full = IRect::of_size(source);
        for factor in [1., 1.25, 1.5, 2.] {
            for width in 1760..=1800 {
                let viewport = area(width as f32 / factor, 1200. / factor);
                let view = fit_view(viewport, source, full);
                let preview = view.preview_size(source, factor);
                let frame = view.device_rect(full, factor);
                assert_eq!(frame, IRect::of_size(preview));

                let inset = view.device_rect(IRect::new(21, 13, 2539, 1427), factor);
                assert_eq!(inset.right(), frame.right());
                assert_eq!(inset.bottom(), frame.bottom());
                let expanded = view.device_rect(IRect::new(-21, -13, 2581, 1453), factor);
                assert_eq!(expanded.right(), frame.right());
                assert_eq!(expanded.bottom(), frame.bottom());
                assert_eq!((expanded.x, expanded.y), (-inset.x, -inset.y));
            }
        }
    }

    fn sampled(image: &RgbaImage) -> CropSource {
        CropSource::Sampled(SampledPixels::composed(image.clone()))
    }

    fn oriented(image: &RgbaImage, turns: u8, flip_h: bool, flip_v: bool) -> Vec<u8> {
        PreviewRequest {
            size: image.dimensions(),
            turns,
            flip_h,
            flip_v,
        }
        .render(&CropSource::Full(Arc::new(image.clone())))
        .unwrap()
        .as_bytes(0)
        .unwrap()
        .to_vec()
    }

    fn open_crop(
        editor: &Entity<ScreenshotEditorWindow>,
        info: super::super::CanvasInfo,
        viewport: Bounds<Pixels>,
        cx: &mut gpui::VisualTestContext,
    ) {
        editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(info);
            editor.enter_crop_mode(window, cx);
            editor
                .canvas
                .crop
                .as_ref()
                .unwrap()
                .area
                .set(Some(viewport));
            editor.reorient_crop_image(window, cx);
        });
        cx.run_until_parked();
    }

    fn resize_crop(
        editor: &Entity<ScreenshotEditorWindow>,
        viewport: Bounds<Pixels>,
        cx: &mut gpui::VisualTestContext,
    ) {
        editor.update_in(cx, |editor, window, cx| {
            editor
                .canvas
                .crop
                .as_ref()
                .unwrap()
                .area
                .set(Some(viewport));
            editor.reorient_crop_image(window, cx);
        });
        cx.run_until_parked();
    }

    #[test]
    fn only_compositions_past_the_texture_limit_are_sampled_on_the_cpu() {
        let composed = RgbaImage::from_fn(97, 43, |x, y| {
            let edge = x == 0 || y == 0 || x == 96 || y == 42;
            if edge && (x + y) % 7 != 0 {
                image::Rgba([240, 236, 228, 255])
            } else {
                image::Rgba([x as u8 * 2, y as u8 * 5, 9, if x == 0 { 128 } else { 255 }])
            }
        });
        let CropSource::Full(full) = CropSource::within(composed.clone(), 97) else {
            panic!("a composition within the limit is uploaded whole");
        };
        assert_eq!(*full, composed);
        let CropSource::Sampled(pixels) = CropSource::within(composed.clone(), 96) else {
            panic!("a composition past the limit is sampled");
        };
        assert_eq!(pixels.backdrop(), backdrop_color(&composed));
        for target in [(97, 43), (61, 27), (29, 13), (1, 1)] {
            assert_eq!(
                pixels.sample(target),
                cap_gpui_kernels::screenshot::crop_preview(&composed, (97, 43), target)
            );
        }
    }

    #[test]
    fn previews_follow_every_rotation_and_reflection() {
        let original = RgbaImage::from_fn(513, 257, |x, y| image::Rgba([x as u8, y as u8, 7, 255]));
        let preview = cap_gpui_kernels::screenshot::crop_preview(
            &original,
            original.dimensions(),
            (256, 128),
        )
        .unwrap();
        let (w, h) = preview.dimensions();
        for turns in 0..4 {
            for horizontal in [false, true] {
                for vertical in [false, true] {
                    let request = PreviewRequest {
                        size: preview.dimensions(),
                        turns,
                        flip_h: horizontal,
                        flip_v: vertical,
                    };
                    let edit = CanvasEdit {
                        quarter_turns: turns,
                        flip_horizontal: horizontal,
                        flip_vertical: vertical,
                        ..CanvasEdit::default()
                    };
                    let mut expected = model::render(original.clone(), &[], &edit, 0)
                        .unwrap()
                        .image;
                    cap_gpui_kernels::frame::swap_red_blue(&mut expected);
                    assert_eq!(
                        oriented(&original, turns, horizontal, vertical),
                        expected.into_raw()
                    );

                    let rendered = request.render(&sampled(&original)).unwrap();
                    let (width, height) = model::turned_size((w, h), turns);
                    let size = rendered.size(0);
                    assert_eq!(
                        (u32::from(size.width), u32::from(size.height)),
                        (width, height)
                    );
                    let bytes = rendered.as_bytes(0).unwrap();
                    for (x, y, pixel) in preview.enumerate_pixels() {
                        let (mut u, mut v) = match turns {
                            0 => (x, y),
                            1 => (h - 1 - y, x),
                            2 => (w - 1 - x, h - 1 - y),
                            _ => (y, w - 1 - x),
                        };
                        if horizontal {
                            u = width - 1 - u;
                        }
                        if vertical {
                            v = height - 1 - v;
                        }
                        let offset = ((v * width + u) * 4) as usize;
                        assert_eq!(
                            &bytes[offset..offset + 4],
                            &[pixel[2], pixel[1], pixel[0], pixel[3]]
                        );
                    }
                }
            }
        }
    }

    #[gpui::test]
    fn fallback_keeps_the_full_composition_and_lets_the_gpu_scale_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let original =
            RgbaImage::from_fn(1025, 513, |x, y| image::Rgba([x as u8, 13, y as u8, 255]));
        let layer = RgbaImage::from_pixel(101, 71, image::Rgba([21, 42, 84, 128]));
        original.save(bundle.join("original.png")).unwrap();
        layer.save(bundle.join("layer.png")).unwrap();
        let edit = CanvasEdit {
            layers: vec![model::CanvasLayer {
                file: "layer.png".into(),
                x: -20,
                y: 30,
            }],
            crop: Some(IRect::new(11, 23, 901, 405)),
            ..CanvasEdit::default()
        };
        let layers = [(layer.clone(), -20, 30)];
        let composed = model::render(original.clone(), &layers, &CanvasEdit::default(), 0)
            .unwrap()
            .image;
        let rendered = model::render(original.clone(), &layers, &edit, 4).unwrap();
        let renderer = Arc::new(rendered.image.into_raw());
        let cx = cx.add_empty_window();
        let editor =
            cx.update(|window, cx| cx.new(|cx| ScreenshotEditorWindow::new(bundle, window, cx)));
        editor.update_in(cx, |editor, _, _| {
            editor.image_size = Some((909, 413));
            editor.canvas.renderer_pixels =
                (editor.canvas.renderer_generation, Arc::downgrade(&renderer));
        });
        open_crop(
            &editor,
            super::super::CanvasInfo {
                edit: edit.clone(),
                inset: 4,
                original: original.dimensions(),
                layer_sizes: vec![layer.dimensions()],
                transform: rendered.transform,
            },
            area(300., 300.),
            cx,
        );
        let (kept, first) = editor.update_in(cx, |editor, window, _| {
            assert!(editor.crop_renderer_pixels().is_none());
            let mode = editor.canvas.crop.as_ref().unwrap();
            let Some(CropSource::Full(kept)) = mode.source.as_ref() else {
                panic!("an inward crop falls back to the decoded composition");
            };
            assert_eq!(**kept, composed);
            assert_eq!(mode.backdrop, Some(backdrop_color(&composed)));
            assert_eq!(mode.preview_request(1.), mode.preview_request(2.));
            assert_eq!(mode.preview_request(window.scale_factor()), mode.requested);
            assert_eq!(
                mode.image.as_ref().unwrap().as_bytes(0),
                Some(oriented(&composed, 0, false, false).as_slice())
            );
            assert!(matches!(mode.preview_fit(), gpui::ObjectFit::Fill));
            (
                Arc::downgrade(kept),
                Arc::downgrade(mode.image.as_ref().unwrap()),
            )
        });
        std::fs::remove_file(project.path().join("original.png")).unwrap();
        std::fs::remove_file(project.path().join("layer.png")).unwrap();
        for viewport in [area(600., 600.), area(150., 150.), area(1400., 900.)] {
            resize_crop(&editor, viewport, cx);
            editor.read_with(cx, |editor, _| {
                let mode = editor.canvas.crop.as_ref().unwrap();
                assert!(mode.image_task.is_none());
                assert!(Arc::ptr_eq(
                    &first.upgrade().unwrap(),
                    mode.image.as_ref().unwrap()
                ));
            });
        }
        editor.update_in(cx, |editor, window, cx| {
            editor.rotate_crop(true, window, cx);
            let mode = editor.canvas.crop.as_ref().unwrap();
            assert!(matches!(mode.preview_fit(), gpui::ObjectFit::Contain));
            editor.flip_crop(true, window, cx);
        });
        cx.run_until_parked();
        editor.update_in(cx, |editor, window, cx| {
            let mode = editor.canvas.crop.as_ref().unwrap();
            assert!(first.upgrade().is_none());
            assert!(matches!(mode.preview_fit(), gpui::ObjectFit::Fill));
            let image = mode.image.as_ref().unwrap();
            let size = image.size(0);
            assert_eq!(
                (u32::from(size.width), u32::from(size.height)),
                model::turned_size(composed.dimensions(), 1)
            );
            assert_eq!(
                image.as_bytes(0),
                Some(oriented(&composed, 1, true, false).as_slice())
            );

            let expected = CanvasEdit {
                crop: Some(IRect::new(23, 11, 405, 901)),
                quarter_turns: 1,
                flip_horizontal: true,
                ..edit.clone()
            };
            assert_eq!(mode.edit(), expected);
            let out = model::render(original.clone(), &layers, &mode.edit(), 0)
                .unwrap()
                .image;
            assert_eq!(out.dimensions(), (405, 901));
            let png =
                cap_gpui_kernels::codec::encode_png_rgba(&out, out.width(), out.height()).unwrap();
            let reference = model::render(original, &layers, &edit, 0).unwrap().image;
            let transposed = RgbaImage::from_fn(405, 901, |x, y| *reference.get_pixel(y, x));
            assert_eq!(
                png,
                cap_gpui_kernels::codec::encode_png_rgba(&transposed, 405, 901).unwrap()
            );
            let image = Arc::downgrade(image);
            editor.cancel_crop_mode(window, cx);
            assert!(image.upgrade().is_none());
            assert!(kept.upgrade().is_none());
        });
    }

    #[gpui::test]
    fn compositions_past_the_texture_limit_sample_the_kept_source(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let width = super::super::gpu_texture_limit() + 9;
        let original = RgbaImage::from_fn(width, 7, |x, y| {
            image::Rgba([(x % 251) as u8, (x / 251) as u8, y as u8 * 30, 255])
        });
        original.save(bundle.join("original.png")).unwrap();
        let cx = cx.add_empty_window();
        let editor =
            cx.update(|window, cx| cx.new(|cx| ScreenshotEditorWindow::new(bundle, window, cx)));
        open_crop(
            &editor,
            super::super::CanvasInfo {
                edit: CanvasEdit::default(),
                inset: 0,
                original: original.dimensions(),
                layer_sizes: vec![],
                transform: model::Affine::IDENTITY,
            },
            area(700., 300.),
            cx,
        );
        std::fs::remove_file(project.path().join("original.png")).unwrap();
        let factor = cx.update(|window, _| window.scale_factor());
        let mut sizes = Vec::new();
        for (viewport, rotate) in [
            (None, false),
            (Some(area(1400., 300.)), false),
            (Some(area(350., 300.)), false),
            (None, true),
        ] {
            if let Some(viewport) = viewport {
                resize_crop(&editor, viewport, cx);
            }
            if rotate {
                editor.update_in(cx, |editor, window, cx| {
                    editor.rotate_crop(false, window, cx)
                });
                cx.run_until_parked();
            }
            editor.read_with(cx, |editor, _| {
                let mode = editor.canvas.crop.as_ref().unwrap();
                let Some(CropSource::Sampled(pixels)) = mode.source.as_ref() else {
                    panic!("an oversized composition is sampled on the CPU");
                };
                assert_eq!(pixels.size, original.dimensions());
                let request = mode.requested.unwrap();
                let preview = mode
                    .view()
                    .unwrap()
                    .preview_size(original.dimensions(), factor);
                assert_eq!(request.size, preview);
                assert!(request.size.0 < original.width());
                assert_eq!(
                    mode.image.as_ref().unwrap().as_bytes(0),
                    request.render(&sampled(&original)).unwrap().as_bytes(0)
                );
                sizes.push(request.size);
            });
        }
        assert!(sizes[1].0 > sizes[0].0 && sizes[2].0 < sizes[0].0);
        editor.update_in(cx, |editor, window, cx| {
            let Some(CropSource::Sampled(pixels)) =
                editor.canvas.crop.as_ref().unwrap().source.as_ref()
            else {
                unreachable!()
            };
            let kept = Arc::downgrade(&pixels.rgba);
            editor.cancel_crop_mode(window, cx);
            assert!(kept.upgrade().is_none());
        });
    }

    #[gpui::test]
    fn renderer_pixels_are_sampled_at_the_drawn_size_without_a_decode(
        cx: &mut gpui::TestAppContext,
    ) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let original = RgbaImage::from_fn(1025, 513, |x, y| {
            let ink = if x % 5 == 1 || y % 11 == 2 { 0 } else { 255 };
            image::Rgba([ink, x as u8, y as u8, 255])
        });
        let renderer = Arc::new(original.as_raw().clone());
        let cx = cx.add_empty_window();
        let editor =
            cx.update(|window, cx| cx.new(|cx| ScreenshotEditorWindow::new(bundle, window, cx)));
        editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(super::super::CanvasInfo {
                edit: CanvasEdit::default(),
                inset: 0,
                original: original.dimensions(),
                layer_sizes: vec![],
                transform: model::Affine::IDENTITY,
            });
            editor.image_size = Some(original.dimensions());
            editor.canvas.renderer_pixels =
                (editor.canvas.renderer_generation, Arc::downgrade(&renderer));
            editor.enter_crop_mode(window, cx);
            let mode = editor.canvas.crop.as_ref().unwrap();
            assert!(mode.image_task.is_none());
            let Some(CropSource::Sampled(pixels)) = mode.source.as_ref() else {
                panic!("complete renderer pixels are used as they are");
            };
            assert!(Arc::ptr_eq(&pixels.rgba, &renderer));
            assert_eq!(mode.backdrop, Some(backdrop_color(&original)));

            for (change, expected) in [
                (
                    CanvasEdit {
                        auto_balance: true,
                        ..CanvasEdit::default()
                    },
                    false,
                ),
                (
                    CanvasEdit {
                        resize: Some((512, 256)),
                        ..CanvasEdit::default()
                    },
                    false,
                ),
                (
                    CanvasEdit {
                        crop: Some(IRect::new(0, 0, 1024, 513)),
                        ..CanvasEdit::default()
                    },
                    false,
                ),
                (
                    CanvasEdit {
                        flip_horizontal: true,
                        ..CanvasEdit::default()
                    },
                    true,
                ),
            ] {
                editor.canvas.info.as_mut().unwrap().edit = change.clone();
                editor.canvas.crop.as_mut().unwrap().start = change;
                assert_eq!(editor.crop_renderer_pixels().is_some(), expected);
            }
            editor.canvas.info.as_mut().unwrap().edit = CanvasEdit::default();
            editor.canvas.crop.as_mut().unwrap().start = CanvasEdit::default();
            editor.canvas.info.as_mut().unwrap().edit.flip_horizontal = true;
            assert!(editor.crop_renderer_pixels().is_none());
            editor.canvas.info.as_mut().unwrap().edit.flip_horizontal = false;
            editor.canvas.info.as_mut().unwrap().inset = 1;
            assert!(editor.crop_renderer_pixels().is_none());
            editor.canvas.info.as_mut().unwrap().inset = 0;
            editor.image_size = Some((512, 256));
            assert!(editor.crop_renderer_pixels().is_none());
            editor.image_size = Some(original.dimensions());
            editor.canvas.renderer_generation += 1;
            assert!(editor.crop_renderer_pixels().is_none());
            editor.canvas.renderer_pixels =
                (editor.canvas.renderer_generation, Arc::downgrade(&renderer));
            assert!(editor.crop_renderer_pixels().is_some());
        });
        resize_crop(&editor, area(500., 350.), cx);
        let factor = cx.update(|window, _| window.scale_factor());
        let mut drawn = Vec::new();
        for (width, turns, flip) in [
            (499.5, 0, false),
            (400., 1, true),
            (1200., 0, false),
            (500., 2, false),
        ] {
            editor.update_in(cx, |editor, window, cx| {
                let mode = editor.canvas.crop.as_mut().unwrap();
                mode.area.set(Some(area(width, 350.)));
                mode.quarter_turns = turns;
                if turns % 2 != mode.displayed_turns % 2 {
                    assert!(matches!(mode.preview_fit(), gpui::ObjectFit::Contain));
                }
                mode.flip_horizontal = flip;
                mode.rect = IRect::of_size(mode.oriented_size());
                editor.reorient_crop_image(window, cx);
            });
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                let mode = editor.canvas.crop.as_ref().unwrap();
                assert!(matches!(mode.preview_fit(), gpui::ObjectFit::Fill));
                let request = mode.requested.unwrap();
                assert_eq!(
                    request.size,
                    mode.view()
                        .unwrap()
                        .preview_size(original.dimensions(), factor)
                );
                assert_eq!(
                    mode.image.as_ref().unwrap().as_bytes(0),
                    request.render(&sampled(&original)).unwrap().as_bytes(0)
                );
                assert_eq!(Arc::strong_count(&renderer), 2);
                drawn.push(request.size);
            });
        }
        assert!(drawn[2].0 > drawn[0].0);
        let kept = Arc::downgrade(&renderer);
        drop(renderer);
        resize_crop(&editor, area(600., 600.), cx);
        editor.update_in(cx, |editor, window, cx| {
            let mode = editor.canvas.crop.as_ref().unwrap();
            let request = mode.requested.unwrap();
            assert!(!drawn.contains(&request.size));
            assert_eq!(
                request.size,
                mode.view()
                    .unwrap()
                    .preview_size(original.dimensions(), factor)
            );
            assert_eq!(
                mode.image.as_ref().unwrap().as_bytes(0),
                request.render(&sampled(&original)).unwrap().as_bytes(0)
            );
            editor.cancel_crop_mode(window, cx);
        });
        assert!(kept.upgrade().is_none());
    }

    #[gpui::test]
    fn reopened_layered_previews_sample_only_lossless_renderer_edits(
        cx: &mut gpui::TestAppContext,
    ) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let original = RgbaImage::from_fn(101, 53, |x, y| {
            image::Rgba([x as u8, (x * y) as u8, y as u8, 255])
        });
        let layer = RgbaImage::from_pixel(31, 17, image::Rgba([25, 50, 75, 128]));
        let layers = [(layer, -6, 7)];
        let composed = model::render(original.clone(), &layers, &CanvasEdit::default(), 0)
            .unwrap()
            .image;
        let size = composed.dimensions();
        let cx = cx.add_empty_window();
        let editor =
            cx.update(|window, cx| cx.new(|cx| ScreenshotEditorWindow::new(bundle, window, cx)));
        editor.update_in(cx, |editor, window, cx| {
            for turns in 0..4 {
                let (w, h) = model::turned_size(size, turns);
                for (flip_horizontal, flip_vertical) in
                    [(false, false), (true, false), (false, true), (true, true)]
                {
                    let edit = CanvasEdit {
                        layers: vec![model::CanvasLayer {
                            file: "layer.png".into(),
                            x: -6,
                            y: 7,
                        }],
                        quarter_turns: turns,
                        flip_horizontal,
                        flip_vertical,
                        crop: Some(IRect::new(-3, -7, w + 9, h + 8)),
                        ..CanvasEdit::default()
                    };
                    let out = model::render(original.clone(), &layers, &edit, 4).unwrap();
                    editor.image_size = Some(out.image.dimensions());
                    editor.canvas.info = Some(super::super::CanvasInfo {
                        edit,
                        inset: 4,
                        original: original.dimensions(),
                        layer_sizes: vec![(31, 17)],
                        transform: out.transform,
                    });
                    let rgba = Arc::new(out.image.into_raw());
                    editor.canvas.renderer_pixels =
                        (editor.canvas.renderer_generation, Arc::downgrade(&rgba));
                    editor.enter_crop_mode(window, cx);
                    assert!(matches!(
                        editor.canvas.crop.as_ref().unwrap().source,
                        Some(CropSource::Sampled(ref pixels)) if Arc::ptr_eq(&pixels.rgba, &rgba)
                    ));
                    let source = editor.crop_renderer_pixels().unwrap();
                    assert_eq!(source.backdrop(), backdrop_color(&composed));
                    for target in [size, (79, 39), (52, 26), (1, 1)] {
                        assert_eq!(
                            source.sample(target),
                            cap_gpui_kernels::screenshot::crop_preview(&composed, size, target)
                        );
                    }
                    let info = editor.canvas.info.as_mut().unwrap();
                    info.edit.crop.as_mut().unwrap().x = 1;
                    editor.canvas.crop.as_mut().unwrap().start = info.edit.clone();
                    assert!(editor.crop_renderer_pixels().is_none());
                    editor.cancel_crop_mode(window, cx);
                }
            }
        });
    }

    #[test]
    fn percent_sizes_read_against_the_crop() {
        assert_eq!(percent_of(300, 600), "50");
        assert_eq!(percent_of(600, 600), "100");
        assert_eq!(percent_of(200, 600), "33.3");
        assert_eq!(percent_of(5, 0), "100");
    }

    #[test]
    fn the_backdrop_takes_the_image_edge_colour() {
        let mut image = RgbaImage::from_pixel(40, 20, image::Rgba([243, 241, 235, 255]));
        image.put_pixel(20, 10, image::Rgba([0, 0, 0, 255]));
        let rgba = gpui::Rgba::from(backdrop_color(&image));
        let byte = |value: f32| (value * 255.).round() as i32;
        assert!((byte(rgba.r) - 243).abs() <= 1 && (byte(rgba.b) - 235).abs() <= 1);
        let clear = RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 0]));
        let rgba = gpui::Rgba::from(backdrop_color(&clear));
        assert_eq!(byte(rgba.r), 0x11);
    }

    #[test]
    fn handles_draw_an_l_at_corners_and_a_bar_on_edges() {
        let top_left = handle_glyph(Handle::new(true, true, false, false));
        assert_eq!(top_left.len(), 2);
        assert_eq!(top_left[0], (-1.5, -1.5, 15., 3.));
        assert_eq!(top_left[1], (-1.5, -1.5, 3., 15.));
        let bottom_right = handle_glyph(Handle::new(false, false, true, true));
        assert_eq!(bottom_right[0], (-13.5, -1.5, 15., 3.));
        assert_eq!(bottom_right[1], (-1.5, -13.5, 3., 15.));
        assert_eq!(handle_glyph(Handle::new(false, true, false, false)), vec![(-8., -1.5, 16., 3.)]);
    }

    #[test]
    fn the_view_fits_the_image_and_an_expanded_crop() {
        let area = Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(1112.), px(612.)));
        let view = fit_view(area, (600, 300), IRect::of_size((600, 300)));
        assert!((view.scale - 1.).abs() < 1e-4, "{view:?}");
        let (x, y) = view.to_screen(300., 150.);
        assert!((x - 556.).abs() < 0.01 && (y - 306.).abs() < 0.01);

        let wide = fit_view(area, (1200, 300), IRect::new(0, 0, 1300, 300));
        assert!(wide.scale < view.scale);

        let reference = Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(990.), px(399.)));
        let fitted = fit_view(reference, (600, 300), IRect::of_size((600, 300)));
        assert!((fitted.scale - 0.87).abs() < 0.005, "{fitted:?}");
    }

    struct CropShell(gpui::Entity<ScreenshotEditorWindow>);

    impl gpui::Render for CropShell {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn original_crop_ratio_uses_oriented_size_after_rotation(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(move |window, cx| {
            CropShell(cx.new(|cx| ScreenshotEditorWindow::new(bundle.clone(), window, cx)))
        });
        let editor = shell.read_with(cx, |shell, _| shell.0.clone());

        editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(super::super::CanvasInfo {
                edit: CanvasEdit::default(),
                inset: 0,
                original: (400, 200),
                layer_sizes: Vec::new(),
                transform: model::Affine::IDENTITY,
            });
            editor.enter_crop_mode(window, cx);
            editor.rotate_crop(true, window, cx);
            assert_eq!(editor.canvas.crop.as_ref().unwrap().oriented_size(), (200, 400));

            editor.commit_crop_ratio(2, cx);
            let rect = editor.canvas.crop.as_ref().unwrap().rect();
            assert_eq!((rect.width, rect.height), (200, 400));

            let width_input = editor
                .canvas
                .crop
                .as_ref()
                .unwrap()
                .fields
                .iter()
                .find(|(field, _)| *field == SizeField::CropWidth)
                .map(|(_, input)| input.clone())
                .unwrap();
            width_input.update(cx, |input, cx| input.set_text("100", cx));
            editor.commit_size_field(SizeField::CropWidth, cx);
            let rect = editor.canvas.crop.as_ref().unwrap().rect();
            assert_eq!((rect.width, rect.height), (100, 200));

            let mode = editor.canvas.crop.as_mut().unwrap();
            mode.set_rect(IRect::new(0, 0, 200, 400));
            mode.area.set(Some(Bounds::new(
                gpui::point(px(0.), px(0.)),
                gpui::size(px(1000.), px(800.)),
            )));
            editor.begin_crop_drag(
                Some(Handle::new(false, false, true, true)),
                &MouseDownEvent {
                    button: MouseButton::Left,
                    position: gpui::point(px(600.), px(600.)),
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                },
                cx,
            );
            editor.crop_drag_move(
                &MouseMoveEvent {
                    position: gpui::point(px(550.), px(500.)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                },
                cx,
            );
            let rect = editor.canvas.crop.as_ref().unwrap().rect();
            assert!(
                rect.height > rect.width
                    && (f64::from(rect.height) / f64::from(rect.width) - 2.).abs() < 0.05,
                "{rect:?}"
            );

            editor.cancel_crop_mode(window, cx);
        });
        drop(project);
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn crop_fill_lists_no_custom_colour_without_a_colour_panel(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(move |window, cx| {
            CropShell(cx.new(|cx| ScreenshotEditorWindow::new(bundle.clone(), window, cx)))
        });
        let editor = shell.read_with(cx, |shell, _| shell.0.clone());
        editor.update_in(cx, |editor, window, cx| {
            editor.canvas.info = Some(super::super::CanvasInfo {
                edit: CanvasEdit::default(),
                inset: 0,
                original: (400, 200),
                layer_sizes: Vec::new(),
                transform: model::Affine::IDENTITY,
            });
            editor.enter_crop_mode(window, cx);
            let items = editor.crop_fill_menu_items();
            assert_eq!(items.len(), CanvasFill::MENU.len());
            let custom = tr::screenshot_canvas::fill::custom();
            assert!(items.iter().all(|item| item.label.as_ref() != custom));
        });
    }
}
