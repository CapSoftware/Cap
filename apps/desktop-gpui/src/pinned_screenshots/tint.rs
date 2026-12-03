//! The pin's buttons and handle are a light material that takes a faint tint
//! from the image around it. The pin's image never changes, so the tint is
//! read from a small averaged copy of it instead of blurring live pixels.

use std::path::Path;

/// Longest side, in pixels, of the averaged copy the tint is read from.
const SAMPLE_SIDE: u32 = 128;
/// Half the side, in points, of the square averaged around each control.
pub const AREA_HALF: f32 = 20.;
/// The fill over a light, neutral image (sRGB, 0 to 255).
pub const BASE: [f32; 3] = [223., 225., 230.];
/// The average under a control that leaves its fill at [`BASE`].
const NEUTRAL: [f32; 3] = [247.5, 246.4, 243.2];
/// How the fill shifts with the average's difference from [`NEUTRAL`]: a
/// slight darkening with the image plus a reduced, hue-turned share of its
/// colour, fitted to the reference over a neutral and a blue image and
/// calibrated against Cap's own capture of the same image.
const SHIFT: [[f32; 3]; 3] = [
    [0.1305, 0.1157, -0.1678],
    [-0.1678, 0.1305, 0.1157],
    [0.1157, -0.1678, 0.1305],
];
/// The largest shift the tint makes (Euclidean distance, 0 to 255), the size
/// of the strongest one measured on the reference.
const MAX_SHIFT: f32 = 13.;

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
            return NEUTRAL;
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

/// The fill for a control over an image whose average around it is `mean`,
/// or [`BASE`] while the image is still being read.
pub fn fill(mean: Option<[f32; 3]>) -> [f32; 3] {
    let Some(mean) = mean else {
        return BASE;
    };
    let difference = [
        mean[0] - NEUTRAL[0],
        mean[1] - NEUTRAL[1],
        mean[2] - NEUTRAL[2],
    ];
    let mut shift = SHIFT.map(|row| {
        row[0] * difference[0] + row[1] * difference[1] + row[2] * difference[2]
    });
    let length = shift.iter().map(|value| value * value).sum::<f32>().sqrt();
    if length > MAX_SHIFT {
        for value in &mut shift {
            *value *= MAX_SHIFT / length;
        }
    }
    [
        (BASE[0] + shift[0]).clamp(0., 255.),
        (BASE[1] + shift[1]).clamp(0., 255.),
        (BASE[2] + shift[2]).clamp(0., 255.),
    ]
}

pub fn rgba(fill: [f32; 3]) -> gpui::Rgba {
    gpui::Rgba {
        r: fill[0] / 255.,
        g: fill[1] / 255.,
        b: fill[2] / 255.,
        a: 1.,
    }
}
