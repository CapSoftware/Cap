use cap_export::{
    ExporterBase,
    mp4::{ExportCompression, Mp4ExportSettings},
};
use cap_project::XY;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let project = PathBuf::from(
        args.next()
            .ok_or("usage: <project.cap> <output.mp4> [ffmpeg]")?,
    );
    let output = PathBuf::from(args.next().ok_or("missing output path")?);
    let force_ffmpeg_decoder = args.next().as_deref() == Some("ffmpeg");
    if output.exists() {
        std::fs::remove_file(&output)?;
    }

    let started = Instant::now();
    let base = ExporterBase::builder(project)
        .with_output_path(output.clone())
        .with_force_ffmpeg_decoder(force_ffmpeg_decoder)
        .build_for_mp4(Arc::new(AtomicBool::new(false)))
        .await?;
    Mp4ExportSettings {
        fps: 30,
        resolution_base: XY::new(1920, 1080),
        compression: ExportCompression::Web,
        custom_bpp: None,
        force_ffmpeg_decoder,
        optimize_filesize: false,
    }
    .export_prepared(base, |_| true)
    .await?;

    println!(
        "{}",
        serde_json::json!({
            "decoder": if force_ffmpeg_decoder { "ffmpeg" } else { "default" },
            "export_seconds": started.elapsed().as_secs_f64(),
            "output": output,
        })
    );
    Ok(())
}
