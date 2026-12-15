use cap_audio::{AudioData, VOICE_PROFILE_SAMPLES, VoiceProfile};
use cap_editor::audio_stems::{
    STEM_BLOCK_FRAMES, StemRecipe, StemStore, WindowSource, build_stem_from_path,
    render_anchored_block,
};
use cap_project::VoiceIsolation;
use std::{
    error::Error,
    fs::File,
    io::{BufWriter, Write},
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

fn voice_sample(frame: usize, channel: usize) -> f32 {
    let t = frame as f64 / 48_000.0;
    let envelope = ((t * 2.3).sin() * 0.5 + 0.5).powi(2);
    let pitch = 150.0 + 35.0 * (t * 2.1).sin();
    let mut state = (frame as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (channel as u64 + 1);
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    let noise = (state >> 40) as f64 / (1u64 << 24) as f64 - 0.5;
    let voice = (t * std::f64::consts::TAU * pitch).sin() * 0.32
        + (t * std::f64::consts::TAU * pitch * 2.0).sin() * 0.12
        + (t * std::f64::consts::TAU * pitch * 3.0).sin() * 0.06;
    let value = ((voice + noise * 0.18) * envelope * 0.7) as f32;
    if channel == 0 { value } else { value * 0.8 }
}

fn write_wav(path: &PathBuf, seconds: f64, channels: u16) -> Result<(), Box<dyn Error>> {
    let frames = (seconds * 48_000.0).round() as usize;
    let data_bytes = frames as u64 * u64::from(channels) * 2;
    let file = File::create(path)?;
    let mut writer = BufWriter::with_capacity(1 << 20, file);
    writer.write_all(b"RIFF")?;
    writer.write_all(&((36 + data_bytes) as u32).to_le_bytes())?;
    writer.write_all(b"WAVEfmt ")?;
    writer.write_all(&16u32.to_le_bytes())?;
    writer.write_all(&1u16.to_le_bytes())?;
    writer.write_all(&channels.to_le_bytes())?;
    writer.write_all(&48_000u32.to_le_bytes())?;
    writer.write_all(&(48_000u32 * u32::from(channels) * 2).to_le_bytes())?;
    writer.write_all(&(channels * 2).to_le_bytes())?;
    writer.write_all(&16u16.to_le_bytes())?;
    writer.write_all(b"data")?;
    writer.write_all(&(data_bytes as u32).to_le_bytes())?;
    let mut buffer = Vec::with_capacity(4096 * usize::from(channels) * 2);
    for frame in 0..frames {
        buffer.clear();
        for channel in 0..usize::from(channels) {
            let sample = voice_sample(frame, channel);
            let pcm = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
            buffer.extend_from_slice(&pcm.to_le_bytes());
        }
        writer.write_all(&buffer)?;
    }
    writer.flush()?;
    Ok(())
}

#[cfg(unix)]
fn cpu_seconds() -> f64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    unsafe {
        libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr());
        let usage = usage.assume_init();
        usage.ru_utime.tv_sec as f64
            + usage.ru_utime.tv_usec as f64 / 1e6
            + usage.ru_stime.tv_sec as f64
            + usage.ru_stime.tv_usec as f64 / 1e6
    }
}

#[cfg(unix)]
fn peak_rss_mb() -> f64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    unsafe {
        libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr());
        let maxrss = usage.assume_init().ru_maxrss as f64;
        if cfg!(target_os = "macos") {
            maxrss / (1024.0 * 1024.0)
        } else {
            maxrss / 1024.0
        }
    }
}

#[cfg(not(unix))]
fn cpu_seconds() -> f64 {
    0.0
}

#[cfg(not(unix))]
fn peak_rss_mb() -> f64 {
    0.0
}

