//! The pin's buttons and handle are a light material that takes a faint tint
//! of the image's own hue from the image around it. The pin's image never changes, so the tint is
//! read from a small averaged copy of it instead of blurring live pixels.

use std::path::Path;

/// Longest side, in pixels, of the averaged copy the tint is read from.
const SAMPLE_SIDE: u32 = 128;
/// Half the side, in points, of the square averaged around each control.
pub const AREA_HALF: f32 = 20.;
/// The fill over a neutral image, in the reference's display space (0 to 255).
pub const BASE: [f32; 3] = [223., 224., 228.];
/// Over a saturated image the fill keeps the image's own hue: each channel
/// moves from [`CEILING`] (where the image is strong) to [`FLOOR`] (where it
/// is weakest).
const CEILING: [f32; 3] = [223., 225., 225.];
const FLOOR: [f32; 3] = [207., 208., 204.];
/// How sharply a channel falls toward [`FLOOR`] as it weakens relative to
/// the image's strongest channel.
const WEAKNESS_POWER: i32 = 4;
/// Saturation (HSV) below which the fill stays at [`BASE`], and at which it
/// reaches the full tint.
const SATURATION_NONE: f32 = 0.04;
const SATURATION_FULL: f32 = 0.2;
/// What Cap adds so its drawn colour lands on the reference's display-space
/// value after macOS colour matching.
const CALIBRATION: [f32; 3] = [0., 1., 2.];

/// Running sums of a small averaged copy of the pin's image.
pub struct Backdrop {
    width: usize,
    height: usize,
    sums: Vec<[f64; 3]>,
}

impl Backdrop {
    pub fn load(path: &Path) -> Option<Self> {
        let image = image::open(path).ok()?;
        let (width, height) = (image.width(), image.height());
        if width == 0 || height == 0 {
            return None;
        }
        let scale = (SAMPLE_SIDE as f32 / width.max(height) as f32).min(1.);
        let small = image
            .thumbnail_exact(
                ((width as f32 * scale).round() as u32).max(1),
                ((height as f32 * scale).round() as u32).max(1),
            )
            .to_rgba8();
        Some(Self::from_rgba(
            small.width() as usize,
            small.height() as usize,
            small.as_raw(),
        ))
    }

    /// `pixels` is RGBA, row by row. Transparent pixels count as white.
    pub fn from_rgba(width: usize, height: usize, pixels: &[u8]) -> Self {
        let stride = width + 1;
        let mut sums = vec![[0.; 3]; stride * (height + 1)];
        for y in 0..height {
            let mut row = [0.; 3];
            for x in 0..width {
                let pixel = &pixels[(y * width + x) * 4..][..4];
                let alpha = f64::from(pixel[3]) / 255.;
                for channel in 0..3 {
                    row[channel] += f64::from(pixel[channel]) * alpha + 255. * (1. - alpha);
                    sums[(y + 1) * stride + x + 1][channel] =
                        sums[y * stride + x + 1][channel] + row[channel];
                }
            }
        }
        Self {
            width,
            height,
            sums,
        }
    }

    /// The image's average colour in the square around `centre`, both in the
    /// pin's points, for a pin drawn at `pin` points.
    pub fn mean(&self, centre: (f32, f32), pin: (f32, f32)) -> [f32; 3] {
        let span = |middle: f32, pin: f32, pixels: usize| {
            let scale = pixels as f32 / pin.max(1.);
            let low = ((middle - AREA_HALF) * scale).floor().clamp(0., pixels as f32);
            let high = ((middle + AREA_HALF) * scale).ceil().clamp(0., pixels as f32);
            (low as usize, high as usize)
        };
        let (x0, x1) = span(centre.0, pin.0, self.width);
        let (y0, y1) = span(centre.1, pin.1, self.height);
        if x1 <= x0 || y1 <= y0 {
            return [255.; 3];
        }
        let stride = self.width + 1;
        let at = |x: usize, y: usize| self.sums[y * stride + x];
        let count = ((x1 - x0) * (y1 - y0)) as f64;
        let mut mean = [0.; 3];
        for (channel, value) in mean.iter_mut().enumerate() {
            let total = at(x1, y1)[channel] - at(x0, y1)[channel] - at(x1, y0)[channel]
                + at(x0, y0)[channel];
            *value = (total / count) as f32;
        }
        mean
    }
}

/// The fill for a control over an image whose average around it is `mean`
/// (sRGB, 0 to 255), or the neutral fill while the image is still being read.
pub fn fill(mean: Option<[f32; 3]>) -> [f32; 3] {
    let target = mean.map_or(BASE, target);
    [
        (target[0] + CALIBRATION[0]).clamp(0., 255.),
        (target[1] + CALIBRATION[1]).clamp(0., 255.),
        (target[2] + CALIBRATION[2]).clamp(0., 255.),
    ]
}

/// The reference's fill over `mean`, before calibration.
pub fn target(mean: [f32; 3]) -> [f32; 3] {
    let max = mean[0].max(mean[1]).max(mean[2]);
    let min = mean[0].min(mean[1]).min(mean[2]);
    if max <= 0. || max - min < 1e-3 {
        return BASE;
    }
    let saturation = (max - min) / max;
    let strength =
        ((saturation - SATURATION_NONE) / (SATURATION_FULL - SATURATION_NONE)).clamp(0., 1.);
    let mut fill = BASE;
    for (channel, value) in fill.iter_mut().enumerate() {
        let weakness = ((max - mean[channel]) / (max - min)).powi(WEAKNESS_POWER);
        let tinted = CEILING[channel] - (CEILING[channel] - FLOOR[channel]) * weakness;
        *value += (tinted - *value) * strength;
    }
    fill
}

/// A glyph drawn on a control: the control's fill darkened by `factor`, so
/// it carries the same faint tint.
pub fn shade(fill: [f32; 3], factor: f32) -> gpui::Rgba {
    rgba(fill.map(|value| value * factor))
}

pub fn rgba(fill: [f32; 3]) -> gpui::Rgba {
    gpui::Rgba {
        r: fill[0] / 255.,
        g: fill[1] / 255.,
        b: fill[2] / 255.,
        a: 1.,
    }
}
