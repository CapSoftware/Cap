use cap_gpui_kernels::scroll::{Profile, profile_error};
use std::{hint::black_box, time::Instant};

fn sweep(a: &[Profile], b: &[Profile]) {
    let limit = (a.len() - a.len() / 8) as i32;
    for shift in -limit..=limit {
        let n = a.len() - shift.unsigned_abs() as usize;
        let x = shift.max(0) as usize;
        let y = (-shift).max(0) as usize;
        black_box(profile_error(&a[x..x + n], &b[y..y + n], (n / 64).max(1)));
    }
}

fn main() {
    for n in [1080, 2160] {
        let rows: Vec<Profile> = (0..2 * n)
            .map(|i| std::array::from_fn(|j| (i * 71 + j * 13 + i * j) as u8))
            .collect();
        let (a, b) = rows.split_at(n);
        let mut samples = Vec::new();
        for _ in 0..23 {
            let start = Instant::now();
            for _ in 0..20 {
                sweep(black_box(a), black_box(b));
            }
            samples.push(start.elapsed().as_secs_f64() * 1e6 / 20.0);
        }
        samples.sort_unstable_by(f64::total_cmp);
        println!("{n}: {:.1} us", samples[11]);
    }
}
