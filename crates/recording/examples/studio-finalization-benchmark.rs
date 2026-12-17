use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use cap_project::{RecordingMeta, StudioRecordingStatus};
use cap_recording::recovery::{RecoveryManager, studio_finalization_progress};

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("Pass a disposable copy of an unfinished Studio project"))?;
    let before = RecordingMeta::load_for_project(&path)
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    anyhow::ensure!(
        before
            .studio_meta()
            .is_some_and(|meta| matches!(meta.status(), StudioRecordingStatus::NeedsRemux)),
        "The benchmark requires a Studio project that needs remuxing"
    );
    let started = Instant::now();
    let finished = Arc::new(AtomicBool::new(false));
    // Samples progress the way the Stop button does, four times a second.
    let sampler = std::thread::spawn({
        let path = path.clone();
        let finished = finished.clone();
        move || {
            let mut samples = Vec::new();
            while !finished.load(Ordering::Relaxed) {
                if let Some(progress) = studio_finalization_progress(&path) {
                    samples.push((started.elapsed().as_secs_f64(), progress));
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            samples
        }
    });
    let remuxed = RecoveryManager::remux_if_needed(&path);
    let elapsed = started.elapsed();
    finished.store(true, Ordering::Relaxed);
    let samples = sampler
        .join()
        .map_err(|_| anyhow::anyhow!("Progress sampler panicked"))?;
    let remuxed = remuxed?;
    anyhow::ensure!(remuxed, "The benchmark did not finalize media");
    let after = RecordingMeta::load_for_project(&path)
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    anyhow::ensure!(
        after
            .studio_meta()
            .is_some_and(|meta| matches!(meta.status(), StudioRecordingStatus::Complete)),
        "Finalized metadata is not complete"
    );
    let project = cap_project::ProjectConfiguration::load(&path)?;
    project.validate().map_err(anyhow::Error::msg)?;
    let longest_stall = samples
        .windows(2)
        .fold((0.0_f64, 0.0_f64), |(longest, since), pair| {
            let since = if pair[1].1 > pair[0].1 {
                0.0
            } else {
                since + pair[1].0 - pair[0].0
            };
            (longest.max(since), since)
        })
        .0;
    println!(
        "{}",
        serde_json::json!({
            "elapsedMs": elapsed.as_secs_f64() * 1000.0,
            "durationSeconds": project.timeline.map(|timeline| timeline.duration()),
            "remuxed": remuxed,
            "progressSamples": samples.len(),
            "progressMonotonic": samples.windows(2).all(|pair| pair[1].1 >= pair[0].1),
            "progressFirstMovedSeconds": samples
                .iter()
                .find(|(_, progress)| *progress > 0.0)
                .map(|(seconds, _)| *seconds),
            "progressLast": samples.last().map(|(_, progress)| *progress),
            "longestStallSeconds": longest_stall,
        })
    );
    Ok(())
}
