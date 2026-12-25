use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use cap_project::{CaptionSegment, ProjectConfiguration, RecordingMeta, StudioRecordingStatus};
use cap_recording::ProjectEditLock;
use cap_rendering::ProjectRecordingsMeta;
use clap::{ArgGroup, Args};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{OutputFormat, finish_json, resolve_format, write_json};

pub(crate) mod effects;
#[cfg(test)]
mod tests;
mod validate;

const CONFIG: &str = "project-config.json";
const UNDO: &str = ".project-edit-undo.json";
const PENDING_UNDO: &str = ".project-edit-undo.pending.json";

#[derive(Args)]
pub struct EffectsArgs {
    #[arg(
        long,
        help = "Show one entry, such as zoomSegments, background or cursor"
    )]
    track: Option<String>,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,
}

#[derive(Args)]
#[command(group(ArgGroup::new("input").required(true).args(["changes_json", "changes_file", "stdin"])))]
pub struct EditArgs {
    #[command(flatten)]
    target: UndoArgs,
    #[arg(
        long,
        help = "Changes object with set, update, remove or append. See project effects"
    )]
    changes_json: Option<String>,
    #[arg(long, help = "Read changes from a JSON file or - for stdin")]
    changes_file: Option<PathBuf>,
    #[arg(long, help = "Read changes as JSON from stdin")]
    stdin: bool,
}

#[derive(Args)]
pub struct UndoArgs {
    #[arg(
        help = "Studio .cap project path. Close its desktop editor first to avoid losing changes"
    )]
    project_path: PathBuf,
    #[arg(
        long,
        help = "Require the revision returned by project inspect or a prior edit"
    )]
    if_revision: Option<String>,
    #[arg(
        long,
        help = "Validate and preview the result without changing the project"
    )]
    dry_run: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Json)]
    format: OutputFormat,
}

impl EffectsArgs {
    pub fn run(self, json: bool) -> Result<(), String> {
        finish_json(
            resolve_format(json, self.format),
            effects::catalog(self.track.as_deref()).and_then(|result| write_json(&result)),
        )
    }
}

impl EditArgs {
    fn read_changes(&self) -> Result<Value, String> {
        let mut input = String::new();
        let text = if let Some(text) = &self.changes_json {
            text
        } else {
            if let Some(path) = &self.changes_file
                && path != Path::new("-")
            {
                input =
                    fs::read_to_string(path).map_err(|e| format!("Cannot read changes: {e}"))?;
            } else {
                io::stdin()
                    .read_to_string(&mut input)
                    .map_err(|e| e.to_string())?;
            }
            &input
        };
        serde_json::from_str(text).map_err(|e| format!("Invalid changes JSON: {e}"))
    }

    pub fn run(self, json: bool) -> Result<(), String> {
        let target = &self.target;
        let result = self.read_changes().and_then(|changes| {
            apply(
                &target.project_path,
                changes,
                target.if_revision.as_deref(),
                target.dry_run,
            )
        });
        finish_json(
            resolve_format(json, target.format),
            result.and_then(|value| write_json(&value)),
        )
    }
}

