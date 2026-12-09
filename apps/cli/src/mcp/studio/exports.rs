use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::watch,
};
use uuid::Uuid;

use super::{Export, Quality, check_project, io_error, render_options, worker};

#[derive(Clone, Default)]
pub(in crate::mcp) struct Exports(Arc<Mutex<VecDeque<Job>>>);

struct Job {
    id: String,
    output: PathBuf,
    state: watch::Receiver<Value>,
}

impl Exports {
    pub(super) async fn start(
        &self,
        input: Export,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<Value, String> {
        let task = tokio::task::spawn_blocking(move || Render::prepare(input))
            .await
            .map_err(|e| e.to_string())??;
        let id = Uuid::new_v4().to_string();
        let (updates, state) = watch::channel(json!({"type":"Running","renderedCount":0}));
        {
            let mut jobs = self.0.lock().map_err(|_| "Export queue unavailable")?;
            if jobs
                .iter()
                .any(|job| job.output == task.output && job.state.has_changed().is_ok())
            {
                return Err("An export to this path is already running".into());
            }
            if jobs.len() >= 32 {
                let index = jobs
                    .iter()
                    .position(|job| job.state.has_changed().is_err())
                    .ok_or("Too many active exports")?;
                jobs.remove(index);
            }
            jobs.push_back(Job {
                id: id.clone(),
                state: state.clone(),
                output: task.output.clone(),
            });
        }
        if cancellation.is_cancelled() {
            return Err("Export request cancelled".into());
        }
        let render = tokio::spawn(async move {
            let result = match task.render(&updates).await {
                Ok(value) => value,
                Err(error) => json!({"type":"Error","error":error}),
            };
            updates.send_replace(result);
        });
        tokio::select! {
            _ = cancellation.cancelled() => {
                render.abort();
                Err("Export request cancelled".into())
            }
            value = report(id, state, 10) => Ok(value),
        }
    }

    pub(super) async fn status(&self, id: String, wait_seconds: u64) -> Result<Value, String> {
        if wait_seconds > 30 {
            return Err("wait_seconds must be between 0 and 30".into());
        }
        let state = self.0.lock().map_err(|_| "Export queue unavailable")?
            .iter().find(|job| job.id == id).map(|job| job.state.clone())
            .ok_or("Unknown exportId. Use the same MCP connection and check the destination file before retrying.")?;
        Ok(report(id, state, wait_seconds).await)
    }
}

async fn report(id: String, mut state: watch::Receiver<Value>, wait: u64) -> Value {
    if wait > 0 {
        let _ = tokio::time::timeout(
            Duration::from_secs(wait),
            state.wait_for(|v| v["type"] != "Running"),
        )
        .await;
    }
    let closed = state.has_changed().is_err();
    let mut result = state.borrow().clone();
    if result["type"] == "Running" && closed {
        result = json!({"type":"Error", "error":"Export worker ended without a result"});
    }
    result["exportId"] = json!(id);
    result
}

struct Render {
    command: Command,
    output: PathBuf,
    staged: PathBuf,
    directory: tempfile::TempDir,
    project: PathBuf,
    revision: String,
}

impl Render {
    fn prepare(input: Export) -> Result<Self, String> {
        check_project(&input.project)?;
        let path = input.output;
        let Some(format @ ("mp4" | "mov" | "gif")) = path.extension().and_then(|v| v.to_str())
        else {
            return Err("output must end in .mp4, .mov or .gif".to_string());
        };
        if !path.is_absolute() || path.symlink_metadata().is_ok() {
            return Err("Use an absolute path for a new output file".to_string());
        }
        let revision = project_revision(&input.project, input.if_revision.as_deref())?;
        let directory = tempfile::tempdir_in(path.parent().ok_or("Invalid output directory")?)
            .map_err(io_error)?;
        let staged = directory.path().join(format!("export.{format}"));
        let mut command = worker(&["export", "--no-recovery"])?;
        command
            .arg(&input.project)
            .args(["--format", format, "--output"])
            .arg(&staged);
        render_options(
            &mut command,
            input.fps,
            input.resolution.as_deref(),
            input.force_ffmpeg_decoder,
        )?;
        if input.enhance_screen {
            command.arg("--enhance-screen");
        }
        if let Some(quality) = input.quality {
            command.arg("--quality").arg(match quality {
                Quality::Maximum => "maximum",
                Quality::Web => "web",
                Quality::Social => "social",
                Quality::Potato => "potato",
            });
        }
        if input.optimize_filesize {
            command.arg("--optimize-filesize");
        }
        Ok(Self {
            command,
            output: path,
            staged,
            directory,
            project: input.project,
            revision,
        })
    }

    async fn render(mut self, updates: &watch::Sender<Value>) -> Result<Value, String> {
        let mut child = self
            .command
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(io_error)?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("Missing export output")?).lines();
        let mut terminal = None;
        while let Some(line) = lines.next_line().await.map_err(io_error)? {
            let event: Value =
                serde_json::from_str(&line).map_err(|_| "Invalid Cap export event")?;
            match event["type"].as_str() {
                Some("Progress") => {
                    updates.send_replace(json!({"type":"Running","renderedCount":event["rendered_count"],"totalFrames":event["total_frames"]}));
                }
                Some("Completed" | "Error") => terminal = Some(event),
                _ => return Err("Unexpected Cap export event".to_string()),
            }
        }
        let status = child.wait().await.map_err(io_error)?;
        let event =
            terminal.ok_or_else(|| format!("Cap export ended without a result ({status})"))?;
        if event["type"] == "Error" {
            return Err(event["error"]
                .as_str()
                .unwrap_or("Export failed")
                .to_string());
        }
        if !status.success() {
            return Err(format!("Export failed with {status}"));
        }
        project_revision(&self.project, Some(&self.revision))?;
        let bytes = self.staged.metadata().map_err(io_error)?.len();
        if bytes == 0 {
            return Err("Export produced an empty file".to_string());
        }
        tempfile::TempPath::from_path(self.staged)
            .persist_noclobber(&self.output)
            .map_err(|error| format!("Could not save export without overwriting: {error}"))?;
        drop(self.directory);
        Ok(json!({"type":"Completed","path":self.output,"bytes":bytes,"revision":self.revision}))
    }
}

pub(super) fn project_revision(project: &Path, expected: Option<&str>) -> Result<String, String> {
    let revision = crate::edit::revision(project)?;
    if expected.is_some_and(|expected| expected != revision) {
        return Err("Project changed. Run studio_inspect again before rendering.".into());
    }
    Ok(revision)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn progress_is_distinct_from_completion_or_worker_loss() {
        let (tx, rx) =
            watch::channel(json!({"type":"Running", "renderedCount":33,"totalFrames":100}));
        let progress = report("id".into(), rx.clone(), 0).await;
        assert_eq!(progress["exportId"], "id");
        assert_eq!(progress["renderedCount"], 33);
        tx.send_replace(json!({"type":"Completed","bytes":512}));
        drop(tx);
        assert_eq!(report("id".into(), rx, 1).await["type"], "Completed");
        let (tx, rx) = watch::channel(json!({"type":"Running"}));
        drop(tx);
        assert_eq!(report("id".into(), rx, 1).await["type"], "Error");
    }
}
