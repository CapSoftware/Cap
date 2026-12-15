use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

use cap_editor::EditorInstance;
use cap_export::{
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

async fn run_one(
    editor: &Arc<EditorInstance>,
    project: &cap_project::ProjectConfiguration,
    label: &str,
    settings: ExportSettings,
    turbo: bool,
) -> serde_json::Value {
    let started = Instant::now();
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
    serde_json::json!({
        "label": label,
        "seconds": seconds,
        "ok": result.is_ok(),
        "error": result.as_ref().err(),
        "estimate": result.ok(),
        "updates": updates,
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
    let editor_started = Instant::now();
    let editor =
        EditorInstance::new(args.project.clone(), |_| {}, Box::new(|_, _| {}), None).await?;
    let editor_ms = editor_started.elapsed().as_secs_f64() * 1000.0;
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
                "warm_after_restart_1080p30_turbo",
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
            "audio_complete_before_estimate": audio_complete,
            "rows": rows,
        })
    );
    Ok(())
}
