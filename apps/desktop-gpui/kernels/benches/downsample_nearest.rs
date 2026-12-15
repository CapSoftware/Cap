//! Compares the shipped `downsample_nearest` against a frozen copy of the body it
//! replaced: one build cannot otherwise produce both versions, and checking out an
//! older commit gives no side-by-side numbers from the same run.
//!
//! cargo bench -p cap-gpui-kernels --bench downsample_nearest

use cap_gpui_kernels::frame as candidate;
use std::hint::black_box;
use std::time::Instant;

mod baseline {
    pub fn downsample_nearest(
        data: &[u8],
        width: usize,
        height: usize,
        stride: usize,
        target_width: u32,
        target_height: u32,
    ) -> Vec<u8> {
        let target_width = target_width as usize;
        let target_height = target_height as usize;
        let mut pixels = Vec::with_capacity(target_width * target_height * 4);
        for y in 0..target_height {
            let row = &data[y * height / target_height * stride..];
            for x in 0..target_width {
                let offset = x * width / target_width * 4;
                pixels.extend_from_slice(&row[offset..offset + 4]);
            }
        }
        pixels
    }
}

type Downsample = fn(&[u8], usize, usize, usize, u32, u32) -> Vec<u8>;

fn source(height: usize, stride: usize) -> Vec<u8> {
    let mut data = vec![0u8; stride * height];
    for (index, byte) in data.iter_mut().enumerate() {
        *byte = (index.wrapping_mul(31) ^ (index >> 5)) as u8;
    }
    data
}

fn main() {
    println!("workload,sample,before_ns,after_ns");
    for (name, width, height, target_width, target_height) in [
        ("camera-720p-preview", 1280usize, 720usize, 960u32, 540u32),
        ("camera-1080p-preview", 1920, 1080, 960, 540),
        ("camera-1080p-cutout", 1920, 1080, 1280, 720),
        ("camera-4k-preview", 3840, 2160, 960, 540),
    ] {
        let stride = (width * 4).next_multiple_of(64);
        let data = source(height, stride);
        let before =
            baseline::downsample_nearest(&data, width, height, stride, target_width, target_height);
        let after = candidate::downsample_nearest(
            &data,
            width,
            height,
            stride,
            target_width,
            target_height,
        );
        assert_eq!(before, after, "{name} output differs");
        let run = |f: Downsample| {
            let start = Instant::now();
            let _ = black_box(f(
                black_box(&data),
                width,
                height,
                stride,
                target_width,
                target_height,
            ));
            start.elapsed().as_nanos() as f64
        };
        for sample in 0..25 {
            println!(
                "{name},{sample},{:.0},{:.0}",
                run(baseline::downsample_nearest),
                run(candidate::downsample_nearest)
            );
        }
    }
}
