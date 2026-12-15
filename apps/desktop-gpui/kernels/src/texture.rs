pub fn noise_texture_bgra(width: u32, height: u32, base_frequency: f32) -> image::RgbaImage {
    let mut rgba = image::RgbaImage::new(width.max(1), height.max(1));
    for (x, y, pixel) in rgba.enumerate_pixels_mut() {
        let value = fractal_noise(x as f32 * base_frequency, y as f32 * base_frequency, 0);
        let alpha = fractal_noise(x as f32 * base_frequency, y as f32 * base_frequency, 7);
        let level = (value.clamp(0., 1.) * 255.) as u8;
        *pixel = image::Rgba([level, level, level, (alpha.clamp(0., 1.) * 255.) as u8]);
    }
    rgba
}

fn fractal_noise(x: f32, y: f32, seed: u32) -> f32 {
    fractal_noise_octaves(x, y, seed, 4)
}

pub fn fractal_noise_octaves(x: f32, y: f32, seed: u32, octaves: u32) -> f32 {
    let (mut value, mut amplitude, mut total, mut frequency) = (0., 1., 0., 1.);
    for octave in 0..octaves {
        value += amplitude * value_noise(x * frequency, y * frequency, seed + octave);
        total += amplitude;
        amplitude *= 0.5;
        frequency *= 2.;
    }
    value / total
}

fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (sx, sy) = (fx * fx * (3. - 2. * fx), fy * fy * (3. - 2. * fy));
    let (x0, y0) = (x0 as i32, y0 as i32);
    let corner = |dx: i32, dy: i32| lattice(x0 + dx, y0 + dy, seed);
    let top = corner(0, 0) + sx * (corner(1, 0) - corner(0, 0));
    let bottom = corner(0, 1) + sx * (corner(1, 1) - corner(0, 1));
    top + sy * (bottom - top)
}

