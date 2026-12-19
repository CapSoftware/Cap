#[inline(always)]
fn over_white_trunc(value: u8, alpha: u16, white_term: u16) -> u8 {
    let numerator = u16::from(value) * alpha + white_term;
    // Exact integer / 255 for all numerators in 0..=65025 without widening or division.
    ((numerator + 1 + (numerator >> 8)) >> 8) as u8
}

#[inline(always)]
fn flatten_branchless(src: &[u8], dst: &mut [u8]) {
    for (pixel, out) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<3>().0)
    {
        let a = u16::from(pixel[3]);
        let white = 255 * (255 - a);
        out[0] = over_white_trunc(pixel[0], a, white);
        out[1] = over_white_trunc(pixel[1], a, white);
        out[2] = over_white_trunc(pixel[2], a, white);
    }
}

fn flatten_rgba_over_white(src: &[u8], dst: &mut [u8]) {
    const ALPHA_MASK: u128 = 0xFF00_0000_FF00_0000_FF00_0000_FF00_0000;
    let (src_blocks, rem_src) = src.as_chunks::<64>();
    let (dst_blocks, rem_dst) = dst.as_chunks_mut::<48>();
    for (sb, db) in src_blocks.iter().zip(dst_blocks) {
        let mut and_mask = u128::MAX;
        let mut or_mask = 0u128;
        for chunk in sb.as_chunks::<16>().0 {
            let a = u128::from_le_bytes(*chunk) & ALPHA_MASK;
            and_mask &= a;
            or_mask |= a;
        }
        if and_mask == ALPHA_MASK {
            for (in_chunk, out_chunk) in sb
                .as_chunks::<16>()
                .0
                .iter()
                .zip(db.as_chunks_mut::<12>().0)
            {
                let p = in_chunk.as_chunks::<4>().0;
                out_chunk[0..3].copy_from_slice(&p[0][0..3]);
                out_chunk[3..6].copy_from_slice(&p[1][0..3]);
                out_chunk[6..9].copy_from_slice(&p[2][0..3]);
                out_chunk[9..12].copy_from_slice(&p[3][0..3]);
            }
        } else if or_mask == 0 {
            db.fill(255);
        } else {
            flatten_branchless(sb, db);
        }
    }
    flatten_branchless(rem_src, rem_dst);
}

#[inline(always)]
fn round_q14_to_u8(acc: i32) -> u8 {
    // Negative accumulators round to <= 0 and clamp to 0.
    ((acc.max(0) + 8192) >> 14).min(255) as u8
}

/// Small screen text reads better enlarged: Tesseract's models are trained
/// on text about 30 px tall. Opaque white goes under any transparency.
pub fn tesseract_input(image: &image::RgbaImage) -> (image::RgbImage, f32) {
    let (width, height) = image.dimensions();
    let scale = upscale_for(width, height);
    let src = image.as_raw();
    let mut dst = vec![0u8; width as usize * height as usize * 3];
    flatten_rgba_over_white(src, &mut dst);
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

    for (dst, y_tap) in out.chunks_exact_mut(out_row_bytes).zip(&y_taps) {
        let pixels = dst.as_chunks_mut::<3>().0;
        if let Some([w0, w1, w2, w3]) = y_tap.interior
            && wu >= 4
        {
            let y = y_tap.start;
            let r0 = &raw[y * stride..][..stride];
            let r1 = &raw[(y + 1) * stride..][..stride];
            let r2 = &raw[(y + 2) * stride..][..stride];
            let r3 = &raw[(y + 3) * stride..][..stride];
            for (dst_val, (((&v0, &v1), &v2), &v3)) in row_i[..stride]
                .iter_mut()
                .zip(r0.iter().zip(r1).zip(r2).zip(r3))
            {
                *dst_val = i32::from(v0) * w0
                    + i32::from(v1) * w1
                    + i32::from(v2) * w2
                    + i32::from(v3) * w3;
            }
            for dx in (0..3).chain(2 * wu - 3..2 * wu) {
                let tap = x_taps[dx];
                let [a, b, c, d] = tap.weights;
                let s = &row_i[3 * tap.start..][..12];
                for i in 0..3 {
                    let v = (s[i] as f32 * (1. / 128.)) * a
                        + (s[i + 3] as f32 * (1. / 128.)) * b
                        + (s[i + 6] as f32 * (1. / 128.)) * c
                        + (s[i + 9] as f32 * (1. / 128.)) * d;
                    pixels[dx][i] = v.round() as u8;
                }
            }
            let interior_out = &mut pixels[3..2 * wu - 3];
            for (pair, w) in interior_out
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(row_i[..stride].as_chunks::<3>().0.windows(4))
            {
                for i in 0..3 {
                    let p0 = w[0][i];
                    let p1 = w[1][i];
                    let p2 = w[2][i];
                    let p3 = w[3][i];
                    pair[0][i] = round_q14_to_u8(-9 * p0 + 111 * p1 + 29 * p2 - 3 * p3);
                    pair[1][i] = round_q14_to_u8(-3 * p0 + 29 * p1 + 111 * p2 - 9 * p3);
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
        for alpha in 0..=255u16 {
            let white = 255 * (255 - alpha);
            for value in 0..=255u16 {
                assert_eq!(
                    over_white_trunc(value as u8, alpha, white),
                    ((value * alpha + white) / 255) as u8
                );
            }
        }
    }

    #[test]
    fn flatten_rgba_over_white_matches_exact_formula_across_blocks_and_tail() {
        let mut src = Vec::new();
        for i in 0..16u8 {
            src.extend_from_slice(&[i * 15, i * 11, i * 7, 255]);
        }
        for i in 0..16u8 {
            src.extend_from_slice(&[i * 13, i * 9, i * 5, 0]);
        }
        for i in 0..16u8 {
            let a = match i % 4 {
                0 => 255,
                1 => 0,
                _ => i * 16,
            };
            src.extend_from_slice(&[i * 17, 255 - i * 12, i * 6, a]);
        }
        for i in 0..7u8 {
            src.extend_from_slice(&[i * 31, i * 29, i * 19, i * 37]);
        }
        let mut actual = vec![0u8; (src.len() / 4) * 3];
        flatten_rgba_over_white(&src, &mut actual);
        let expected: Vec<u8> = src
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| {
                let a = u16::from(p[3]);
                let white = 255 * (255 - a);
                [
                    ((u16::from(p[0]) * a + white) / 255) as u8,
                    ((u16::from(p[1]) * a + white) / 255) as u8,
                    ((u16::from(p[2]) * a + white) / 255) as u8,
                ]
            })
            .collect();
        assert_eq!(actual, expected);
    }
}
