use cap_rnnoise::{DenoiseState, FRAME_SIZE};
use std::time::Instant;

#[cfg(unix)]
fn cpu_seconds() -> f64 {
    #[repr(C)]
    struct Rusage([u64; 20]);
    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    }
    let mut usage = Rusage([0; 20]);
    unsafe {
        getrusage(0, &mut usage);
    }
    let user_sec = usage.0[0] as i64 as f64;
    let user_usec = (usage.0[1] & 0xffff_ffff) as f64;
    let sys_sec = usage.0[2] as i64 as f64;
    let sys_usec = (usage.0[3] & 0xffff_ffff) as f64;
    user_sec + user_usec / 1e6 + sys_sec + sys_usec / 1e6
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seconds: f64 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(10.0);
    let channels: usize = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1);
    let frames = (seconds * 48_000.0 / FRAME_SIZE as f64) as usize;
    let period = 100usize;
    let patterns: Vec<[f32; FRAME_SIZE]> = (0..period)
        .map(|frame| {
            std::array::from_fn(|sample| {
                let t = (frame * FRAME_SIZE + sample) as f64 / 48_000.0;
                let pitch = 150.0 + 35.0 * (t * 2.1).sin();
                let envelope = ((t * 2.3).sin() * 0.5 + 0.5).powi(2);
                let voice = (t * std::f64::consts::TAU * pitch).sin() * 0.32
                    + (t * std::f64::consts::TAU * pitch * 2.0).sin() * 0.12
                    + (t * std::f64::consts::TAU * pitch * 3.0).sin() * 0.06;
                ((voice * envelope * 0.7) as f32) * 24_000.0
            })
        })
        .collect();
    let mut states: Vec<DenoiseState> = (0..channels).map(|_| DenoiseState::new()).collect();
    let mut out = [[0.0_f32; FRAME_SIZE]; 2];
    let started = Instant::now();
    let cpu_started = cpu_seconds();
    let mut acc = 0_u64;
    for frame in 0..frames {
        let input = &patterns[frame % period];
        for ch in 0..channels {
            let p = states[ch].process_frame(&mut out[ch], input);
            acc = acc.wrapping_add(p.to_bits() as u64);
            for s in out[ch] {
                acc = acc.rotate_left(5).wrapping_add(s.to_bits() as u64);
            }
        }
    }
    let wall = started.elapsed().as_secs_f64();
    let cpu = cpu_seconds() - cpu_started;
    let total_frames = frames * channels;
    println!(
        "frames={total_frames} channels={channels} cpu_s={cpu:.4} wall_s={wall:.4} cpu_us_per_frame={:.3} wall_us_per_frame={:.3} acc={acc:016x}",
        cpu * 1e6 / total_frames as f64,
        wall * 1e6 / total_frames as f64,
    );
}
