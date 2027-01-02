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
            .ok_or("usage: estimate-music-benchmark <project.cap>")?,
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
    let _music = editor.load_music_tracks_for(project.clone()).await;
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
    let maxrss_kib = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("VmHWM:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        });
    println!(
        "{}",
        serde_json::json!({
            "estimate_seconds": estimate_seconds,
            "estimated_size_mb": estimate.estimated_size_mb,
            "estimated_time_seconds": estimate.estimated_time_seconds,
            "maxrss_kib": maxrss_kib,
        })
    );
    editor.dispose().await;
    Ok(())
}
