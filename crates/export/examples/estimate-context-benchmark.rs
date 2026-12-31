use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

use cap_editor::EditorInstance;
use cap_export::{
    ExporterBase,
    estimates::{ExportEstimates, estimate_export, estimate_turbo_export},
    mp4::{ExportCompression, Mp4ExportSettings},
    settings::ExportSettings,
};
use cap_project::XY;
use clap::Parser;

#[derive(Parser)]
struct Args {
    project: PathBuf,
    #[arg(long, default_value = "sweep")]
    mode: String,
    #[arg(long, default_value = "social")]
    compression: String,
}

#[cfg(unix)]
fn cpu_seconds() -> f64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    let usage = unsafe { usage.assume_init() };
    let secs = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1_000_000.0;
    secs(usage.ru_utime) + secs(usage.ru_stime)
}

#[cfg(not(unix))]
fn cpu_seconds() -> f64 {
    0.0
}

fn mp4(
    fps: u32,
    width: u32,
    height: u32,
    compression: ExportCompression,
    optimize: bool,
) -> ExportSettings {
    ExportSettings::Mp4(Mp4ExportSettings {
        fps,
        resolution_base: XY::new(width, height),
        compression,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: optimize,
    })
}

fn parse_compression(value: &str) -> ExportCompression {
    match value {
        "max" | "maximum" => ExportCompression::Maximum,
        "web" => ExportCompression::Web,
        "potato" => ExportCompression::Potato,
        _ => ExportCompression::Social,
    }
}

async fn run_estimate(
    editor: &Arc<EditorInstance>,
    project: &cap_project::ProjectConfiguration,
    label: &str,
    settings: ExportSettings,
    turbo: bool,
) -> (serde_json::Value, Result<ExportEstimates, String>) {
    let started = Instant::now();
    let cpu_started = cpu_seconds();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut updates: Vec<serde_json::Value> = Vec::new();
    let mut record = |estimate: ExportEstimates| {
        updates.push(serde_json::json!({
            "seconds": started.elapsed().as_secs_f64(),
            "estimate": estimate,
        }));
    };
    let result = if turbo {
        estimate_turbo_export(
            editor.clone(),
            project.clone(),
            settings,
            cancel,
            &mut record,
        )
        .await
    } else {
        estimate_export(
            editor.clone(),
            project.clone(),
            settings,
            cancel,
            &mut record,
        )
        .await
    };
    let seconds = started.elapsed().as_secs_f64();
    let cpu = (cpu_seconds() - cpu_started).max(0.0);
    let row = serde_json::json!({
        "label": label,
        "seconds": seconds,
        "cpu_seconds": cpu,
        "ok": result.is_ok(),
        "error": result.as_ref().err(),
        "estimate": result.as_ref().ok(),
        "updates": updates,
    });
    (row, result)
}

async fn run_one(
    editor: &Arc<EditorInstance>,
    project: &cap_project::ProjectConfiguration,
    label: &str,
    settings: ExportSettings,
    turbo: bool,
) -> serde_json::Value {
    run_estimate(editor, project, label, settings, turbo)
        .await
        .0
}

