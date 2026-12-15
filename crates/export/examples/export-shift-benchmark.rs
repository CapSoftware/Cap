//! Measures turbo exports after a timeline shift edit.
//! Run: cargo run --release -p cap-export --example export-shift-benchmark --
//!      <project.cap> <output.mp4> <none|trim|delete|insert|move> [WIDTH] [HEIGHT] [FPS]

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

use cap_export::{
    ExporterBase,
    mp4::{ExportCompression, Mp4ExportSettings, turbo::TurboOptions},
};
use cap_project::{ProjectConfiguration, XY};

#[cfg(unix)]
fn usage() -> (f64, u64) {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    let usage = unsafe { usage.assume_init() };
    let secs = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1_000_000.0;
    (
        secs(usage.ru_utime) + secs(usage.ru_stime),
        usage.ru_maxrss as u64,
    )
}

#[cfg(not(unix))]
fn usage() -> (f64, u64) {
    (0.0, 0)
}

fn chunk_stats(project: &Path) -> (BTreeSet<String>, u64) {
    let directory = project.join("derived/export-cache/v1/chunks");
    let mut keys = BTreeSet::new();
    let mut frames = 0u64;
    let Ok(entries) = std::fs::read_dir(directory) else {
        return (keys, frames);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(stamp) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        let Some(key) = stamp.get("key").and_then(|key| key.as_str()) else {
            continue;
        };
        keys.insert(key.to_string());
        frames += stamp
            .get("packet_count")
            .and_then(|count| count.as_u64())
            .unwrap_or(0);
    }
    (keys, frames)
}

fn apply_scenario(project: &mut ProjectConfiguration, scenario: &str) -> anyhow::Result<()> {
    let timeline = project
        .timeline
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("project has no timeline"))?;
    match scenario {
        "none" => {}
        "trim" => {
            let first = timeline
                .segments
                .first_mut()
                .ok_or_else(|| anyhow::anyhow!("project has no clips"))?;
            first.start += 2.0;
        }
        "delete" => {
            anyhow::ensure!(
                timeline.segments.len() > 1,
                "delete needs at least two clips"
            );
            timeline.segments.remove(0);
        }
        "insert" => {
            let last = timeline
                .segments
                .last()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("project has no clips"))?;
            let mut inserted = last;
            inserted.start = (inserted.end - 2.0).max(0.0);
            timeline.segments.insert(0, inserted);
        }
        "move" => {
            anyhow::ensure!(timeline.segments.len() > 1, "move needs at least two clips");
            timeline.segments.rotate_left(1);
        }
        other => anyhow::bail!("unknown scenario {other}"),
    }
    Ok(())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let mut arguments = std::env::args().skip(1);
    let project_path = arguments
        .next()
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("Pass a .cap project path"))?;
    let output_path = arguments
        .next()
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("Pass an output .mp4 path"))?;
    let scenario = arguments.next().unwrap_or_else(|| "none".to_string());
    let mut number = |default: u32| {
        arguments
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let size = XY::new(number(1280), number(720));
    let fps = number(30);

    let config_bytes = std::fs::read(project_path.join("project-config.json"))?;
    let mut config: ProjectConfiguration = serde_json::from_slice(&config_bytes)?;
    apply_scenario(&mut config, &scenario)?;

    let (before_keys, before_frames) = chunk_stats(&project_path);
    let _ = std::fs::remove_file(&output_path);
    let started = Instant::now();
    let (cpu_started, _) = usage();
    let base = ExporterBase::builder(project_path.clone())
        .with_config(config)
        .with_output_path(output_path.clone())
        .build_for_mp4(Arc::new(AtomicBool::new(false)))
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let total = base.total_frames(fps);
    let settings = Mp4ExportSettings {
        fps,
        resolution_base: size,
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    };
    let rendered = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let rendered_counter = rendered.clone();
    let path = settings
        .export_prepared_turbo(
            base,
            TurboOptions {
                chunks: None,
                strict: true,
            },
            move |_| {
                rendered_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                true
            },
        )
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let wall = started.elapsed().as_secs_f64();
    let (cpu, peak) = usage();
    let (after_keys, after_frames) = chunk_stats(&project_path);
    let new_keys = after_keys.difference(&before_keys).count();
    let bytes = std::fs::metadata(&path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    println!(
        "{}",
        serde_json::json!({
            "scenario": scenario,
            "frames": total,
            "width": size.x,
            "height": size.y,
            "fps": fps,
            "wallSecs": wall,
            "cpuSecs": cpu - cpu_started,
            "peakRssBytes": peak,
            "progressCalls": rendered.load(std::sync::atomic::Ordering::Relaxed),
            "chunksBefore": before_keys.len(),
            "chunksAfter": after_keys.len(),
            "newChunkSpools": new_keys,
            "cachedChunkFramesBefore": before_frames,
            "cachedChunkFramesAfter": after_frames,
            "bytes": bytes,
            "output": path,
        })
    );
    Ok(())
}
