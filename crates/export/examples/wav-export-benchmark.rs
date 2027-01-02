use cap_export::{
    audio::{AudioExportFormat, export_audio},
    audio_project::{AudioProjectSources, create_audio_only_project},
    tracks::{TrackExportSettings, available_tracks, export_tracks},
};
use cap_project::{ProjectConfiguration, RecordingMeta};
use cap_rendering::ProjectRecordingsMeta;
use clap::Parser;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

#[derive(Parser)]
struct Args {
    #[arg(help = "A disposable Studio project copy or a microphone audio file")]
    input: PathBuf,
    #[arg(help = "New directory for the exported WAV files")]
    output_dir: PathBuf,
    #[arg(long, help = "System audio to pair with a microphone file")]
    system: Option<PathBuf>,
    #[arg(long, help = "Export separate 24-bit tracks instead of the 16-bit mix")]
    tracks: bool,
    #[arg(long, default_value_t = 30)]
    fps: u32,
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    std::fs::create_dir(&args.output_dir)?;
    let temp = tempfile::tempdir_in(&args.output_dir)?;
    let meta = if args.input.is_dir() {
        if args.system.is_some() {
            return Err("--system requires a microphone file".into());
        }
        RecordingMeta::load_for_project(&args.input)?
    } else {
        create_audio_only_project(
            &temp.path().join("Audio.cap"),
            "Audio",
            &AudioProjectSources {
                microphone: Some(args.input),
                system_audio: args.system,
            },
        )?
    };
    let studio = meta.studio_meta().ok_or("Expected a Studio recording")?;
    let recordings = ProjectRecordingsMeta::new(&meta.project_path, studio)?;
    let project = meta.project_path;
    let config = ProjectConfiguration::load_read_only(&project)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let elapsed = if args.tracks {
        let settings = TrackExportSettings {
            tracks: available_tracks(&recordings, &config)
                .into_iter()
                .filter(|kind| !kind.is_video())
                .collect(),
            fps: args.fps,
            force_ffmpeg_decoder: false,
        };
        let start = Instant::now();
        export_tracks(
            project,
            Some(config),
            settings,
            args.output_dir,
            cancel,
            |_| {},
        )
        .await?;
        start.elapsed()
    } else {
        let output = args.output_dir.join("Mix.wav");
        let start = Instant::now();
        export_audio(
            project,
            Some(config),
            AudioExportFormat::Wav,
            output,
            cancel,
            |_| {},
        )
        .await?;
        start.elapsed()
    };
    println!(
        "{}",
        serde_json::json!({"elapsed_ns": elapsed.as_nanos(), "tracks": args.tracks})
    );
    Ok(())
}
