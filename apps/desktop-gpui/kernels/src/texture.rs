pub fn noise_texture_bgra(width: u32, height: u32, base_frequency: f32) -> image::RgbaImage {
    let (w, h) = (width.max(1), height.max(1));
    let wu = w as usize;
    let mut out = vec![0u8; wu * h as usize * 4];
    const TOTAL: f32 = 1.0 + 0.5 + 0.25 + 0.125;

    let mut xs_t0 = vec![0u32; wu * 4];
    let mut xs_t1 = vec![0u32; wu * 4];
    let mut xs_sx = vec![0f32; wu * 4];
    for octave in 0..4usize {
        let freq = (1u32 << octave) as f32;
        let base = octave * wu;
        for x in 0..wu {
            let xf = (x as f32 * base_frequency) * freq;
            let x0 = xf.floor();
            let fx = xf - x0;
            let x0i = x0 as i32;
            xs_t0[base + x] = (x0i as u32).wrapping_mul(374_761_393);
            xs_t1[base + x] = ((x0i + 1) as u32).wrapping_mul(374_761_393);
            xs_sx[base + x] = fx * fx * (3. - 2. * fx);
        }
    }

    let seed_v: [u32; 4] = [0u32, 1, 2, 3].map(|o| o.wrapping_mul(2_246_822_519));
    let seed_a: [u32; 4] = [7u32, 8, 9, 10].map(|o| o.wrapping_mul(2_246_822_519));

    for (y, row) in out.chunks_exact_mut(wu * 4).enumerate() {
        let yf_base = y as f32 * base_frequency;
        let mut rows = [(0u32, 0u32, 0f32, 0f32); 4];
        let (mut amp, mut freq) = (1.0f32, 1.0f32);
        for slot in &mut rows {
            let yf = yf_base * freq;
            let y0 = yf.floor();
            let fy = yf - y0;
            let y0i = y0 as i32;
            *slot = (
                (y0i as u32).wrapping_mul(668_265_263),
                ((y0i + 1) as u32).wrapping_mul(668_265_263),
                fy * fy * (3. - 2. * fy),
                amp,
            );
            amp *= 0.5;
            freq *= 2.;
        }

        for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
            let mut val = 0.0f32;
            let mut alp = 0.0f32;
            for octave in 0..4usize {
                let (yt0, yt1, sy, amp) = rows[octave];
                let idx = octave * wu + x;
                let xt0 = xs_t0[idx];
                let xt1 = xs_t1[idx];
                let sx = xs_sx[idx];

                let sv = seed_v[octave];
                let c00 = lattice_pre(xt0, yt0, sv);
                let c10 = lattice_pre(xt1, yt0, sv);
                let c01 = lattice_pre(xt0, yt1, sv);
                let c11 = lattice_pre(xt1, yt1, sv);
                let top = c00 + sx * (c10 - c00);
                let bot = c01 + sx * (c11 - c01);
                val += amp * (top + sy * (bot - top));

                let sa = seed_a[octave];
                let c00 = lattice_pre(xt0, yt0, sa);
                let c10 = lattice_pre(xt1, yt0, sa);
                let c01 = lattice_pre(xt0, yt1, sa);
                let c11 = lattice_pre(xt1, yt1, sa);
                let top = c00 + sx * (c10 - c00);
                let bot = c01 + sx * (c11 - c01);
                alp += amp * (top + sy * (bot - top));
            }
            let level = ((val / TOTAL).clamp(0., 1.) * 255.) as u8;
            let alpha = ((alp / TOTAL).clamp(0., 1.) * 255.) as u8;
            pixel[0] = level;
            pixel[1] = level;
            pixel[2] = level;
            pixel[3] = alpha;
        }
    }
    image::RgbaImage::from_raw(w, h, out).expect("dimensions match allocated buffer")
}

#[cfg(test)]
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

fn lattice_pre(x_term: u32, y_term: u32, seed_term: u32) -> f32 {
    let mut hash = x_term.wrapping_add(y_term).wrapping_add(seed_term);
    hash = (hash ^ (hash >> 13)).wrapping_mul(1_274_126_177);
    f32::from((hash ^ (hash >> 16)) as u16) / 65_535.
}