impl UndoArgs {
    pub fn run(self, json: bool) -> Result<(), String> {
        let result = undo(
            &self.project_path,
            self.if_revision.as_deref(),
            self.dry_run,
        );
        finish_json(
            resolve_format(json, self.format),
            result.and_then(|value| write_json(&value)),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    index: usize,
    set: Map<String, Value>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Changes {
    set: Map<String, Value>,
    update: BTreeMap<String, Vec<Update>>,
    remove: BTreeMap<String, Vec<usize>>,
    append: BTreeMap<String, Vec<Value>>,
}

fn merge(target: &mut Value, fields: Map<String, Value>) {
    if !target.is_object() {
        *target = json!({});
    }
    for (name, value) in fields {
        if name == "source"
            && value
                .get("type")
                .is_some_and(|kind| target[&name].get("type") != Some(kind))
        {
            target[&name] = Value::Null;
        }
        match value {
            Value::Object(fields) => merge(&mut target[&name], fields),
            _ => target[&name] = value,
        }
    }
}

fn track_mut<'a>(document: &'a mut Value, name: &str) -> Result<&'a mut Vec<Value>, String> {
    let value = match name {
        "markers" | "clips" | "annotations" => &mut document[name],
        "captionSegments" => {
            if document["captions"].is_null() {
                document["captions"] =
                    json!({"segments":[], "settings":{"enabled":true}, "sourceTimed":true});
            }
            if !document["captions"].is_object() {
                return Err("captions must be an object".into());
            }
            &mut document["captions"]["segments"]
        }
        name if effects::TIMELINE_TRACKS.contains(&name) => &mut document["timeline"][name],
        _ => return Err(format!("Unknown track '{name}'. See project effects")),
    };
    if value.is_null() {
        *value = json!([]);
    }
    value
        .as_array_mut()
        .ok_or_else(|| format!("{name} must be an array"))
}

fn expand_voice_eq(segment: &mut Map<String, Value>, current: Option<&Value>) {
    let Some(eq) = segment.get_mut("voiceEq") else {
        return;
    };
    let Some(fields) = eq.as_object_mut() else {
        return;
    };
    let existing = current
        .and_then(|item| item.get("voiceEq"))
        .filter(|v| v.is_object());
    let preset = fields
        .get("preset")
        .and_then(|value| serde_json::from_value::<cap_project::VoiceEqPreset>(value.clone()).ok());
    if existing.is_some() && matches!(preset, None | Some(cap_project::VoiceEqPreset::Custom)) {
        return;
    }
    let mut settings = json!(cap_project::VoiceEq::from_preset(
        preset.unwrap_or_default()
    ));
    if let Some(existing) = existing {
        for name in ["enabled", "declick"] {
            settings[name] = existing[name].clone();
        }
    }
    merge(&mut settings, std::mem::take(fields));
    *eq = settings;
}

fn patch(
    document: &mut Value,
    mut changes: Changes,
) -> Result<Vec<Option<CaptionSegment>>, String> {
    if changes.set.is_empty()
        && changes.update.is_empty()
        && changes.remove.is_empty()
        && changes.append.is_empty()
    {
        return Err("Expected a non-empty set, update, remove or append".into());
    }
    for name in [
        "aspectRatioExact",
        "autoZoomPending",
        "autoZoomVersion",
        "clipAlignmentVersion",
        "screenMotionVersion",
        "hiddenTextSegments",
        "textSizeVersion",
        "textAnimVersion",
        "overlayOrderWithShapes",
    ] {
        if changes.set.contains_key(name) {
            return Err(format!("{name} is managed by Cap"));
        }
    }
    if let Some(timeline) = changes.set.get("timeline") {
        if !timeline.is_object() {
            return Err("set.timeline must be an object".into());
        }
        if timeline.get("captionSegments").is_some() {
            return Err("Use set.captions.segments for source captions. Cap derives timeline.captionSegments on export".into());
        }
    }
    if let Some(cursor) = changes.set.get_mut("cursor").and_then(Value::as_object_mut) {
        let physics = ["tension", "mass", "friction"];
        if physics.iter().any(|key| cursor.contains_key(*key)) {
            cursor.entry("animationStyle").or_insert(json!("custom"));
        } else if let Some(style) = cursor.get("animationStyle")
            && let Ok(style) =
                serde_json::from_value::<cap_project::CursorAnimationStyle>(style.clone())
            && let Some(preset) = style.preset()
        {
            cursor.insert("tension".into(), json!(preset.tension));
            cursor.insert("mass".into(), json!(preset.mass));
            cursor.insert("friction".into(), json!(preset.friction));
        }
    }
    let screen = changes.set.get("screenMotionBlur");
    let cursor = changes.set.get("cursor").and_then(|v| v.get("motionBlur"));
    if let Some(blur) = screen.or(cursor) {
        if screen.is_some()
            && cursor.is_some()
            && screen.and_then(Value::as_f64) != cursor.and_then(Value::as_f64)
        {
            return Err("screenMotionBlur and cursor.motionBlur share one control".into());
        }
        document["screenMotionBlur"] = blur.clone();
        document["cursor"]["motionBlur"] = blur.clone();
    }
    if changes.set.contains_key("overlayOrder") {
        document["overlayOrderWithShapes"] = json!([]);
    }
    if let Some(captions) = changes.set.get_mut("captions") {
        if captions.is_null() {
            // A missing master makes the editor load the old captions.json again.
            *captions = json!({"segments":[], "settings":{"enabled":false}, "sourceTimed":true});
        } else if !captions.is_object() {
            return Err("set.captions must be an object or null".into());
        } else if document["captions"].is_null() {
            document["captions"] =
                json!({"segments":[], "settings":{"enabled":true}, "sourceTimed":true});
        }
    }
    for segments in [
        changes
            .set
            .get_mut("timeline")
            .and_then(|timeline| timeline.get_mut("segments"))
            .and_then(Value::as_array_mut),
        changes.append.get_mut("segments"),
    ]
    .into_iter()
    .flatten()
    {
        for segment in segments.iter_mut().filter_map(Value::as_object_mut) {
            expand_voice_eq(segment, None);
        }
    }
    merge(document, changes.set);
    let mut caption_sources = Vec::new();
    for (name, edits) in changes.update {
        let track = track_mut(document, &name)?;
        if name == "captionSegments" {
            caption_sources.resize_with(track.len(), || None);
        }
        for mut edit in edits {
            let item = track
                .get_mut(edit.index)
                .ok_or_else(|| format!("{name}[{}] does not exist", edit.index))?;
            // A set or earlier update can supply new timings, and this update can rename the caption.
            let timed_caption = name == "captionSegments"
                && item["words"]
                    .as_array()
                    .is_some_and(|words| !words.is_empty());
            if timed_caption {
                caption_sources[edit.index] = Some(
                    CaptionSegment::deserialize(&*item)
                        .map_err(|e| format!("Invalid captionSegments[{}]: {e}", edit.index))?,
                );
            }
            let fields = item
                .as_object_mut()
                .ok_or_else(|| format!("{name}[{}] must be an object", edit.index))?;
            if name == "transitions" && edit.set.contains_key("type") {
                fields.remove("effect");
            }
            if timed_caption
                && !edit.set.contains_key("words")
                && ["text", "start", "end"]
                    .iter()
                    .any(|key| edit.set.contains_key(*key))
            {
                // Keep omitted words distinct from an explicit empty list until times decode to f32.
                fields.remove("words");
            }
            if name == "segments" {
                expand_voice_eq(&mut edit.set, Some(item));
            }
            if name == "clips" && edit.set.contains_key("offsets") {
                edit.set
                    .insert("offsetsAutoCalculated".into(), json!(false));
            }
            merge(item, edit.set);
        }
    }
    for (name, mut indices) in changes.remove {
        let track = track_mut(document, &name)?;
        indices.sort_unstable();
        indices.dedup();
        for index in indices.into_iter().rev() {
            if index >= track.len() {
                return Err(format!("{name}[{index}] does not exist"));
            }
            track.remove(index);
            if name == "captionSegments" && !caption_sources.is_empty() {
                let _ = caption_sources.remove(index);
            }
        }
    }
    for (name, items) in changes.append {
        track_mut(document, &name)?.extend(items);
    }
    Ok(caption_sources)
}

fn decode(document: &Value) -> Result<ProjectConfiguration, String> {
    let mut unknown = Vec::new();
    let mut collect = |path: serde_ignored::Path<'_>| unknown.push(path.to_string());
    let deserializer = serde_ignored::Deserializer::new(document, &mut collect);
    let config: ProjectConfiguration = serde_path_to_error::deserialize(deserializer)
        .map_err(|e| format!("Invalid project configuration at {e}"))?;
    if !unknown.is_empty() {
        return Err(format!("Unknown project fields: {}", unknown.join(", ")));
    }
    config.validate().map_err(|e| e.to_string())?;
    validate::tagged_fields(document, &config)?;
    Ok(config)
}

fn decode_file(raw: &str) -> Result<ProjectConfiguration, String> {
    let mut document: Value =
        serde_json::from_str(raw).map_err(|e| format!("Cannot read project configuration: {e}"))?;
    if let Some(fields) = document.as_object_mut()
        && let Some(exact) = fields.remove("aspectRatioExact")
    {
        let ratio = serde_json::from_value::<cap_project::AspectRatio>(exact)
            .map_err(|e| format!("Invalid aspectRatioExact: {e}"))?;
        fields.insert("aspectRatio".into(), json!(ratio));
    }
    decode(&document)
}

pub(crate) fn prepare_timeline(
    config: &mut ProjectConfiguration,
    meta: &RecordingMeta,
    studio: &cap_project::StudioRecordingMeta,
    recordings: &ProjectRecordingsMeta,
) {
    let display_durations = recordings
        .segments
        .iter()
        .map(|s| s.display.duration)
        .collect::<Vec<_>>();
    cap_export::synthesize_default_timeline(config, recordings);
    cap_project::migrate_late_audio_alignment(config, studio, || display_durations.clone());
    if config.clips.is_empty() {
        config.clips = cap_editor::initial_clip_configuration(&meta.project_path, studio);
    }
    cap_project::clamp_timeline_to_sources(
        config,
        &cap_project::late_audio_trim_limits(studio, &display_durations),
    );
    cap_project::synchronize_legacy_keyboard(meta, config);
    cap_project::synchronize_captions(config, &display_durations);
}

fn prepare(
    config: &ProjectConfiguration,
    changes: Value,
    durations: &[f64],
    display_durations: &[f64],
) -> Result<ProjectConfiguration, String> {
    let changes: Changes =
        serde_path_to_error::deserialize(changes).map_err(|e| format!("Invalid changes at {e}"))?;
    let mut document = json!(config);
    let caption_sources = patch(&mut document, changes)?;
    let mut edited = decode(&document)?;
    validate::check(
        &document,
        config,
        &mut edited,
        durations,
        display_durations,
        &caption_sources,
    )?;
    edited.set_overlay_order(edited.overlay_order().to_vec());
    cap_project::synchronize_captions(&mut edited, display_durations);
    Ok(edited)
}

pub(crate) fn load_meta(project: &Path) -> Result<RecordingMeta, String> {
    let meta = RecordingMeta::load_for_project(project)
        .map_err(|e| format!("Failed to load recording meta: {e}"))?;
    let studio = meta
        .studio_meta()
        .ok_or("Editing requires a Studio recording")?;
    if !matches!(studio.status(), StudioRecordingStatus::Complete) {
        return Err("Editing requires a completed Studio recording".into());
    }
    Ok(meta)
}

pub(crate) fn apply(
    project: &Path,
    changes: Value,
    if_revision: Option<&str>,
    dry_run: bool,
) -> Result<Value, String> {
    let snapshot = Snapshot::read(project, if_revision)?;
    let meta = load_meta(project)?;
    let studio = meta.studio_meta().ok_or("Missing Studio metadata")?;
    let recordings = ProjectRecordingsMeta::new(&meta.project_path, studio)?;
    let durations = recordings
        .segments
        .iter()
        .map(cap_rendering::SegmentRecordings::duration)
        .collect::<Vec<_>>();
    let display_durations = recordings
        .segments
        .iter()
        .map(|s| s.display.duration)
        .collect::<Vec<_>>();
    let mut config = meta
        .try_project_config_read_only()
        .map_err(|e| format!("Cannot load project configuration: {e}"))?;
    if let Some(raw) = &snapshot.config {
        decode_file(raw)
            .map_err(|e| format!("Refusing to replace an unsupported configuration. {e}"))?;
    }
    prepare_timeline(&mut config, &meta, studio, &recordings);
    let trim_limits = cap_project::late_audio_trim_limits(studio, &durations);
    let mut edited = prepare(&config, changes, &trim_limits, &display_durations)?;
    crate::asset::validate_changes(project, &config, &mut edited)?;
    let changed = json!(config) != json!(edited);
    if changed {
        edited.auto_zoom_pending = false;
    }
    let next = edited.to_file_json().map_err(|e| e.to_string())?;
    decode_file(&next)
        .map_err(|e| format!("The edited project cannot be reopened. Check numeric ranges: {e}"))?;
    let next_revision = if changed {
        snapshot.with_config(Some(&next))
    } else {
        snapshot.revision.clone()
    };
    let mut result = json!({
        "projectPath": project, "dryRun": dry_run, "changed": changed,
        "previousRevision": snapshot.revision,
        "revision": if dry_run { &snapshot.revision } else { &next_revision },
        "durationSeconds": edited.timeline.as_ref().map(|timeline| timeline.duration())
    });
    if dry_run || !changed {
        Snapshot::read(project, Some(&snapshot.revision))?;
    }
    if dry_run {
        result["config"] = json!(edited);
        result["proposedRevision"] = json!(next_revision);
    } else if changed {
        snapshot.save(project, &next, next_revision)?;
    }
    Ok(result)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Backup {
    after_revision: String,
    previous_config: Option<String>,
}

impl Backup {
    fn read(path: &Path) -> Result<Option<Self>, String> {
        read_file(path)?
            .map(|raw| {
                serde_json::from_str(&raw)
                    .map_err(|e| format!("Unrecognized undo file at {}: {e}", path.display()))
            })
            .transpose()
    }

    fn current(project: &Path, revision: &str, recover: bool) -> Result<Option<Self>, String> {
        let path = project.join(UNDO);
        let pending = project.join(PENDING_UNDO);
        let saved = Self::read(&path)?;
        if let Some(backup) = Self::read(&pending)?
            && backup.after_revision == revision
        {
            if recover {
                fs::rename(pending, path).map_err(|e| format!("Cannot recover undo file: {e}"))?;
            }
            return Ok(Some(backup));
        }
        Ok(saved)
    }
}

struct PendingEdit<'a> {
    project: &'a Path,
    revision: String,
    config: tempfile::NamedTempFile,
    backup: tempfile::TempPath,
    _lock: ProjectEditLock,
}

impl PendingEdit<'_> {
    fn commit(mut self) -> Result<(), String> {
        Snapshot::read(self.project, Some(&self.revision))?;
        persist(self.config, &self.project.join(CONFIG))?;
        // A crash or Windows sharing violation here leaves the new undo recoverable by revision.
        self.backup.disable_cleanup(true);
        if let Err(error) = fs::rename(&self.backup, self.project.join(UNDO)) {
            tracing::warn!(%error, "Saved the edit with its undo in the pending file");
        }
        Ok(())
    }
}

