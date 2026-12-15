use image::{GenericImageView, RgbaImage};

pub fn rotate90(image: &RgbaImage) -> RgbaImage {
    quarter_turn::<true>(image)
}

pub fn rotate270(image: &RgbaImage) -> RgbaImage {
    quarter_turn::<false>(image)
}

fn quarter_turn<const CLOCKWISE: bool>(image: &RgbaImage) -> RgbaImage {
    const TILE: usize = 32;
    let (width, height) = image.dimensions();
    let mut output = image.buffer_with_dimensions(height, width);
    if width == 0 || height == 0 {
        return output;
    }
    let (width, height) = (width as usize, height as usize);
    let src = image.as_raw().as_chunks::<4>().0;
    let dst = output.as_flat_samples_mut().samples.as_chunks_mut::<4>().0;
    for top in (0..height).step_by(TILE) {
        for left in (0..width).step_by(TILE) {
            for y in top..(top + TILE).min(height) {
                for x in left..(left + TILE).min(width) {
                    let index = if CLOCKWISE {
                        x * height + (height - 1 - y)
                    } else {
                        (width - 1 - x) * height + y
                    };
                    dst[index] = src[y * width + x];
                }
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, imageops, metadata::Cicp};
    use std::{hint::black_box, time::Instant};

    fn fixture(width: u32, height: u32) -> RgbaImage {
        let mut image = RgbaImage::from_fn(width, height, |x, y| {
            Rgba((y * width + x).wrapping_mul(2654435761).to_le_bytes())
        });
        image.set_color_space(Cicp::DISPLAY_P3).unwrap();
        image
    }

    #[test]
    fn quarter_turns_match_imageops() {
        for width in [0, 1, 2, 31, 32, 33, 65, 257] {
            for height in [0, 1, 3, 31, 32, 33, 64, 129] {
                let image = fixture(width, height);
                for (actual, expected) in [
                    (rotate90(&image), imageops::rotate90(&image)),
                    (rotate270(&image), imageops::rotate270(&image)),
                ] {
                    assert_eq!(actual.dimensions(), expected.dimensions());
                    assert_eq!(actual.color_space(), expected.color_space());
                    assert_eq!(actual.as_raw(), expected.as_raw());
                }
            }
        }
    }

    #[test]
    #[ignore = "release benchmark"]
    fn benchmark_quarter_turns() {
        type Rotate = fn(&RgbaImage) -> RgbaImage;
        let cases: [(u16, Rotate, Rotate); 2] = [
            (90, imageops::rotate90, rotate90),
            (270, imageops::rotate270, rotate270),
        ];
        for (width, height) in [(2560, 1600), (3840, 2160)] {
            let image = fixture(width, height);
            for (degrees, before, after) in cases {
                assert_eq!(before(&image), after(&image));
                let mut samples = [Vec::new(), Vec::new()];
                for round in 0..9 {
                    for i in [round % 2, 1 - round % 2] {
                        let rotate = [before, after][i];
                        let start = Instant::now();
                        let output = rotate(black_box(&image));
                        samples[i].push(start.elapsed().as_micros());
                        drop(black_box(output));
                    }
                }
                println!("{width}x{height} {degrees} degrees, before/after us: {samples:?}");
            }
        }
    }
}