fn lattice(x: i32, y: i32, seed: u32) -> f32 {
    lattice_pre(
        (x as u32).wrapping_mul(374_761_393),
        (y as u32).wrapping_mul(668_265_263),
        seed.wrapping_mul(2_246_822_519),
    )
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

#[derive(Clone, Copy)]
struct LinearGradient {
    sin: f32,
    cos: f32,
    length: f32,
    half_w: f32,
    half_h: f32,
}

impl LinearGradient {
    fn new(width: f32, height: f32, angle: f32) -> Self {
        let radians = angle.to_radians();
        let (sin, cos) = (radians.sin(), radians.cos());
        Self {
            sin,
            cos,
            length: (width * sin).abs() + (height * cos).abs(),
            half_w: width / 2.,
            half_h: height / 2.,
        }
    }

    fn position(&self, x: f32, y: f32) -> f32 {
        if self.length <= 0. {
            return 0.;
        }
        let (dx, dy) = (x - self.half_w, y - self.half_h);
        (0.5 + (dx * self.sin - dy * self.cos) / self.length).clamp(0., 1.)
    }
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
    let wu = w as usize;
    let mut out = vec![0u8; wu * h as usize * 4];
    let grain_opacity = (grain * 1.2).min(1.);
    let scene_grad = LinearGradient::new(wf, hf, SCENE_ANGLE);
    let overlay_grad = overlay.map(|ov| (ov, LinearGradient::new(wf, hf, ov.angle)));
    let vig = (vignette > 0.).then(|| {
        let rx = wf / 2. * std::f32::consts::SQRT_2;
        let ry = hf / 2. * std::f32::consts::SQRT_2;
        let peak = ((vignette * 0.75) * 1000.).round() / 1000.;
        (rx, ry, wf / 2., hf / 2., peak)
    });
    let dx_sq: Vec<f32> = if let Some((rx, _, half_w, _, _)) = vig {
        (0..wu)
            .map(|x| {
                let dx = ((x as f32 + 0.5) - half_w) / rx;
                dx * dx
            })
            .collect()
    } else {
        Vec::new()
    };
    let grain_x = (grain_opacity > 0.).then(|| {
        let mut t0 = vec![0u32; wu * 2];
        let mut t1 = vec![0u32; wu * 2];
        let mut sx = vec![0f32; wu * 2];
        for octave in 0..2usize {
            let freq = (1u32 << octave) as f32;
            let base = octave * wu;
            for x in 0..wu {
                let xf = ((x as f32 + 0.5) * 0.9 / 2.) * freq;
                let x0 = xf.floor();
                let fx = xf - x0;
                let x0i = x0 as i32;
                t0[base + x] = (x0i as u32).wrapping_mul(374_761_393);
                t1[base + x] = ((x0i + 1) as u32).wrapping_mul(374_761_393);
                sx[base + x] = fx * fx * (3. - 2. * fx);
            }
        }
        (t0, t1, sx)
    });
    let s0 = 11u32.wrapping_mul(2_246_822_519);
    let s1 = 12u32.wrapping_mul(2_246_822_519);

    for (y, row) in out.chunks_exact_mut(wu * 4).enumerate() {
        let yf = y as f32 + 0.5;
        let dy_sq = vig.map(|(_, ry, _, half_h, _)| {
            let dy = (yf - half_h) / ry;
            dy * dy
        });
        let grain_y = grain_x.as_ref().map(|_| {
            let yfb = yf * 0.9 / 2.;
            let build = |freq: f32| {
                let yfo = yfb * freq;
                let y0 = yfo.floor();
                let fy = yfo - y0;
                let y0i = y0 as i32;
                (
                    (y0i as u32).wrapping_mul(668_265_263),
                    ((y0i + 1) as u32).wrapping_mul(668_265_263),
                    fy * fy * (3. - 2. * fy),
                )
            };
            (build(1.0), build(2.0))
        });

        for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
            let xf = x as f32 + 0.5;
            let scene = gradient_color(scene_grad.position(xf, yf), &SCENE_STOPS);
            let mut color = apply_filters(scene, filter);

            if let Some((overlay, grad)) = overlay_grad {
                let position = grad.position(xf, yf);
                let source = [
                    overlay.from[0] + position * (overlay.to[0] - overlay.from[0]),
                    overlay.from[1] + position * (overlay.to[1] - overlay.from[1]),
                    overlay.from[2] + position * (overlay.to[2] - overlay.from[2]),
                    overlay.from[3] + position * (overlay.to[3] - overlay.from[3]),
                ];
                color = composite_overlay(color, source);
            }

            if let (Some((_, _, _, _, peak)), Some(dys)) = (vig, dy_sq) {
                let distance = (dx_sq[x] + dys).sqrt();
                let shade = 1. - (((distance - 0.4) / 0.6).clamp(0., 1.)) * peak;
                color = [color[0] * shade, color[1] * shade, color[2] * shade];
            }

            if let (Some((t0, t1, sx)), Some((g0, g1))) = (&grain_x, grain_y) {
                let c00 = lattice_pre(t0[x], g0.0, s0);
                let c10 = lattice_pre(t1[x], g0.0, s0);
                let c01 = lattice_pre(t0[x], g0.1, s0);
                let c11 = lattice_pre(t1[x], g0.1, s0);
                let top = c00 + sx[x] * (c10 - c00);
                let bot = c01 + sx[x] * (c11 - c01);
                let v0 = top + g0.2 * (bot - top);

                let i1 = wu + x;
                let c00 = lattice_pre(t0[i1], g1.0, s1);
                let c10 = lattice_pre(t1[i1], g1.0, s1);
                let c01 = lattice_pre(t0[i1], g1.1, s1);
                let c11 = lattice_pre(t1[i1], g1.1, s1);
                let top = c00 + sx[i1] * (c10 - c00);
                let bot = c01 + sx[i1] * (c11 - c01);
                let v1 = top + g1.2 * (bot - top);

                let level = ((v0 + 0.5 * v1) / 1.5).clamp(0., 1.);
                color = composite_overlay(color, [level, level, level, grain_opacity]);
            }

            let byte = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
            pixel[0] = byte(color[2]);
            pixel[1] = byte(color[1]);
            pixel[2] = byte(color[0]);
            pixel[3] = 255;
        }
    }

    image::RgbaImage::from_raw(w, h, out).expect("dimensions match allocated buffer")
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
    fn gradient_color_handles_empty_stops() {
        assert_eq!(gradient_color(0.5, &[]), [0., 0., 0.]);
    }

    #[test]
    fn hoisted_noise_and_preset_previews_match_scalar_reference() {
        let noise = noise_texture_bgra(37, 19, 0.9);
        for (x, y, pixel) in noise.enumerate_pixels() {
            let value = fractal_noise(x as f32 * 0.9, y as f32 * 0.9, 0);
            let alpha = fractal_noise(x as f32 * 0.9, y as f32 * 0.9, 7);
            let level = (value.clamp(0., 1.) * 255.) as u8;
            assert_eq!(
                pixel.0,
                [level, level, level, (alpha.clamp(0., 1.) * 255.) as u8]
            );
        }

        let filters = [Filter::Brightness(0.85), Filter::Contrast(1.16)];
        let overlay = Some(Overlay {
            angle: 180.,
            from: [0.1, 0.2, 0.3, 0.5],
            to: [0.4, 0.5, 0.6, 0.4],
        });
        let preview = preset_preview_bgra(&filters, overlay, 0.28, 0.18, 29, 17);
        let grain_opacity = (0.18f32 * 1.2).min(1.);
        for (x, y, pixel) in preview.enumerate_pixels() {
            let (xf, yf) = (x as f32 + 0.5, y as f32 + 0.5);
            let scene = gradient_color(
                gradient_position(xf, yf, 29., 17., SCENE_ANGLE),
                &SCENE_STOPS,
            );
            let mut color = apply_filters(scene, &filters);
            if let Some(ov) = overlay {
                let p = gradient_position(xf, yf, 29., 17., ov.angle);
                color = composite_overlay(
                    color,
                    [
                        ov.from[0] + p * (ov.to[0] - ov.from[0]),
                        ov.from[1] + p * (ov.to[1] - ov.from[1]),
                        ov.from[2] + p * (ov.to[2] - ov.from[2]),
                        ov.from[3] + p * (ov.to[3] - ov.from[3]),
                    ],
                );
            }
            let shade = 1. - vignette_alpha(xf, yf, 29., 17., 0.28);
            color = [color[0] * shade, color[1] * shade, color[2] * shade];
            let level = fractal_noise_octaves(xf * 0.9 / 2., yf * 0.9 / 2., 11, 2).clamp(0., 1.);
            color = composite_overlay(color, [level, level, level, grain_opacity]);
            let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
            assert_eq!(
                pixel.0,
                [byte(color[2]), byte(color[1]), byte(color[0]), 255]
            );
        }
    }
}
