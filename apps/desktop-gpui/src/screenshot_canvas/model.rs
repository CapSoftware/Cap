//! The screenshot canvas: what the editor does to the source pixels before
//! the styled render sees them. Combined images, quarter turns, flips, a crop
//! that may reach past the image (the new area takes a fill colour), a resize,
//! and the background tool's inset.
//!
//! Everything lives in `canvas-edit.json` beside `original.png`, so
//! `original.png` itself is never rewritten and a bundle without the file
//! opens exactly as before. Pure functions only; the window code is in the
//! sibling modules.

use std::path::{Path, PathBuf};

use image::{Rgba, RgbaImage, imageops};
use serde::{Deserialize, Serialize};

pub const SIDECAR_FILE: &str = "canvas-edit.json";
pub const MAX_CANVAS: u32 = 16_384;
const SIDECAR_VERSION: u32 = 1;


#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IRect {
    pub x: i64,
    pub y: i64,
    pub width: u32,
    pub height: u32,
}

impl IRect {
    pub const fn new(x: i64, y: i64, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn of_size(size: (u32, u32)) -> Self {
        Self::new(0, 0, size.0, size.1)
    }

    pub fn right(&self) -> i64 {
        self.x + i64::from(self.width)
    }

    pub fn bottom(&self) -> i64 {
        self.y + i64::from(self.height)
    }

    pub fn union(&self, other: &Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(x, y, (right - x) as u32, (bottom - y) as u32)
    }

    pub fn expands(&self, size: (u32, u32)) -> bool {
        self.x < 0 || self.y < 0 || self.right() > i64::from(size.0) || self.bottom() > i64::from(size.1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl Affine {
    pub const IDENTITY: Self = Self {
        a: 1.,
        b: 0.,
        c: 0.,
        d: 1.,
        tx: 0.,
        ty: 0.,
    };

    pub fn translate(x: f64, y: f64) -> Self {
        Self {
            tx: x,
            ty: y,
            ..Self::IDENTITY
        }
    }

    pub fn scale(x: f64, y: f64) -> Self {
        Self {
            a: x,
            d: y,
            ..Self::IDENTITY
        }
    }

    pub fn apply(&self, point: (f64, f64)) -> (f64, f64) {
        (
            self.a * point.0 + self.c * point.1 + self.tx,
            self.b * point.0 + self.d * point.1 + self.ty,
        )
    }

    pub fn after(&self, first: &Self) -> Self {
        Self {
            a: self.a * first.a + self.c * first.b,
            b: self.b * first.a + self.d * first.b,
            c: self.a * first.c + self.c * first.d,
            d: self.b * first.c + self.d * first.d,
            tx: self.a * first.tx + self.c * first.ty + self.tx,
            ty: self.b * first.tx + self.d * first.ty + self.ty,
        }
    }

    pub fn inverse(&self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < f64::EPSILON {
            return None;
        }
        let a = self.d / det;
        let b = -self.b / det;
        let c = -self.c / det;
        let d = self.a / det;
        Some(Self {
            a,
            b,
            c,
            d,
            tx: -(a * self.tx + c * self.ty),
            ty: -(b * self.tx + d * self.ty),
        })
    }
}

pub fn turned_size(size: (u32, u32), quarter_turns: u8) -> (u32, u32) {
    if quarter_turns % 2 == 1 {
        (size.1, size.0)
    } else {
        size
    }
}

pub fn orient_affine(size: (u32, u32), quarter_turns: u8, flip_h: bool, flip_v: bool) -> Affine {
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let turn = match quarter_turns % 4 {
        1 => Affine {
            a: 0.,
            b: 1.,
            c: -1.,
            d: 0.,
            tx: h,
            ty: 0.,
        },
        2 => Affine {
            a: -1.,
            b: 0.,
            c: 0.,
            d: -1.,
            tx: w,
            ty: h,
        },
        3 => Affine {
            a: 0.,
            b: -1.,
            c: 1.,
            d: 0.,
            tx: 0.,
            ty: w,
        },
        _ => Affine::IDENTITY,
    };
    let (tw, th) = turned_size(size, quarter_turns);
    let mut flip = Affine::IDENTITY;
    if flip_h {
        flip = Affine {
            a: -1.,
            tx: f64::from(tw),
            ..Affine::IDENTITY
        }
        .after(&flip);
    }
    if flip_v {
        flip = Affine {
            d: -1.,
            ty: f64::from(th),
            ..Affine::IDENTITY
        }
        .after(&flip);
    }
    flip.after(&turn)
}


#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasLayer {
    pub file: String,
    pub x: i64,
    pub y: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum CanvasFill {
    #[default]
    Transparent,
    Auto,
    White,
    Gray,
    Black,
    Custom {
        rgba: [u8; 4],
    },
}

impl CanvasFill {
    pub const MENU: [CanvasFill; 5] = [
        CanvasFill::Transparent,
        CanvasFill::Auto,
        CanvasFill::White,
        CanvasFill::Gray,
        CanvasFill::Black,
    ];

    pub fn resolve(self, image: &RgbaImage) -> Rgba<u8> {
        match self {
            Self::Transparent => Rgba([0, 0, 0, 0]),
            Self::Auto => edge_color(image),
            Self::White => Rgba([255, 255, 255, 255]),
            Self::Gray => Rgba([128, 128, 128, 255]),
            Self::Black => Rgba([0, 0, 0, 255]),
            Self::Custom { rgba } => Rgba(rgba),
        }
    }

    pub fn swatch(self) -> Option<[u8; 4]> {
        match self {
            Self::Transparent | Self::Auto => None,
            other => Some(other.resolve(&RgbaImage::new(1, 1)).0),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CanvasEdit {
    pub version: u32,
    pub layers: Vec<CanvasLayer>,
    pub quarter_turns: u8,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    pub crop: Option<IRect>,
    pub fill: CanvasFill,
    pub resize: Option<(u32, u32)>,
    pub auto_balance: bool,
    /// A flattened image in the bundle that stands in for `original.png`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

impl CanvasEdit {
    pub fn is_identity(&self) -> bool {
        self.layers.is_empty()
            && self.quarter_turns % 4 == 0
            && !self.flip_horizontal
            && !self.flip_vertical
            && self.crop.is_none()
            && self.resize.is_none()
            && !self.auto_balance
            && self.base.is_none()
    }

    pub fn without_geometry(&self) -> Self {
        Self {
            layers: self.layers.clone(),
            auto_balance: self.auto_balance,
            base: self.base.clone(),
            ..Self::default()
        }
    }

    pub fn path(bundle: &Path) -> PathBuf {
        bundle.join(SIDECAR_FILE)
    }

    /// Missing or unreadable means identity: never fail to open a screenshot
    /// because of this file.
    pub fn load(bundle: &Path) -> Self {
        std::fs::read(Self::path(bundle))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self, bundle: &Path) -> std::io::Result<()> {
        let path = Self::path(bundle);
        if self.is_identity() {
            return match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        }
        let mut edit = self.clone();
        edit.version = SIDECAR_VERSION;
        let json = serde_json::to_vec_pretty(&edit).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(tmp, path)
    }

    /// Drop values a hand-edited or future file could carry that the pipeline
    /// must not be fed: layer paths outside the bundle, empty or oversized
    /// rects.
    fn sanitized(mut self) -> Self {
        self.quarter_turns %= 4;
        self.layers.retain(|layer| is_bundle_file_name(&layer.file));
        self.crop = self.crop.filter(|crop| {
            crop.width > 0 && crop.height > 0 && crop.width <= MAX_CANVAS && crop.height <= MAX_CANVAS
        });
        self.resize = self
            .resize
            .filter(|(w, h)| *w > 0 && *h > 0 && *w <= MAX_CANVAS && *h <= MAX_CANVAS);
        self
    }
}

pub fn is_bundle_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.starts_with('.')
}


pub fn composed_bounds(original: (u32, u32), layers: &[((u32, u32), i64, i64)]) -> IRect {
    layers.iter().fold(IRect::of_size(original), |bounds, (size, x, y)| {
        bounds.union(&IRect::new(*x, *y, size.0, size.1))
    })
}

pub struct CanvasOutput {
    pub image: RgbaImage,
    pub transform: Affine,
}

pub fn plan(original: (u32, u32), layers: &[((u32, u32), i64, i64)], edit: &CanvasEdit, inset: u32) -> ((u32, u32), Affine) {
    let bounds = composed_bounds(original, layers);
    let mut transform = Affine::translate(-bounds.x as f64, -bounds.y as f64);
    let composed = (bounds.width, bounds.height);
    transform = orient_affine(
        composed,
        edit.quarter_turns,
        edit.flip_horizontal,
        edit.flip_vertical,
    )
    .after(&transform);
    let mut size = turned_size(composed, edit.quarter_turns);
    if let Some(crop) = edit.crop {
        transform = Affine::translate(-crop.x as f64, -crop.y as f64).after(&transform);
        size = (crop.width, crop.height);
    }
    if let Some((w, h)) = edit.resize
        && (w, h) != size
    {
        transform = Affine::scale(
            f64::from(w) / f64::from(size.0.max(1)),
            f64::from(h) / f64::from(size.1.max(1)),
        )
        .after(&transform);
        size = (w, h);
    }
    if inset > 0 {
        transform = Affine::translate(f64::from(inset), f64::from(inset)).after(&transform);
        size = (size.0 + inset * 2, size.1 + inset * 2);
    }
    (size, transform)
}

fn crop_before_orientation(edit: &CanvasEdit, composed: (u32, u32)) -> Option<IRect> {
    let mut crop = edit.crop?;
    let mut size = turned_size(composed, edit.quarter_turns);
    // An expansion can sample the full, oriented border to pick its fill colour.
    if crop.width == 0
        || crop.height == 0
        || crop.x < 0
        || crop.y < 0
        || crop.x > i64::from(size.0) - i64::from(crop.width)
        || crop.y > i64::from(size.1) - i64::from(crop.height)
    {
        return None;
    }
    if edit.flip_vertical {
        crop = flip_rect(crop, size, false);
    }
    if edit.flip_horizontal {
        crop = flip_rect(crop, size, true);
    }
    for _ in 0..edit.quarter_turns % 4 {
        crop = turn_rect(crop, size, false);
        size = (size.1, size.0);
    }
    Some(crop)
}

pub fn render(
    original: RgbaImage,
    layers: &[(RgbaImage, i64, i64)],
    edit: &CanvasEdit,
    inset: u32,
) -> Result<CanvasOutput, String> {
    let layer_sizes: Vec<((u32, u32), i64, i64)> = layers
        .iter()
        .map(|(image, x, y)| (image.dimensions(), *x, *y))
        .collect();
    let (planned, _) = plan(original.dimensions(), &layer_sizes, edit, inset);
    if planned.0 > MAX_CANVAS || planned.1 > MAX_CANVAS {
        return Err(format!(
            "The edited screenshot would be {}x{}, over the {MAX_CANVAS} px limit",
            planned.0, planned.1
        ));
    }

    let full_bounds = composed_bounds(original.dimensions(), &layer_sizes);
    let mut transform = Affine::translate(-full_bounds.x as f64, -full_bounds.y as f64);
    let composed = (full_bounds.width, full_bounds.height);
    let source_crop = crop_before_orientation(edit, composed);
    let bounds = match source_crop {
        Some(rect) => IRect::new(
            full_bounds.x + rect.x,
            full_bounds.y + rect.y,
            rect.width,
            rect.height,
        ),
        None => full_bounds,
    };
    let mut image = if layers.is_empty() && source_crop.is_none() {
        original
    } else {
        let mut canvas = RgbaImage::new(bounds.width, bounds.height);
        imageops::replace(&mut canvas, &original, -bounds.x, -bounds.y);
        drop(original);
        for (layer, x, y) in layers {
            imageops::overlay(&mut canvas, layer, x - bounds.x, y - bounds.y);
        }
        canvas
    };

    image = match edit.quarter_turns % 4 {
        1 => imageops::rotate90(&image),
        2 => imageops::rotate180(&image),
        3 => imageops::rotate270(&image),
        _ => image,
    };
    if edit.flip_horizontal {
        imageops::flip_horizontal_in_place(&mut image);
    }
    if edit.flip_vertical {
        imageops::flip_vertical_in_place(&mut image);
    }
    transform = orient_affine(
        composed,
        edit.quarter_turns,
        edit.flip_horizontal,
        edit.flip_vertical,
    )
    .after(&transform);

    if let Some(crop) = edit.crop {
        if source_crop.is_none() {
            image = crop_or_expand(&image, crop, edit.fill.resolve(&image));
        }
        transform = Affine::translate(-crop.x as f64, -crop.y as f64).after(&transform);
    }

    if let Some((w, h)) = edit.resize
        && (w, h) != image.dimensions()
    {
        let from = image.dimensions();
        image = cap_gpui_kernels::thumbnail::resize_lanczos3(&image, w, h);
        transform = Affine::scale(
            f64::from(w) / f64::from(from.0.max(1)),
            f64::from(h) / f64::from(from.1.max(1)),
        )
        .after(&transform);
    }

    if edit.auto_balance
        && let Some((balanced, offset)) = auto_balance(&image)
    {
        image = balanced;
        transform = Affine::translate(offset.0 as f64, offset.1 as f64).after(&transform);
    }

    if inset > 0 {
        let color = edge_color(&image);
        let rect = IRect::new(
            -i64::from(inset),
            -i64::from(inset),
            image.width() + inset * 2,
            image.height() + inset * 2,
        );
        image = crop_or_expand(&image, rect, color);
        transform = Affine::translate(f64::from(inset), f64::from(inset)).after(&transform);
    }

    Ok(CanvasOutput { image, transform })
}

/// `size` scaled down, keeping its aspect ratio, so neither side is over
/// `max_side`. Sizes that already fit come back unchanged.
pub fn fitted_size(size: (u32, u32), max_side: u32) -> (u32, u32) {
    let max_side = max_side.max(1);
    if size.0 <= max_side && size.1 <= max_side {
        return size;
    }
    let scale = f64::from(max_side) / f64::from(size.0.max(size.1));
    let side = |value: u32| ((f64::from(value) * scale).round() as u32).clamp(1, max_side);
    (side(size.0), side(size.1))
}

/// The canvas scaled down to fit `max_side` (the renderer's texture limit),
/// with the scale folded into its transform so annotations still land on the
/// same pixels. A canvas that fits is returned as it is.
pub fn fit_within(out: CanvasOutput, max_side: u32) -> CanvasOutput {
    let from = out.image.dimensions();
    let to = fitted_size(from, max_side);
    if to == from {
        return out;
    }
    CanvasOutput {
        image: imageops::resize(&out.image, to.0, to.1, imageops::FilterType::Triangle),
        transform: Affine::scale(
            f64::from(to.0) / f64::from(from.0.max(1)),
            f64::from(to.1) / f64::from(from.1.max(1)),
        )
        .after(&out.transform),
    }
}

pub fn crop_or_expand(image: &RgbaImage, rect: IRect, fill: Rgba<u8>) -> RgbaImage {
    let mut out = RgbaImage::from_pixel(rect.width.max(1), rect.height.max(1), fill);
    imageops::replace(&mut out, image, -rect.x, -rect.y);
    out
}

pub fn edge_color(image: &RgbaImage) -> Rgba<u8> {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return Rgba([0, 0, 0, 0]);
    }
    let mut counts: std::collections::HashMap<[u8; 4], (u32, [u32; 4])> =
        std::collections::HashMap::new();
    let mut vote = |pixel: &Rgba<u8>| {
        let key = pixel.0.map(|channel| channel >> 3);
        let entry = counts.entry(key).or_insert((0, [0; 4]));
        entry.0 += 1;
        for (sum, channel) in entry.1.iter_mut().zip(pixel.0) {
            *sum += u32::from(channel);
        }
    };
    // Sample at most about 4096 border pixels.
    let step_x = (w / 1024).max(1);
    let step_y = (h / 1024).max(1);
    for x in (0..w).step_by(step_x as usize) {
        vote(image.get_pixel(x, 0));
        vote(image.get_pixel(x, h - 1));
    }
    for y in (0..h).step_by(step_y as usize) {
        vote(image.get_pixel(0, y));
        vote(image.get_pixel(w - 1, y));
    }
    counts
        .into_values()
        .max_by_key(|(count, _)| *count)
        .map(|(count, sums)| Rgba(sums.map(|sum| (sum / count.max(1)) as u8)))
        .unwrap_or(Rgba([0, 0, 0, 0]))
}

fn differs(a: &Rgba<u8>, b: &Rgba<u8>) -> bool {
    a.0.iter()
        .zip(b.0.iter())
        .any(|(x, y)| x.abs_diff(*y) > 24)
}

pub fn content_bounds(image: &RgbaImage, background: Rgba<u8>) -> Option<IRect> {
    let (w, h) = image.dimensions();
    let (mut left, mut top, mut right, mut bottom) = (w, h, 0u32, 0u32);
    for (x, y, pixel) in image.enumerate_pixels() {
        if differs(pixel, &background) {
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + 1);
            bottom = bottom.max(y + 1);
        }
    }
    (right > left && bottom > top)
        .then(|| IRect::new(i64::from(left), i64::from(top), right - left, bottom - top))
}

pub fn auto_balance(image: &RgbaImage) -> Option<(RgbaImage, (i64, i64))> {
    let background = edge_color(image);
    let content = content_bounds(image, background)?;
    let rect = balanced_rect(image.dimensions(), content);
    if rect == IRect::of_size(image.dimensions()) {
        return None;
    }
    Some((crop_or_expand(image, rect, background), (-rect.x, -rect.y)))
}

pub fn balanced_rect(size: (u32, u32), content: IRect) -> IRect {
    let margins = [
        content.x,
        content.y,
        i64::from(size.0) - content.right(),
        i64::from(size.1) - content.bottom(),
    ];
    let margin = margins.into_iter().min().unwrap_or(0).max(0);
    IRect::new(
        content.x - margin,
        content.y - margin,
        content.width + (margin * 2) as u32,
        content.height + (margin * 2) as u32,
    )
}


#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CropRatio {
    Freeform,
    Original,
    Fixed(u32, u32),
}

impl CropRatio {
    pub const PRESETS: [(u32, u32); 6] = [(1, 1), (5, 4), (7, 5), (4, 3), (3, 2), (16, 9)];

    pub fn value(self, original: (u32, u32)) -> Option<f64> {
        match self {
            Self::Freeform => None,
            Self::Original => Some(f64::from(original.0.max(1)) / f64::from(original.1.max(1))),
            Self::Fixed(w, h) => Some(f64::from(w.max(1)) / f64::from(h.max(1))),
        }
    }
}

pub fn fit_ratio(rect: IRect, ratio: f64) -> IRect {
    if ratio <= 0. || !ratio.is_finite() {
        return rect;
    }
    let (w, h) = (f64::from(rect.width), f64::from(rect.height));
    let (nw, nh) = if w / h.max(1.) > ratio {
        (h * ratio, h)
    } else {
        (w, w / ratio)
    };
    let nw = nw.round().max(1.) as u32;
    let nh = nh.round().max(1.) as u32;
    IRect::new(
        rect.x + (i64::from(rect.width) - i64::from(nw)) / 2,
        rect.y + (i64::from(rect.height) - i64::from(nh)) / 2,
        nw,
        nh,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Handle {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Handle {
    pub const ALL: [Handle; 8] = [
        Handle::new(true, true, false, false),
        Handle::new(false, true, false, false),
        Handle::new(false, true, true, false),
        Handle::new(false, false, true, false),
        Handle::new(false, false, true, true),
        Handle::new(false, false, false, true),
        Handle::new(true, false, false, true),
        Handle::new(true, false, false, false),
    ];

    pub const fn new(left: bool, top: bool, right: bool, bottom: bool) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn is_corner(self) -> bool {
        (self.left || self.right) && (self.top || self.bottom)
    }

    pub fn anchor(self) -> (f64, f64) {
        let x = if self.left {
            0.
        } else if self.right {
            1.
        } else {
            0.5
        };
        let y = if self.top {
            0.
        } else if self.bottom {
            1.
        } else {
            0.5
        };
        (x, y)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DragRules {
    pub ratio: Option<f64>,
    pub snap_to: Option<(u32, u32)>,
    pub snap_distance: f64,
    pub max_expand: (u32, u32),
    pub image: (u32, u32),
}

const MIN_CROP: f64 = 8.;

/// `clamp` that tolerates `lo > hi` (a crop already smaller than the minimum),
/// where it keeps `hi`.
fn bounded(value: f64, lo: f64, hi: f64) -> f64 {
    value.max(lo).min(hi)
}

fn snap(value: f64, targets: &[f64], distance: f64) -> f64 {
    targets
        .iter()
        .copied()
        .filter(|target| (value - target).abs() <= distance)
        .min_by(|a, b| (value - a).abs().total_cmp(&(value - b).abs()))
        .unwrap_or(value)
}

pub fn drag_handle(start: IRect, handle: Handle, delta: (f64, f64), rules: DragRules) -> IRect {
    let (iw, ih) = (f64::from(rules.image.0), f64::from(rules.image.1));
    let min_x = -f64::from(rules.max_expand.0);
    let min_y = -f64::from(rules.max_expand.1);
    let max_x = iw + f64::from(rules.max_expand.0);
    let max_y = ih + f64::from(rules.max_expand.1);

    let mut left = start.x as f64;
    let mut top = start.y as f64;
    let mut right = start.right() as f64;
    let mut bottom = start.bottom() as f64;
    let min_w = MIN_CROP.min(f64::from(rules.image.0)).max(1.);
    let min_h = MIN_CROP.min(f64::from(rules.image.1)).max(1.);

    if handle.left {
        left = bounded(left + delta.0, min_x, right - min_w);
    }
    if handle.right {
        right = bounded(right + delta.0, left + min_w, max_x).max(left + min_w);
    }
    if handle.top {
        top = bounded(top + delta.1, min_y, bottom - min_h);
    }
    if handle.bottom {
        bottom = bounded(bottom + delta.1, top + min_h, max_y).max(top + min_h);
    }

    if let Some((sw, sh)) = rules.snap_to {
        let xs = [0., f64::from(sw)];
        let ys = [0., f64::from(sh)];
        if handle.left {
            left = snap(left, &xs, rules.snap_distance);
        }
        if handle.right {
            right = snap(right, &xs, rules.snap_distance);
        }
        if handle.top {
            top = snap(top, &ys, rules.snap_distance);
        }
        if handle.bottom {
            bottom = snap(bottom, &ys, rules.snap_distance);
        }
    }

    if let Some(ratio) = rules.ratio.filter(|ratio| *ratio > 0. && ratio.is_finite()) {
        let width = right - left;
        let height = bottom - top;
        let horizontal = handle.left || handle.right;
        let vertical = handle.top || handle.bottom;
        let drive_width = if handle.is_corner() {
            (width / ratio) <= height
        } else {
            horizontal && !vertical
        };
        let (mut new_w, mut new_h) = if drive_width {
            (width, width / ratio)
        } else {
            (height * ratio, height)
        };
        if !handle.is_corner() {
            if drive_width {
                let cy = (top + bottom) / 2.;
                let room = 2. * (cy - min_y).min(max_y - cy);
                if new_h > room {
                    new_h = room.max(MIN_CROP);
                    new_w = new_h * ratio;
                    if handle.left {
                        left = right - new_w;
                    } else {
                        right = left + new_w;
                    }
                }
            } else {
                let cx = (left + right) / 2.;
                let room = 2. * (cx - min_x).min(max_x - cx);
                if new_w > room {
                    new_w = room.max(MIN_CROP);
                    new_h = new_w / ratio;
                    if handle.top {
                        top = bottom - new_h;
                    } else {
                        bottom = top + new_h;
                    }
                }
            }
        }
        if handle.is_corner() {
            if handle.left {
                left = right - new_w;
            } else {
                right = left + new_w;
            }
            if handle.top {
                top = bottom - new_h;
            } else {
                bottom = top + new_h;
            }
        } else if drive_width {
            let cy = (top + bottom) / 2.;
            top = cy - new_h / 2.;
            bottom = cy + new_h / 2.;
        } else {
            let cx = (left + right) / 2.;
            left = cx - new_w / 2.;
            right = cx + new_w / 2.;
        }
    }

    let width = (right - left).round().max(1.) as u32;
    let height = (bottom - top).round().max(1.) as u32;
    IRect::new(left.round() as i64, top.round() as i64, width, height)
}

pub fn move_crop(start: IRect, delta: (f64, f64), rules: DragRules) -> IRect {
    let min_x = -i64::from(rules.max_expand.0);
    let min_y = -i64::from(rules.max_expand.1);
    let max_x = i64::from(rules.image.0 + rules.max_expand.0) - i64::from(start.width);
    let max_y = i64::from(rules.image.1 + rules.max_expand.1) - i64::from(start.height);
    let mut x = (start.x as f64 + delta.0).round() as i64;
    let mut y = (start.y as f64 + delta.1).round() as i64;
    if let Some((sw, sh)) = rules.snap_to {
        let d = rules.snap_distance;
        x = snap(x as f64, &[0., f64::from(sw) - f64::from(start.width)], d) as i64;
        y = snap(y as f64, &[0., f64::from(sh) - f64::from(start.height)], d) as i64;
    }
    IRect::new(
        x.clamp(min_x.min(max_x), max_x.max(min_x)),
        y.clamp(min_y.min(max_y), max_y.max(min_y)),
        start.width,
        start.height,
    )
}

pub fn turn_rect(rect: IRect, canvas: (u32, u32), clockwise: bool) -> IRect {
    let (w, h) = (i64::from(canvas.0), i64::from(canvas.1));
    if clockwise {
        IRect::new(h - rect.bottom(), rect.x, rect.height, rect.width)
    } else {
        IRect::new(rect.y, w - rect.right(), rect.height, rect.width)
    }
}

pub fn flip_rect(rect: IRect, canvas: (u32, u32), horizontal: bool) -> IRect {
    if horizontal {
        IRect::new(i64::from(canvas.0) - rect.right(), rect.y, rect.width, rect.height)
    } else {
        IRect::new(rect.x, i64::from(canvas.1) - rect.bottom(), rect.width, rect.height)
    }
}

pub fn locked_size(from: (u32, u32), width: Option<u32>, height: Option<u32>) -> (u32, u32) {
    let aspect = f64::from(from.0.max(1)) / f64::from(from.1.max(1));
    match (width, height) {
        (Some(w), _) => (w.clamp(1, MAX_CANVAS), ((f64::from(w) / aspect).round() as u32).clamp(1, MAX_CANVAS)),
        (None, Some(h)) => (((f64::from(h) * aspect).round() as u32).clamp(1, MAX_CANVAS), h.clamp(1, MAX_CANVAS)),
        (None, None) => from,
    }
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

impl Side {
    pub const ALL: [Side; 4] = [Side::Top, Side::Bottom, Side::Left, Side::Right];
}

pub const COMBINE_GAP: i64 = 0;

/// The side, in layer (pre-rotation) space, that shows as `side` once the
/// edit's turns and flips apply.
pub fn unoriented_side(side: Side, quarter_turns: u8, flip_h: bool, flip_v: bool) -> Side {
    let Some(back) = orient_affine((1, 1), quarter_turns, flip_h, flip_v).inverse() else {
        return side;
    };
    let (dx, dy) = match side {
        Side::Top => (0., -1.),
        Side::Bottom => (0., 1.),
        Side::Left => (-1., 0.),
        Side::Right => (1., 0.),
    };
    let x = back.a * dx + back.c * dy;
    let y = back.b * dx + back.d * dy;
    if x.abs() > y.abs() {
        if x > 0. { Side::Right } else { Side::Left }
    } else if y > 0. {
        Side::Bottom
    } else {
        Side::Top
    }
}

pub fn place_beside(bounds: IRect, size: (u32, u32), side: Side) -> (i64, i64) {
    let (w, h) = (i64::from(size.0), i64::from(size.1));
    let centre_x = bounds.x + (i64::from(bounds.width) - w) / 2;
    let centre_y = bounds.y + (i64::from(bounds.height) - h) / 2;
    match side {
        Side::Bottom => (centre_x, bounds.bottom() + COMBINE_GAP),
        Side::Top => (centre_x, bounds.y - h - COMBINE_GAP),
        Side::Right => (bounds.right() + COMBINE_GAP, centre_y),
        Side::Left => (bounds.x - w - COMBINE_GAP, centre_y),
    }
}

pub fn move_last_layer(
    original: (u32, u32),
    layer_sizes: &[(u32, u32)],
    edit: &mut CanvasEdit,
    side: Side,
) -> bool {
    let count = edit.layers.len().min(layer_sizes.len());
    if count == 0 {
        return false;
    }
    let others: Vec<((u32, u32), i64, i64)> = edit.layers[..count - 1]
        .iter()
        .zip(layer_sizes)
        .map(|(layer, size)| (*size, layer.x, layer.y))
        .collect();
    let bounds = composed_bounds(original, &others);
    let side = unoriented_side(side, edit.quarter_turns, edit.flip_horizontal, edit.flip_vertical);
    let (x, y) = place_beside(bounds, layer_sizes[count - 1], side);
    let last = &mut edit.layers[count - 1];
    if (last.x, last.y) == (x, y) {
        return false;
    }
    last.x = x;
    last.y = y;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_sides_map_back_through_turns_and_flips() {
        assert_eq!(unoriented_side(Side::Bottom, 0, false, false), Side::Bottom);
        assert_eq!(unoriented_side(Side::Bottom, 1, false, false), Side::Right);
        assert_eq!(unoriented_side(Side::Right, 1, false, false), Side::Top);
        assert_eq!(unoriented_side(Side::Top, 2, false, false), Side::Bottom);
        assert_eq!(unoriented_side(Side::Left, 0, true, false), Side::Right);
        assert_eq!(unoriented_side(Side::Top, 0, false, true), Side::Bottom);
        for turns in 0..4 {
            for (h, v) in [(false, false), (true, false), (false, true), (true, true)] {
                let shown = orient_affine((1, 1), turns, h, v);
                for side in Side::ALL {
                    let back = unoriented_side(side, turns, h, v);
                    let (dx, dy) = match back {
                        Side::Top => (0., -1.),
                        Side::Bottom => (0., 1.),
                        Side::Left => (-1., 0.),
                        Side::Right => (1., 0.),
                    };
                    let screen = (shown.a * dx + shown.c * dy, shown.b * dx + shown.d * dy);
                    let expected = match side {
                        Side::Top => (0., -1.),
                        Side::Bottom => (0., 1.),
                        Side::Left => (-1., 0.),
                        Side::Right => (1., 0.),
                    };
                    assert_eq!(screen, expected, "{side:?} turns {turns} flips {h} {v}");
                }
            }
        }
    }

    #[test]
    fn a_flattened_base_is_an_edit_and_old_sidecars_read_the_same() {
        let flattened = CanvasEdit {
            base: Some("flattened-1.png".into()),
            ..CanvasEdit::default()
        };
        assert!(!flattened.is_identity());
        assert_eq!(flattened.without_geometry().base, flattened.base);
        let json = serde_json::to_value(CanvasEdit::default()).unwrap();
        assert!(json.get("base").is_none(), "no base key unless flattened");
        let old: CanvasEdit = serde_json::from_str(r#"{"version":1,"quarterTurns":1}"#).unwrap();
        assert_eq!(old.base, None);
        assert_eq!(old.quarter_turns, 1);
    }

    fn solid(w: u32, h: u32, rgba: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(w, h, Rgba(rgba))
    }

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    #[test]
    fn a_default_edit_is_the_identity_and_is_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let edit = CanvasEdit::default();
        assert!(edit.is_identity());
        edit.save(dir.path()).unwrap();
        assert!(!CanvasEdit::path(dir.path()).exists());
        assert_eq!(CanvasEdit::load(dir.path()), CanvasEdit::default());
    }

    #[test]
    fn an_existing_bundle_without_the_sidecar_renders_its_original_unchanged() {
        let original = solid(30, 20, [10, 20, 30, 255]);
        let out = render(original.clone(), &[], &CanvasEdit::default(), 0).unwrap();
        assert_eq!(out.image, original);
        assert_eq!(out.transform, Affine::IDENTITY);
    }

    #[test]
    fn the_sidecar_round_trips_and_a_bad_file_opens_as_identity() {
        let dir = tempfile::tempdir().unwrap();
        let edit = CanvasEdit {
            layers: vec![CanvasLayer {
                file: "layer-1.png".into(),
                x: 0,
                y: 40,
            }],
            quarter_turns: 1,
            flip_horizontal: true,
            crop: Some(IRect::new(-10, -5, 120, 90)),
            fill: CanvasFill::Custom {
                rgba: [1, 2, 3, 255],
            },
            resize: Some((60, 45)),
            ..CanvasEdit::default()
        };
        edit.save(dir.path()).unwrap();
        let loaded = CanvasEdit::load(dir.path());
        assert_eq!(loaded.layers, edit.layers);
        assert_eq!(loaded.crop, edit.crop);
        assert_eq!(loaded.fill, edit.fill);
        assert_eq!(loaded.resize, edit.resize);
        assert_eq!(loaded.version, SIDECAR_VERSION);

        std::fs::write(CanvasEdit::path(dir.path()), b"{not json").unwrap();
        assert!(CanvasEdit::load(dir.path()).is_identity());

        CanvasEdit::default().save(dir.path()).unwrap();
        assert!(!CanvasEdit::path(dir.path()).exists());
    }

    #[test]
    fn layer_files_outside_the_bundle_are_dropped_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let json = r#"{"layers":[{"file":"../evil.png","x":0,"y":0},{"file":"/etc/x.png","x":0,"y":0},{"file":"ok.png","x":1,"y":2}],"quarterTurns":7}"#;
        std::fs::write(CanvasEdit::path(dir.path()), json).unwrap();
        let loaded = CanvasEdit::load(dir.path());
        assert_eq!(loaded.layers.len(), 1);
        assert_eq!(loaded.layers[0].file, "ok.png");
        assert_eq!(loaded.quarter_turns, 3);
    }

    #[test]
    fn dragging_a_handle_outward_expands_the_canvas_with_the_fill() {
        let image = solid(600, 300, [200, 0, 0, 255]);
        let rules = DragRules {
            ratio: None,
            snap_to: None,
            snap_distance: 0.,
            max_expand: (600, 300),
            image: (600, 300),
        };
        let start = IRect::of_size((600, 300));
        let rect = drag_handle(start, Handle::new(false, false, true, false), (100., 0.), rules);
        assert_eq!(rect, IRect::new(0, 0, 700, 300));
        assert!(rect.expands((600, 300)));

        let edit = CanvasEdit {
            crop: Some(rect),
            fill: CanvasFill::White,
            ..CanvasEdit::default()
        };
        let out = render(image, &[], &edit, 0).unwrap();
        assert_eq!(out.image.dimensions(), (700, 300));
        assert_eq!(out.image.get_pixel(10, 10).0, [200, 0, 0, 255]);
        assert_eq!(out.image.get_pixel(650, 10).0, [255, 255, 255, 255]);
    }

    #[test]
    fn expanding_left_and_up_moves_the_image_and_the_map_follows() {
        let image = solid(100, 50, [0, 0, 255, 255]);
        let edit = CanvasEdit {
            crop: Some(IRect::new(-20, -10, 120, 60)),
            ..CanvasEdit::default()
        };
        let out = render(image, &[], &edit, 0).unwrap();
        assert_eq!(out.image.dimensions(), (120, 60));
        assert_eq!(out.image.get_pixel(5, 5).0, [0, 0, 0, 0]);
        assert_eq!(out.image.get_pixel(25, 15).0, [0, 0, 255, 255]);
        assert!(close(out.transform.apply((0., 0.)), (20., 10.)));
    }

    #[test]
    fn auto_fill_uses_the_edge_colour() {
        let mut image = solid(40, 40, [240, 240, 240, 255]);
        for x in 10..30 {
            for y in 10..30 {
                image.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        assert_eq!(CanvasFill::Auto.resolve(&image).0, [240, 240, 240, 255]);
        assert_eq!(CanvasFill::Transparent.resolve(&image).0[3], 0);
    }

    #[test]
    fn rotate_and_flip_turn_the_pixels_and_the_map_agrees() {
        let mut image = solid(3, 2, [0, 0, 0, 255]);
        image.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        for turns in 0..4u8 {
            for (flip_h, flip_v) in [(false, false), (true, false), (false, true), (true, true)] {
                let edit = CanvasEdit {
                    quarter_turns: turns,
                    flip_horizontal: flip_h,
                    flip_vertical: flip_v,
                    ..CanvasEdit::default()
                };
                let out = render(image.clone(), &[], &edit, 0).unwrap();
                assert_eq!(out.image.dimensions(), turned_size((3, 2), turns));
                let (x, y) = out.transform.apply((0.5, 0.5));
                let pixel = out.image.get_pixel(x.floor() as u32, y.floor() as u32);
                assert_eq!(pixel.0, [255, 0, 0, 255], "turns {turns} flip {flip_h} {flip_v}");
            }
        }
    }

    #[test]
    fn a_full_turn_is_the_identity_map() {
        let size = (7, 3);
        let mut map = Affine::IDENTITY;
        let mut current = size;
        for _ in 0..4 {
            map = orient_affine(current, 1, false, false).after(&map);
            current = turned_size(current, 1);
        }
        assert!(close(map.apply((2., 1.)), (2., 1.)));
    }

    #[test]
    fn turning_and_flipping_a_crop_keeps_it_on_the_same_pixels() {
        let canvas = (100, 60);
        let rect = IRect::new(10, 5, 30, 20);
        let turned = turn_rect(rect, canvas, true);
        assert_eq!(turned, IRect::new(35, 10, 20, 30));
        assert_eq!(turn_rect(turned, turned_size(canvas, 1), false), rect);
        let flipped = flip_rect(rect, canvas, true);
        assert_eq!(flipped, IRect::new(60, 5, 30, 20));
        assert_eq!(flip_rect(flipped, canvas, true), rect);
        assert_eq!(flip_rect(rect, canvas, false), IRect::new(10, 35, 30, 20));
    }

    #[test]
    fn affine_inverse_and_composition_round_trip() {
        let a = Affine::scale(2., 0.5).after(&Affine::translate(3., -4.));
        let b = orient_affine((10, 20), 1, true, false);
        let both = b.after(&a);
        let p = (1.5, 7.25);
        assert!(close(both.apply(p), b.apply(a.apply(p))));
        let back = both.inverse().unwrap();
        assert!(close(back.apply(both.apply(p)), p));
    }

    #[test]
    fn ratio_maths() {
        assert_eq!(CropRatio::Freeform.value((600, 300)), None);
        assert_eq!(CropRatio::Original.value((600, 300)), Some(2.));
        assert_eq!(CropRatio::Fixed(16, 9).value((1, 1)), Some(16. / 9.));
        assert_eq!(fit_ratio(IRect::of_size((600, 300)), 1.), IRect::new(150, 0, 300, 300));
        assert_eq!(fit_ratio(IRect::of_size((300, 600)), 3. / 2.), IRect::new(0, 200, 300, 200));
        assert_eq!(
            CropRatio::PRESETS,
            [(1, 1), (5, 4), (7, 5), (4, 3), (3, 2), (16, 9)]
        );
    }

    #[test]
    fn a_ratio_holds_through_a_corner_drag() {
        let rules = DragRules {
            ratio: Some(16. / 9.),
            snap_to: None,
            snap_distance: 0.,
            max_expand: (0, 0),
            image: (1600, 900),
        };
        let start = IRect::of_size((1600, 900));
        let rect = drag_handle(start, Handle::new(false, false, true, true), (-400., -50.), rules);
        let ratio = f64::from(rect.width) / f64::from(rect.height);
        assert!((ratio - 16. / 9.).abs() < 0.01, "{rect:?}");
        assert_eq!((rect.x, rect.y), (0, 0));
    }

    #[test]
    fn edges_snap_to_the_image_and_snapping_can_be_off() {
        let mut rules = DragRules {
            ratio: None,
            snap_to: Some((600, 300)),
            snap_distance: 8.,
            max_expand: (600, 300),
            image: (600, 300),
        };
        let start = IRect::new(0, 0, 500, 300);
        let right = Handle::new(false, false, true, false);
        assert_eq!(drag_handle(start, right, (95., 0.), rules).width, 600);
        rules.snap_to = None;
        assert_eq!(drag_handle(start, right, (95., 0.), rules).width, 595);
    }

    #[test]
    fn a_crop_cannot_collapse_or_run_past_the_expansion_margin() {
        let rules = DragRules {
            ratio: None,
            snap_to: None,
            snap_distance: 0.,
            max_expand: (50, 50),
            image: (100, 100),
        };
        let start = IRect::of_size((100, 100));
        let left = Handle::new(true, false, false, false);
        assert_eq!(drag_handle(start, left, (500., 0.), rules).width, 8);
        assert_eq!(drag_handle(start, left, (-500., 0.), rules).x, -50);
        let moved = move_crop(IRect::new(0, 0, 50, 50), (1000., -1000.), rules);
        assert_eq!((moved.x, moved.y), (100, -50));
    }

    #[test]
    fn a_tiny_image_can_be_cropped_without_panicking() {
        let rules = DragRules {
            ratio: Some(1.),
            snap_to: Some((3, 2)),
            snap_distance: 8.,
            max_expand: (3, 2),
            image: (3, 2),
        };
        let start = IRect::of_size((3, 2));
        for handle in Handle::ALL {
            for delta in [(-50., -50.), (50., 50.), (1., -1.)] {
                let rect = drag_handle(start, handle, delta, rules);
                assert!(rect.width >= 1 && rect.height >= 1, "{handle:?} {delta:?} {rect:?}");
            }
        }
        let moved = move_crop(IRect::new(0, 0, 3, 2), (10., 10.), rules);
        assert!(moved.width == 3);
    }

    #[test]
    fn cropping_before_composition_matches_the_full_canvas_and_map() {
        let source = RgbaImage::from_fn(13, 9, |x, y| {
            Rgba([x as u8, y as u8, 63, (x * 19 + y * 7) as u8])
        });
        let layers = [
            (solid(7, 5, [211, 31, 63, 120]), -4, 2),
            (solid(9, 7, [0, 255, 42, 214]), 1, -3),
            (solid(3, 4, [81, 24, 70, 255]), 18, 8),
        ];
        for inputs in [&layers[..], &[]] {
            let sizes: Vec<_> = inputs
                .iter()
                .map(|(im, x, y)| (im.dimensions(), *x, *y))
                .collect();
            for turns in 0..4 {
                for flips in 0..4 {
                    let mut edit = CanvasEdit {
                        quarter_turns: turns,
                        flip_horizontal: flips & 1 != 0,
                        flip_vertical: flips & 2 != 0,
                        ..CanvasEdit::default()
                    };
                    let full = render(source.clone(), inputs, &edit, 0).unwrap().image;
                    let (w, h) = full.dimensions();
                    for crop in [
                        IRect::new(0, 0, 1, 1),
                        IRect::new(2, 1, 6, 7),
                        IRect::new(i64::from(w) - 5, i64::from(h) - 3, 5, 3),
                        IRect::new(-2, 3, w + 4, h),
                        IRect::of_size((w, h)),
                    ] {
                        edit.crop = Some(crop);
                        edit.fill = CanvasFill::Custom { rgba: [1, 2, 3, 4] };
                        let expected = crop_or_expand(&full, crop, edit.fill.resolve(&full));
                        let actual = render(source.clone(), inputs, &edit, 0).unwrap();
                        assert_eq!(actual.image, expected, "{edit:?}");
                        assert_eq!(
                            actual.transform,
                            plan(source.dimensions(), &sizes, &edit, 0).1
                        );
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "release benchmark"]
    fn benchmark_canvas_crop() {
        let source = RgbaImage::from_fn(3840, 2160, |x, y| {
            Rgba([x as u8, (y / 8) as u8, (x ^ y) as u8, 255])
        });
        let layers = [
            (solid(1920, 1080, [24, 55, 10, 192]), -480, 200),
            (solid(1920, 1080, [10, 70, 81, 255]), 2200, 600),
        ];
        for (inputs, turns) in [
            (&layers[..], 1),
            (&layers[..], 0),
            (&[][..], 1),
            (&[][..], 0),
        ] {
            let crop = IRect::new(540, 720, 960, 540);
            let mut edit = CanvasEdit {
                quarter_turns: turns,
                ..CanvasEdit::default()
            };
            let full = render(source.clone(), inputs, &edit, 0).unwrap().image;
            let expected = crop_or_expand(&full, crop, Rgba([0; 4]));
            drop(full);
            edit.crop = Some(crop);
            let mut times = [std::time::Duration::ZERO; 11];
            for elapsed in &mut times {
                let input = source.clone();
                let start = std::time::Instant::now();
                let out = render(input, inputs, &edit, 0).unwrap();
                *elapsed = start.elapsed();
                assert!(out.image == expected);
            }
            times.sort_unstable();
            eprintln!(
                "layers={} turns={turns} median={:?}",
                inputs.len(),
                times[5]
            );
        }
    }

    #[test]
    fn canvas_resize_matches_lanczos_in_both_directions() {
        let mut image = RgbaImage::from_fn(53, 37, |x, y| {
            Rgba([x as u8, y as u8, (x ^ y) as u8, (x * 7 + y * 5) as u8])
        });
        image.set_transfer_function(image::metadata::CicpTransferCharacteristics::Linear);
        for (w, h) in [(1, 1), (21, 37), (37, 79), (106, 74)] {
            let edit = CanvasEdit {
                resize: Some((w, h)),
                ..CanvasEdit::default()
            };
            let out = render(image.clone(), &[], &edit, 0).unwrap();
            let expected = imageops::resize(&image, w, h, imageops::FilterType::Lanczos3);
            assert_eq!(out.image.color_space(), expected.color_space());
            assert_eq!(out.image, expected);
            assert_eq!(out.transform, plan(image.dimensions(), &[], &edit, 0).1);
        }
    }

    #[test]
    #[ignore = "manual screenshot canvas resize benchmark"]
    fn benchmark_canvas_resize() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/main-window-expanded.png");
        let image = image::open(path).unwrap().into_rgba8();
        for (w, h) in [(600, 660), (1500, 1650)] {
            let edit = CanvasEdit {
                resize: Some((w, h)),
                ..CanvasEdit::default()
            };
            let expected = imageops::resize(&image, w, h, imageops::FilterType::Lanczos3);
            let mut samples = Vec::new();
            for _ in 0..11 {
                let input = image.clone();
                let start = std::time::Instant::now();
                let out = render(input, &[], &edit, 0).unwrap();
                samples.push(start.elapsed().as_micros());
                assert!(out.image == expected);
            }
            samples.sort_unstable();
            eprintln!("canvas {w}x{h} {} us", samples[5]);
        }
    }

    #[test]
    fn resize_scales_the_pixels_and_keeps_the_aspect_when_locked() {
        assert_eq!(locked_size((600, 300), Some(300), None), (300, 150));
        assert_eq!(locked_size((600, 300), None, Some(100)), (200, 100));
        let edit = CanvasEdit {
            resize: Some((300, 150)),
            ..CanvasEdit::default()
        };
        let out = render(solid(600, 300, [9, 9, 9, 255]), &[], &edit, 0).unwrap();
        assert_eq!(out.image.dimensions(), (300, 150));
        assert!(close(out.transform.apply((600., 300.)), (300., 150.)));
    }

    #[test]
    fn an_added_screenshot_goes_below_and_can_move_to_any_side() {
        let original = (600, 300);
        let added = (200, 100);
        let (x, y) = place_beside(IRect::of_size(original), added, Side::Bottom);
        assert_eq!((x, y), (200, 300));
        let mut edit = CanvasEdit {
            layers: vec![CanvasLayer {
                file: "layer-1.png".into(),
                x,
                y,
            }],
            ..CanvasEdit::default()
        };
        let bounds = composed_bounds(original, &[(added, x, y)]);
        assert_eq!(bounds, IRect::new(0, 0, 600, 400));

        for (side, expected) in [
            (Side::Top, (200, -100)),
            (Side::Left, (-200, 100)),
            (Side::Right, (600, 100)),
            (Side::Bottom, (200, 300)),
        ] {
            move_last_layer(original, &[added], &mut edit, side);
            assert_eq!((edit.layers[0].x, edit.layers[0].y), expected, "{side:?}");
        }
    }

    #[test]
    fn moving_an_added_screenshot_follows_the_side_shown_on_a_turned_or_flipped_canvas() {
        let original = (600, 300);
        let added = (200, 100);
        for (quarter_turns, flip_horizontal, flip_vertical, expected) in [
            (1, false, false, (-200, 100)),
            (2, false, false, (200, 300)),
            (3, false, false, (600, 100)),
            (0, false, true, (200, 300)),
        ] {
            let mut edit = CanvasEdit {
                layers: vec![CanvasLayer {
                    file: "layer-1.png".into(),
                    x: 0,
                    y: 0,
                }],
                quarter_turns,
                flip_horizontal,
                flip_vertical,
                ..CanvasEdit::default()
            };
            move_last_layer(original, &[added], &mut edit, Side::Top);
            assert_eq!(
                (edit.layers[0].x, edit.layers[0].y),
                expected,
                "turns {quarter_turns}, flip h {flip_horizontal} v {flip_vertical}"
            );
        }
    }

    #[test]
    fn combining_auto_expands_the_canvas_and_keeps_the_original_in_place() {
        let original = solid(60, 30, [255, 0, 0, 255]);
        let added = solid(20, 10, [0, 255, 0, 255]);
        let edit = CanvasEdit {
            layers: vec![CanvasLayer {
                file: "layer-1.png".into(),
                x: -20,
                y: 10,
            }],
            ..CanvasEdit::default()
        };
        let out = render(original, &[(added, -20, 10)], &edit, 0).unwrap();
        assert_eq!(out.image.dimensions(), (80, 30));
        assert_eq!(out.image.get_pixel(25, 5).0, [255, 0, 0, 255]);
        assert_eq!(out.image.get_pixel(5, 15).0, [0, 255, 0, 255]);
        assert_eq!(out.image.get_pixel(5, 2).0, [0, 0, 0, 0]);
        assert!(close(out.transform.apply((0., 0.)), (20., 0.)));
    }

    #[test]
    fn inset_pads_with_the_edge_colour_and_auto_balance_evens_the_margins() {
        let mut image = solid(100, 60, [250, 250, 250, 255]);
        for x in 10..50 {
            for y in 20..40 {
                image.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        let rect = balanced_rect((100, 60), content_bounds(&image, edge_color(&image)).unwrap());
        assert_eq!(rect, IRect::new(0, 10, 60, 40));

        let edit = CanvasEdit {
            auto_balance: true,
            ..CanvasEdit::default()
        };
        let out = render(image.clone(), &[], &edit, 8).unwrap();
        assert_eq!(out.image.dimensions(), (60 + 16, 40 + 16));
        assert_eq!(out.image.get_pixel(0, 0).0, [250, 250, 250, 255]);
        let (x, y) = out.transform.apply((10., 20.));
        assert!(close((x, y), (18., 18.)));
        assert_eq!(out.image.get_pixel(18, 18).0, [0, 0, 0, 255]);

        let (size, _) = plan((100, 60), &[], &CanvasEdit::default(), 8);
        assert_eq!(size, (116, 76));
    }

    #[test]
    fn an_oversized_edit_is_refused_instead_of_allocating() {
        let edit = CanvasEdit {
            crop: Some(IRect::new(0, 0, MAX_CANVAS, 10)),
            ..CanvasEdit::default()
        };
        assert!(render(solid(10, 10, [0; 4]), &[], &edit, 1).is_err());
    }

    #[test]
    fn a_canvas_past_the_texture_limit_is_fitted_keeping_its_aspect() {
        assert_eq!(fitted_size((4152, 11024), 8192), (3085, 8192));
        assert_eq!(fitted_size((36104, 28880), 8192), (8192, 6553));
        assert_eq!(fitted_size((3024, 1964), 8192), (3024, 1964));
        assert_eq!(fitted_size((8192, 8192), 8192), (8192, 8192));

        let image = RgbaImage::from_fn(30, 110, |_, y| Rgba([(y * 2) as u8, 0, 0, 255]));
        let out = fit_within(
            CanvasOutput {
                image,
                transform: Affine::translate(0., 10.),
            },
            64,
        );
        assert_eq!(out.image.dimensions(), (17, 64));
        let (x, y) = out.transform.apply((30., 100.));
        assert!(
            close((x, y), (17., 64.)),
            "the far corner maps onto the fitted one"
        );

        let small = solid(10, 10, [9; 4]);
        let kept = fit_within(
            CanvasOutput {
                image: small.clone(),
                transform: Affine::IDENTITY,
            },
            64,
        );
        assert_eq!(
            kept.image.as_raw(),
            small.as_raw(),
            "a canvas that fits is untouched"
        );
        assert!(close(kept.transform.apply((3., 4.)), (3., 4.)));
    }

    #[test]
    fn geometry_reset_keeps_layers_and_auto_balance() {
        let edit = CanvasEdit {
            layers: vec![CanvasLayer {
                file: "a.png".into(),
                x: 0,
                y: 1,
            }],
            quarter_turns: 2,
            crop: Some(IRect::new(0, 0, 1, 1)),
            auto_balance: true,
            ..CanvasEdit::default()
        };
        let reset = edit.without_geometry();
        assert_eq!(reset.layers, edit.layers);
        assert!(reset.auto_balance);
        assert_eq!(reset.quarter_turns, 0);
        assert_eq!(reset.crop, None);
    }
}
