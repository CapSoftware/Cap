use std::path::{Path, PathBuf};

use cap_project::{
    InstantRecordingMeta, RecordingMeta, RecordingMetaInner, StudioRecordingMeta,
    StudioRecordingStatus,
};
use cap_rendering::ProjectRecordingsMeta;
use serde::{Deserialize, Serialize};

use crate::{OutputFormat, write_json};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInspection {
    pub project_path: PathBuf,
    pub revision: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceInfo>,
    pub output_path: PathBuf,
    /// camelCase convenience fields so agents never reach into the snake_case `meta` passthrough.
    pub name: String,
    pub recording_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub meta: RecordingMeta,
    pub config: cap_project::ProjectConfiguration,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceInfo {
    recording_segment: usize,
    duration_seconds: f64,
    display_duration_seconds: f64,
    width: u32,
    height: u32,
    fps: u32,
}

pub fn config_get(project_path: PathBuf) -> Result<(), String> {
    RecordingMeta::load_for_project(&project_path)
        .map_err(|e| format!("Failed to load recording meta: {e}"))?;
    let config = match cap_project::ProjectConfiguration::load_read_only(&project_path) {
        Ok(config) => config,
        // Instant and un-edited studio recordings have no project-config.json; return the
        // effective default the editor/exporter would use rather than erroring.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(format!("Failed to load project config: {e}")),
    };
    crate::write_json(&config)
}

pub(crate) fn lock_failed_studio(
    meta: &RecordingMeta,
) -> Result<Option<cap_recording::recovery::RecordingLock>, String> {
    if meta
        .studio_meta()
        .is_some_and(|studio| matches!(studio.status(), StudioRecordingStatus::Failed { .. }))
    {
        let lock = cap_recording::recovery::RecordingLock::acquire(&meta.project_path)
            .map_err(|error| {
                let busy = error.kind() == std::io::ErrorKind::WouldBlock
                    || (cfg!(windows) && matches!(error.raw_os_error(), Some(32 | 33)));
                if busy {
                    "Cannot lock this recording. Wait for the other recording or recovery to finish and try again.".to_string()
                } else if matches!(error.kind(), std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem) {
                    "Cannot lock this recording in its current folder. Copy it to a folder you can write to and try again.".to_string()
                } else {
                    format!("Cannot lock this recording: {error}")
                }
            })?;
        return Ok(Some(lock));
    }
    Ok(None)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExactAspectRatio {
    aspect_ratio_exact: cap_project::AspectRatio,
}

fn parse_config(json: &str) -> Result<cap_project::ProjectConfiguration, serde_json::Error> {
    let mut config: cap_project::ProjectConfiguration = serde_json::from_str(json)?;
    // A saved file keeps a ratio older versions do not know in
    // `aspectRatioExact`. It is stale if `aspectRatio` no longer matches it.
    if let Ok(ExactAspectRatio { aspect_ratio_exact }) = serde_json::from_str(json)
        && config.aspect_ratio == Some(aspect_ratio_exact.legacy())
    {
        config.aspect_ratio = Some(aspect_ratio_exact);
    }
    Ok(config)
}

pub fn config_set(
    project_path: PathBuf,
    settings_json: &str,
    format: OutputFormat,
) -> Result<(), String> {
    let config =
        parse_config(settings_json).map_err(|e| format!("Invalid project config JSON: {e}"))?;
    let meta = RecordingMeta::load_for_project(&project_path)
        .map_err(|e| format!("Failed to load recording meta: {e}"))?;
    let _ownership = lock_failed_studio(&meta)?;
    let _lock = crate::edit::lock(&project_path)?;
    // write() validates internally before its atomic temp-file-then-rename.
    config
        .write(&project_path)
        .map_err(|e| format!("Failed to write project config: {e}"))?;
    if let OutputFormat::Json = format {
        crate::write_json(&serde_json::json!({ "ok": true }))?;
    }
    Ok(())
}

pub fn inspect(project_path: PathBuf, format: OutputFormat) -> Result<(), String> {
    let revision = crate::edit::revision(&project_path)?;
    let meta = RecordingMeta::load_for_project(&project_path)
        .map_err(|e| format!("Failed to load recording meta: {e}"))?;
    let output_path = meta.output_path();
    let mut config = meta
        .try_project_config_read_only()
        .map_err(|e| format!("Failed to load project config: {e}"))?;
    let mut sources = Vec::new();
    let duration_seconds = meta.studio_meta().and_then(|studio| {
        let recordings = ProjectRecordingsMeta::new(&project_path, studio).ok()?;
        crate::edit::prepare_timeline(&mut config, &meta, studio, &recordings);
        sources = recordings
            .segments
            .iter()
            .enumerate()
            .map(|(recording_segment, s)| SourceInfo {
                recording_segment,
                duration_seconds: s.duration(),
                display_duration_seconds: s.display.duration,
                width: s.display.width,
                height: s.display.height,
                fps: s.display.fps,
            })
            .collect();
        Some(cap_rendering::get_duration(
            &recordings,
            &meta,
            studio,
            &config,
        ))
    });
    if crate::edit::revision(&project_path)? != revision {
        return Err("Project changed during inspection. Run project inspect again".into());
    }

    let mut meta = meta;
    let warning = crate::instant_integrity::redact_for_display(&project_path, &mut meta);
    match format {
        OutputFormat::Text => {
            println!("project: {}", project_path.display());
            if let Some(warning) = warning {
                println!("warning: {warning}");
            }
            println!("name: {}", meta.pretty_name);
            println!("revision: {revision}");
            println!("type: {}", recording_type(&meta));
            println!("output: {}", output_path.display());
            if let Some(duration) = duration_seconds {
                println!("duration: {duration:.2}s");
            }
            Ok(())
        }
        OutputFormat::Json => write_json(&ProjectInspection {
            project_path,
            revision,
            sources,
            output_path,
            name: meta.pretty_name.clone(),
            recording_type: recording_type(&meta),
            duration_seconds,
            warning,
            meta,
            config,
        }),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileCheck {
    role: &'static str,
    path: PathBuf,
    exists: bool,
    required: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ValidationReport {
    project_path: PathBuf,
    valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recording_type: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    checks: Vec<FileCheck>,
    missing: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    problems: Vec<String>,
}

fn recording_type(meta: &RecordingMeta) -> &'static str {
    match meta.inner {
        RecordingMetaInner::Studio(_) => "studio",
        RecordingMetaInner::Instant(_) => "instant",
    }
}

fn project_duration_seconds(project_path: &Path, meta: &RecordingMeta) -> Option<f64> {
    let RecordingMetaInner::Studio(studio) = &meta.inner else {
        return None;
    };

    let recordings = ProjectRecordingsMeta::new(&project_path.to_path_buf(), studio).ok()?;

    let mut config = meta.try_project_config_read_only().ok()?;
    crate::edit::prepare_timeline(&mut config, meta, studio, &recordings);
    Some(cap_rendering::get_duration(
        &recordings,
        meta,
        studio,
        &config,
    ))
}

fn required_check(role: &'static str, path: PathBuf) -> FileCheck {
    FileCheck {
        exists: path.exists(),
        role,
        path,
        required: true,
    }
}

fn optional_check(role: &'static str, path: PathBuf) -> FileCheck {
    FileCheck {
        exists: path.exists(),
        role,
        path,
        required: false,
    }
}

fn studio_checks(meta: &RecordingMeta, studio: &StudioRecordingMeta) -> Vec<FileCheck> {
    let mut checks = Vec::new();

    match studio {
        StudioRecordingMeta::SingleSegment { segment } => {
            checks.push(required_check(
                "displayVideo",
                meta.path(&segment.display.path),
            ));
            if let Some(camera) = &segment.camera {
                checks.push(required_check("camera", meta.path(&camera.path)));
            }
            if let Some(audio) = &segment.audio {
                checks.push(required_check("audio", meta.path(&audio.path)));
            }
            if let Some(cursor) = &segment.cursor {
                checks.push(optional_check("cursor", meta.path(cursor)));
            }
        }
        StudioRecordingMeta::MultipleSegments { inner } => {
            for segment in &inner.segments {
                checks.push(required_check(
                    "displayVideo",
                    meta.path(&segment.display.path),
                ));
                if let Some(camera) = &segment.camera {
                    checks.push(required_check("camera", meta.path(&camera.path)));
                }
                if let Some(mic) = &segment.mic {
                    checks.push(required_check("mic", meta.path(&mic.path)));
                }
                if let Some(system_audio) = &segment.system_audio {
                    checks.push(required_check("systemAudio", meta.path(&system_audio.path)));
                }
                if let Some(cursor) = &segment.cursor {
                    checks.push(optional_check("cursor", meta.path(cursor)));
                }
            }
        }
    }

    checks
}

fn studio_problems(studio: &StudioRecordingMeta) -> Vec<String> {
    let mut problems = Vec::new();

    if let StudioRecordingMeta::MultipleSegments { inner } = studio {
        if inner.segments.is_empty() {
            problems.push("studio recording has no segments".to_string());
        }
    }

    match studio.status() {
        StudioRecordingStatus::Complete => {}
        StudioRecordingStatus::InProgress => {
            problems.push("studio recording is still in progress".to_string());
        }
        StudioRecordingStatus::NeedsRemux => {
            problems.push("studio recording still needs remux".to_string());
        }
        StudioRecordingStatus::Failed { error } => {
            problems.push(format!("studio recording failed: {error}"));
        }
    }

    problems
}

fn instant_problems(instant: &InstantRecordingMeta) -> Vec<String> {
    match instant {
        InstantRecordingMeta::Complete { .. } => Vec::new(),
        InstantRecordingMeta::InProgress { recording } => {
            let state = if *recording {
                "still recording"
            } else {
                "incomplete"
            };
            vec![format!("instant recording is {state}")]
        }
        InstantRecordingMeta::Failed { error } => {
            vec![format!("instant recording failed: {error}")]
        }
    }
}

fn build_report(project_path: &Path, meta: &RecordingMeta) -> ValidationReport {
    let mut checks = vec![required_check(
        "recordingMeta",
        project_path.join("recording-meta.json"),
    )];
    checks.push(optional_check(
        "projectConfig",
        project_path.join("project-config.json"),
    ));

    let problems = match &meta.inner {
        RecordingMetaInner::Studio(studio) => {
            checks.extend(studio_checks(meta, studio));
            checks.push(optional_check("output", meta.output_path()));
            studio_problems(studio)
        }
        RecordingMetaInner::Instant(instant) => {
            checks.push(required_check("output", meta.output_path()));
            let mut problems = instant_problems(instant);
            if problems.is_empty()
                && let Err(error) = crate::instant_integrity::require_complete(project_path)
            {
                problems.push(error);
            }
            problems
        }
    };

    let missing: Vec<PathBuf> = checks
        .iter()
        .filter(|c| c.required && !c.exists)
        .map(|c| c.path.clone())
        .collect();

    let valid = missing.is_empty() && problems.is_empty();
    let error = (!valid).then(|| {
        let mut reasons = Vec::new();
        if !missing.is_empty() {
            reasons.push(format!("missing {} required file(s)", missing.len()));
        }
        reasons.extend(problems.iter().cloned());
        format!("project validation failed: {}", reasons.join("; "))
    });

    ValidationReport {
        project_path: project_path.to_path_buf(),
        valid,
        duration_seconds: project_duration_seconds(project_path, meta),
        recording_type: Some(recording_type(meta)),
        error,
        checks,
        missing,
        problems,
    }
}

pub(crate) fn validate_project(project_path: &Path) -> Result<(), String> {
    let meta = RecordingMeta::load_for_project(project_path)
        .map_err(|e| format!("Failed to load recording meta: {e}"))?;
    let report = build_report(project_path, &meta);

    if report.valid {
        Ok(())
    } else {
        Err(report
            .error
            .unwrap_or_else(|| "project validation failed".to_string()))
    }
}

pub fn validate(project_path: PathBuf, format: OutputFormat) -> Result<(), String> {
    let report = match RecordingMeta::load_for_project(&project_path) {
        Ok(meta) => build_report(&project_path, &meta),
        Err(e) => ValidationReport {
            checks: vec![required_check(
                "recordingMeta",
                project_path.join("recording-meta.json"),
            )],
            missing: vec![project_path.join("recording-meta.json")],
            project_path: project_path.clone(),
            valid: false,
            duration_seconds: None,
            recording_type: None,
            error: Some(format!("Failed to load recording meta: {e}")),
            problems: Vec::new(),
        },
    };

    let valid = report.valid;

    match format {
        OutputFormat::Json => write_json(&report)?,
        OutputFormat::Text => {
            println!("project: {}", report.project_path.display());
            if let Some(duration) = report.duration_seconds {
                println!("duration: {duration:.2}s");
            }
            if let Some(error) = &report.error {
                println!("error: {error}");
            }
            for problem in &report.problems {
                println!("problem: {problem}");
            }
            for check in &report.checks {
                let status = if check.exists { "ok" } else { "missing" };
                let required = if check.required {
                    "required"
                } else {
                    "optional"
                };
                println!(
                    "  [{status}] {} ({required}): {}",
                    check.role,
                    check.path.display()
                );
            }
            println!("valid: {valid}");
        }
    }

    if valid {
        Ok(())
    } else {
        Err("project validation failed".to_string())
    }
}