struct Snapshot {
    config: Option<String>,
    context: Sha256,
    revision: String,
}

pub fn revision(project: &Path) -> Result<String, String> {
    Ok(Snapshot::read(project, None)?.revision)
}

fn read_file(path: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            Err(format!("Expected a regular file at {}", path.display()))
        }
        Ok(_) => fs::read_to_string(path)
            .map(Some)
            .map_err(|e| format!("Cannot read {}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Cannot check {}: {e}", path.display())),
    }
}

impl Snapshot {
    fn read(project: &Path, expected: Option<&str>) -> Result<Self, String> {
        let mut context = Sha256::new();
        for name in ["recording-meta.json", "captions.json"] {
            let contents = read_file(&project.join(name))?;
            context.update(Sha256::digest(contents.as_deref().unwrap_or_default()));
        }
        let config = read_file(&project.join(CONFIG))?;
        let mut snapshot = Self {
            config,
            context,
            revision: String::new(),
        };
        snapshot.revision = snapshot.with_config(snapshot.config.as_deref());
        if expected.is_some_and(|expected| expected != snapshot.revision) {
            return Err(
                "Project changed since the requested revision. Run project inspect again".into(),
            );
        }
        Ok(snapshot)
    }

    fn with_config(&self, config: Option<&str>) -> String {
        format!(
            "{:x}",
            self.context
                .clone()
                .chain_update(config.unwrap_or_default())
                .finalize()
        )
    }

