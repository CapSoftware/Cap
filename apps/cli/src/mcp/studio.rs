mod exports;
pub(super) use exports::Exports;

use std::{
    path::{Path, PathBuf},
    process::{Output, Stdio},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use rmcp::{
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_router,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::process::Command;

use super::CapMcpServer;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Project {
    project: PathBuf,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Activity {
    project: PathBuf,
    from: Option<f64>,
    to: Option<f64>,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Asset {
    project: PathBuf,
    source: PathBuf,
    kind: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Library {
    directory: Option<PathBuf>,
    offset: Option<usize>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum TargetKind {
    Screens,
    Windows,
    Cameras,
    Mics,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Targets {
    kind: Option<TargetKind>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Start {
    screen: Option<String>,
    window: Option<String>,
    area: Option<[u32; 4]>,
    camera: Option<String>,
    mic: Option<String>,
    #[serde(default)]
    system_audio: bool,
    #[serde(default)]
    camera_only: bool,
    fps: Option<u32>,
    duration_seconds: Option<f64>,
    project: PathBuf,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Screenshot {
    screen: Option<String>,
    window: Option<String>,
    area: Option<[u32; 4]>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Stop {
    recording_id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Effects {
    track: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Edit {
    project: PathBuf,
    changes: Map<String, Value>,
    if_revision: String,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Undo {
    project: PathBuf,
    if_revision: String,
    #[serde(default)]
    dry_run: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Frame {
    project: PathBuf,
    if_revision: Option<String>,
    frame: Option<u32>,
    time: Option<f64>,
    frames: Option<Vec<u32>>,
    samples: Option<u32>,
    fps: Option<u32>,
    resolution: Option<String>,
    #[serde(default)]
    source: bool,
    #[serde(default)]
    enhance_screen: bool,
    #[serde(default)]
    force_ffmpeg_decoder: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Quality {
    Maximum,
    Social,
    Web,
    Potato,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportStatus {
    export_id: String,
    wait_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Upload {
    file: PathBuf,
    name: Option<String>,
    confirmed: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Export {
    project: PathBuf,
    if_revision: Option<String>,
    output: PathBuf,
    fps: Option<u32>,
    resolution: Option<String>,
    quality: Option<Quality>,
    #[serde(default)]
    optimize_filesize: bool,
    #[serde(default)]
    enhance_screen: bool,
    #[serde(default)]
    force_ffmpeg_decoder: bool,
}

fn local(result: Result<Value, String>) -> CallToolResult {
    match result {
        Ok(value) if value.get("error").is_some_and(Value::is_string) => {
            CallToolResult::structured_error(value)
        }
        Ok(value) => CallToolResult::structured(value),
        Err(message) => {
            CallToolResult::structured_error(json!({"code": "STUDIO_ERROR", "message": message}))
        }
    }
}

fn io_error(error: std::io::Error) -> String {
    error.to_string()
}

fn check_project(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || path.extension().is_none_or(|ext| ext != "cap") {
        return Err("Use an absolute path to a .cap project directory".to_string());
    }
    Ok(())
}

fn worker(args: &[&str]) -> Result<Command, String> {
    let mut cmd = Command::new(std::env::current_exe().map_err(io_error)?);
    cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
    cmd.arg("--json");
    Ok(cmd)
}

async fn run(cmd: &mut Command) -> Result<Value, String> {
    let output = cmd.output().await.map_err(io_error)?;
    let result = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("Cap returned invalid JSON: {error}"));
    worker_result(&output, result)
}

fn worker_result(output: &Output, result: Result<Value, String>) -> Result<Value, String> {
    if output.status.success() {
        return result;
    }
    if let Ok(value) = result
        && value.get("error").is_some_and(Value::is_string)
    {
        return Ok(value);
    }
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    Err(diagnostic
        .lines()
        .find(|line| line.starts_with("error:"))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Cap worker exited with {}", output.status)))
}

async fn simple(args: &[&str]) -> Result<Value, String> {
    run(&mut worker(args)?).await
}

async fn read_project(project: &Path, command: &str) -> Result<Value, String> {
    check_project(project)?;
    run(worker(&["project", command])?.arg(project)).await
}

async fn activity(input: Activity) -> Result<Value, String> {
    check_project(&input.project)?;
    let mut cmd = worker(&["project", "activity"])?;
    cmd.arg(input.project);
    if let Some(from) = input.from {
        cmd.arg(format!("--from={from}"));
    }
    if let Some(to) = input.to {
        cmd.arg(format!("--to={to}"));
    }
    if let Some(offset) = input.offset {
        cmd.arg(format!("--offset={offset}"));
    }
    if let Some(limit) = input.limit {
        cmd.arg(format!("--limit={limit}"));
    }
    run(&mut cmd).await
}

async fn asset(input: Asset) -> Result<Value, String> {
    check_project(&input.project)?;
    if !input.source.is_absolute() {
        return Err("source must be an absolute path".to_string());
    }
    tokio::task::spawn_blocking(move || {
        crate::asset::import(&input.project, &input.source, input.kind.as_deref())
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn projects(input: Library) -> Result<Value, String> {
    let offset = input.offset.unwrap_or(0);
    let limit = input.limit.unwrap_or(25);
    if !(1..=100).contains(&limit) {
        return Err("limit must be 1 to 100".to_string());
    }
    let mut cmd = worker(&["recordings", "list"])?;
    if let Some(directory) = input.directory {
        if !directory.is_absolute() {
            return Err("directory must be an absolute path".to_string());
        }
        cmd.arg("--dir").arg(directory);
    }
    let value = run(&mut cmd).await?;
    let Some(rows) = value.as_array() else {
        return Ok(value);
    };
    let end = offset.saturating_add(limit).min(rows.len());
    Ok(json!({
        "projects": &rows[offset.min(end)..end],
        "total": rows.len(),
        "nextOffset": (end < rows.len()).then_some(end)
    }))
}

fn set_target(
    cmd: &mut Command,
    screen: Option<&str>,
    window: Option<&str>,
    area: Option<[u32; 4]>,
    camera_only: bool,
) -> Result<(), String> {
    match (screen, window, camera_only) {
        (Some(id), None, false) => {
            cmd.arg(format!("--screen={id}"));
            if let Some([x, y, width, height]) = area {
                cmd.arg(format!("--area={x},{y},{width},{height}"));
            }
        }
        (None, Some(id), false) if area.is_none() => {
            cmd.arg(format!("--window={id}"));
        }
        (None, None, true) if area.is_none() => {
            cmd.arg("--camera-only");
        }
        _ => return Err("Choose exactly one target. Only screen accepts an area.".to_string()),
    }
    Ok(())
}

async fn start(input: Start) -> Result<Value, String> {
    check_project(&input.project)?;
    let mut cmd = worker(&["record", "start"])?;
    set_target(
        &mut cmd,
        input.screen.as_deref(),
        input.window.as_deref(),
        input.area,
        input.camera_only,
    )?;
    let duration = input.duration_seconds.unwrap_or(600.0);
    if !(0.0..=86400.0).contains(&duration) || duration == 0.0 {
        return Err("duration_seconds must be positive and at most 86400".to_string());
    }
    cmd.kill_on_drop(false)
        .args(["--detach", "--no-automations", "--no-keyboard", "--path"])
        .arg(input.project)
        .arg(format!("--duration={duration}"));
    if input.window.is_some() {
        cmd.arg("--window-only");
    }
    if let Some(fps) = input.fps {
        if !(1..=120).contains(&fps) {
            return Err("fps must be 1 to 120".to_string());
        }
        cmd.arg(format!("--fps={fps}"));
    }
    if let Some(camera) = input.camera {
        cmd.arg(format!("--camera={camera}"));
    }
    if let Some(mic) = input.mic {
        cmd.arg(format!("--mic={mic}"));
    }
    if input.system_audio {
        cmd.arg("--system-audio");
    }
    #[cfg(windows)]
    crate::record::keep_launcher_pipes_private()?;
    let mut value = run(&mut cmd).await?;
    if value["type"] == "started" {
        value["durationLimitSeconds"] = json!(duration);
    }
    Ok(value)
}

fn stop_command(id: &str) -> Result<Command, String> {
    let mut cmd = worker(&["record", "stop"])?;
    cmd.arg(format!("--id={id}"));
    Ok(cmd)
}

fn stop_events(stdout: &[u8]) -> Result<Value, String> {
    let mut events = serde_json::Deserializer::from_slice(stdout)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Invalid recording stop event: {error}"))?;
    let mut result = match events.as_mut_slice() {
        [event] if event["type"] == "stopped" || event["error"].is_string() => event.take(),
        [stopped, failure]
            if stopped["type"] == "stopped"
                && failure["type"] == "error"
                && failure["error"].is_string() =>
        {
            stopped["error"] = failure["error"].take();
            if let Some(code) = failure.get_mut("code") {
                stopped["code"] = code.take();
            }
            stopped.take()
        }
        _ => return Err("Unexpected recording stop events".into()),
    };
    if result["type"] == "stopped"
        && result["recordingMetaExists"] != true
        && !result["error"].is_string()
    {
        result["error"] = json!("Recording stopped without finalized metadata");
    }
    Ok(result)
}

async fn stop(input: Stop) -> Result<Value, String> {
    let output = stop_command(&input.recording_id)?
        .output()
        .await
        .map_err(io_error)?;
    worker_result(&output, stop_events(&output.stdout))
}

async fn collect_cancelled_start(id: String) -> Result<(), String> {
    crate::session::request_stop(&id)?;
    // rmcp discards replies to cancelled requests. The collector must still be
    // able to finish writing its final event if the client closes the pipe.
    let status = stop_command(&id)?
        .kill_on_drop(false)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map_err(io_error)?;
    if !status.success() {
        return Err(format!(
            "Stop requested for cancelled recording {id}. Check studio_record_status for the result."
        ));
    }
    Ok(())
}

async fn finish_start<F: Future<Output = Result<(), String>>>(
    result: Result<Value, String>,
    cancelled: bool,
    collect: impl FnOnce(String) -> F,
) -> Result<Value, String> {
    let value = result?;
    if cancelled
        && value["type"] == "started"
        && let Some(id) = value["recordingId"].as_str()
    {
        collect(id.to_owned()).await?;
        return Err("Recording request cancelled. Recording stopped.".into());
    }
    Ok(value)
}

fn render_options(
    cmd: &mut Command,
    fps: Option<u32>,
    resolution: Option<&str>,
    force_ffmpeg: bool,
) -> Result<(), String> {
    if let Some(fps) = fps {
        if !(1..=120).contains(&fps) {
            return Err("fps must be 1 to 120".to_string());
        }
        cmd.arg(format!("--fps={fps}"));
    }
    if let Some(resolution) = resolution {
        let size = resolution
            .split_once(['x', 'X'])
            .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)));
        if !matches!(size, Some((1..=8192, 1..=8192))) {
            return Err("Use WIDTHxHEIGHT with dimensions from 1 to 8192".to_string());
        }
        cmd.arg(format!("--resolution={resolution}"));
    }
    if force_ffmpeg {
        cmd.arg("--force-ffmpeg-decoder");
    }
    Ok(())
}

async fn inline_png(mut cmd: Command, flag: &str) -> Result<CallToolResult, String> {
    let directory = tempfile::tempdir().map_err(io_error)?;
    let path = directory.path().join("preview.png");
    let mut info = run(cmd.arg(flag).arg(&path)).await?;
    if info.get("error").is_some() {
        return Ok(local(Ok(info)));
    }
    if tokio::fs::metadata(&path).await.map_err(io_error)?.len() > 8 * 1024 * 1024 {
        return Err("Preview exceeds 8 MiB. Choose a smaller resolution or area, or save the PNG with the CLI.".to_string());
    }
    let png = tokio::fs::read(&path).await.map_err(io_error)?;
    if let Some(info) = info.as_object_mut() {
        info.remove("path");
    }
    let mut result = CallToolResult::structured(info);
    result
        .content
        .push(ContentBlock::image(STANDARD.encode(&png), "image/png"));
    Ok(result)
}

async fn screenshot(input: Screenshot) -> Result<CallToolResult, String> {
    let mut cmd = worker(&["screenshot"])?;
    set_target(
        &mut cmd,
        input.screen.as_deref(),
        input.window.as_deref(),
        input.area,
        false,
    )?;
    cmd.arg("--no-automations");
    inline_png(cmd, "--path").await
}

async fn frame(input: Frame) -> Result<CallToolResult, String> {
    check_project(&input.project)?;
    let revision = exports::project_revision(&input.project, input.if_revision.as_deref())?;
    let mut cmd = worker(&["project", "frame"])?;
    cmd.arg(&input.project);
    let sheet = input.frames.is_some() || input.samples.is_some();
    match (input.frame, input.time, input.frames, input.samples) {
        (Some(index), None, None, None) => {
            cmd.arg(format!("--frame={index}"));
        }
        (None, Some(time), None, None) => {
            cmd.arg(format!("--time={time}"));
        }
        (None, None, Some(frames), None) if (2..=16).contains(&frames.len()) => {
            let list = frames
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            cmd.arg(format!("--frames={list}"));
        }
        (None, None, None, Some(samples @ 2..=16)) => {
            cmd.arg(format!("--samples={samples}"));
        }
        _ => {
            return Err(
                "Specify one of frame, time in seconds, frames (2–16 indices) or samples (2–16)"
                    .to_string(),
            );
        }
    }
    render_options(
        &mut cmd,
        input.fps,
        Some(
            input
                .resolution
                .as_deref()
                .unwrap_or(if sheet { "480x270" } else { "1280x720" }),
        ),
        input.force_ffmpeg_decoder,
    )?;
    if input.source {
        cmd.arg("--source");
    }
    if input.enhance_screen {
        cmd.arg("--enhance-screen");
    }
    let result = inline_png(cmd, "--output").await?;
    exports::project_revision(&input.project, Some(&revision))?;
    Ok(result)
}

async fn upload(input: Upload, source: Option<PathBuf>) -> Result<Value, String> {
    if !input.file.is_absolute()
        || input
            .file
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("mp4"))
        || !input
            .file
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file() && meta.len() > 0)
    {
        return Err("Choose an existing regular MP4 file using its absolute path".into());
    }
    crate::instant_integrity::require_uploadable_file(&input.file)?;
    let mut cmd = worker(&["upload"])?;
    if let Some(source) = source {
        cmd.env(crate::instant_integrity::UPLOAD_SOURCE, source);
    }
    cmd.arg(&input.file);
    if let Some(name) = input.name {
        cmd.arg(format!("--name={name}"));
    }
    let value = run(&mut cmd).await?;
    crate::instant_integrity::require_uploadable_file(&input.file)?;
    if value["type"] != "uploaded" {
        let error = value["error"].as_str().unwrap_or_default();
        let message = if error.starts_with("Failed to read ")
            || error.starts_with("Failed to open ")
            || error.starts_with("No video stream")
            || error.starts_with("Unable to read video")
            || error.contains("has invalid video dimensions")
        {
            "Cannot read the MP4 video. Check playback and export again before uploading."
        } else if error.starts_with("AUTH_REQUIRED:")
            || error.contains("401 Unauthorized")
            || error.contains("403 Forbidden")
        {
            "Access denied. Check cap auth status and the account's upload permissions."
        } else if error.starts_with("Upload failed:")
            || error.starts_with("Storage upload failed")
            || error.starts_with("Failed to reach Cap:")
            || error.starts_with("TEMPORARY_UNAVAILABLE:")
        {
            "Could not complete the transfer. Check your connection and Cap library before retrying."
        } else {
            "Upload failed. Check cap auth status and the Cap library before retrying."
        };
        return Err(message.into());
    }
    Ok(value)
}

async fn change(
    project: PathBuf,
    revision: String,
    changes: Option<Map<String, Value>>,
    dry_run: bool,
) -> Result<Value, String> {
    check_project(&project)?;
    tokio::task::spawn_blocking(move || match changes {
        Some(changes) => {
            crate::edit::apply(&project, Value::Object(changes), Some(&revision), dry_run)
        }
        None => crate::edit::undo(&project, Some(&revision), dry_run),
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tool_router(router = studio_router, vis = "pub(super)")]
impl CapMcpServer {
    #[tool(
        description = "Check local capture readiness and permissions. Inspect captureReady before recording a screen or window.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_doctor(&self) -> CallToolResult {
        local(simple(&["doctor"]).await)
    }

    #[tool(
        description = "Discover local capture targets. Recheck the exact window owner, title and ID before capture. Use id, camera deviceId and microphone name, never list indices.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_targets(&self, Parameters(input): Parameters<Targets>) -> CallToolResult {
        let args: &[&str] = match input.kind {
            Some(TargetKind::Screens) => &["targets", "screens"],
            Some(TargetKind::Windows) => &["targets", "windows"],
            Some(TargetKind::Cameras) => &["targets", "cameras"],
            Some(TargetKind::Mics) => &["targets", "mics"],
            None => &["targets"],
        };
        local(simple(args).await.map(|value| {
            if value.is_array() {
                json!({"targets": value})
            } else {
                value
            }
        }))
    }

    #[tool(
        description = "Capture a PNG of the specified screen, screen area [x,y,width,height] in logical units, or isolated window. Returns the image directly. Only capture a user-authorized target.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn studio_screenshot(
        &self,
        Parameters(input): Parameters<Screenshot>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> CallToolResult {
        tokio::select! {
            biased;
            _ = context.ct.cancelled() => local(Err("Screenshot request cancelled".into())),
            result = screenshot(input) => result.unwrap_or_else(|error| local(Err(error))),
        }
    }

    #[tool(
        description = "Start detached Studio capture to a new absolute .cap path. Choose a screen (optional logical area [x,y,width,height]), an isolated window with supportsWindowOnly, or camera_only with camera. Window capture excludes overlapping windows and the cursor. Devices are opt-in. System audio can include other apps. No keyboard events or automations. Only use authorized targets. Stop by recordingId. Auto-stop defaults to 600s, maximum 86400s.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn studio_record_start(
        &self,
        Parameters(input): Parameters<Start>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> CallToolResult {
        if context.ct.is_cancelled() {
            return local(Err("Recording request cancelled".into()));
        }
        let result = start(input).await;
        local(finish_start(result, context.ct.is_cancelled(), collect_cancelled_start).await)
    }

    #[tool(
        description = "List detached sessions and their status. Recover a recordingId or check for an auto-stop.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_record_status(&self) -> CallToolResult {
        local(simple(&["record", "status"]).await.map(|value| {
            if value.is_array() {
                json!({"sessions": value})
            } else {
                value
            }
        }))
    }

    #[tool(
        description = "Stop or collect a detached recording using its recordingId, including after auto-stop. Check recordingMetaExists and then validate the project.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn studio_record_stop(&self, Parameters(input): Parameters<Stop>) -> CallToolResult {
        local(stop(input).await)
    }

    #[tool(
        description = "List local .cap projects newest first, optionally under an absolute directory. Limit defaults to 25, maximum 100. Pass nextOffset as offset.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_projects(&self, Parameters(input): Parameters<Library>) -> CallToolResult {
        local(projects(input).await)
    }

    #[tool(
        description = "Read metadata, duration, current editor configuration and revision for an absolute local .cap project path. Use revision as if_revision when editing.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_inspect(&self, Parameters(input): Parameters<Project>) -> CallToolResult {
        local(read_project(&input.project, "inspect").await)
    }

    #[tool(
        description = "Check recording completion and required media files before editing or exporting a local .cap project.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_validate(&self, Parameters(input): Parameters<Project>) -> CallToolResult {
        local(read_project(&input.project, "validate").await)
    }

    #[tool(
        description = "Find recorded clicks on the edited timeline, with source time and normalized source positions when available. Filter output seconds [from,to), paginate via nextOffset. No click data for isolated windows.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_activity(&self, Parameters(input): Parameters<Activity>) -> CallToolResult {
        local(activity(input).await)
    }

    #[tool(
        description = "Copy an authorized local image or audio file from an absolute source path into a Studio project. Use the returned relative path for an overlay or soundtrack. Optionally specify kind image or audio.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn studio_asset(&self, Parameters(input): Parameters<Asset>) -> CallToolResult {
        local(asset(input).await)
    }

    #[tool(
        description = "Discover Studio effects, timeline tracks and edit examples. Pass a track like zoomSegments, maskSegments or background for details.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_effects(&self, Parameters(input): Parameters<Effects>) -> CallToolResult {
        local(crate::edit::effects::catalog(input.track.as_deref()))
    }

    #[tool(
        description = "Close the desktop editor for this project before saving. Apply a Studio edit with set (merge objects, replace arrays), update, remove and append. Read studio_effects first. Pass if_revision from studio_inspect and dry_run=true to preview. To save, repeat with dry_run=false and the same revision. Keeps one undo point.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn studio_edit(&self, Parameters(input): Parameters<Edit>) -> CallToolResult {
        local(
            change(
                input.project,
                input.if_revision,
                Some(input.changes),
                input.dry_run,
            )
            .await,
        )
    }

    #[tool(
        description = "Close the desktop editor for this project before undoing. Undo the latest agent edit if the project is unchanged. Use the saved revision as if_revision. Supports dry_run.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn studio_undo(&self, Parameters(input): Parameters<Undo>) -> CallToolResult {
        local(change(input.project, input.if_revision, None, input.dry_run).await)
    }

    #[tool(
        description = "See an edited PNG at a zero-based frame or time in seconds. For a contact sheet, pass samples (2–16 evenly spaced frames) or frames (2–16 increasing indices). Timing metadata follows the grid from left to right, top to bottom. Defaults to 60 fps, 1280x720 for one frame or 480x270 per tile. Match export fps and use export resolution for individual final frames. Sheets are limited to 16 megapixels. Inline PNGs must fit in 8 MiB. Only set source=true when authorized to see original footage before cuts and redactions.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_frame(
        &self,
        Parameters(input): Parameters<Frame>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> CallToolResult {
        tokio::select! {
            biased;
            _ = context.ct.cancelled() => local(Err("Frame request cancelled".into())),
            result = frame(input) => result.unwrap_or_else(|error| local(Err(error))),
        }
    }

    #[tool(
        description = "Render a completed Studio project to a new absolute .mp4, .mov or .gif path. For completed Instant recordings, use .mp4 and omit render options. Resolution is WIDTHxHEIGHT. Quality and optimize_filesize apply to MP4. Pin if_revision to the inspected edit. Returns Completed with path and bytes, or Running with exportId after 10s. Poll studio_export_status on this connection. Never recovers or uploads.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn studio_export(
        &self,
        Parameters(input): Parameters<Export>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> CallToolResult {
        local(self.exports.start(input, &context.ct).await)
    }

    #[tool(
        description = "Check export progress by exportId on this connection. Optionally wait up to 30 seconds. Only Completed means the destination is ready.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn studio_export_status(
        &self,
        Parameters(input): Parameters<ExportStatus>,
    ) -> CallToolResult {
        local(
            self.exports
                .status(input.export_id, input.wait_seconds.unwrap_or(0))
                .await,
        )
    }

    #[tool(
        description = "Upload a finished MP4 to Cap and return its share link. Only after the user confirms this exact file and upload. Use the new path returned by a completed export.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn studio_upload(&self, Parameters(input): Parameters<Upload>) -> CallToolResult {
        if !input.confirmed {
            return CallToolResult::structured_error(json!({
                "code": "APPROVAL_REQUIRED",
                "message": "Ask the user to confirm this MP4 upload and share link, then retry with confirmed=true",
                "retryable": false,
            }));
        }
        let source = match self.exports.upload_source(&input.file) {
            Ok(source) => source,
            Err(error) => return local(Err(error)),
        };
        let path = input.file.clone();
        let result = upload(input, source).await;
        local(result.and_then(|value| self.exports.check_upload(&path).map(|()| value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_stop_reports_saved_media_and_the_failure_together() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(windows)]
        use std::os::windows::process::ExitStatusExt;

        for reason in ["lowStorage", "captureFailed"] {
            let stopped = json!({
                "type": "stopped", "path": "Saved recording.cap",
                "recordingMetaExists": true, "reason": reason
            });
            let error = json!({"type": "error", "code": reason, "error": "Stopped early"});
            let output = Output {
                status: std::process::ExitStatus::from_raw(1 << 8),
                stdout: format!("{stopped}\r\n{error}\r\n").into_bytes(),
                stderr: b"error: Stopped early".to_vec(),
            };
            let reply = local(worker_result(&output, stop_events(&output.stdout)));
            assert_eq!(reply.is_error, Some(true));
            let value = reply.structured_content.unwrap();
            assert_eq!(value["type"], "stopped");
            assert_eq!(value["path"], stopped["path"]);
            assert_eq!(value["recordingMetaExists"], true);
            assert_eq!(value["reason"], reason);
            assert_eq!(value["code"], reason);
            assert_eq!(value["error"], "Stopped early");
        }
    }

    #[test]
    fn stop_requires_finalized_metadata_and_rejects_unexpected_events() {
        let stopped = br#"{"type":"stopped","path":"demo.cap","recordingMetaExists":true}"#;
        assert_eq!(local(stop_events(stopped)).is_error, Some(false));
        let incomplete = br#"{"type":"stopped","path":"demo.cap","recordingMetaExists":false}"#;
        assert_eq!(local(stop_events(incomplete)).is_error, Some(true));
        let error = br#"{"type":"error","error":"No recording session found"}"#;
        assert_eq!(
            stop_events(error).unwrap()["error"],
            "No recording session found"
        );
        assert!(stop_events(&[stopped.as_slice(), stopped].concat()).is_err());
        assert!(stop_events(b"").is_err());
    }

    #[tokio::test]
    async fn cancellation_collects_only_the_newly_started_session() {
        let started = json!({"type":"started","recordingId":"new-session"});
        let mut collected = None;
        let result = finish_start(Ok(started.clone()), true, |id| async {
            collected = Some(id);
            Ok(())
        })
        .await;
        assert!(result.unwrap_err().contains("cancelled"));
        assert_eq!(collected.as_deref(), Some("new-session"));

        let unexpected = |_| std::future::ready(Err("unexpected stop".to_string()));
        assert_eq!(
            finish_start(Ok(started.clone()), false, unexpected)
                .await
                .unwrap(),
            started
        );
        let failed = json!({"type":"error","error":"Device unavailable"});
        assert_eq!(
            finish_start(Ok(failed.clone()), true, unexpected)
                .await
                .unwrap(),
            failed
        );
        let error = finish_start(Ok(started), true, |_| async {
            Err("collection failed".into())
        })
        .await;
        assert_eq!(error.unwrap_err(), "collection failed");
    }
}
