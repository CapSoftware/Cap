use cap_editor::EditorInstance;
use cap_export::{estimates::estimate_export, settings::ExportSettings};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let project_path = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("usage: estimate-cursor-benchmark <project.cap>")?,
    );
    let settings: ExportSettings = serde_json::from_value(serde_json::json!({
        "format": "Mp4",
        "fps": 30,
        "resolution_base": { "x": 1280, "y": 720 },
        "compression": "Web",
        "custom_bpp": null,
        "force_ffmpeg_decoder": true,
        "optimize_filesize": false
    }))?;
    let editor = EditorInstance::new(project_path, |_| {}, Box::new(|_, _| {}), None).await?;
    for segment in editor.segment_medias.iter() {
        segment.audio.get().await?;
        segment.system_audio.get().await?;
    }
    let project = editor.project_config.1.borrow().clone();
    let prime_started = Instant::now();
    for segment in editor.segment_medias.iter() {
        let _timeline =
            segment
                .cursor_timelines
                .get(&segment.cursor, &segment.hover_changes, &project.cursor);
    }
    let prime_seconds = prime_started.elapsed().as_secs_f64();
    let started = Instant::now();
    let estimate = estimate_export(
        editor.clone(),
        project,
        settings,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await?;
    let estimate_seconds = started.elapsed().as_secs_f64();
    println!(
        "{}",
        serde_json::json!({
            "prime_seconds": prime_seconds,
            "estimate_seconds": estimate_seconds,
            "estimated_size_mb": estimate.estimated_size_mb,
            "estimated_time_seconds": estimate.estimated_time_seconds,
        })
    );
    editor.dispose().await;
    Ok(())
}
