use cap_export::{
    ExporterBase,
    mp4::{ExportCompression, Mp4ExportSettings},
};
use cap_project::XY;
use std::{
    fs,
    io::Read,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn cpu_times() -> (Duration, Duration) {
    #[cfg(unix)]
    {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            let user = Duration::new(
                usage.ru_utime.tv_sec as u64,
                (usage.ru_utime.tv_usec as u32) * 1000,
            );
            let sys = Duration::new(
                usage.ru_stime.tv_sec as u64,
                (usage.ru_stime.tv_usec as u32) * 1000,
            );
            return (user, sys);
        }
        (Duration::ZERO, Duration::ZERO)
    }
    #[cfg(not(unix))]
    {
        (Duration::ZERO, Duration::ZERO)
    }
}

fn fnv1a_file(path: &Path) -> std::io::Result<(u64, u64)> {
    let mut file = fs::File::open(path)?;
    let mut buffer = vec![0u8; 1 << 20];
    let mut hash = 0xcbf29ce484222325u64;
    let mut size = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        for byte in &buffer[..read] {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    Ok((hash, size))
}

fn make_project(dir: &Path, seconds: u32, width: u32, height: u32, fps: u32) -> Result<(), String> {
    let content = dir.join("content");
    fs::create_dir_all(&content).map_err(|e| e.to_string())?;
    let display = content.join("display.mp4");
    if !display.exists() {
        let ffmpeg = std::env::var("FFMPEG")
            .unwrap_or_else(|_| "/opt/homebrew/opt/ffmpeg@7/bin/ffmpeg".to_string());
        let status = Command::new(ffmpeg)
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=duration={seconds}:size={width}x{height}:rate={fps}"),
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "18",
                "-pix_fmt",
                "yuv420p",
                "-threads",
                "4",
            ])
            .arg(&display)
            .status()
            .map_err(|e| format!("Failed to run ffmpeg: {e}"))?;
        if !status.success() {
            return Err("ffmpeg failed to generate source video".into());
        }
    }
    let meta = serde_json::json!({
        "pretty_name": "Export Video Encode Bench",
        "sharing": null,
        "display": {
            "path": "content/display.mp4",
            "fps": fps,
            "start_time": 0.0
        },
        "camera": null,
        "audio": null,
        "cursor": null
    });
    fs::write(
        dir.join("recording-meta.json"),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    let config = serde_json::json!({
        "aspectRatio": null,
        "background": {
            "source": { "type": "color", "value": [30, 30, 46], "alpha": 255 },
            "blur": 0.0,
            "padding": 0.0,
            "rounding": 0.0,
            "inset": 0,
            "shadow": 0.0
        },
        "camera": { "hide": true, "mirror": false, "position": {}, "rounding": 0.0, "shadow": 0.0, "size": 30.0 },
        "audio": { "mute": true },
        "cursor": { "hideWhenIdle": false, "size": 100, "type": "pointer", "tension": 170.0, "mass": 1.0, "friction": 18.0, "raw": false },
        "hotkeys": { "show": true },
        "timeline": {
            "segments": [{
                "recordingSegment": 0,
                "timescale": 1.0,
                "start": 0.0,
                "end": seconds as f64
            }],
            "zoomSegments": []
        }
    });
    fs::write(
        dir.join("project-config.json"),
        serde_json::to_vec_pretty(&config).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("make-project") => {
            let dir = Path::new(&args[2]);
            let seconds: u32 = args[3].parse().unwrap();
            let width: u32 = args[4].parse().unwrap();
            let height: u32 = args[5].parse().unwrap();
            let fps: u32 = args[6].parse().unwrap();
            make_project(dir, seconds, width, height, fps).unwrap();
            println!("created {}", dir.display());
        }
        Some("run") => {
            let project = Path::new(&args[2]).to_path_buf();
            let width: u32 = args[3].parse().unwrap();
            let height: u32 = args[4].parse().unwrap();
            let fps: u32 = args[5].parse().unwrap();
            let compression = match args[6].as_str() {
                "maximum" => ExportCompression::Maximum,
                "social" => ExportCompression::Social,
                "web" => ExportCompression::Web,
                "potato" => ExportCompression::Potato,
                other => panic!("unknown compression {other}"),
            };
            let optimize_filesize: bool = args[7].parse().unwrap();
            let runs: u32 = args[8].parse().unwrap();
            let out_dir = project.parent().unwrap().join("bench-out");
            fs::create_dir_all(&out_dir).unwrap();
            for run in 0..runs {
                let output = out_dir.join(format!("export-{run}.mp4"));
                let _ = fs::remove_file(&output);
                let build_started = Instant::now();
                let base = ExporterBase::builder(project.clone())
                    .build()
                    .await
                    .unwrap();
                let build_time = build_started.elapsed();
                let settings = Mp4ExportSettings {
                    fps,
                    resolution_base: XY::new(width, height),
                    compression,
                    custom_bpp: None,
                    force_ffmpeg_decoder: false,
                    optimize_filesize,
                };
                let (user_before, sys_before) = cpu_times();
                let started = Instant::now();
                let written = settings
                    .export(base, |_| true)
                    .await
                    .unwrap_or_else(|error| panic!("export failed: {error}"));
                let wall = started.elapsed();
                let (user_after, sys_after) = cpu_times();
                let (hash, size) = fnv1a_file(&written).unwrap();
                println!(
                    "run={run} build_ms={:.1} wall_ms={:.1} user_ms={:.1} sys_ms={:.1} bytes={} fnv1a={hash:016x}",
                    build_time.as_secs_f64() * 1000.0,
                    wall.as_secs_f64() * 1000.0,
                    (user_after.saturating_sub(user_before)).as_secs_f64() * 1000.0,
                    (sys_after.saturating_sub(sys_before)).as_secs_f64() * 1000.0,
                    size
                );
                if std::env::var_os("BENCH_KEEP_OUTPUT").is_none() {
                    let _ = fs::remove_file(&written);
                }
            }
        }
        _ => {
            eprintln!("usage: export-video-encode-bench make-project <dir> <secs> <w> <h> <fps>");
            eprintln!(
                "       export-video-encode-bench run <project> <w> <h> <fps> <compression> <optimize> <runs>"
            );
            std::process::exit(2);
        }
    }
}
