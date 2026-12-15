//! Run: cargo run --release -p cap-audio --features test-support --example audio-peaks-benchmark -- 3600 1

#[cfg(feature = "test-support")]
use std::{
    fs,
    hint::black_box,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

#[cfg(not(feature = "test-support"))]
fn main() {
    eprintln!(
        "run with --features test-support so the forced-resampler baseline is available:\n  cargo run --release -p cap-audio --features test-support --example audio-peaks-benchmark -- <seconds> [channels]"
    );
}

#[cfg(feature = "test-support")]
fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

#[cfg(feature = "test-support")]
fn run() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let seconds: usize = arguments
        .next()
        .unwrap_or_else(|| "3600".into())
        .parse()
        .map_err(|_| "seconds must be an integer".to_string())?;
    let channels: u16 = arguments
        .next()
        .unwrap_or_else(|| "1".into())
        .parse()
        .map_err(|_| "channels must be 1 or 2".to_string())?;
    if seconds == 0 || seconds > 24 * 3600 || !(1..=2).contains(&channels) {
        return Err("expected seconds 1..=86400 and channels 1..=2".into());
    }
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let existing = std::env::var_os("CAP_BENCH_AUDIO_FIXTURE").map(PathBuf::from);
    let fixture = existing
        .clone()
        .unwrap_or_else(|| directory.path().join("fixture.wav"));
    let (generate_ms, fixture_bytes) = if existing.is_some() {
        let bytes = fs::metadata(&fixture)
            .map_err(|error| error.to_string())?
            .len();
        (0.0, bytes)
    } else {
        let generate_started = Instant::now();
        write_f32_wav(&fixture, 48_000, channels, 48_000 * seconds)?;
        let generate_ms = generate_started.elapsed().as_secs_f64() * 1000.0;
        let bytes = fs::metadata(&fixture)
            .map_err(|error| error.to_string())?
            .len();
        (generate_ms, bytes)
    };

    let sidecar = cap_audio::peaks_sidecar_path(&fixture);
    let mut legacy_runs = Vec::new();
    let mut cold_runs = Vec::new();
    let cancel = AtomicBool::new(false);
    let mut legacy_peaks = Vec::new();
    let mut cold = None;
    for _ in 0..3 {
        let _ = fs::remove_file(&sidecar);
        let legacy_started = Instant::now();
        legacy_peaks = legacy_track_peaks(&fixture)?;
        legacy_runs.push(legacy_started.elapsed().as_secs_f64() * 1000.0);
        let _ = fs::remove_file(&sidecar);
        while sidecar.exists() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let cold_started = Instant::now();
        let computed = cap_audio::load_or_compute_peaks(&fixture, &cancel)?;
        cold_runs.push(cold_started.elapsed().as_secs_f64() * 1000.0);
        cold = Some(computed);
    }
    legacy_runs.sort_by(f64::total_cmp);
    cold_runs.sort_by(f64::total_cmp);
    let legacy_ms = legacy_runs[0];
    let cold_ms = cold_runs[0];
    let cold = cold.ok_or("cold pipeline did not run")?;
    let bit_exact = legacy_peaks.len() == cold.peaks.len()
        && legacy_peaks
            .iter()
            .zip(&cold.peaks)
            .all(|(left, right)| left.to_bits() == right.to_bits());

    let mut warm_load_ms = Vec::new();
    let mut sidecar_read_ms = Vec::new();
    for _ in 0..30 {
        let started = Instant::now();
        let loaded = black_box(cap_audio::load_or_compute_peaks(&fixture, &cancel)?);
        warm_load_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        black_box(loaded);
        let started = Instant::now();
        let read = black_box(cap_audio::read_peaks_sidecar(&fixture));
        sidecar_read_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        if read.is_none() {
            return Err("warm sidecar read failed".into());
        }
    }
    warm_load_ms.sort_by(f64::total_cmp);
    sidecar_read_ms.sort_by(f64::total_cmp);

    let warm_loader_ms = warm_loader_peaks_ms(&fixture)?;
    std::thread::sleep(std::time::Duration::from_millis(20));
    let _ = fs::remove_file(&sidecar);
    while sidecar.exists() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let new_loader_cold_ms = new_loader_peaks_ms(&fixture, Some(&legacy_peaks))?;
    let mut rewritten_sidecar = false;
    for _ in 0..1000 {
        if cap_audio::read_peaks_sidecar(&fixture).is_some() {
            rewritten_sidecar = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    if !rewritten_sidecar {
        return Err("cold progressive loader did not persist its sidecar".into());
    }
    let legacy_loader = legacy_loader_peaks_ms(&fixture);

    let decode_fixture = directory.path().join("decode.wav");
    let decode_seconds = seconds.min(300);
    write_f32_wav(&decode_fixture, 48_000, 2, 48_000 * decode_seconds)?;
    let mut decode_fast = Vec::new();
    let mut decode_resampled = Vec::new();
    for run in 0..3 {
        let started = Instant::now();
        let fast = black_box(AudioData::from_file(&decode_fixture).map_err(|e| e.to_string())?);
        decode_fast.push(started.elapsed().as_secs_f64() * 1000.0);
        let started = Instant::now();
        let reference = black_box(
            AudioData::from_file_with_resampler(&decode_fixture).map_err(|e| e.to_string())?,
        );
        decode_resampled.push(started.elapsed().as_secs_f64() * 1000.0);
        if run == 0 {
            if fast.samples().len() != reference.samples().len()
                || !fast
                    .samples()
                    .iter()
                    .zip(reference.samples())
                    .all(|(actual, expected)| actual.to_bits() == expected.to_bits())
            {
                return Err("decode fast path differs from forced resampler".into());
            }
        }
    }
    decode_fast.sort_by(f64::total_cmp);
    decode_resampled.sort_by(f64::total_cmp);
    let mut stream_fast = Vec::new();
    let mut stream_resampled = Vec::new();
    for _ in 0..3 {
        let started = Instant::now();
        let frames = stream_drain(&decode_fixture, false)?;
        stream_fast.push(started.elapsed().as_secs_f64() * 1000.0);
        let started = Instant::now();
        let reference_frames = stream_drain(&decode_fixture, true)?;
        stream_resampled.push(started.elapsed().as_secs_f64() * 1000.0);
        if frames != reference_frames {
            return Err("stream fast path differs from forced resampler".into());
        }
    }
    stream_fast.sort_by(f64::total_cmp);
    stream_resampled.sort_by(f64::total_cmp);

    let warm_min_ms = warm_load_ms[0].min(sidecar_read_ms[0]);
    let report = serde_json::json!({
        "fixture": {
            "path": fixture,
            "seconds": seconds,
            "channels": cold.channels,
            "sample_rate": cold.sample_rate,
            "bytes": fixture_bytes,
            "generateMs": generate_ms,
            "frames": cold.frames,
            "peaks": cold.peaks.len(),
        },
        "legacyChunkedPeaksMs": legacy_ms,
        "coldLoadOrComputePeaksMs": cold_ms,
        "warmLoadOrComputePeaksMs": {
            "min": warm_load_ms[0],
            "median": warm_load_ms[warm_load_ms.len() / 2],
        },
        "warmSidecarReadMs": {
            "min": sidecar_read_ms[0],
            "median": sidecar_read_ms[sidecar_read_ms.len() / 2],
        },
        "readinessSpeedupVsLegacy": legacy_ms / warm_min_ms.max(f64::EPSILON),
        "readinessSpeedupVsCold": cold_ms / warm_min_ms.max(f64::EPSILON),
        "coldPipelineSpeedupVsLegacy": legacy_ms / cold_ms.max(f64::EPSILON),
        "peaksBitExact": bit_exact,
        "waveformLoader": {
            "legacyDecodeAndScanMs": legacy_loader,
            "newColdProgressivePeaksMs": new_loader_cold_ms,
            "newWarmSidecarPeaksMs": warm_loader_ms,
        },
        "decodeFastPath": {
            "seconds": decode_seconds,
            "channels": 2,
            "fromFileFastMsMin": decode_fast[0],
            "fromFileResampledMsMin": decode_resampled[0],
            "fromFileSpeedup": decode_resampled[0] / decode_fast[0].max(f64::EPSILON),
            "streamFastMsMin": stream_fast[0],
            "streamResampledMsMin": stream_resampled[0],
            "streamSpeedup": stream_resampled[0] / stream_fast[0].max(f64::EPSILON),
            "bitExact": true,
        },
    });
    println!("{report}");
    Ok(())
}

#[cfg(feature = "test-support")]
fn write_f32_wav(path: &Path, rate: u32, channels: u16, frames: usize) -> Result<(), String> {
    let data_size = (frames * usize::from(channels) * 4) as u64;
    if data_size > u64::from(u32::MAX) {
        return Err("fixture exceeds the 4 GiB WAV header limit; use mono or fewer seconds".into());
    }
    let data_size = data_size as u32;
    let file = fs::File::create(path).map_err(|error| error.to_string())?;
    let mut writer = BufWriter::with_capacity(1 << 20, file);
    writer.write_all(b"RIFF").map_err(|e| e.to_string())?;
    writer
        .write_all(&(36 + data_size).to_le_bytes())
        .map_err(|e| e.to_string())?;
    writer.write_all(b"WAVEfmt ").map_err(|e| e.to_string())?;
    writer
        .write_all(&16u32.to_le_bytes())
        .map_err(|e| e.to_string())?;
    writer
        .write_all(&3u16.to_le_bytes())
        .map_err(|e| e.to_string())?;
    writer
        .write_all(&channels.to_le_bytes())
        .map_err(|e| e.to_string())?;
    writer
        .write_all(&rate.to_le_bytes())
        .map_err(|e| e.to_string())?;
    writer
        .write_all(&(rate * u32::from(channels) * 4).to_le_bytes())
        .map_err(|e| e.to_string())?;
    writer
        .write_all(&(channels * 4).to_le_bytes())
        .map_err(|e| e.to_string())?;
    writer
        .write_all(&32u16.to_le_bytes())
        .map_err(|e| e.to_string())?;
    writer.write_all(b"data").map_err(|e| e.to_string())?;
    writer
        .write_all(&data_size.to_le_bytes())
        .map_err(|e| e.to_string())?;

    let block_frames = 48_000usize;
    let mut state = 0x1234_5678_u32;
    let mut block = Vec::with_capacity(block_frames * usize::from(channels) * 4);
    for frame in 0..block_frames {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let base = (state as f32 / u32::MAX as f32 * 2.0 - 1.0)
            * (0.25
                + 0.25
                    * (frame as f32 * std::f32::consts::TAU * 3.0 / 48_000.0)
                        .sin()
                        .abs());
        for channel in 0..channels {
            let value = if channel == 0 { base } else { base * 0.5 };
            block.extend_from_slice(&value.to_le_bytes());
        }
    }
    let full_blocks = frames / block_frames;
    for _ in 0..full_blocks {
        writer.write_all(&block).map_err(|e| e.to_string())?;
    }
    let remaining = frames % block_frames;
    if remaining > 0 {
        let bytes = remaining * usize::from(channels) * 4;
        writer
            .write_all(&block[..bytes])
            .map_err(|e| e.to_string())?;
    }
    writer.flush().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(feature = "test-support")]
fn legacy_track_peaks(path: &Path) -> Result<Vec<f32>, String> {
    let chunk_frames = AudioData::SAMPLE_RATE as usize * 60;
    let mut peaks = Vec::new();
    let mut start = 0usize;
    loop {
        let chunk = AudioData::from_file_range_with_resampler(path, start, start + chunk_frames)
            .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        let frames = chunk.sample_count();
        if frames == 0 {
            break;
        }
        peaks.extend(cap_audio::waveform_peaks(
            [chunk.samples()],
            chunk.channels(),
        ));
        start += chunk_frames;
    }
    Ok(peaks)
}

#[cfg(feature = "test-support")]
fn legacy_loader_peaks_ms(path: &Path) -> f64 {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let started = Instant::now();
        let loader = cap_audio::ProgressiveAudio::spawn(path.to_path_buf(), "benchmark".into());
        let audio = loader.get().await.unwrap().unwrap();
        let slices = audio.sample_slices().collect::<Vec<_>>();
        black_box(cap_audio::waveform_peaks(slices, audio.channels()));
        started.elapsed().as_secs_f64() * 1000.0
    })
}

