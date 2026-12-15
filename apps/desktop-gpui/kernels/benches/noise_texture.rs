use cap_gpui_kernels::texture as candidate;
use std::{hint::black_box, time::Instant};

type Noise = fn(u32, u32, f32) -> image::RgbaImage;
const TEXTURES_PER_SAMPLE: u32 = 8;

fn timed(noise: Noise, width: u32, height: u32, frequency: f32) -> u128 {
    let start = Instant::now();
    for _ in 0..TEXTURES_PER_SAMPLE {
        black_box(noise(
            black_box(width),
            black_box(height),
            black_box(frequency),
        ));
    }
    start.elapsed().as_nanos() / u128::from(TEXTURES_PER_SAMPLE)
}

fn base_frequency(scale: f32) -> f32 {
    ((0.3 + ((100. - scale) / 100.) * 1.2) * 1000.).round() / 1000.
}

fn main() {
    println!("workload,width,height,base_frequency,textures_per_sample,sample,before_ns,after_ns");
    for (name, width, height, scale) in [
        ("sidebar-grain-scale-1", 374u32, 112u32, 1f32),
        ("sidebar-grain-scale-3-default", 374, 112, 3.),
        ("sidebar-grain-scale-50", 374, 112, 50.),
        ("sidebar-grain-scale-100", 374, 112, 100.),
    ] {
        let frequency = base_frequency(scale);
        assert!(
            baseline::noise_texture_bgra(width, height, frequency)
                == candidate::noise_texture_bgra(width, height, frequency),
            "{name}"
        );
        let mut samples = Vec::new();
        for sample in 0..35 {
            let (old, new) = if sample % 2 == 0 {
                let old = timed(baseline::noise_texture_bgra, width, height, frequency);
                (
                    old,
                    timed(candidate::noise_texture_bgra, width, height, frequency),
                )
            } else {
                let new = timed(candidate::noise_texture_bgra, width, height, frequency);
                (
                    timed(baseline::noise_texture_bgra, width, height, frequency),
                    new,
                )
            };
            if sample >= 5 {
                samples.push((old, new));
                println!(
                    "{name},{width},{height},{frequency},{TEXTURES_PER_SAMPLE},{},{old},{new}",
                    sample - 5
                );
            }
        }
        let median = |pick: fn(&(u128, u128)) -> u128| {
            let mut values: Vec<u128> = samples.iter().map(pick).collect();
            values.sort_unstable();
            values[values.len() / 2]
        };
        let (old, new) = (median(|s| s.0), median(|s| s.1));
        eprintln!(
            "{name}: median {:.3} ms -> {:.3} ms ({:.2}x)",
            old as f64 / 1e6,
            new as f64 / 1e6,
            old as f64 / new as f64
        );
    }
}

// The previous per-pixel implementation, inlined so before/after share one
// build and the same inputs.
mod baseline {
    pub fn noise_texture_bgra(width: u32, height: u32, base_frequency: f32) -> image::RgbaImage {
        let mut rgba = image::RgbaImage::new(width.max(1), height.max(1));
        for (x, y, pixel) in rgba.enumerate_pixels_mut() {
            let value = fractal_noise(x as f32 * base_frequency, y as f32 * base_frequency, 0);
            let alpha = fractal_noise(x as f32 * base_frequency, y as f32 * base_frequency, 7);
            let level = (value.clamp(0., 1.) * 255.) as u8;
            *pixel = image::Rgba([level, level, level, (alpha.clamp(0., 1.) * 255.) as u8]);
        }
        rgba
    }

    fn fractal_noise(x: f32, y: f32, seed: u32) -> f32 {
        let (mut value, mut amplitude, mut total, mut frequency) = (0., 1., 0., 1.);
        for octave in 0..4 {
            value += amplitude * value_noise(x * frequency, y * frequency, seed + octave);
            total += amplitude;
            amplitude *= 0.5;
            frequency *= 2.;
        }
        value / total
    }

    fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (sx, sy) = (fx * fx * (3. - 2. * fx), fy * fy * (3. - 2. * fy));
        let (x0, y0) = (x0 as i32, y0 as i32);
        let corner = |dx: i32, dy: i32| lattice(x0 + dx, y0 + dy, seed);
        let top = corner(0, 0) + sx * (corner(1, 0) - corner(0, 0));
        let bottom = corner(0, 1) + sx * (corner(1, 1) - corner(0, 1));
        top + sy * (bottom - top)
    }

    fn lattice(x: i32, y: i32, seed: u32) -> f32 {
        let mut hash = (x as u32)
            .wrapping_mul(374_761_393)
            .wrapping_add((y as u32).wrapping_mul(668_265_263))
            .wrapping_add(seed.wrapping_mul(2_246_822_519));
        hash = (hash ^ (hash >> 13)).wrapping_mul(1_274_126_177);
        f32::from((hash ^ (hash >> 16)) as u16) / 65_535.
    }
}
