use std::{path::PathBuf, time::Instant};

use cap_project::{RecordingMeta, StudioRecordingStatus};
use cap_recording::recovery::RecoveryManager;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let mut args = std::env::args_os().skip(1);
    let mut recover = false;
    let mut path = None;
    for arg in args.by_ref() {
        if arg == "--recover" {
            recover = true;
        } else {
            path = Some(PathBuf::from(arg));
            break;
        }
    }
    let path = path.ok_or_else(|| anyhow::anyhow!("Pass a disposable copy of a Studio project"))?;
    let before = RecordingMeta::load_for_project(&path)
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    RecoveryManager::reset_finalization_metrics();
    let started = Instant::now();
    if recover {
        anyhow::ensure!(
            before.studio_meta().is_some_and(|meta| matches!(
                meta.status(),
                StudioRecordingStatus::NeedsRemux
                    | StudioRecordingStatus::InProgress
                    | StudioRecordingStatus::Failed { .. }
            )),
            "The benchmark requires unfinished Studio metadata"
        );
        let incomplete = RecoveryManager::inspect_recording(&path)
            .ok_or_else(|| anyhow::anyhow!("The recording is not recoverable"))?;
        RecoveryManager::recover(&incomplete).map_err(anyhow::Error::from)?;
    } else {
        anyhow::ensure!(
            before
                .studio_meta()
                .is_some_and(|meta| matches!(meta.status(), StudioRecordingStatus::NeedsRemux)),
            "The benchmark requires a Studio project that needs remuxing"
        );
        let remuxed = RecoveryManager::remux_if_needed(&path)?;
        anyhow::ensure!(remuxed, "The benchmark did not finalize media");
    }
    let elapsed = started.elapsed();
    let metrics = RecoveryManager::finalization_metrics();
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
    println!(
        "{}",
        serde_json::json!({
            "elapsedMs": elapsed.as_secs_f64() * 1000.0,
            "durationSeconds": project.timeline.map(|timeline| timeline.duration()),
            "recover": recover,
            "metrics": metrics,
        })
    );
    Ok(())
}