async fn run_accuracy(
    editor: &Arc<EditorInstance>,
    project_path: &std::path::Path,
    project: &cap_project::ProjectConfiguration,
    label: &str,
    settings: ExportSettings,
    turbo: bool,
) -> serde_json::Value {
    let (estimate_row, estimate_result) =
        run_estimate(editor, project, label, settings, turbo).await;
    let estimate = estimate_result.ok();
    let output = tempfile::tempdir().expect("tempdir");
    let output_path = output.path().join("actual.mp4");
    let started = Instant::now();
    let cpu_started = cpu_seconds();
    let actual = async {
        if turbo {
            let ExportSettings::Mp4(settings) = settings else {
                return Err("turbo accuracy expects Mp4 settings".to_string());
            };
            let base = ExporterBase::builder(project_path.to_path_buf())
                .with_config(project.clone())
                .with_output_path(output_path.clone())
                .with_force_ffmpeg_decoder(settings.force_ffmpeg_decoder)
                .build_for_mp4(Arc::new(AtomicBool::new(false)))
                .await
                .map_err(|error| error.to_string())?;
            settings
                .export_prepared_turbo(
                    base,
                    cap_export::mp4::turbo::TurboOptions {
                        chunks: None,
                        strict: true,
                    },
                    |_| true,
                )
                .await
        } else {
            let base = ExporterBase::builder(project_path.to_path_buf())
                .with_config(project.clone())
                .with_output_path(output_path.clone())
                .with_force_ffmpeg_decoder(settings.force_ffmpeg_decoder())
                .build()
                .await
                .map_err(|error| error.to_string())?;
            match settings {
                ExportSettings::Mp4(settings) => settings.export(base, |_| true).await,
                ExportSettings::Gif(settings) => settings.export(base, |_| true).await,
                ExportSettings::Mov(settings) => settings.export(base, |_| true).await,
            }
        }
    }
    .await;
    let actual_seconds = started.elapsed().as_secs_f64();
    let actual_cpu = (cpu_seconds() - cpu_started).max(0.0);
    let actual_mb = actual
        .as_ref()
        .ok()
        .and_then(|path| std::fs::metadata(path).ok())
        .map_or(0.0, |metadata| metadata.len() as f64 / (1024.0 * 1024.0));
    serde_json::json!({
        "label": label,
        "estimate_row": estimate_row,
        "actual_ok": actual.is_ok(),
        "actual_error": actual.as_ref().err(),
        "actual_seconds": actual_seconds,
        "actual_cpu_seconds": actual_cpu,
        "actual_size_mb": actual_mb,
        "time_error_percent": estimate.as_ref().map_or(0.0, |estimate| (estimate.estimated_time_seconds / actual_seconds - 1.0) * 100.0),
        "size_error_percent": estimate.as_ref().map_or(0.0, |estimate| (estimate.estimated_size_mb / actual_mb - 1.0) * 100.0),
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let compression = parse_compression(&args.compression);
    let editor_cpu_started = cpu_seconds();
    let editor_started = Instant::now();
    let editor =
        EditorInstance::new(args.project.clone(), |_| {}, Box::new(|_, _| {}), None).await?;
    let editor_ms = editor_started.elapsed().as_secs_f64() * 1000.0;
    let editor_cpu_seconds = (cpu_seconds() - editor_cpu_started).max(0.0);
    let project = editor.project_config.1.borrow().clone();
    let audio_complete = editor.segment_medias.iter().all(|segment| {
        segment.audio.progress().complete && segment.system_audio.progress().complete
    });
    let mut rows = Vec::new();
    if args.mode == "warm" {
        rows.push(
            run_one(
                &editor,
                &project,
                "warm_toggle_1080p30_turbo",
                mp4(30, 1920, 1080, compression, false),
                true,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "warm_toggle_720p30_turbo",
                mp4(30, 1280, 720, compression, false),
                true,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "warm_toggle_1080p60_turbo",
                mp4(60, 1920, 1080, compression, false),
                true,
            )
            .await,
        );
    } else if args.mode == "accuracy" {
        rows.push(
            run_accuracy(
                &editor,
                &args.project,
                &project,
                "accuracy_1080p30_turbo",
                mp4(30, 1920, 1080, compression, false),
                true,
            )
            .await,
        );
        rows.push(
            run_accuracy(
                &editor,
                &args.project,
                &project,
                "accuracy_1080p30_standard",
                mp4(30, 1920, 1080, compression, false),
                false,
            )
            .await,
        );
        rows.push(
            run_accuracy(
                &editor,
                &args.project,
                &project,
                "accuracy_720p30_turbo",
                mp4(30, 1280, 720, compression, false),
                true,
            )
            .await,
        );
    } else {
        rows.push(
            run_one(
                &editor,
                &project,
                "cold_1080p30_turbo",
                mp4(30, 1920, 1080, compression, false),
                true,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "repeat_1080p30_turbo",
                mp4(30, 1920, 1080, compression, false),
                true,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "toggle_720p30_turbo",
                mp4(30, 1280, 720, compression, false),
                true,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "toggle_1080p60_turbo",
                mp4(60, 1920, 1080, compression, false),
                true,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "toggle_1080p30_web_turbo",
                mp4(30, 1920, 1080, ExportCompression::Web, false),
                true,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "switch_1080p30_standard",
                mp4(30, 1920, 1080, compression, false),
                false,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "toggle_720p30_standard",
                mp4(30, 1280, 720, compression, false),
                false,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "toggle_1080p60_standard",
                mp4(60, 1920, 1080, compression, false),
                false,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "toggle_1080p30_web_standard",
                mp4(30, 1920, 1080, ExportCompression::Web, false),
                false,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "switch_1080p30_optimize",
                mp4(30, 1920, 1080, compression, true),
                false,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "toggle_720p30_optimize",
                mp4(30, 1280, 720, compression, true),
                false,
            )
            .await,
        );
        rows.push(
            run_one(
                &editor,
                &project,
                "toggle_back_1080p30_turbo",
                mp4(30, 1920, 1080, compression, false),
                true,
            )
            .await,
        );
    }
    editor.dispose().await;
    println!(
        "{}",
        serde_json::json!({
            "mode": args.mode,
            "editor_ms": editor_ms,
            "editor_cpu_seconds": editor_cpu_seconds,
            "audio_complete_before_estimate": audio_complete,
            "rows": rows,
        })
    );
    Ok(())
}
