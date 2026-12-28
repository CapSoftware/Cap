use cap_gpui_kernels::frame as candidate;
use std::{hint::black_box, time::Instant};

type Downsample = fn(&[u8], usize, usize, usize, u32, u32) -> Vec<u8>;

fn main() {
    println!("workload,sample,before_ns,after_ns");
    for (name, width, height, stride_align, target_width, target_height) in [
        (
            "camera-720p-to-320x180",
            1280usize,
            720usize,
            64usize,
            320u32,
            180u32,
        ),
        ("camera-1080p-to-320x180", 1920, 1080, 64, 320, 180),
        ("camera-4k-to-320x180", 3840, 2160, 64, 320, 180),
        ("camera-1366x768-padded", 1366, 768, 256, 320, 180),
    ] {
        let stride = (width * 4).next_multiple_of(stride_align);
        let src: Vec<u8> = (0..stride * height)
            .map(|i| (i * 31 + i / 7) as u8)
            .collect();
        let before =
            baseline::downsample_nearest(&src, width, height, stride, target_width, target_height);
        let after =
            candidate::downsample_nearest(&src, width, height, stride, target_width, target_height);
        assert_eq!(before, after, "{name}");
        for sample in 0..35 {
            let run = |f: Downsample| {
                let start = Instant::now();
                let _ = black_box(f(
                    black_box(&src),
                    black_box(width),
                    black_box(height),
                    black_box(stride),
                    black_box(target_width),
                    black_box(target_height),
                ));
                start.elapsed().as_nanos()
            };
            let (old, new) = if sample % 2 == 0 {
                let old = run(baseline::downsample_nearest);
                (old, run(candidate::downsample_nearest))
            } else {
                let new = run(candidate::downsample_nearest);
                (run(baseline::downsample_nearest), new)
            };
            if sample >= 5 {
                println!("{name},{},{old},{new}", sample - 5);
            }
        }
    }
}

// Inlined from main so before/after share one build and the same inputs.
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