#[cfg(feature = "test-support")]
fn warm_loader_peaks_ms(path: &Path) -> Result<f64, String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let loader = cap_audio::ProgressiveAudio::spawn(path.to_path_buf(), "benchmark".into());
        let mut timings = Vec::new();
        for _ in 0..10 {
            let started = Instant::now();
            let peaks = loader.peaks().await.map_err(|e| e)?;
            timings.push(started.elapsed().as_secs_f64() * 1000.0);
            black_box(&peaks);
        }
        timings.sort_by(f64::total_cmp);
        drop(loader);
        Ok(timings[0])
    })
}

#[cfg(feature = "test-support")]
fn new_loader_peaks_ms(path: &Path, expected: Option<&[f32]>) -> Result<f64, String> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let started = Instant::now();
        let loader = cap_audio::ProgressiveAudio::spawn(path.to_path_buf(), "benchmark".into());
        let peaks = loader.peaks().await.map_err(|e| e)?;
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        black_box(&peaks);
        if let (Some(expected), Some(peaks)) = (expected, &peaks) {
            if expected.len() != peaks.len()
                || !expected
                    .iter()
                    .zip(peaks.iter())
                    .all(|(left, right)| left.to_bits() == right.to_bits())
            {
                return Err("progressive peaks differed from legacy peaks".into());
            }
        }
        drop(loader);
        Ok(elapsed)
    })
}

#[cfg(feature = "test-support")]
fn stream_drain(path: &Path, force_resample: bool) -> Result<usize, String> {
    let mut stream = AudioStream::open_with_force_resample(
        path,
        Arc::new(AtomicBool::new(false)),
        force_resample,
    )
    .map_err(|error| error.to_string())?;
    let mut buffer = Vec::new();
    let mut samples = 0usize;
    loop {
        match stream
            .read_chunk_into(12_000, &mut buffer)
            .map_err(|error| error.to_string())?
        {
            ChunkReadInto::Chunk { frames, .. } => {
                samples = samples
                    .checked_add(frames * usize::from(stream.channels()))
                    .ok_or("overflow")?;
                black_box(&buffer);
            }
            ChunkReadInto::Eof { .. } => return Ok(samples),
        }
    }
}

#[cfg(feature = "test-support")]
use cap_audio::{AudioData, AudioStream, ChunkReadInto};
