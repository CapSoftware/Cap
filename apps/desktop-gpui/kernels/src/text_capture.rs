/// Small screen text reads better enlarged: Tesseract's models are trained
/// on text about 30 px tall. Opaque white goes under any transparency.
pub fn tesseract_input(image: &image::RgbaImage) -> (image::RgbImage, f32) {
    let scale = upscale_for(image.width(), image.height());
    let mut rgb = image::RgbImage::new(image.width(), image.height());
    for (out, pixel) in rgb.pixels_mut().zip(image.pixels()) {
        let alpha = u16::from(pixel[3]);
        let over_white = |value: u8| ((u16::from(value) * alpha + 255 * (255 - alpha)) / 255) as u8;
        *out = image::Rgb([
            over_white(pixel[0]),
            over_white(pixel[1]),
            over_white(pixel[2]),
        ]);
    }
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
fn double_taps(size: usize) -> impl Iterator<Item = (usize, [f32; 4])> {
    (0..size * 2).map(move |i| {
        let center = i.div_ceil(2);
        let start = center.saturating_sub(2);
        let weights = if i % 2 == 0 {
            [-3., 29., 111., -9.]
        } else {
            [-9., 111., 29., -3.]
        };
        if center >= 2 && center + 2 <= size {
            return (start, weights.map(|w| w / 128.));
        }
        let mut taps = [0.; 4];
        let count = (center + 2).min(size) - start;
        let left = 2usize.saturating_sub(center);
        taps[..count].copy_from_slice(&weights[left..left + count]);
        let sum = taps.iter().sum::<f32>();
        (start, taps.map(|w| w / sum))
    })
}

fn double_rgb(rgb: &image::RgbImage) -> image::RgbImage {
    let (width, height) = rgb.dimensions();
    let mut out = image::RgbImage::new(width * 2, height * 2);
    let stride = width as usize * 3;
    // Pad the last three pixels so every horizontal dot product can read
    // four samples, even when the rightmost weights are zero.
    let mut row = vec![0f32; stride + 9];
    for (dst, (y, weights)) in out
        .chunks_exact_mut(2 * stride)
        .zip(double_taps(height as usize))
    {
        row.fill(0.);
        for (src, weight) in rgb.as_raw()[y * stride..].chunks_exact(stride).zip(weights) {
            for (sum, &value) in row.iter_mut().zip(src) {
                *sum += f32::from(value) * weight;
            }
        }
        let (pixels, _) = dst.as_chunks_mut::<3>();
        for (pixel, (x, [a, b, c, d])) in pixels.iter_mut().zip(double_taps(width as usize)) {
            let samples = &row[3 * x..3 * x + 12];
            for (i, channel) in pixel.iter_mut().enumerate() {
                *channel =
                    (samples[i] * a + samples[i + 3] * b + samples[i + 6] * c + samples[i + 9] * d)
                        .round() as u8;
            }
        }
    }
    out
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
}
