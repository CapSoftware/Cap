use cap_audio::{AudioSampleSource, VoiceEnhancer, VoiceProfile, cast_f32_slice_to_bytes};
use std::{error::Error, time::Instant};

struct Samples {
    data: Vec<f32>,
    channels: u16,
}

impl AudioSampleSource for Samples {
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_count(&self) -> usize {
        self.data.len() / usize::from(self.channels)
    }
    fn sample(&self, index: usize) -> Option<&f32> {
        self.data.get(index)
    }
}

fn voice_like(frames: usize, channels: u16, seed: u64) -> Vec<f32> {
    let mut state = seed | 1;
    let mut samples = Vec::with_capacity(frames * usize::from(channels));
    for frame in 0..frames {
        let t = frame as f64 / 48_000.0;
        let envelope = ((t * 2.3).sin() * 0.5 + 0.5).powi(2);
        let pitch = 150.0 + 35.0 * (t * 2.1).sin();
        let voice = (t * std::f64::consts::TAU * pitch).sin() * 0.32
            + (t * std::f64::consts::TAU * pitch * 2.0).sin() * 0.12;
        for channel in 0..channels {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let noise = (state >> 40) as f64 / (1u64 << 24) as f64 - 0.5;
            let value = ((voice + noise * 0.18) * envelope * 0.7) as f32;
            samples.push(if channel == 0 { value } else { value * 0.8 });
        }
    }
    samples
}

#[cfg(unix)]
fn cpu_ms() -> f64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    unsafe {
        libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr());
        let usage = usage.assume_init();
        (usage.ru_utime.tv_sec as f64
            + usage.ru_utime.tv_usec as f64 / 1e6
            + usage.ru_stime.tv_sec as f64
            + usage.ru_stime.tv_usec as f64 / 1e6)
            * 1000.0
    }
}

#[cfg(not(unix))]
fn cpu_ms() -> f64 {
    0.0
}

fn main() -> Result<(), Box<dyn Error>> {
    ffmpeg::init()?;
    ffmpeg::log::set_level(ffmpeg::log::Level::Error);
    let channels: u16 = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let seconds: usize = std::env::args()
        .nth(2)
        .and_then(|value| value.parse().ok())
        .unwrap_or(60);
    let frames = seconds * 48_000;
    let data = voice_like(frames, channels, 7 + u64::from(channels) * 13);
    let source = Samples { data, channels };

    let started = Instant::now();
    let cpu = cpu_ms();
    let profile = VoiceProfile::analyze(&source);
    let analyze_ms = started.elapsed().as_secs_f64() * 1000.0;
    let analyze_cpu_ms = cpu_ms() - cpu;

    let started = Instant::now();
    let cpu = cpu_ms();
    let mut enhancer = VoiceEnhancer::new(channels);
    let output = enhancer.render(&source, 0, source.sample_count());
    let rnnoise_only_ms = started.elapsed().as_secs_f64() * 1000.0;
    let rnnoise_only_cpu_ms = cpu_ms() - cpu;
    let out_len = output.samples().len();

    let started = Instant::now();
    let cpu = cpu_ms();
    let mut enhancer = VoiceEnhancer::with_settings(channels, 0.9, profile);
    let output = enhancer.render(&source, 0, source.sample_count());
    let full_ms = started.elapsed().as_secs_f64() * 1000.0;
    let full_cpu_ms = cpu_ms() - cpu;
    let peak = output
        .samples()
        .iter()
        .fold(0.0_f32, |acc, value| acc.max(value.abs()));
    println!(
        "channels={channels} seconds={seconds} profile={profile:?} analyze_wall_ms={analyze_ms:.2} analyze_cpu_ms={analyze_cpu_ms:.2} rnnoise_wall_ms={rnnoise_only_ms:.2} rnnoise_cpu_ms={rnnoise_only_cpu_ms:.2} full_wall_ms={full_ms:.2} full_cpu_ms={full_cpu_ms:.2} leveler_cpu_ms={:.2} out_samples={out_len} peak={peak:.4}",
        full_cpu_ms - rnnoise_only_cpu_ms
    );
    let _ = std::hint::black_box(unsafe { cast_f32_slice_to_bytes(output.samples()) }.len());
    Ok(())
}
