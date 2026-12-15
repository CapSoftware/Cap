use cap_export::audio::{AudioExportFormat, export_audio};
use cap_project::{ProjectConfiguration, RecordingMeta, TimelineConfiguration};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

fn env_number(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn env_string(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

fn write_wav_fixture(path: &Path, seconds: f64, channels: u16, seed: u32) {
    let frames = (seconds * 48_000.0).round() as usize;
    let data_bytes = (frames * usize::from(channels) * 2) as u32;
    let file = File::create(path).unwrap();
    let mut writer = BufWriter::with_capacity(1 << 20, file);
    writer.write_all(b"RIFF").unwrap();
    writer.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    writer.write_all(b"WAVEfmt ").unwrap();
    writer.write_all(&16u32.to_le_bytes()).unwrap();
    writer.write_all(&1u16.to_le_bytes()).unwrap();
    writer.write_all(&channels.to_le_bytes()).unwrap();
    writer.write_all(&48_000u32.to_le_bytes()).unwrap();
    writer
        .write_all(&(48_000u32 * u32::from(channels) * 2).to_le_bytes())
        .unwrap();
    writer.write_all(&(channels * 2).to_le_bytes()).unwrap();
    writer.write_all(&16u16.to_le_bytes()).unwrap();
    writer.write_all(b"data").unwrap();
    writer.write_all(&data_bytes.to_le_bytes()).unwrap();

    let pattern_frames = 48_000usize;
    let mut pattern = Vec::with_capacity(pattern_frames * usize::from(channels) * 2);
    for frame in 0..pattern_frames {
        let t = frame as f64 / 48_000.0;
        let base = (t * std::f64::consts::TAU * (220.0 + seed as f64 * 37.0)).sin() * 0.35
            + (t * std::f64::consts::TAU * 417.0).sin() * 0.1;
        for channel in 0..usize::from(channels) {
            let value = ((base + channel as f64 * 0.01) * 30_000.0) as i16;
            pattern.extend_from_slice(&value.to_le_bytes());
        }
    }
    let mut remaining = frames;
    while remaining > 0 {
        let count = remaining.min(pattern_frames);
        writer
            .write_all(&pattern[..count * usize::from(channels) * 2])
            .unwrap();
        remaining -= count;
    }
    writer.flush().unwrap();
}

#[test]
#[ignore]
fn prepare_audio_benchmark_fixture() {
    ffmpeg::init().unwrap();
    let directory = PathBuf::from(std::env::var_os("CAP_AUDIO_BENCH_DIR").unwrap());
    let seconds = env_number("CAP_AUDIO_BENCH_SECONDS", 60.0);
    let tracks = env_string("CAP_AUDIO_BENCH_TRACKS", "stereo");
    std::fs::create_dir_all(&directory).unwrap();

    let mono = tracks == "mono";
    write_wav_fixture(
        &directory.join("mic.wav"),
        seconds,
        if mono { 1 } else { 2 },
        1,
    );
    if !mono {
        write_wav_fixture(&directory.join("system.wav"), seconds, 2, 2);
    }
    cap_enc_ffmpeg::standin::write_black_standin(
        &directory.join("display.mp4"),
        64,
        64,
        30,
        Duration::from_secs_f64(seconds),
        &["libx264"],
    )
    .unwrap();
    let meta = if mono {
        serde_json::json!({
            "pretty_name": "Audio benchmark",
            "segments": [{
                "display": { "path": "display.mp4" },
                "mic": { "path": "mic.wav" }
            }]
        })
    } else {
        serde_json::json!({
            "pretty_name": "Audio benchmark",
            "segments": [{
                "display": { "path": "display.mp4" },
                "mic": { "path": "mic.wav" },
                "system_audio": { "path": "system.wav" }
            }]
        })
    };
    std::fs::write(
        directory.join("recording-meta.json"),
        serde_json::to_vec(&meta).unwrap(),
    )
    .unwrap();
    let mut config = ProjectConfiguration::for_new_project();
    config.timeline = Some(
        serde_json::from_value::<TimelineConfiguration>(serde_json::json!({
            "segments": [{
                "recordingSegment": 0,
                "start": 0.0,
                "end": seconds,
                "timescale": 1.0
            }],
            "zoomSegments": []
        }))
        .unwrap(),
    );
    config.write(&directory).unwrap();
    RecordingMeta::load_for_project(&directory).unwrap();
    eprintln!(
        "FIXTURE_READY dir={} seconds={seconds} tracks={tracks}",
        directory.display()
    );
}

fn process_cpu_seconds() -> (f64, f64) {
    #[cfg(unix)]
    unsafe {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) == 0 {
            let usage = usage.assume_init();
            return (
                usage.ru_utime.tv_sec as f64 + usage.ru_utime.tv_usec as f64 / 1_000_000.0,
                usage.ru_stime.tv_sec as f64 + usage.ru_stime.tv_usec as f64 / 1_000_000.0,
            );
        }
    }
    (0.0, 0.0)
}

fn file_hash(path: &Path) -> (u64, u64) {
    let mut file = File::open(path).unwrap();
    let mut buffer = vec![0u8; 1 << 20];
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut bytes = 0u64;
    loop {
        let read = std::io::Read::read(&mut file, &mut buffer).unwrap();
        if read == 0 {
            break;
        }
        bytes += read as u64;
        for &byte in &buffer[..read] {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    (hash, bytes)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn audio_export_benchmark() {
    ffmpeg::init().unwrap();
    let directory = PathBuf::from(std::env::var_os("CAP_AUDIO_BENCH_DIR").unwrap());
    let formats = env_string("CAP_AUDIO_BENCH_FORMATS", "wav,mp3");
    let save_dir = std::env::var_os("CAP_AUDIO_BENCH_SAVE").map(PathBuf::from);
    let seconds = env_number("CAP_AUDIO_BENCH_SECONDS", 60.0);
    let tracks = env_string("CAP_AUDIO_BENCH_TRACKS", "stereo");
    for name in formats.split(',') {
        let format = match name.trim() {
            "wav" => AudioExportFormat::Wav,
            "mp3" => AudioExportFormat::Mp3,
            other => panic!("unknown benchmark format {other}"),
        };
        let output = directory.join(format!("bench.{}", format.extension()));
        let _ = std::fs::remove_file(&output);
        let (cpu_user_before, cpu_sys_before) = process_cpu_seconds();
        let started = Instant::now();
        export_audio(
            directory.clone(),
            None,
            format,
            output.clone(),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await
        .unwrap();
        let wall = started.elapsed().as_secs_f64();
        let (cpu_user_after, cpu_sys_after) = process_cpu_seconds();
        let (hash, bytes) = file_hash(&output);
        eprintln!(
            "EXPORT_BENCH format={name} tracks={tracks} seconds={seconds:.3} wall={wall:.4} cpu_user={:.4} cpu_sys={:.4} bytes={bytes} hash={hash:016x}",
            (cpu_user_after - cpu_user_before).max(0.0),
            (cpu_sys_after - cpu_sys_before).max(0.0),
        );
        if let Some(save_dir) = &save_dir {
            std::fs::create_dir_all(save_dir).unwrap();
            let saved = save_dir.join(format!(
                "{}_{}.{}",
                seconds.round() as u64,
                tracks,
                format.extension()
            ));
            std::fs::copy(&output, &saved).unwrap();
            eprintln!("EXPORT_SAVED {}", saved.display());
        }
    }
}