fn bench_build(path: &PathBuf, channels: u16, threads: usize) -> Result<(), Box<dyn Error>> {
    ffmpeg::init()?;
    ffmpeg::log::set_level(ffmpeg::log::Level::Error);

    let started = Instant::now();
    let seed = AudioData::from_file_range(path, 0, VOICE_PROFILE_SAMPLES)?;
    let seed_len = seed.sample_count();
    let decode_seed = started.elapsed().as_secs_f64();
    let started = Instant::now();
    let profile = VoiceProfile::analyze(&seed);
    let analyze = started.elapsed().as_secs_f64();
    drop(seed);
    println!(
        "channels={channels} seed_frames={seed_len} seed_decode_s={decode_seed:.4} profile_analyze_s={analyze:.4} profile={profile:?}"
    );

    let probe_frames = STEM_BLOCK_FRAMES * 4 + 17_321;
    let window_data = AudioData::from_file_range(path, 0, probe_frames)?;
    let raw = window_data.samples();
    let total = window_data.sample_count();
    let source = WindowSource::new(raw, channels, total);
    let block_count = total.div_ceil(STEM_BLOCK_FRAMES);
    let started = Instant::now();
    let mut peak = 0.0_f32;
    for block in 0..block_count {
        let start = block * STEM_BLOCK_FRAMES;
        let end = (start + STEM_BLOCK_FRAMES).min(total);
        let out = render_anchored_block(
            &source,
            start,
            end,
            None,
            Some(VoiceIsolation::Balanced),
            profile,
        );
        peak = out.iter().fold(peak, |acc, value| acc.max(value.abs()));
    }
    let block_wall = started.elapsed().as_secs_f64();
    println!(
        "blocks={block_count} block_frames={STEM_BLOCK_FRAMES} anchored_block_total_s={block_wall:.4} per_block_ms={:.3} peak_sample={peak:.4}",
        block_wall * 1000.0 / block_count as f64
    );

    let recipe = StemRecipe::voice(path, channels, Some(VoiceIsolation::Balanced), None)?;
    let cache = tempfile::tempdir()?;
    let store = StemStore::new(cache.path().to_path_buf(), 8 << 30, threads);
    let started = Instant::now();
    let cpu_before = cpu_seconds();
    let file = store.get_or_build(&recipe, |temp, workers| {
        let cancel = Arc::new(AtomicBool::new(false));
        build_stem_from_path(&recipe, temp, workers, &cancel, &cancel)
    })?;
    let wall = started.elapsed().as_secs_f64();
    let cpu = cpu_seconds() - cpu_before;
    let frames = file.frames();
    println!(
        "stem_build frames={frames} seconds={:.1} channels={channels} threads={threads} wall_s={wall:.4} cpu_s={cpu:.4} cpu_per_wall={:.2} stem_bytes={}",
        frames as f64 / 48_000.0,
        cpu / wall.max(1e-9),
        file.frames() * usize::from(channels) * 4
    );
    let started = Instant::now();
    let warm = store.open(&recipe);
    let warm_ms = started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "warm_open hit={} warm_ms={warm_ms:.3} peak_rss_mb={:.1}",
        warm.is_some(),
        peak_rss_mb()
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().ok_or("usage: studio-sound-bench gen <wav> <seconds> <channels> | bench <wav> <channels> <threads>")?;
    let command = command.to_string_lossy();
    match command.as_ref() {
        "gen" => {
            let path = PathBuf::from(args.next().ok_or("missing path")?);
            let seconds: f64 = args
                .next()
                .ok_or("missing seconds")?
                .to_string_lossy()
                .parse()?;
            let channels: u16 = args
                .next()
                .ok_or("missing channels")?
                .to_string_lossy()
                .parse()?;
            let started = Instant::now();
            write_wav(&path, seconds, channels)?;
            println!(
                "generated {} in {:.3}s",
                path.display(),
                started.elapsed().as_secs_f64()
            );
        }
        "bench" => {
            let path = PathBuf::from(args.next().ok_or("missing path")?);
            let channels: u16 = args
                .next()
                .ok_or("missing channels")?
                .to_string_lossy()
                .parse()?;
            let threads: usize = args
                .next()
                .ok_or("missing threads")?
                .to_string_lossy()
                .parse()?;
            bench_build(&path, channels, threads)?;
        }
        "decode" => {
            let path = PathBuf::from(args.next().ok_or("missing path")?);
            ffmpeg::init()?;
            let started = Instant::now();
            let cpu_before = cpu_seconds();
            let mut stream = cap_audio::AudioStream::open(&path, Arc::new(AtomicBool::new(false)))?;
            let mut frames = 0usize;
            while let cap_audio::ChunkRead::Chunk(chunk) = stream.read_chunk(48_000)? {
                frames += chunk.samples.len() / usize::from(chunk.channels);
            }
            let wall = started.elapsed().as_secs_f64();
            let cpu = cpu_seconds() - cpu_before;
            println!(
                "decode {} frames={frames} seconds={:.1} wall_s={wall:.4} cpu_s={cpu:.4} peak_rss_mb={:.1}",
                path.display(),
                frames as f64 / 48_000.0,
                peak_rss_mb()
            );
        }
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
