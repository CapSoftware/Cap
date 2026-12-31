use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::watch,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Export, Quality, check_project, io_error, render_options, worker};
use crate::export::ExportStage;

#[derive(Clone, Default)]
pub(in crate::mcp) struct Exports(Arc<Mutex<VecDeque<Job>>>, CancellationToken);

const CANCELLED: &str = "Export request cancelled";

#[derive(Default)]
struct RenderCancellation {
    request: CancellationToken,
    shutdown: CancellationToken,
    detached: AtomicBool,
}

impl RenderCancellation {
    fn check(&self) -> Result<(), String> {
        if self.shutdown.is_cancelled()
            || (self.request.is_cancelled() && !self.detached.load(Ordering::Acquire))
        {
            return Err(CANCELLED.into());
        }
        Ok(())
    }

    async fn check_revision(
        &self,
        check: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) -> Result<(), String> {
        self.check()?;
        tokio::task::spawn_blocking(check)
            .await
            .map_err(|e| e.to_string())??;
        self.check()
    }

    async fn cancelled(&self) {
        tokio::select! {
            _ = self.shutdown.cancelled() => {}
            _ = self.request.cancelled() => {
                if self.detached.load(Ordering::Acquire) {
                    self.shutdown.cancelled().await;
                }
            }
        }
    }
}

struct Job {
    id: String,
    output: PathBuf,
    instant: Option<Arc<InstantCopy>>,
    state: watch::Receiver<Value>,
}

struct InstantCopy {
    project: PathBuf,
    file: (u64, u64),
    warning: OnceLock<String>,
}

fn file_id(path: &Path) -> std::io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = path.metadata()?;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        same_file::Handle::from_path(path)?.hash(&mut hash);
        Ok((0, hash.finish()))
    }
}

impl InstantCopy {
    fn new(project: PathBuf, path: &Path) -> Result<Arc<Self>, String> {
        Ok(Arc::new(Self {
            project,
            file: file_id(path).map_err(io_error)?,
            warning: OnceLock::new(),
        }))
    }

    fn refresh(&self, event: &mut Value) {
        if event["type"] != "Completed" {
            return;
        }
        if let Some(warning) = self.warning.get() {
            event["warning"] = json!(warning);
        }
        refresh_warning(&self.project, event);
        if let Some(warning) = event["warning"].as_str() {
            self.warning.get_or_init(|| warning.to_owned());
        }
    }

    fn require_publishable(&self) -> Result<(), String> {
        if self.warning.get().is_some() {
            return Err(
                "This export is for local recovery only. Check its warning before sharing.".into(),
            );
        }
        let result = crate::instant_integrity::require_publishable_project(&self.project);
        if result.is_err()
            && let Ok(Some(warning)) = crate::instant_integrity::warning(&self.project)
        {
            self.warning.get_or_init(|| warning.to_owned());
        }
        result
    }
}

impl Exports {
    pub(in crate::mcp) async fn shutdown(&self) {
        self.1.cancel();
        let states: Vec<_> = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|job| job.state.clone())
            .collect();
        for mut state in states {
            while state.changed().await.is_ok() {}
        }
    }

    pub(super) async fn start(
        &self,
        input: Export,
        cancellation: &CancellationToken,
    ) -> Result<Value, String> {
        let cancel = Arc::new(RenderCancellation {
            request: cancellation.clone(),
            shutdown: self.1.clone(),
            detached: AtomicBool::new(false),
        });
        cancel.check()?;
        let task = tokio::task::spawn_blocking(move || Render::prepare(input))
            .await
            .map_err(|e| e.to_string())??;
        let instant = task
            .instant
            .then(|| InstantCopy::new(task.project.clone(), task.stage.path()))
            .transpose()?;
        let id = Uuid::new_v4().to_string();
        let (updates, state) = watch::channel(json!({"type":"Running","renderedCount":0}));
        {
            let mut jobs = self.0.lock().map_err(|_| "Export queue unavailable")?;
            cancel.check()?;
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
                instant,
            });
        }
        let worker_cancel = cancel.clone();
        let render = tokio::spawn(async move {
            let result = match task.render(&updates, &worker_cancel).await {
                Ok(value) => value,
                Err(error) => json!({"type":"Error","error":error}),
            };
            updates.send_replace(result);
        });
        let value = report(id, state, 10).await;
        if cancellation.is_cancelled() {
            let _ = render.await;
            return Err(CANCELLED.into());
        }
        // rmcp cancels the request token even after a normal Running reply.
        cancel.detached.store(true, Ordering::Release);
        Ok(value)
    }

    pub(super) async fn status(&self, id: String, wait_seconds: u64) -> Result<Value, String> {
        if wait_seconds > 30 {
            return Err("wait_seconds must be between 0 and 30".into());
        }
        let (state, project) = self.0.lock().map_err(|_| "Export queue unavailable")?
            .iter().find(|job| job.id == id).map(|job| (job.state.clone(), job.instant.clone()))
            .ok_or("Unknown exportId. Use the same MCP connection and check the destination file before retrying.")?;
        let mut result = report(id, state, wait_seconds).await;
        if let Some(copy) = project {
            copy.refresh(&mut result);
        }
        Ok(result)
    }

    pub(in crate::mcp) fn check_upload(&self, path: &Path) -> Result<(), String> {
        self.upload_source(path).map(|_| ())
    }

    pub(super) fn upload_source(&self, path: &Path) -> Result<Option<PathBuf>, String> {
        crate::instant_integrity::require_uploadable_file(path)?;
        let recent: Vec<_> = self
            .0
            .lock()
            .map_err(|_| "Export queue unavailable")?
            .iter()
            .rev()
            .filter_map(|job| job.instant.clone().map(|copy| (copy, job.state.clone())))
            .collect();
        if recent.is_empty() {
            return Ok(None);
        }
        let id = file_id(path).map_err(io_error)?;
        for (copy, state) in recent {
            if copy.file != id {
                continue;
            }
            let event = state.borrow().clone();
            if event["type"] != "Completed" {
                return Err(
                    "The Instant export has not finished. Check its status before sharing.".into(),
                );
            }
            if let Some(warning) = event["warning"].as_str() {
                copy.warning.get_or_init(|| warning.to_owned());
            }
            copy.require_publishable()?;
            return Ok(Some(copy.project.clone()));
        }
        Ok(None)
    }
}

