use cap_gpui_kernels::frame as candidate;
use std::{hint::black_box, time::Instant};

type Crop = fn(&[u8], (u32, u32), (u32, u32, u32, u32)) -> Option<Vec<u8>>;

fn main() {
    println!("workload,sample,before_ns,after_ns");
    for (name, frame, rect) in [
        (
            "1080p-full",
            (1920u32, 1080u32),
            (0u32, 0u32, 1920u32, 1080u32),
        ),
        (
            "1080p-selection-801x401",
            (1920, 1080),
            (100, 100, 801, 401),
        ),
        ("1080p-selection-213x61", (1920, 1080), (7, 9, 213, 61)),
        ("5k-selection-1200x800", (5120, 2880), (333, 211, 1200, 800)),
        ("5k-full", (5120, 2880), (0, 0, 5120, 2880)),
    ] {
        let src: Vec<u8> = (0..frame.0 as usize * frame.1 as usize * 4)
            .map(|i| (i.wrapping_mul(2654435761) >> 7) as u8)
            .collect();
        let before = baseline::crop_bgra_to_rgb(&src, frame, rect).unwrap();
        let after = candidate::crop_bgra_to_rgb(&src, frame, rect).unwrap();
        assert_eq!(before, after, "{name}");
        let reps = if frame.0 > 4000 { 4 } else { 16 };
        for sample in 0..35 {
            let run = |f: Crop| {
                let start = Instant::now();
                for _ in 0..reps {
                    let _ = black_box(f(black_box(&src), black_box(frame), black_box(rect)));
                }
                start.elapsed().as_nanos() / reps
            };
            let (old, new) = if sample % 2 == 0 {
                let old = run(baseline::crop_bgra_to_rgb);
                (old, run(candidate::crop_bgra_to_rgb))
            } else {
                let new = run(candidate::crop_bgra_to_rgb);
                (run(baseline::crop_bgra_to_rgb), new)
            };
            if sample >= 5 {
                println!("{name},{},{old},{new}", sample - 5);
            }
        }
    }
}

// Inlined from main so before/after share one build and the same inputs.
mod baseline {
    pub fn crop_bgra_to_rgb(
        data: &[u8],
        (frame_width, frame_height): (u32, u32),
        (x, y, width, height): (u32, u32, u32, u32),
    ) -> Option<Vec<u8>> {
        if x.checked_add(width)? > frame_width || y.checked_add(height)? > frame_height {
            return None;
        }
        if width == 0 || height == 0 {
            return Some(Vec::new());
        }
        let stride = (frame_width as usize).checked_mul(4)?;
        let left = (x as usize).checked_mul(4)?;
        let start = (y as usize).checked_mul(stride)?.checked_add(left)?;
        let row_bytes = (width as usize).checked_mul(4)?;
        let span = (height as usize - 1)
            .checked_mul(stride)?
            .checked_add(row_bytes)?;
        let rows = data.get(start..start.checked_add(span)?)?;
        let rgb_stride = (width as usize).checked_mul(3)?;
        let mut rgb = vec![0; rgb_stride.checked_mul(height as usize)?];
        for (row, out) in rows.chunks(stride).zip(rgb.chunks_exact_mut(rgb_stride)) {
            for (src, dst) in row[..row_bytes]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<3>().0)
            {
                *dst = [src[2], src[1], src[0]];
            }
        }
        Some(rgb)
    }
}
