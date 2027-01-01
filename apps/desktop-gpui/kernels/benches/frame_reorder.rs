use cap_gpui_kernels::frame::{self as candidate, ChannelOrder};
use std::{hint::black_box, time::Instant};

fn median(samples: &mut [u128]) -> u128 {
    samples.sort_unstable();
    let center = samples.len() / 2;
    if samples.len().is_multiple_of(2) {
        samples[center - 1].midpoint(samples[center])
    } else {
        samples[center]
    }
}

fn bench_pair(
    runs: usize,
    mut run_before: impl FnMut() -> u128,
    mut run_after: impl FnMut() -> u128,
) -> (u128, u128) {
    for _ in 0..3 {
        black_box(run_before());
        black_box(run_after());
    }
    let mut before = Vec::with_capacity(runs);
    let mut after = Vec::with_capacity(runs);
    for sample in 0..runs {
        if sample % 2 == 0 {
            before.push(run_before());
            after.push(run_after());
        } else {
            after.push(run_after());
            before.push(run_before());
        }
    }
    (median(&mut before), median(&mut after))
}

fn main() {
    #[cfg(target_arch = "x86_64")]
    println!(
        "arch={} avx2={} ssse3={}",
        std::env::consts::ARCH,
        std::arch::is_x86_feature_detected!("avx2"),
        std::arch::is_x86_feature_detected!("ssse3"),
    );
    #[cfg(not(target_arch = "x86_64"))]
    println!("arch={} avx2=false ssse3=false", std::env::consts::ARCH);
    println!("kernel,workload,n,before_us,after_us,speedup");

    for (name, width, height, runs) in [
        ("camera-640x360", 640usize, 360usize, 51usize),
        ("1080p", 1920, 1080, 31),
        ("1440p", 2560, 1440, 21),
        ("4k", 3840, 2160, 15),
    ] {
        let len = width * height * 4;
        let src: Vec<u8> = (0..len).map(|i| (i.wrapping_mul(31) + 9) as u8).collect();

        let mut check_before = src.clone();
        let mut check_after = src.clone();
        baseline::swap_red_blue(&mut check_before);
        candidate::swap_red_blue(&mut check_after);
        assert_eq!(check_before, check_after, "swap_red_blue {name}");

        let mut buf_before = src.clone();
        let mut buf_after = src.clone();
        let (b, a) = bench_pair(
            runs,
            || {
                let start = Instant::now();
                baseline::swap_red_blue(black_box(&mut buf_before));
                start.elapsed().as_nanos()
            },
            || {
                let start = Instant::now();
                candidate::swap_red_blue(black_box(&mut buf_after));
                start.elapsed().as_nanos()
            },
        );
        println!(
            "swap_red_blue,{name},{runs},{:.1},{:.1},{:.2}x",
            b as f64 / 1e3,
            a as f64 / 1e3,
            b as f64 / a as f64,
        );

        let mut dst_before = Vec::with_capacity(len);
        let mut dst_after = Vec::with_capacity(len);
        baseline::swap_red_blue_into(&src, &mut dst_before);
        candidate::swap_red_blue_into(&src, &mut dst_after);
        assert_eq!(dst_before, dst_after, "swap_red_blue_into {name}");

        let (b, a) = bench_pair(
            runs,
            || {
                let start = Instant::now();
                baseline::swap_red_blue_into(black_box(&src), black_box(&mut dst_before));
                start.elapsed().as_nanos()
            },
            || {
                let start = Instant::now();
                candidate::swap_red_blue_into(black_box(&src), black_box(&mut dst_after));
                start.elapsed().as_nanos()
            },
        );
        println!(
            "swap_red_blue_into,{name},{runs},{:.1},{:.1},{:.2}x",
            b as f64 / 1e3,
            a as f64 / 1e3,
            b as f64 / a as f64,
        );

        let stride = (width * 4).next_multiple_of(256);
        let padded: Vec<u8> = (0..stride * height)
            .map(|i| (i.wrapping_mul(17) + 5) as u8)
            .collect();
        for (order_name, order) in [("bgra", ChannelOrder::Bgra), ("argb", ChannelOrder::Argb)] {
            let expected =
                baseline::convert_32bit_rows(&padded, stride, width, height, order).unwrap();
            let actual =
                candidate::convert_32bit_rows(&padded, stride, width, height, order).unwrap();
            assert_eq!(expected, actual, "convert_32bit_rows {order_name} {name}");

            let (b, a) = bench_pair(
                runs,
                || {
                    let start = Instant::now();
                    let out = baseline::convert_32bit_rows(
                        black_box(&padded),
                        black_box(stride),
                        black_box(width),
                        black_box(height),
                        black_box(order),
                    );
                    let elapsed = start.elapsed().as_nanos();
                    drop(black_box(out));
                    elapsed
                },
                || {
                    let start = Instant::now();
                    let out = candidate::convert_32bit_rows(
                        black_box(&padded),
                        black_box(stride),
                        black_box(width),
                        black_box(height),
                        black_box(order),
                    );
                    let elapsed = start.elapsed().as_nanos();
                    drop(black_box(out));
                    elapsed
                },
            );
            println!(
                "convert_32bit_rows_{order_name},{name},{runs},{:.1},{:.1},{:.2}x",
                b as f64 / 1e3,
                a as f64 / 1e3,
                b as f64 / a as f64,
            );
        }
    }
}

