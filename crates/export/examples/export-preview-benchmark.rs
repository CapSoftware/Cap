use std::{path::PathBuf, time::Instant};

use cap_editor::EditorInstance;
use cap_export::preview::{ExportPreviewSettings, render_preview_with_editor};
use cap_project::XY;
use clap::Parser;

#[derive(Parser)]
struct Args {
    project: PathBuf,
    #[arg(long, default_value_t = 30)]
    ticks: u32,
    #[arg(long, default_value_t = 30)]
    fps: u32,
    #[arg(long, default_value_t = 1280)]
    width: u32,
    #[arg(long, default_value_t = 720)]
    height: u32,
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    let Some(last) = sorted.len().checked_sub(1) else {
        return 0.0;
    };
    sorted[(last as f64 * fraction).round() as usize]
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let editor =
        EditorInstance::new(args.project.clone(), |_| {}, Box::new(|_, _| {}), None).await?;
    let project = editor.project_config.1.borrow().clone();
    let recording_meta = editor.meta();
    let studio_meta = recording_meta
        .studio_meta()
        .ok_or("export previews need a Studio recording")?;
    let duration =
        cap_rendering::get_duration(&editor.recordings, recording_meta, studio_meta, &project);
    let cursor_moves = editor
        .segment_medias
        .iter()
        .map(|segment| segment.cursor.moves.len())
        .sum::<usize>();
    let settings = ExportPreviewSettings {
        fps: args.fps,
        resolution_base: XY::new(args.width, args.height),
        compression_bpp: 0.15,
        cursor_only: false,
        gif_quality: None,
    };

    let mut ticks = Vec::with_capacity(args.ticks as usize);
    let mut first_ms = 0.0;
    let mut output_digest = std::collections::hash_map::DefaultHasher::new();
    for tick in 0..=args.ticks {
        let frame_time = duration * 0.98 * (f64::from(tick) + 0.5) / f64::from(args.ticks + 1);
        let started = Instant::now();
        let preview =
            render_preview_with_editor(&editor, project.clone(), frame_time, settings).await?;
        std::hash::Hash::hash(&preview.jpeg_base64, &mut output_digest);
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        if tick == 0 {
            first_ms = elapsed;
        } else {
            ticks.push(elapsed);
        }
    }
    ticks.sort_by(f64::total_cmp);
    editor.dispose().await;

    println!(
        "{}",
        serde_json::json!({
            "duration_seconds": duration,
            "cursor_moves": cursor_moves,
            "first_tick_ms": first_ms,
            "output_digest": format!("{:016x}", std::hash::Hasher::finish(&output_digest)),
            "ticks": ticks.len(),
            "median_ms": percentile(&ticks, 0.5),
            "p95_ms": percentile(&ticks, 0.95),
            "max_ms": ticks.last().copied().unwrap_or_default(),
        })
    );
    Ok(())
}