fn lattice(x: i32, y: i32, seed: u32) -> f32 {
    let mut hash = (x as u32)
        .wrapping_mul(374_761_393)
        .wrapping_add((y as u32).wrapping_mul(668_265_263))
        .wrapping_add(seed.wrapping_mul(2_246_822_519));
    hash = (hash ^ (hash >> 13)).wrapping_mul(1_274_126_177);
    f32::from((hash ^ (hash >> 16)) as u16) / 65_535.
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Filter {
    Contrast(f32),
    Saturate(f32),
    Grayscale(f32),
    Brightness(f32),
    Sepia(f32),
    HueRotate(f32),
}

#[derive(Debug, Clone, Copy)]
pub struct Overlay {
    pub angle: f32,
    pub from: [f32; 4],
    pub to: [f32; 4],
}

pub const SCENE_ANGLE: f32 = 160.;
pub const SCENE_STOPS: [(f32, [f32; 3]); 4] = [
    (
        0.00,
        [0x60 as f32 / 255., 0xa5 as f32 / 255., 0xfa as f32 / 255.],
    ),
    (
        0.35,
        [0xe2 as f32 / 255., 0xe8 as f32 / 255., 0xf0 as f32 / 255.],
    ),
    (
        0.62,
        [0xfb as f32 / 255., 0x92 as f32 / 255., 0x3c as f32 / 255.],
    ),
    (
        1.00,
        [0x1e as f32 / 255., 0x29 as f32 / 255., 0x3b as f32 / 255.],
    ),
];

pub fn gradient_position(x: f32, y: f32, width: f32, height: f32, angle: f32) -> f32 {
    let radians = angle.to_radians();
    let (sin, cos) = (radians.sin(), radians.cos());
    let length = (width * sin).abs() + (height * cos).abs();
    if length <= 0. {
        return 0.;
    }
    let (dx, dy) = (x - width / 2., y - height / 2.);
    (0.5 + (dx * sin - dy * cos) / length).clamp(0., 1.)
}

pub fn gradient_color(position: f32, stops: &[(f32, [f32; 3])]) -> [f32; 3] {
    let Some(&first) = stops.first() else {
        return [0., 0., 0.];
    };
    let mut previous = first;
    for stop in stops {
        if position <= stop.0 {
            if stop.0 <= previous.0 {
                return stop.1;
            }
            let t = (position - previous.0) / (stop.0 - previous.0);
            return [
                previous.1[0] + t * (stop.1[0] - previous.1[0]),
                previous.1[1] + t * (stop.1[1] - previous.1[1]),
                previous.1[2] + t * (stop.1[2] - previous.1[2]),
            ];
        }
        previous = *stop;
    }
    previous.1
}

pub fn apply_filter(color: [f32; 3], filter: Filter) -> [f32; 3] {
    let clamp = |value: f32| value.clamp(0., 1.);
    let [r, g, b] = color;
    let out = match filter {
        Filter::Brightness(amount) => [r * amount, g * amount, b * amount],
        Filter::Contrast(amount) => [
            (r - 0.5) * amount + 0.5,
            (g - 0.5) * amount + 0.5,
            (b - 0.5) * amount + 0.5,
        ],
        Filter::Saturate(amount) | Filter::Grayscale(amount) => {
            let amount = if matches!(filter, Filter::Grayscale(_)) {
                1. - amount
            } else {
                amount
            };
            [
                (0.213 + 0.787 * amount) * r
                    + (0.715 - 0.715 * amount) * g
                    + (0.072 - 0.072 * amount) * b,
                (0.213 - 0.213 * amount) * r
                    + (0.715 + 0.285 * amount) * g
                    + (0.072 - 0.072 * amount) * b,
                (0.213 - 0.213 * amount) * r
                    + (0.715 - 0.715 * amount) * g
                    + (0.072 + 0.928 * amount) * b,
            ]
        }
        Filter::Sepia(amount) => {
            let lerp = |identity: f32, sepia: f32| identity + amount * (sepia - identity);
            [
                lerp(1., 0.393) * r + lerp(0., 0.769) * g + lerp(0., 0.189) * b,
                lerp(0., 0.349) * r + lerp(1., 0.686) * g + lerp(0., 0.168) * b,
                lerp(0., 0.272) * r + lerp(0., 0.534) * g + lerp(1., 0.131) * b,
            ]
        }
        Filter::HueRotate(degrees) => {
            let radians = degrees.to_radians();
            let (sin, cos) = (radians.sin(), radians.cos());
            [
                (0.213 + cos * 0.787 - sin * 0.213) * r
                    + (0.715 - cos * 0.715 - sin * 0.715) * g
                    + (0.072 - cos * 0.072 + sin * 0.928) * b,
                (0.213 - cos * 0.213 + sin * 0.143) * r
                    + (0.715 + cos * 0.285 + sin * 0.140) * g
                    + (0.072 - cos * 0.072 - sin * 0.283) * b,
                (0.213 - cos * 0.213 - sin * 0.787) * r
                    + (0.715 - cos * 0.715 + sin * 0.715) * g
                    + (0.072 + cos * 0.928 + sin * 0.072) * b,
            ]
        }
    };
    [clamp(out[0]), clamp(out[1]), clamp(out[2])]
}

pub fn apply_filters(color: [f32; 3], filters: &[Filter]) -> [f32; 3] {
    filters
        .iter()
        .fold(color, |color, filter| apply_filter(color, *filter))
}

pub fn overlay_blend(backdrop: f32, source: f32) -> f32 {
    if backdrop <= 0.5 {
        2. * backdrop * source
    } else {
        1. - 2. * (1. - backdrop) * (1. - source)
    }
}

pub fn composite_overlay(backdrop: [f32; 3], source: [f32; 4]) -> [f32; 3] {
    let alpha = source[3];
    [
        alpha * overlay_blend(backdrop[0], source[0]) + (1. - alpha) * backdrop[0],
        alpha * overlay_blend(backdrop[1], source[1]) + (1. - alpha) * backdrop[1],
        alpha * overlay_blend(backdrop[2], source[2]) + (1. - alpha) * backdrop[2],
    ]
}

pub fn vignette_alpha(x: f32, y: f32, width: f32, height: f32, vignette: f32) -> f32 {
    if vignette <= 0. {
        return 0.;
    }
    let (rx, ry) = (
        width / 2. * std::f32::consts::SQRT_2,
        height / 2. * std::f32::consts::SQRT_2,
    );
    let (dx, dy) = ((x - width / 2.) / rx, (y - height / 2.) / ry);
    let distance = (dx * dx + dy * dy).sqrt();
    let peak = ((vignette * 0.75) * 1000.).round() / 1000.;
    (((distance - 0.4) / 0.6).clamp(0., 1.)) * peak
}

pub fn preset_preview_bgra(
    filter: &[Filter],
    overlay: Option<Overlay>,
    vignette: f32,
    grain: f32,
    width: u32,
    height: u32,
) -> image::RgbaImage {
    let (w, h) = (width.max(1), height.max(1));
    let (wf, hf) = (w as f32, h as f32);
    let mut rgba = image::RgbaImage::new(w, h);
    let grain_opacity = (grain * 1.2).min(1.);
    let mut grain = (grain_opacity > 0.).then(|| PresetGrain::new(w));
    let mut row = PresetRow::new(w);

    for (y, pixels) in rgba.chunks_exact_mut(w as usize * 4).enumerate() {
        let yf = y as f32 + 0.5;
        row.scene(yf, wf, hf);
        for &filter in filter {
            row.filter(filter);
        }
        if let Some(overlay) = overlay {
            row.overlay(overlay, yf, wf, hf);
        }
        // `vignette_alpha` is 0 when `vignette <= 0.`, and a shade of exactly 1 changes nothing.
        if vignette > 0. || vignette.is_nan() {
            row.vignette(vignette, yf, wf, hf);
        }
        if let Some(grain) = grain.as_mut() {
            row.grain(grain.row(yf), grain_opacity);
        }
        row.write_bgra(pixels);
    }

    rgba
}

/// One row of a preset preview with a buffer per channel. Each step of the preview runs over
/// the whole row before the next one starts, so every step is a plain loop the compiler can
/// vectorize. Each pixel still goes through the same float operations, in the same order, as
/// the one-pixel-at-a-time loop the tests compare against (`preset_preview_per_pixel`).
struct PresetRow {
    xs: Vec<f32>,
    positions: Vec<f32>,
    r: Vec<f32>,
    g: Vec<f32>,
    b: Vec<f32>,
}

/// Replaces each pixel's colour with `f(index, colour)`.
#[inline(always)]
fn map_colors(
    r: &mut [f32],
    g: &mut [f32],
    b: &mut [f32],
    mut f: impl FnMut(usize, [f32; 3]) -> [f32; 3],
) {
    let n = r.len();
    let (g, b) = (&mut g[..n], &mut b[..n]);
    for i in 0..n {
        [r[i], g[i], b[i]] = f(i, [r[i], g[i], b[i]]);
    }
}

impl PresetRow {
    fn new(width: u32) -> Self {
        let n = width as usize;
        Self {
            xs: (0..width).map(|x| x as f32 + 0.5).collect(),
            positions: vec![0.; n],
            r: vec![0.; n],
            g: vec![0.; n],
            b: vec![0.; n],
        }
    }

    /// `gradient_position` of every pixel in the row, into `positions`.
    fn positions(&mut self, yf: f32, wf: f32, hf: f32, angle: f32) {
        for (position, &xf) in self.positions.iter_mut().zip(&self.xs) {
            *position = gradient_position(xf, yf, wf, hf, angle);
        }
    }

    fn scene(&mut self, yf: f32, wf: f32, hf: f32) {
        self.positions(yf, wf, hf, SCENE_ANGLE);
        gradient_color_row(
            &self.positions,
            &SCENE_STOPS,
            &mut self.r,
            &mut self.g,
            &mut self.b,
        );
    }

    /// `apply_filter` on every pixel. Matching on the variant out here leaves each loop with
    /// a constant variant, so only that arm of `apply_filter` is inlined into it and
    /// hue-rotate's sin and cos are computed once per row instead of once per pixel.
    fn filter(&mut self, filter: Filter) {
        let (r, g, b) = (&mut self.r[..], &mut self.g[..], &mut self.b[..]);
        let apply = |filter: Filter| move |_, color| apply_filter(color, filter);
        match filter {
            Filter::Brightness(a) => map_colors(r, g, b, apply(Filter::Brightness(a))),
            Filter::Contrast(a) => map_colors(r, g, b, apply(Filter::Contrast(a))),
            Filter::Saturate(a) => map_colors(r, g, b, apply(Filter::Saturate(a))),
            Filter::Grayscale(a) => map_colors(r, g, b, apply(Filter::Grayscale(a))),
            Filter::Sepia(a) => map_colors(r, g, b, apply(Filter::Sepia(a))),
            Filter::HueRotate(a) => map_colors(r, g, b, apply(Filter::HueRotate(a))),
        }
    }

    fn overlay(&mut self, overlay: Overlay, yf: f32, wf: f32, hf: f32) {
        // The positions get their own loop: fused with the blend, the loop is too big for
        // the vectorizer's cost model on baseline x86-64.
        self.positions(yf, wf, hf, overlay.angle);
        let positions = &self.positions[..];
        map_colors(&mut self.r, &mut self.g, &mut self.b, |i, color| {
            let position = positions[i];
            let source = [
                overlay.from[0] + position * (overlay.to[0] - overlay.from[0]),
                overlay.from[1] + position * (overlay.to[1] - overlay.from[1]),
                overlay.from[2] + position * (overlay.to[2] - overlay.from[2]),
                overlay.from[3] + position * (overlay.to[3] - overlay.from[3]),
            ];
            composite_overlay(color, source)
        });
    }

    fn vignette(&mut self, vignette: f32, yf: f32, wf: f32, hf: f32) {
        let xs = &self.xs[..];
        map_colors(&mut self.r, &mut self.g, &mut self.b, |i, color| {
            let shade = 1. - vignette_alpha(xs[i], yf, wf, hf, vignette);
            [color[0] * shade, color[1] * shade, color[2] * shade]
        });
    }

    fn grain(&mut self, levels: &[f32], opacity: f32) {
        map_colors(&mut self.r, &mut self.g, &mut self.b, |i, color| {
            let level = levels[i];
            composite_overlay(color, [level, level, level, opacity])
        });
    }

    fn write_bgra(&self, pixels: &mut [u8]) {
        let pixels = pixels.as_chunks_mut::<4>().0;
        let channels = self.r.iter().zip(&self.g).zip(&self.b);
        for (pixel, ((&r, &g), &b)) in pixels.iter_mut().zip(channels) {
            let bgra = u32::from(unit_to_byte(b))
                | u32::from(unit_to_byte(g)) << 8
                | u32::from(unit_to_byte(r)) << 16
                | 0xff00_0000;
            *pixel = bgra.to_le_bytes();
        }
    }
}

/// `(value.clamp(0., 1.) * 255.).round() as u8`, the same byte for every f32, in operations
/// that vectorize on baseline x86-64, which has no instruction for `round` (a libm call per
/// channel) and converts a saturating `as u8` one lane at a time. Adding 2^23 rounds the
/// scaled value to an integer, ties to even, and leaves that integer in the low mantissa
/// bits. `round` takes ties away from zero, so a tie that went down is bumped back up. NaN
/// gives 0, as the cast does.
#[inline(always)]
fn unit_to_byte(value: f32) -> u8 {
    const ROUNDER: f32 = 8_388_608.;
    let scaled = (value.clamp(0., 1.) * 255.).max(0.);
    let biased = scaled + ROUNDER;
    let tie = (scaled - (biased - ROUNDER) == 0.5) as u32;
    (biased.to_bits() - ROUNDER.to_bits() + tie) as u8
}

/// `gradient_color(position, stops)` for every position. Positions are taken in runs that
/// end at the same stop, which for a gradient row means at most one run per segment, and
/// each run does `gradient_color`'s interpolation in a plain loop.
fn gradient_color_row(
    positions: &[f32],
    stops: &[(f32, [f32; 3])],
    r: &mut [f32],
    g: &mut [f32],
    b: &mut [f32],
) {
    let n = positions.len();
    let (r, g, b) = (&mut r[..n], &mut g[..n], &mut b[..n]);
    let mut start = 0;
    while start < n {
        // The stop `gradient_color`'s loop returns at, `stops.len()` if it runs off the end.
        let index = stops
            .iter()
            .position(|stop| positions[start] <= stop.0)
            .unwrap_or(stops.len());
        // A position belongs to the same run if no earlier stop is at or above it (their
        // maximum; NaN when there is none, which compares false) and this stop is.
        let earlier = stops[..index]
            .iter()
            .fold(f32::NAN, |max, stop| max.max(stop.0));
        let bound = stops.get(index).map(|stop| stop.0);
        let leaves = |position: f32| {
            position <= earlier || bound.is_some_and(|bound| position > bound || position.is_nan())
        };
        let end = positions[start + 1..]
            .iter()
            .position(|&position| leaves(position))
            .map_or(n, |offset| start + 1 + offset);

        let (r, g, b) = (&mut r[start..end], &mut g[start..end], &mut b[start..end]);
        let previous = index.checked_sub(1).map(|i| stops[i]);
        match (previous, stops.get(index)) {
            (_, None) => fill_rgb(r, g, b, stops.last().map_or([0., 0., 0.], |stop| stop.1)),
            (None, Some(stop)) => fill_rgb(r, g, b, stop.1),
            (Some(previous), Some(stop)) if stop.0 <= previous.0 => fill_rgb(r, g, b, stop.1),
            (Some(previous), Some(stop)) => {
                let channels = r.iter_mut().zip(g.iter_mut()).zip(b.iter_mut());
                for (&position, ((r, g), b)) in positions[start..end].iter().zip(channels) {
                    let t = (position - previous.0) / (stop.0 - previous.0);
                    *r = previous.1[0] + t * (stop.1[0] - previous.1[0]);
                    *g = previous.1[1] + t * (stop.1[1] - previous.1[1]);
                    *b = previous.1[2] + t * (stop.1[2] - previous.1[2]);
                }
            }
        }
        start = end;
    }
}

fn fill_rgb(r: &mut [f32], g: &mut [f32], b: &mut [f32], color: [f32; 3]) {
    r.fill(color[0]);
    g.fill(color[1]);
    b.fill(color[2]);
}

const GRAIN_X_MULTIPLIER: u32 = 374_761_393;
const GRAIN_Y_MULTIPLIER: u32 = 668_265_263;

/// `fractal_noise_octaves(xf * 0.9 / 2., yf * 0.9 / 2., 11, 2).clamp(0., 1.)` for every
/// column of a row, built from noise interpolated along whole lattice rows instead of from
/// four lattice corners per pixel and octave.
struct PresetGrain {
    octaves: [GrainOctave; 2],
    levels: Vec<f32>,
}

impl PresetGrain {
    fn new(width: u32) -> Self {
        Self {
            octaves: [
                GrainOctave::new(width, 11, 1.),
                GrainOctave::new(width, 12, 2.),
            ],
            levels: vec![0.; width as usize],
        }
    }

    fn row(&mut self, yf: f32) -> &[f32] {
        let position = yf * 0.9 / 2.;
        let [first, second] = &mut self.octaves;
        let (w0, w1) = (first.seek(position), second.seek(position * 2.));
        let octaves = first
            .top
            .iter()
            .zip(&first.bottom)
            .zip(second.top.iter().zip(&second.bottom));
        for (level, ((&t0, &b0), (&t1, &b1))) in self.levels.iter_mut().zip(octaves) {
            let v0 = t0 + w0 * (b0 - t0);
            let v1 = t1 + w1 * (b1 - t1);
            *level = ((v0 + 0.5 * v1) / 1.5).clamp(0., 1.);
        }
        &self.levels
    }
}

/// One octave of `value_noise` for the grain. `top` and `bottom` hold the noise already
/// interpolated along x on lattice rows `cell` and `cell + 1`. Every pixel row inside that
/// lattice cell shares them and only interpolates along y, and the next lattice row
/// reuses `bottom` as its `top`.
struct GrainOctave {
    seed: u32,
    /// Per pixel column: the x lattice hash terms of its cell and the next, and its weight.
    cells: Vec<u32>,
    nexts: Vec<u32>,
    weights: Vec<f32>,
    cell: Option<i32>,
    top: Vec<f32>,
    bottom: Vec<f32>,
}

impl GrainOctave {
    fn new(width: u32, seed: u32, frequency: f32) -> Self {
        let n = width as usize;
        let (mut cells, mut nexts, mut weights) = (vec![0; n], vec![0; n], vec![0.; n]);
        for (x, ((cell, next), weight)) in cells
            .iter_mut()
            .zip(&mut nexts)
            .zip(&mut weights)
            .enumerate()
        {
            let (column, t) = lattice_cell((x as f32 + 0.5) * 0.9 / 2. * frequency);
            *cell = (column as u32).wrapping_mul(GRAIN_X_MULTIPLIER);
            *next = (column.wrapping_add(1) as u32).wrapping_mul(GRAIN_X_MULTIPLIER);
            *weight = t;
        }
        Self {
            seed: seed.wrapping_mul(2_246_822_519),
            cells,
            nexts,
            weights,
            cell: None,
            top: vec![0.; n],
            bottom: vec![0.; n],
        }
    }

    /// Moves to the lattice row holding `position` and returns its y weight.
    fn seek(&mut self, position: f32) -> f32 {
        let (cell, weight) = lattice_cell(position);
        if self.cell != Some(cell) {
            if self.cell == Some(cell.wrapping_sub(1)) {
                std::mem::swap(&mut self.top, &mut self.bottom);
            } else {
                let top = std::mem::take(&mut self.top);
                self.top = self.interpolate_x(cell, top);
            }
            let bottom = std::mem::take(&mut self.bottom);
            self.bottom = self.interpolate_x(cell.wrapping_add(1), bottom);
            self.cell = Some(cell);
        }
        weight
    }

    /// The noise on lattice row `cell`, interpolated along x for every pixel column.
    fn interpolate_x(&self, cell: i32, mut out: Vec<f32>) -> Vec<f32> {
        let row = (cell as u32)
            .wrapping_mul(GRAIN_Y_MULTIPLIER)
            .wrapping_add(self.seed);
        let columns = self.cells.iter().zip(&self.nexts).zip(&self.weights);
        for (out, ((&cell, &next), &weight)) in out.iter_mut().zip(columns) {
            let left = lattice_value(cell.wrapping_add(row));
            let right = lattice_value(next.wrapping_add(row));
            *out = left + weight * (right - left);
        }
        out
    }
}

/// `value_noise`'s lattice cell and smoothstep weight along one axis.
fn lattice_cell(position: f32) -> (i32, f32) {
    let cell = position.floor();
    let t = position - cell;
    (cell as i32, t * t * (3. - 2. * t))
}

/// The second half of `lattice`, from the summed x, y and seed hash terms.
#[inline(always)]
fn lattice_value(hash: u32) -> f32 {
    let hash = (hash ^ (hash >> 13)).wrapping_mul(1_274_126_177);
    f32::from((hash ^ (hash >> 16)) as u16) / 65_535.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_texture_has_the_requested_size_and_grey_channels() {
        let texture = noise_texture_bgra(13, 0, 0.9);
        assert_eq!(texture.dimensions(), (13, 1));
        for pixel in texture.pixels() {
            assert_eq!(pixel.0[0], pixel.0[1]);
            assert_eq!(pixel.0[1], pixel.0[2]);
        }
    }

    #[test]
    fn preset_preview_is_opaque_bgra_at_the_requested_size() {
        let preview = preset_preview_bgra(&[Filter::Grayscale(1.)], None, 0.32, 0.35, 21, 9);
        assert_eq!(preview.dimensions(), (21, 9));
        for pixel in preview.pixels() {
            assert_eq!(pixel.0[3], 255);
        }
    }

    #[test]
    fn preset_grain_matches_the_per_pixel_fractal_noise_bit_for_bit() {
        let mut grain = PresetGrain::new(1200);
        for y in (0..700).chain([701, 4095, 65_535, 1 << 20]) {
            let yf = y as f32 + 0.5;
            for (x, &level) in grain.row(yf).iter().enumerate() {
                let xf = x as f32 + 0.5;
                let expected = fractal_noise_octaves(xf * 0.9 / 2., yf * 0.9 / 2., 11, 2);
                assert_eq!(
                    level.to_bits(),
                    expected.clamp(0., 1.).to_bits(),
                    "x={x} y={y}"
                );
            }
        }
    }

    /// `preset_preview_bgra` before it was split into row passes: one pixel at a time.
    fn preset_preview_per_pixel(
        filter: &[Filter],
        overlay: Option<Overlay>,
        vignette: f32,
        grain: f32,
        width: u32,
        height: u32,
    ) -> image::RgbaImage {
        let (w, h) = (width.max(1), height.max(1));
        let (wf, hf) = (w as f32, h as f32);
        let mut rgba = image::RgbaImage::new(w, h);
        let grain_opacity = (grain * 1.2).min(1.);
        for (x, y, pixel) in rgba.enumerate_pixels_mut() {
            let (xf, yf) = (x as f32 + 0.5, y as f32 + 0.5);
            let scene =
                gradient_color(gradient_position(xf, yf, wf, hf, SCENE_ANGLE), &SCENE_STOPS);
            let mut color = apply_filters(scene, filter);
            if let Some(overlay) = overlay {
                let position = gradient_position(xf, yf, wf, hf, overlay.angle);
                let source = [
                    overlay.from[0] + position * (overlay.to[0] - overlay.from[0]),
                    overlay.from[1] + position * (overlay.to[1] - overlay.from[1]),
                    overlay.from[2] + position * (overlay.to[2] - overlay.from[2]),
                    overlay.from[3] + position * (overlay.to[3] - overlay.from[3]),
                ];
                color = composite_overlay(color, source);
            }
            let shade = 1. - vignette_alpha(xf, yf, wf, hf, vignette);
            color = [color[0] * shade, color[1] * shade, color[2] * shade];
            if grain_opacity > 0. {
                let level =
                    fractal_noise_octaves(xf * 0.9 / 2., yf * 0.9 / 2., 11, 2).clamp(0., 1.);
                color = composite_overlay(color, [level, level, level, grain_opacity]);
            }
            let byte = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
            *pixel = image::Rgba([byte(color[2]), byte(color[1]), byte(color[0]), 255]);
        }
        rgba
    }

    #[test]
    fn preset_preview_matches_the_per_pixel_version_byte_for_byte() {
        let filters = [
            Filter::Sepia(0.5),
            Filter::Contrast(0.92),
            Filter::Saturate(1.45),
            Filter::HueRotate(-10.),
            Filter::Grayscale(1.),
            Filter::Brightness(1.08),
        ];
        let overlays = [
            None,
            Some(Overlay {
                angle: 135.,
                from: [0.05, 0.58, 0.53, 0.45],
                to: [0.98, 0.57, 0.24, 0.4],
            }),
            Some(Overlay {
                angle: 180.,
                from: [0.06, 0.09, 0.16, 0.5],
                to: [0.07, 0.31, 0.29, 0.45],
            }),
        ];
        for (width, height) in [(1, 1), (2, 3), (17, 11), (216, 122), (217, 61)] {
            for grain in [0., 0.12, 0.35, 1., -0.5, f32::INFINITY, f32::NAN] {
                for vignette in [0., 0.32, -1., f32::INFINITY, f32::NAN] {
                    for count in [0, 2, filters.len()] {
                        for overlay in overlays {
                            let filter = &filters[..count];
                            assert!(
                                preset_preview_bgra(
                                    filter, overlay, vignette, grain, width, height
                                ) == preset_preview_per_pixel(
                                    filter, overlay, vignette, grain, width, height
                                ),
                                "{width}x{height} grain {grain} vignette {vignette} \
                                 {count} filters {overlay:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unit_to_byte_rounds_like_round() {
        let expected = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
        // Every value whose scaled form is within 64 ulps of a byte or a half byte, then a
        // sweep over the whole bit range (the full 2^32 sweep also passes, out of tree).
        let near_ties = (0..=510).flat_map(|half: u32| {
            let centre = (half as f32 / 2. / 255.).to_bits();
            (centre.saturating_sub(64)..=centre + 64).map(f32::from_bits)
        });
        let sweep = (0..=u32::MAX).step_by(997).map(f32::from_bits);
        let special = [
            f32::NAN,
            -f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.,
            0.,
            1.,
            2.,
        ];
        for value in near_ties.chain(sweep).chain(special) {
            assert_eq!(unit_to_byte(value), expected(value), "{value:e}");
        }
    }

    #[test]
    fn gradient_color_row_matches_gradient_color() {
        let stop_lists: [&[(f32, [f32; 3])]; 5] = [
            &SCENE_STOPS,
            &[],
            &[(0.4, [0.1, 0.2, 0.3])],
            &[
                (0., [0.1, 0.2, 0.3]),
                (0.5, [0.9, 0.1, 0.]),
                (0.5, [0.2, 0.2, 0.2]),
            ],
            &[
                (0.8, [0.1, 0.2, 0.3]),
                (0.2, [0.9, 0.1, 0.]),
                (f32::NAN, [0.4, 0.5, 0.6]),
            ],
        ];
        let mut state = 0x9e37_79b9_u32;
        let positions: Vec<f32> = (0..5000)
            .map(|i| match i % 101 {
                0 => f32::NAN,
                1 => -0.,
                _ => {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    (state >> 8) as f32 / (1 << 24) as f32 * 1.4 - 0.2
                }
            })
            .chain((0..400).map(|i| i as f32 / 399.))
            .collect();
        let n = positions.len();
        for stops in stop_lists {
            let (mut r, mut g, mut b) = (vec![0.; n], vec![0.; n], vec![0.; n]);
            gradient_color_row(&positions, stops, &mut r, &mut g, &mut b);
            for (i, &position) in positions.iter().enumerate() {
                let expected = gradient_color(position, stops).map(f32::to_bits);
                assert_eq!(
                    [r[i], g[i], b[i]].map(f32::to_bits),
                    expected,
                    "{position:e}"
                );
            }
        }
    }

    #[test]
    fn gradient_color_handles_empty_stops() {
        assert_eq!(gradient_color(0.5, &[]), [0., 0., 0.]);
    }
}
