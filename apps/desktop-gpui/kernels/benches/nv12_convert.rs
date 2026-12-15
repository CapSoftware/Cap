use cap_gpui_kernels::frame::{self as candidate, Nv12Range};
use std::{hint::black_box, time::Instant};

type Convert = fn(&[u8], usize, &[u8], usize, usize, usize, Nv12Range) -> Option<Vec<u8>>;

fn main() {
    println!("arch={}", std::env::consts::ARCH);
    println!("workload,sample,before_ns,after_ns");
    for (name, width, height) in [
        ("picker-thumbnail-320x180", 320usize, 180usize),
        ("picker-thumbnail-281x180", 281, 180),
        ("720p", 1280, 720),
        ("1080p", 1920, 1080),
    ] {
        let y_stride = width.next_multiple_of(64);
        let uv_stride = (width.div_ceil(2) * 2).next_multiple_of(64);
        let y_plane: Vec<u8> = (0..y_stride * height).map(|i| (i * 31 + 9) as u8).collect();
        let uv_plane: Vec<u8> = (0..uv_stride * height.div_ceil(2))
            .map(|i| (i * 17 + i / 5) as u8)
            .collect();
        let run = |f: Convert| {
            let start = Instant::now();
            let output = black_box(f(
                black_box(&y_plane),
                black_box(y_stride),
                black_box(&uv_plane),
                black_box(uv_stride),
                black_box(width),
                black_box(height),
                Nv12Range::Video,
            ));
            (start.elapsed().as_nanos(), output)
        };
        assert_eq!(
            run(baseline::convert_nv12_planes).1,
            run(candidate::convert_nv12_planes).1,
            "{name}"
        );
        let mut samples = Vec::with_capacity(60);
        for sample in 0..70 {
            let (old, new) = if sample % 2 == 0 {
                let old = run(baseline::convert_nv12_planes).0;
                (old, run(candidate::convert_nv12_planes).0)
            } else {
                let new = run(candidate::convert_nv12_planes).0;
                (run(baseline::convert_nv12_planes).0, new)
            };
            if sample >= 10 {
                println!("{name},{},{old},{new}", sample - 10);
                samples.push((old, new));
            }
        }
        let (before_ns, after_ns) = median(&samples);
        println!(
            "{name},median,{before_ns},{after_ns},samples={}",
            samples.len()
        );
    }
}

fn median(samples: &[(u128, u128)]) -> (u128, u128) {
    fn mid(values: &mut [u128]) -> u128 {
        values.sort_unstable();
        let center = values.len() / 2;
        if values.len().is_multiple_of(2) {
            values[center - 1].midpoint(values[center])
        } else {
            values[center]
        }
    }
    let before = mid(&mut samples
        .iter()
        .map(|(before, _)| *before)
        .collect::<Vec<_>>());
    let after = mid(&mut samples.iter().map(|(_, after)| *after).collect::<Vec<_>>());
    (before, after)
}

// Per-pixel loop this kernel used on every architecture before the aarch64
// NEON rows. Inlined so before/after share one build and the same inputs.
mod baseline {
    use cap_gpui_kernels::frame::{Nv12Range, ycbcr_to_rgb};

    pub fn convert_nv12_planes(
        y_plane: &[u8],
        y_stride: usize,
        uv_plane: &[u8],
        uv_stride: usize,
        width: usize,
        height: usize,
        range: Nv12Range,
    ) -> Option<Vec<u8>> {
        let rgba_len = width.checked_mul(height)?.checked_mul(4)?;
        if width == 0 || height == 0 {
            return Some(Vec::new());
        }
        let uv_row_bytes = width.div_ceil(2).checked_mul(2)?;
        let y_required = (height - 1).checked_mul(y_stride)?.checked_add(width)?;
        let uv_required = ((height - 1) / 2)
            .checked_mul(uv_stride)?
            .checked_add(uv_row_bytes)?;
        if y_required > y_plane.len() || uv_required > uv_plane.len() {
            return None;
        }

        let mut rgba_data = vec![0u8; rgba_len];

        for y_idx in 0..height {
            let y_row_start = y_idx * y_stride;
            let y_row = &y_plane[y_row_start..y_row_start + width];

            let uv_row_start = (y_idx / 2) * uv_stride;
            let uv_row = &uv_plane[uv_row_start..uv_row_start + uv_row_bytes];

            let dst_row = &mut rgba_data[y_idx * width * 4..(y_idx + 1) * width * 4];
            for (x, (&y_val, dst)) in y_row.iter().zip(dst_row.chunks_exact_mut(4)).enumerate() {
                let uv_index = (x / 2) * 2;
                let cb = uv_row[uv_index];
                let cr = uv_row[uv_index + 1];
                let (r, g, b) = ycbcr_to_rgb(y_val, cb, cr, range);
                dst[0] = r;
                dst[1] = g;
                dst[2] = b;
                dst[3] = 255;
            }
        }

        Some(rgba_data)
    }
}
