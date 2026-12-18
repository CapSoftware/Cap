#[inline(always)]
fn over_white_trunc(value: u8, alpha: u32, white_term: u32) -> u8 {
    let numerator = u32::from(value) * alpha + white_term;
    ((numerator * 0x8081) >> 23) as u8
}

/// Small screen text reads better enlarged: Tesseract's models are trained
/// on text about 30 px tall. Opaque white goes under any transparency.
pub fn tesseract_input(image: &image::RgbaImage) -> (image::RgbImage, f32) {
    let (width, height) = image.dimensions();
    let scale = upscale_for(width, height);
    let src = image.as_raw();
    let mut dst = vec![0u8; width as usize * height as usize * 3];
    for (pixel, out) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<3>().0)
    {
        let alpha = pixel[3];
        if alpha == 255 {
            out[0] = pixel[0];
            out[1] = pixel[1];
            out[2] = pixel[2];
        } else if alpha == 0 {
            out[0] = 255;
            out[1] = 255;
            out[2] = 255;
        } else {
            let a = u32::from(alpha);
            let white = 255 * (255 - a);
            out[0] = over_white_trunc(pixel[0], a, white);
            out[1] = over_white_trunc(pixel[1], a, white);
            out[2] = over_white_trunc(pixel[2], a, white);
        }
    }
    let rgb = image::RgbImage::from_raw(width, height, dst).expect("dimensions match buffer");
    let rgb = if scale == 2. { double_rgb(&rgb) } else { rgb };
    (rgb, scale)
}

/// Twice the size for selections small enough that it stays cheap; large
/// ones are read as they are.
fn upscale_for(width: u32, height: u32) -> f32 {
    if (1..=1_200_000).contains(&(u64::from(width) * u64::from(height))) {
        2.
    } else {
        1.
    }
}

// At 2×, output centers only land at ¼ or ¾ between input pixels. These are
// the two Catmull–Rom kernels scaled by 128. At an edge, image::resize drops
// missing samples and normalizes the remaining weights before either pass.
#[derive(Clone, Copy)]
struct Tap {
    start: usize,
    weights: [f32; 4],
    interior: Option<[i32; 4]>,
}

fn double_taps(size: usize) -> Vec<Tap> {
    (0..size * 2)
        .map(|i| {
            let center = i.div_ceil(2);
            let start = center.saturating_sub(2);
            let weights_i = if i % 2 == 0 {
                [-3, 29, 111, -9]
            } else {
                [-9, 111, 29, -3]
            };
            if center >= 2 && center + 2 <= size {
                return Tap {
                    start,
                    weights: weights_i.map(|w| w as f32 / 128.),
                    interior: Some(weights_i),
                };
            }
            let mut taps = [0.; 4];
            let count = (center + 2).min(size) - start;
            let left = 2usize.saturating_sub(center);
            for (dst, &src) in taps[..count].iter_mut().zip(&weights_i[left..left + count]) {
                *dst = src as f32;
            }
            let sum = taps.iter().sum::<f32>();
            Tap {
                start,
                weights: taps.map(|w| w / sum),
                interior: None,
            }
        })
        .collect()
}