mod baseline {
    use cap_gpui_kernels::frame::ChannelOrder;

    pub fn swap_red_blue(pixels: &mut [u8]) {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
    }

    pub fn swap_red_blue_into(source: &[u8], target: &mut Vec<u8>) {
        target.resize(source.len(), 0);
        let pixels_end = source.len() / 4 * 4;
        reorder_32bit_row::<2, 1, 0, 3>(&source[..pixels_end], &mut target[..pixels_end]);
        target[pixels_end..].copy_from_slice(&source[pixels_end..]);
    }

    pub fn convert_32bit_rows(
        raw_data: &[u8],
        bytes_per_row: usize,
        width: usize,
        height: usize,
        order: ChannelOrder,
    ) -> Option<Vec<u8>> {
        if height == 0 {
            return Some(Vec::new());
        }
        let row_bytes = width.checked_mul(4)?;
        let readable_rows = match raw_data.len().checked_sub(row_bytes) {
            None => 0,
            Some(_) if bytes_per_row == 0 => height,
            Some(remaining) => remaining / bytes_per_row + 1,
        };
        if readable_rows < height {
            return None;
        }
        if row_bytes == 0 {
            return Some(Vec::new());
        }

        let mut rgba_data = vec![0; row_bytes.checked_mul(height)?];
        for y in 0..height {
            let row_start = y * bytes_per_row;
            let row = &raw_data[row_start..row_start + row_bytes];
            let output = &mut rgba_data[y * row_bytes..(y + 1) * row_bytes];
            match order {
                ChannelOrder::Bgra => reorder_32bit_row::<2, 1, 0, 3>(row, output),
                ChannelOrder::Rgba => output.copy_from_slice(row),
                ChannelOrder::Argb => reorder_32bit_row::<1, 2, 3, 0>(row, output),
                ChannelOrder::Abgr => reorder_32bit_row::<3, 2, 1, 0>(row, output),
            }
        }
        Some(rgba_data)
    }

    fn reorder_32bit_row<const R: usize, const G: usize, const B: usize, const A: usize>(
        source: &[u8],
        target: &mut [u8],
    ) {
        for (source, target) in source
            .as_chunks::<4>()
            .0
            .iter()
            .zip(target.as_chunks_mut::<4>().0)
        {
            *target = [source[R], source[G], source[B], source[A]];
        }
    }
}