    fn save(self, project: &Path, next: &str, after_revision: String) -> Result<(), String> {
        self.stage_edit(project, next, after_revision)?.commit()
    }

    fn stage_edit<'a>(
        self,
        project: &'a Path,
        next: &str,
        after_revision: String,
    ) -> Result<PendingEdit<'a>, String> {
        let guard = lock(project)?;
        Self::read(project, Some(&self.revision))?;
        let _ = Backup::current(project, &self.revision, true)?;
        let backup = Backup {
            after_revision,
            previous_config: self.config,
        };
        let contents = serde_json::to_vec(&backup).map_err(|e| e.to_string())?;
        let config = stage(project, next.as_bytes())?;
        let path = project.join(PENDING_UNDO);
        persist(stage(project, &contents)?, &path)?;
        Ok(PendingEdit {
            project,
            revision: self.revision,
            config,
            backup: tempfile::TempPath::from_path(path),
            _lock: guard,
        })
    }
}

pub fn lock(project: &Path) -> Result<ProjectEditLock, String> {
    ProjectEditLock::try_acquire(project).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            "Project is being edited. Close its Cap desktop editor or wait for the other edit to finish, then try again.".into()
        } else {
            format!("Cannot acquire project edit lock: {error}")
        }
    })
}

fn stage(project: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    let mut file = tempfile::NamedTempFile::new_in(project).map_err(|e| e.to_string())?;
    file.write_all(bytes)
        .and_then(|()| file.as_file().sync_all())
        .map_err(|e| format!("Cannot stage edit: {e}"))?;
    Ok(file)
}