fn refresh_warning(project: &Path, event: &mut Value) {
    if event["type"] == "Completed"
        && let Some(warning) =
            crate::export::copied_instant_warning(project, event["warning"].as_str())
    {
        let warning = json!(warning);
        event["warning"] = warning;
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
    stage: ExportStage,
    project: PathBuf,
    instant: bool,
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
        let instant = matches!(
            cap_project::RecordingMeta::load_for_project(&input.project)
                .map_err(|error| error.to_string())?
                .inner,
            cap_project::RecordingMetaInner::Instant(_)
        );
        let stage = ExportStage::reserve(path.parent().ok_or("Invalid output directory")?, format)
            .map_err(io_error)?;
        let mut command = worker(&["export", "--no-recovery"])?;
        command
            .arg(&input.project)
            .args(["--format", format, "--output"]);
        stage.configure(&mut command).map_err(io_error)?;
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
            stage,
            project: input.project,
            instant,
            revision,
        })
    }

    async fn read_worker(
        child: &mut Child,
        updates: &watch::Sender<Value>,
    ) -> Result<(std::process::ExitStatus, Option<Value>), String> {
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
        Ok((status, terminal))
    }

    async fn wait_for_worker(
        child: &mut Child,
        updates: &watch::Sender<Value>,
        cancel: &RenderCancellation,
    ) -> Result<(std::process::ExitStatus, Option<Value>), String> {
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(CANCELLED.into()),
            result = Self::read_worker(child, updates) => result,
        };
        if result.is_err() {
            // The worker's Windows handles deny deletion until the process exits.
            let _ = child.start_kill();
            child.wait().await.map_err(io_error)?;
        }
        result
    }

    async fn render(
        mut self,
        updates: &watch::Sender<Value>,
        cancel: &RenderCancellation,
    ) -> Result<Value, String> {
        cancel.check()?;
        let mut child = self
            .command
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(io_error)?;
        let (status, terminal) = Self::wait_for_worker(&mut child, updates, cancel).await?;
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
        let project = self.project.clone();
        let revision = self.revision.clone();
        cancel
            .check_revision(move || project_revision(&project, Some(&revision)))
            .await?;
        let bytes = self
            .stage
            .publish(&self.output)
            .map_err(|error| format!("Could not save export without overwriting: {error}"))?;
        let mut result = completed_export(&self.output, bytes, &self.revision, &event);
        if self.instant {
            refresh_warning(&self.project, &mut result);
        }
        Ok(result)
    }
}

