use cap_gpui_kernels::thumbnail as candidate;
use image::RgbaImage;
use std::{hint::black_box, time::Instant};

type Resize = fn(&RgbaImage, u32, u32) -> RgbaImage;

fn median(samples: &mut [u128]) -> u128 {
    samples.sort_unstable();
    let center = samples.len() / 2;
    if samples.len().is_multiple_of(2) {
        samples[center - 1].midpoint(samples[center])
    } else {
        samples[center]
    }
}

fn noise(width: u32, height: u32) -> RgbaImage {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ u64::from(width * 31 + height);
    RgbaImage::from_fn(width, height, |_, _| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        image::Rgba((state >> 32).to_le_bytes()[..4].try_into().unwrap())
    })
}

fn time_call(f: Resize, image: &RgbaImage, width: u32, height: u32) -> u128 {
    let start = Instant::now();
    let out = f(black_box(image), black_box(width), black_box(height));
    let elapsed = start.elapsed().as_nanos();
    black_box(out);
    elapsed
}

fn main() {
    #[cfg(target_arch = "x86_64")]
    println!(
        "arch={} avx2={} threads={}",
        std::env::consts::ARCH,
        std::arch::is_x86_feature_detected!("avx2"),
        std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1),
    );
    #[cfg(not(target_arch = "x86_64"))]
    println!(
        "arch={} avx2=false threads={}",
        std::env::consts::ARCH,
        std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1),
    );
    println!("workload,src,dst,n,before_ms,after_ms,speedup");
    for (name, sw, sh, dw, dh, runs) in [
        ("5k-1x-save", 5120u32, 2880u32, 2560u32, 1440u32, 9usize),
        ("4k-1x-save", 3840, 2160, 1920, 1080, 11),
        ("mbp16-1x-save", 3456, 2234, 1728, 1117, 11),
        ("4k-canvas-1440p", 3840, 2160, 2560, 1440, 9),
        ("1080p-canvas-720p", 1920, 1080, 1280, 720, 15),
        ("1080p-upscale-1440p", 1920, 1080, 2560, 1440, 11),
        ("4k-thumb-320x180", 3840, 2160, 320, 180, 15),
        ("1080p-thumb-320x180", 1920, 1080, 320, 180, 21),
        ("small-thumb-320x180", 640, 360, 320, 180, 31),
    ] {
        let image = noise(sw, sh);
        let before = baseline::resize_lanczos3(&image, dw, dh);
        let after = candidate::resize_lanczos3(&image, dw, dh);
        assert!(before == after, "{name} output diverged");
        for _ in 0..2 {
            black_box(time_call(baseline::resize_lanczos3, &image, dw, dh));
            black_box(time_call(candidate::resize_lanczos3, &image, dw, dh));
        }
        let mut before_ns = Vec::with_capacity(runs);
        let mut after_ns = Vec::with_capacity(runs);
        for sample in 0..runs {
            if sample % 2 == 0 {
                before_ns.push(time_call(baseline::resize_lanczos3, &image, dw, dh));
                after_ns.push(time_call(candidate::resize_lanczos3, &image, dw, dh));
            } else {
                after_ns.push(time_call(candidate::resize_lanczos3, &image, dw, dh));
                before_ns.push(time_call(baseline::resize_lanczos3, &image, dw, dh));
            }
        }
        let b = median(&mut before_ns);
        let a = median(&mut after_ns);
        println!(
            "{name},{sw}x{sh},{dw}x{dh},{runs},{:.2},{:.2},{:.2}x",
            b as f64 / 1e6,
            a as f64 / 1e6,
            b as f64 / a as f64,
        );
    }
}

mod baseline {
    use image::{GenericImageView as _, RgbaImage};

    const HORIZONTAL_ROWS: usize = 8;
    const VERTICAL_BLOCK: usize = 32;

    struct Taps {
        start: usize,
        weights: Vec<f32>,
    }

    #[inline(never)]
    pub fn resize_lanczos3(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
        if width == 0 || height == 0 || image.width() == 0 || image.height() == 0 {
            return image.buffer_with_dimensions(width, height);
        }
        if image.dimensions() == (width, height) {
            return image.clone();
        }
        let ratio_x = image.width() as f32 / width as f32;
        let ratio_y = image.height() as f32 / height as f32;
        let source_row = image.width() as usize * 4;
        let mut vertical = vec![0f32; source_row * height as usize];
        vertical_pass(
            &mut vertical,
            image.as_raw(),
            &lanczos3_taps_at(image.height(), height, ratio_y),
            source_row,
        );

        let columns = lanczos3_taps_at(image.width(), width, ratio_x);
        let mut resized = image.buffer_with_dimensions(width, height);
        let output_row = width as usize * 4;
        let mut outputs = resized.chunks_exact_mut(output_row * HORIZONTAL_ROWS);
        let mut inputs = vertical.chunks_exact(source_row * HORIZONTAL_ROWS);
        for (output, input) in outputs.by_ref().zip(inputs.by_ref()) {
            horizontal_pass::<HORIZONTAL_ROWS>(output, input, &columns);
        }
        for (output, input) in outputs
            .into_remainder()
            .chunks_exact_mut(output_row)
            .zip(inputs.remainder().chunks_exact(source_row))
        {
            horizontal_pass::<1>(output, input, &columns);
        }
        resized
    }