fn persist(file: tempfile::NamedTempFile, path: &Path) -> Result<(), String> {
    file.persist(path)
        .map_err(|e| format!("Cannot commit {}: {e}", path.display()))?;
    Ok(())
}

pub(crate) fn undo(
    project: &Path,
    if_revision: Option<&str>,
    dry_run: bool,
) -> Result<Value, String> {
    let _lock = (!dry_run).then(|| lock(project)).transpose()?;
    let snapshot = Snapshot::read(project, if_revision)?;
    load_meta(project)?;
    let backup =
        Backup::current(project, &snapshot.revision, !dry_run)?.ok_or("No CLI edit to undo")?;
    if backup.after_revision != snapshot.revision {
        return Err("Cannot undo because the project changed after the last CLI edit".into());
    }
    if let Some(previous) = &backup.previous_config {
        let config: ProjectConfiguration = serde_json::from_str(previous)
            .map_err(|e| format!("Invalid undo configuration: {e}"))?;
        config.validate().map_err(|e| e.to_string())?;
    }
    let next = snapshot.with_config(backup.previous_config.as_deref());
    if !dry_run {
        let pending = backup
            .previous_config
            .as_ref()
            .map(|previous| stage(project, previous.as_bytes()))
            .transpose()?;
        Snapshot::read(project, Some(&snapshot.revision))?;
        let path = project.join(CONFIG);
        if let Some(file) = pending {
            persist(file, &path)?;
        } else {
            fs::remove_file(&path)
                .map_err(|e| format!("Cannot restore the original absence of {CONFIG}: {e}"))?;
        }
    }
    Ok(json!({
        "projectPath":project, "dryRun":dry_run, "previousRevision":snapshot.revision,
        "revision":if dry_run { &snapshot.revision } else { &next },
        "proposedRevision":next
    }))
}