fn completed_export(output: &Path, bytes: u64, revision: &str, event: &Value) -> Value {
    let mut result = json!({"type":"Completed","path":output,"bytes":bytes,"revision":revision});
    if let Some(warning) = event["warning"].as_str() {
        result["warning"] = json!(warning);
    }
    result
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
    async fn export_status_keeps_the_warning_but_never_the_temporary_path() {
        let output = Path::new("result.mp4");
        let mut event = json!({"type":"Completed","path":"scratch.mp4"});
        let normal = completed_export(output, 512, "rev", &event);
        assert_eq!(
            normal,
            json!({"type":"Completed","path":"result.mp4","bytes":512,"revision":"rev"})
        );
        event["warning"] = json!("This recording has incomplete audio.");
        let (_, state) = watch::channel(completed_export(output, 512, "rev", &event));
        let result = report("id".into(), state, 0).await;
        assert_eq!(result["warning"], event["warning"]);
        assert_eq!(result["path"], "result.mp4");
        assert_eq!(result["exportId"], "id");
    }

    #[tokio::test]
    async fn late_marker_blocks_a_known_local_copy_on_the_same_connection() {
        let root = tempfile::tempdir().unwrap();
        let content = root.path().join("content");
        std::fs::create_dir(&content).unwrap();
        let output = root.path().join("copy.mp4");
        std::fs::write(&output, b"copy").unwrap();
        std::fs::write(
            root.path().join("recording-meta.json"),
            br#"{"pretty_name":"Test","fps":30,"sample_rate":null}"#,
        )
        .unwrap();
        let (_, state) = watch::channel(json!({"type":"Completed","path":output}));
        let exports = Exports::default();
        exports.0.lock().unwrap().push_back(Job {
            id: "id".into(),
            output: output.clone(),
            instant: Some(InstantCopy::new(root.path().to_path_buf(), &output).unwrap()),
            state,
        });
        exports.check_upload(&output).unwrap();
        std::fs::write(content.join(".instant-video-incomplete"), []).unwrap();
        let status = exports.status("id".into(), 0).await.unwrap();
        assert_eq!(status["warning"], "This recording has incomplete video.");
        assert!(exports.check_upload(&output).is_err());
        std::fs::remove_file(content.join(".instant-video-incomplete")).unwrap();
        let other = root.path().join("renamed.mp4");
        std::fs::rename(&output, &other).unwrap();
        std::fs::write(&output, b"unrelated").unwrap();
        assert!(exports.check_upload(&other).is_err());
        exports.check_upload(&output).unwrap();
        assert_eq!(std::fs::read(other).unwrap(), b"copy");
    }

    #[test]
    fn a_visible_copy_waits_for_completion_and_needs_an_accessible_source() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("take.cap");
        std::fs::create_dir_all(source.join("content")).unwrap();
        std::fs::write(
            source.join("recording-meta.json"),
            br#"{"pretty_name":"Test","fps":30}"#,
        )
        .unwrap();
        let output = root.path().join("copy.mp4");
        std::fs::write(&output, b"local").unwrap();
        let (updates, state) = watch::channel(json!({"type":"Running"}));
        let exports = Exports::default();
        exports.0.lock().unwrap().push_back(Job {
            id: "id".into(),
            output: output.clone(),
            instant: Some(InstantCopy::new(source.clone(), &output).unwrap()),
            state,
        });
        assert!(exports.check_upload(&output).is_err());
        updates
            .send(json!({"type":"Completed","path":output}))
            .unwrap();
        assert_eq!(
            exports.upload_source(&output).unwrap().as_ref(),
            Some(&source)
        );
        std::fs::rename(&source, root.path().join("unmounted")).unwrap();
        assert!(exports.check_upload(&output).is_err());
        assert_eq!(std::fs::read(output).unwrap(), b"local");
    }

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

    fn waiting_worker(event: &str) -> Child {
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", r#"echo "$EVENT"; read rest"#]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("cmd.exe");
            command.args(["/D", "/Q", "/C", "echo %EVENT% & set /p rest="]);
            command
        };
        command
            .env("EVENT", event)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    #[tokio::test]
    async fn cancellation_reaps_the_running_worker() {
        let mut child =
            waiting_worker(r#"{"type":"Progress","rendered_count":3,"total_frames":8}"#);
        let (updates, mut state) = watch::channel(Value::Null);
        let cancel = RenderCancellation::default();
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            let (result, ()) = tokio::join!(
                Render::wait_for_worker(&mut child, &updates, &cancel),
                async {
                    state.changed().await.unwrap();
                    assert_eq!(state.borrow()["renderedCount"], 3);
                    cancel.request.cancel();
                }
            );
            result
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert_eq!(child.id(), None);
    }

    #[tokio::test]
    async fn invalid_output_reaps_the_worker_before_returning_the_error() {
        let mut child = waiting_worker("invalid");
        let (updates, _) = watch::channel(Value::Null);
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            Render::wait_for_worker(&mut child, &updates, &RenderCancellation::default()),
        )
        .await
        .unwrap();
        assert_eq!(result.unwrap_err(), "Invalid Cap export event");
        assert_eq!(child.id(), None);
    }

    #[tokio::test]
    async fn cancellation_during_revision_check_prevents_publication() {
        let cancel = RenderCancellation::default();
        let request = cancel.request.clone();
        let result = cancel
            .check_revision(move || {
                request.cancel();
                Ok("unchanged".into())
            })
            .await;
        assert_eq!(result.unwrap_err(), CANCELLED);
    }

    #[tokio::test]
    async fn running_reply_detaches_only_from_request_cancellation() {
        let exports = Exports::default();
        let cancel = RenderCancellation {
            shutdown: exports.1.clone(),
            ..Default::default()
        };
        cancel.detached.store(true, Ordering::Release);
        cancel.request.cancel();
        cancel.check().unwrap();
        let stopped = cancel.cancelled();
        tokio::pin!(stopped);
        tokio::select! {
            biased;
            _ = &mut stopped => panic!("a Running reply cancelled the worker"),
            _ = std::future::ready(()) => {}
        }
        exports.shutdown().await;
        assert_eq!(cancel.check().unwrap_err(), CANCELLED);
        tokio::time::timeout(Duration::from_secs(1), stopped)
            .await
            .unwrap();
    }
}
