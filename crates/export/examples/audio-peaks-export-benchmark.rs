use cap_export::{
    ExporterBase,
    audio_project::{AudioProjectSources, create_audio_only_project},
};
use cap_project::{AudioVisualsConfiguration, ProjectConfiguration, StudioRecordingMeta};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

fn sidecar_for(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".peaks");
    PathBuf::from(name)
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let audio = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| "usage: audio-peaks-export-benchmark <audio-path>".to_string())?;
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let project = directory.path().join("bench.cap");
    let meta = create_audio_only_project(
        &project,
        "Audio peaks export benchmark",
        &AudioProjectSources {
            microphone: Some(audio),
            system_audio: None,
        },
    )
    .map_err(|error| error.to_string())?;
    let StudioRecordingMeta::MultipleSegments { inner } = meta.studio_meta().unwrap() else {
        return Err("expected multiple segments".into());
    };
    let mic_path = project.join(inner.segments[0].mic.as_ref().unwrap().path.as_str());
    let sidecar = sidecar_for(&mic_path);
    let mut config = ProjectConfiguration::load(&project).map_err(|error| error.to_string())?;
    config.audio_visuals = Some(Box::new(AudioVisualsConfiguration {
        enabled: true,
        ..Default::default()
    }));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(16 * 1024 * 1024)
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let mut cold_ms = Vec::new();
    let mut warm_ms = Vec::new();
    let mut baseline_ms = Vec::new();
    for run in 0..3 {
        let _ = std::fs::remove_file(&sidecar);
        while sidecar.exists() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let output = directory.path().join(format!("cold-{run}.mp4"));
        let started = Instant::now();
        let base = runtime
            .block_on(
                ExporterBase::builder(project.clone())
                    .with_output_path(output)
                    .with_config(config.clone())
                    .build_for_mp4(Arc::new(AtomicBool::new(false))),
            )
            .map_err(|error| error.to_string())?;
        cold_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        drop(base);
        for _ in 0..1000 {
            if sidecar.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let output = directory.path().join(format!("warm-{run}.mp4"));
        let started = Instant::now();
        let base = runtime
            .block_on(
                ExporterBase::builder(project.clone())
                    .with_output_path(output)
                    .with_config(config.clone())
                    .build_for_mp4(Arc::new(AtomicBool::new(false))),
            )
            .map_err(|error| error.to_string())?;
        warm_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        drop(base);
        let mut plain = config.clone();
        plain.audio_visuals = None;
        let output = directory.path().join(format!("plain-{run}.mp4"));
        let started = Instant::now();
        let base = runtime
            .block_on(
                ExporterBase::builder(project.clone())
                    .with_output_path(output)
                    .with_config(plain)
                    .build_for_mp4(Arc::new(AtomicBool::new(false))),
            )
            .map_err(|error| error.to_string())?;
        baseline_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        drop(base);
    }
    cold_ms.sort_by(f64::total_cmp);
    warm_ms.sort_by(f64::total_cmp);
    baseline_ms.sort_by(f64::total_cmp);
    println!(
        "{}",
        serde_json::json!({
            "project": project,
            "audio": mic_path,
            "coldExportBuildMinMs": cold_ms[0],
            "coldExportBuildMedianMs": cold_ms[cold_ms.len() / 2],
            "warmExportBuildMinMs": warm_ms[0],
            "warmExportBuildMedianMs": warm_ms[warm_ms.len() / 2],
            "withoutVisualsBuildMinMs": baseline_ms[0],
            "coldRunsMs": cold_ms,
            "warmRunsMs": warm_ms,
            "withoutVisualsRunsMs": baseline_ms,
        })
    );
    Ok(())
}