    fn horizontal_pass<const ROWS: usize>(output: &mut [u8], input: &[f32], columns: &[Taps]) {
        let output_row = output.len() / ROWS;
        let source_row = input.len() / ROWS;
        let rows: [&[[f32; 4]]; ROWS] =
            std::array::from_fn(|row| input[row * source_row..][..source_row].as_chunks().0);
        for (column, taps) in columns.iter().enumerate() {
            let windows = rows.map(|row| &row[taps.start..taps.start + taps.weights.len()]);
            let mut sums = [[0f32; 4]; ROWS];
            for (index, &weight) in taps.weights.iter().enumerate() {
                for (sum, window) in sums.iter_mut().zip(&windows) {
                    for (channel, &value) in sum.iter_mut().zip(&window[index]) {
                        *channel += value * weight;
                    }
                }
            }
            for (row, sum) in sums.iter().enumerate() {
                let pixel = &mut output[row * output_row + column * 4..][..4];
                for (channel, value) in pixel.iter_mut().zip(sum) {
                    *channel = value.clamp(0.0, 255.0).round() as u8;
                }
            }
        }
    }

    fn vertical_pass(vertical: &mut [f32], pixels: &[u8], rows: &[Taps], source_row: usize) {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if is_x86_feature_detected!("avx2") {
            unsafe { vertical_pass_avx2(vertical, pixels, rows, source_row) };
            return;
        }
        vertical_pass_portable(vertical, pixels, rows, source_row);
    }

    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    #[target_feature(enable = "avx2")]
    fn vertical_pass_avx2(vertical: &mut [f32], pixels: &[u8], rows: &[Taps], source_row: usize) {
        vertical_pass_portable(vertical, pixels, rows, source_row);
    }

    #[inline(always)]
    fn vertical_pass_portable(
        vertical: &mut [f32],
        pixels: &[u8],
        rows: &[Taps],
        source_row: usize,
    ) {
        for (row, taps) in vertical.chunks_exact_mut(source_row).zip(rows) {
            let mut blocks = row.chunks_exact_mut(VERTICAL_BLOCK);
            for (block_index, block) in blocks.by_ref().enumerate() {
                let offset = block_index * VERTICAL_BLOCK;
                let mut sums = [0f32; VERTICAL_BLOCK];
                for (index, &weight) in taps.weights.iter().enumerate() {
                    let start = (taps.start + index) * source_row + offset;
                    let values: &[u8; VERTICAL_BLOCK] =
                        pixels[start..start + VERTICAL_BLOCK].try_into().unwrap();
                    for (sum, &value) in sums.iter_mut().zip(values) {
                        *sum += f32::from(value) * weight;
                    }
                }
                block.copy_from_slice(&sums);
            }
            let remainder = blocks.into_remainder();
            let offset = source_row - remainder.len();
            for (index, &weight) in taps.weights.iter().enumerate() {
                let start = (taps.start + index) * source_row + offset;
                for (sum, &value) in remainder.iter_mut().zip(&pixels[start..]) {
                    *sum += f32::from(value) * weight;
                }
            }
        }
    }

    fn lanczos3_taps_at(source: u32, target: u32, ratio: f32) -> Vec<Taps> {
        let scale = if ratio < 1.0 { 1.0 } else { ratio };
        let support = 3.0 * scale;
        (0..target)
            .map(|index| {
                let center = (index as f32 + 0.5) * ratio;
                let start = ((center - support).floor() as i64).clamp(0, i64::from(source) - 1);
                let end = ((center + support).ceil() as i64).clamp(start + 1, i64::from(source));
                let center = center - 0.5;
                let mut weights = (start..end)
                    .map(|tap| lanczos3((tap as f32 - center) / scale))
                    .collect::<Vec<_>>();
                let mut total = 0.0;
                for weight in &weights {
                    total += weight;
                }
                for weight in &mut weights {
                    *weight /= total;
                }
                Taps {
                    start: start as usize,
                    weights,
                }
            })
            .collect()
    }

    fn lanczos3(x: f32) -> f32 {
        fn sinc(t: f32) -> f32 {
            let a = t * std::f32::consts::PI;
            if t == 0.0 { 1.0 } else { a.sin() / a }
        }

        if x.abs() < 3.0 {
            sinc(x) * sinc(x / 3.0)
        } else {
            0.0
        }
    }
}
