use cap_gpui_kernels::rotation::{Plane, Turn};
use std::{hint::black_box, time::Instant};

const TURNS: [(&str, Turn); 3] = [
    ("cw90", Turn::Clockwise90),
    ("180", Turn::Clockwise180),
    ("cw270", Turn::Clockwise270),
];

fn main() {
    println!("arch={}", std::env::consts::ARCH);
    println!("workload,sample,before_ns,after_ns");
    for (name, width, height) in [
        ("720p", 1280usize, 720usize),
        ("1080p", 1920, 1080),
        ("4k", 3840, 2160),
    ] {
        for (label, turn) in TURNS {
            bench::<1>(&format!("{name}-luma-{label}"), width, height, turn);
            bench::<2>(
                &format!("{name}-nv12-chroma-{label}"),
                width / 2,
                height / 2,
                turn,
            );
        }
    }
}

fn bench<const SAMPLE: usize>(name: &str, width: usize, height: usize, turn: Turn) {
    let stride = (width * SAMPLE).next_multiple_of(64);
    let data: Vec<u8> = (0..stride * height)
        .map(|index| (index as u32).wrapping_mul(2_654_435_761).to_le_bytes()[3])
        .collect();
    let source = Plane {
        data: &data,
        stride,
        width,
        height,
    };
    let (dst_width, dst_height) = if turn == Turn::Clockwise180 {
        (width, height)
    } else {
        (height, width)
    };
    let dst_stride = (dst_width * SAMPLE).next_multiple_of(64);
    let mut before = vec![0xa5; dst_stride * dst_height];
    let mut after = before.clone();
    baseline::turn_into::<SAMPLE>(&source, &mut before, dst_stride, turn);
    source.turn_into::<SAMPLE>(&mut after, dst_stride, turn);
    assert!(before == after, "{name}");

    let mut samples = Vec::with_capacity(30);
    for sample in 0..35 {
        let mut old = || {
            let start = Instant::now();
            baseline::turn_into::<SAMPLE>(black_box(&source), &mut before, dst_stride, turn);
            black_box(&mut before);
            start.elapsed().as_nanos()
        };
        let mut new = || {
            let start = Instant::now();
            black_box(&source).turn_into::<SAMPLE>(&mut after, dst_stride, turn);
            black_box(&mut after);
            start.elapsed().as_nanos()
        };
        let (old, new) = if sample % 2 == 0 {
            let old = old();
            (old, new())
        } else {
            let new = new();
            (old(), new)
        };
        if sample >= 5 {
            println!("{name},{},{old},{new}", sample - 5);
            samples.push((old, new));
        }
    }
    let before_ns = median(samples.iter().map(|(before, _)| *before).collect());
    let after_ns = median(samples.iter().map(|(_, after)| *after).collect());
    println!(
        "{name},median,{before_ns},{after_ns},samples={}",
        samples.len()
    );
}

fn median(mut values: Vec<u128>) -> u128 {
    values.sort_unstable();
    let center = values.len() / 2;
    values[center - 1].midpoint(values[center])
}

// The per-sample tile copy import used before this kernel, inlined so before
// and after share one build and the same inputs.
mod baseline {
    use super::{Plane, Turn};

    pub fn turn_into<const SAMPLE: usize>(
        source: &Plane,
        dst: &mut [u8],
        dst_stride: usize,
        turn: Turn,
    ) {
        let (width, height) = (source.width, source.height);
        match turn {
            Turn::Clockwise90 => {
                copy_tiles::<SAMPLE>(source, dst, dst_stride, |x, y| (height - 1 - y, x))
            }
            Turn::Clockwise180 => copy_tiles::<SAMPLE>(source, dst, dst_stride, |x, y| {
                (width - 1 - x, height - 1 - y)
            }),
            Turn::Clockwise270 => {
                copy_tiles::<SAMPLE>(source, dst, dst_stride, |x, y| (y, width - 1 - x))
            }
        }
    }

    fn copy_tiles<const SAMPLE: usize>(
        source: &Plane,
        dst: &mut [u8],
        dst_stride: usize,
        destination: impl Fn(usize, usize) -> (usize, usize),
    ) {
        const TILE: usize = 64;
        for tile_y in (0..source.height).step_by(TILE) {
            for tile_x in (0..source.width).step_by(TILE) {
                for y in tile_y..(tile_y + TILE).min(source.height) {
                    let row = &source.data[y * source.stride..];
                    for x in tile_x..(tile_x + TILE).min(source.width) {
                        let (dst_x, dst_y) = destination(x, y);
                        let to = dst_y * dst_stride + dst_x * SAMPLE;
                        let from = x * SAMPLE;
                        dst[to..to + SAMPLE].copy_from_slice(&row[from..from + SAMPLE]);
                    }
                }
            }
        }
    }
}