fn double_rgb(rgb: &image::RgbImage) -> image::RgbImage {
    let (width, height) = rgb.dimensions();
    let wu = width as usize;
    let hu = height as usize;
    let stride = wu * 3;
    let out_row_bytes = 2 * stride;
    let mut out = vec![0u8; out_row_bytes * hu * 2];
    let x_taps = double_taps(wu);
    let y_taps = double_taps(hu);
    // Pad the last three pixels so every horizontal dot product can read
    // four samples, even when the rightmost weights are zero.
    let mut row_i = vec![0i32; stride + 9];
    let mut row_f = vec![0f32; stride + 9];
    let raw = rgb.as_raw();
    let left_border = x_taps.iter().take_while(|t| t.interior.is_none()).count();
    let right_border_start = x_taps
        .iter()
        .rposition(|t| t.interior.is_some())
        .map_or(left_border, |i| i + 1);

    for (dst, y_tap) in out.chunks_exact_mut(out_row_bytes).zip(&y_taps) {
        let pixels = dst.as_chunks_mut::<3>().0;
        if let Some([w0, w1, w2, w3]) = y_tap.interior
            && wu >= 4
        {
            let y = y_tap.start;
            let r0 = &raw[y * stride..(y + 1) * stride];
            let r1 = &raw[(y + 1) * stride..(y + 2) * stride];
            let r2 = &raw[(y + 2) * stride..(y + 3) * stride];
            let r3 = &raw[(y + 3) * stride..(y + 4) * stride];
            for i in 0..stride {
                row_i[i] = i32::from(r0[i]) * w0
                    + i32::from(r1[i]) * w1
                    + i32::from(r2[i]) * w2
                    + i32::from(r3[i]) * w3;
            }
            for dx in (0..left_border).chain(right_border_start..x_taps.len()) {
                let tap = x_taps[dx];
                let [a, b, c, d] = tap.weights;
                let s = &row_i[3 * tap.start..3 * tap.start + 12];
                for i in 0..3 {
                    let v = (s[i] as f32 * (1. / 128.)) * a
                        + (s[i + 3] as f32 * (1. / 128.)) * b
                        + (s[i + 6] as f32 * (1. / 128.)) * c
                        + (s[i + 9] as f32 * (1. / 128.)) * d;
                    pixels[dx][i] = v.round() as u8;
                }
            }
            for dx in left_border..right_border_start {
                let tap = x_taps[dx];
                let [a, b, c, d] = tap.interior.expect("interior tap range");
                let s = &row_i[3 * tap.start..3 * tap.start + 12];
                for i in 0..3 {
                    let acc = s[i] * a + s[i + 3] * b + s[i + 6] * c + s[i + 9] * d;
                    let rounded = if acc >= 0 {
                        (acc + 8192) >> 14
                    } else {
                        -((-acc + 8192) >> 14)
                    };
                    pixels[dx][i] = rounded.clamp(0, 255) as u8;
                }
            }
            continue;
        }
        row_f.fill(0.);
        for (src, weight) in raw[y_tap.start * stride..]
            .chunks_exact(stride)
            .zip(y_tap.weights)
        {
            for (sum, &value) in row_f.iter_mut().zip(src) {
                *sum += f32::from(value) * weight;
            }
        }
        for (pixel, tap) in pixels.iter_mut().zip(&x_taps) {
            let [a, b, c, d] = tap.weights;
            let samples = &row_f[3 * tap.start..3 * tap.start + 12];
            for (i, channel) in pixel.iter_mut().enumerate() {
                *channel =
                    (samples[i] * a + samples[i + 3] * b + samples[i + 6] * c + samples[i + 9] * d)
                        .round() as u8;
            }
        }
    }
    image::RgbImage::from_raw(width * 2, height * 2, out).expect("dimensions match buffer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_selections_are_read_enlarged() {
        assert_eq!(upscale_for(0, u32::MAX), 1.);
        assert_eq!(upscale_for(400, 300), 2.);
        assert_eq!(upscale_for(1200, 1000), 2.);
        assert_eq!(upscale_for(1201, 1000), 1.);
        assert_eq!(upscale_for(1920, 1080), 1.);
    }

    #[test]
    fn doubling_matches_image_catmull_rom_at_borders_and_inside() {
        let mut seed = 0x37ad_u32;
        for width in [1, 2, 3, 4, 5, 8, 31, 256] {
            for height in [1, 2, 3, 4, 5, 12, 27] {
                let mut rgb = image::RgbImage::new(width, height);
                for byte in rgb.as_mut() {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *byte = (seed >> 24) as u8;
                }
                let reference = image::imageops::resize(
                    &rgb,
                    width * 2,
                    height * 2,
                    image::imageops::FilterType::CatmullRom,
                );
                assert!(double_rgb(&rgb) == reference, "{width} × {height}");
            }
        }
    }

    #[test]
    fn over_white_trunc_matches_exact_division_for_every_pair() {
        for alpha in 0..=255u32 {
            let white = 255 * (255 - alpha);
            for value in 0..=255u32 {
                assert_eq!(
                    over_white_trunc(value as u8, alpha, white),
                    ((value * alpha + white) / 255) as u8
                );
            }
        }
    }
}
