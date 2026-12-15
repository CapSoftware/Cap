use std::{
    collections::BTreeSet,
    ffi::CStr,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

use blake3::Hasher;
use cap_project::{
    BackgroundSource, ProjectConfiguration, RecordingMeta, StudioRecordingMeta,
    TimelineConfiguration,
};
use serde_json::Value;

use crate::mp4::Mp4ExportSettings;

pub(crate) const CACHE_KEY_SCHEMA: u32 = 1;
pub(crate) const CHUNK_KEY_SCHEMA: u32 = 2;
pub(crate) const EXPORT_PIPELINE_VERSION: u32 = 1;

const SMALL_FILE_FULL_HASH_LIMIT: u64 = 1024 * 1024;
const LARGE_FILE_EDGE_HASH_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct ExportIdentity {
    pub app_version: String,
    pub pipeline_version: u32,
    pub os: &'static str,
    pub arch: &'static str,
    pub os_release: String,
    pub ffmpeg_version: String,
    pub ffmpeg_configuration: String,
    pub adapter_name: String,
    pub software_adapter: bool,
}

impl ExportIdentity {
    pub(crate) fn runtime(adapter_name: &str, software_adapter: bool) -> Self {
        Self {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            pipeline_version: EXPORT_PIPELINE_VERSION,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            os_release: os_release(),
            ffmpeg_version: ffmpeg_version(),
            ffmpeg_configuration: ffmpeg_configuration(),
            adapter_name: adapter_name.to_string(),
            software_adapter,
        }
    }

    fn hash(&self, hasher: &mut Hasher) {
        hasher.update(self.app_version.as_bytes());
        hasher.update(&self.pipeline_version.to_le_bytes());
        hasher.update(self.os.as_bytes());
        hasher.update(self.arch.as_bytes());
        hasher.update(self.os_release.as_bytes());
        hasher.update(self.ffmpeg_version.as_bytes());
        hasher.update(self.ffmpeg_configuration.as_bytes());
        hasher.update(self.adapter_name.as_bytes());
        hasher.update(&[u8::from(self.software_adapter)]);
    }
}

fn ffmpeg_version() -> String {
    // SAFETY: av_version_info returns a static NUL-terminated string.
    unsafe {
        let version = ffmpeg::ffi::av_version_info();
        if version.is_null() {
            String::new()
        } else {
            CStr::from_ptr(version).to_string_lossy().into_owned()
        }
    }
}

fn ffmpeg_configuration() -> String {
    // SAFETY: avcodec_configuration returns a static NUL-terminated string.
    unsafe {
        let configuration = ffmpeg::ffi::avcodec_configuration();
        if configuration.is_null() {
            String::new()
        } else {
            CStr::from_ptr(configuration).to_string_lossy().into_owned()
        }
    }
}

#[cfg(unix)]
fn os_release() -> String {
    // SAFETY: uname fills a plain C struct; all-zero initialization is valid.
    unsafe {
        let mut name: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut name) != 0 {
            return String::new();
        }
        fn field(value: &[libc::c_char]) -> String {
            // SAFETY: utsname character arrays are NUL-terminated by uname.
            unsafe {
                CStr::from_ptr(value.as_ptr())
                    .to_string_lossy()
                    .into_owned()
            }
        }
        format!(
            "{} {} {}",
            field(&name.sysname),
            field(&name.release),
            field(&name.version)
        )
    }
}

#[cfg(not(unix))]
fn os_release() -> String {
    String::new()
}

#[cfg(test)]
pub(crate) fn canonical_json<T: serde::Serialize>(value: &T) -> Option<Value> {
    serde_json::to_value(value).ok()
}

pub(crate) fn hash_json(hasher: &mut Hasher, value: &Value) {
    match value {
        Value::Null => {
            hasher.update(b"n");
        }
        Value::Bool(value) => {
            hasher.update(if *value { b"t" } else { b"f" });
        }
        Value::Number(number) => {
            hasher.update(b"d");
            hasher.update(number.to_string().as_bytes());
            hasher.update(b";");
        }
        Value::String(text) => {
            hasher.update(b"s");
            hasher.update(&(text.len() as u64).to_le_bytes());
            hasher.update(text.as_bytes());
        }
        Value::Array(items) => {
            hasher.update(b"[");
            hasher.update(&(items.len() as u64).to_le_bytes());
            for item in items {
                hash_json(hasher, item);
            }
            hasher.update(b"]");
        }
        Value::Object(map) => {
            hasher.update(b"{");
            hasher.update(&(map.len() as u64).to_le_bytes());
            let mut keys = map.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            for key in keys {
                hasher.update(&(key.len() as u64).to_le_bytes());
                hasher.update(key.as_bytes());
                hash_json(hasher, &map[key]);
            }
            hasher.update(b"}");
        }
    }
}

pub(crate) fn project_config_value(project: &ProjectConfiguration) -> Option<Value> {
    let mut value = serde_json::to_value(project).ok()?;
    if let Some(map) = value.as_object_mut() {
        map.remove("markers");
        let enhancement = if project.screen_enhancement.enabled {
            serde_json::json!({
                "enabled": true,
                "strength": project.screen_enhancement.effective_strength().to_bits(),
            })
        } else {
            serde_json::json!({ "enabled": false })
        };
        map.insert("screenEnhancement".to_string(), enhancement);
        if !project.hidden_text_segments.is_empty() {
            map.insert(
                "hiddenTextSegments".to_string(),
                serde_json::json!(project.hidden_text_segments),
            );
        }
    }
    Some(value)
}

pub(crate) fn export_key(
    identity: &ExportIdentity,
    project_path: &Path,
    project: &ProjectConfiguration,
    meta: Option<(&RecordingMeta, &StudioRecordingMeta)>,
    output_path: &Path,
    settings: &Mp4ExportSettings,
    pipeline_tag: &str,
) -> Option<String> {
    let project_digest = fingerprint_project(project_path, project, Some(output_path))?;
    let mut hasher = Hasher::new();
    hasher.update(b"cap-export-key\0");
    hasher.update(&CACHE_KEY_SCHEMA.to_le_bytes());
    identity.hash(&mut hasher);
    hash_json(&mut hasher, &project_config_value(project)?);
    hash_json(&mut hasher, &serde_json::to_value(settings).ok()?);
    hasher.update(b"pipeline");
    hasher.update(&(pipeline_tag.len() as u64).to_le_bytes());
    hasher.update(pipeline_tag.as_bytes());
    hasher.update(b"project");
    hasher.update(&project_digest);
    if let Some((recording_meta, studio_meta)) = meta {
        hash_json(&mut hasher, &serde_json::to_value(recording_meta).ok()?);
        hash_json(&mut hasher, &serde_json::to_value(studio_meta).ok()?);
    }
    Some(hasher.finalize().to_hex().to_string())
}

fn lexical_absolute(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn relative_exclusion(project_root: &Path, path: &Path) -> Option<PathBuf> {
    let absolute = lexical_absolute(path);
    absolute
        .strip_prefix(project_root)
        .ok()
        .map(Path::to_path_buf)
}

fn is_excluded(relative: &Path, explicit_outputs: &BTreeSet<PathBuf>) -> bool {
    let mut components = relative.components();
    if let Some(Component::Normal(first)) = components.next()
        && (first == "derived" || first == "screenshots" || first == "output")
    {
        return true;
    }
    if relative == Path::new("content/output.mp4")
        || relative == Path::new("content/output.mp4.tmp")
        || relative == Path::new("project-config.json")
    {
        return true;
    }
    explicit_outputs.contains(relative)
}

pub(crate) fn fingerprint_project(
    project_path: &Path,
    project: &ProjectConfiguration,
    output_path: Option<&Path>,
) -> Option<[u8; 32]> {
    let metadata = fs::metadata(project_path).ok()?;
    if !metadata.is_dir() {
        return None;
    }
    let project_root = lexical_absolute(project_path);
    let mut explicit_outputs = BTreeSet::new();
    if let Some(output_path) = output_path {
        if let Some(relative) = relative_exclusion(&project_root, output_path) {
            explicit_outputs.insert(relative.clone());
        }
        let mp4 = if output_path.extension().is_some_and(|ext| ext == "mp4") {
            output_path.to_path_buf()
        } else {
            output_path.with_extension("mp4")
        };
        if let Some(relative) = relative_exclusion(&project_root, &mp4) {
            explicit_outputs.insert(relative);
        }
    }

    let mut hasher = Hasher::new();
    hasher.update(b"cap-export-project\0");
    hasher.update(&CACHE_KEY_SCHEMA.to_le_bytes());
    hasher.update(project_root.to_string_lossy().as_bytes());
    hasher.update(b"\0");

    let mut entries = Vec::new();
    collect_entries(
        &project_root,
        &project_root,
        &explicit_outputs,
        &mut entries,
    )?;
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    for (relative, path) in entries {
        fingerprint_entry(&mut hasher, &relative, &path)?;
    }
    fingerprint_referenced_assets(&mut hasher, &project_root, project)?;
    Some(*hasher.finalize().as_bytes())
}

fn collect_entries(
    project_root: &Path,
    directory: &Path,
    explicit_outputs: &BTreeSet<PathBuf>,
    entries: &mut Vec<(PathBuf, PathBuf)>,
) -> Option<()> {
    let read_dir = fs::read_dir(directory).ok()?;
    for entry in read_dir {
        let entry = entry.ok()?;
        let path = entry.path();
        let relative = path.strip_prefix(project_root).ok()?.to_path_buf();
        if is_excluded(&relative, explicit_outputs) {
            continue;
        }
        let file_type = entry.file_type().ok()?;
        entries.push((relative.clone(), path.clone()));
        if file_type.is_dir() {
            collect_entries(project_root, &path, explicit_outputs, entries)?;
        }
    }
    Some(())
}

fn fingerprint_entry(hasher: &mut Hasher, relative: &Path, path: &Path) -> Option<()> {
    let metadata = fs::symlink_metadata(path).ok()?;
    hasher.update(b"entry");
    let relative = relative.to_string_lossy();
    hasher.update(&(relative.len() as u64).to_le_bytes());
    hasher.update(relative.as_bytes());
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        hasher.update(b"l");
        let target = fs::read_link(path).ok()?;
        let target = target.to_string_lossy();
        hasher.update(&(target.len() as u64).to_le_bytes());
        hasher.update(target.as_bytes());
        match fs::metadata(path) {
            Ok(target_metadata) => {
                hasher.update(b"t");
                fingerprint_regular_file(hasher, path, &target_metadata)?;
            }
            Err(_) => {
                hasher.update(b"dangling");
            }
        }
        return Some(());
    }
    if file_type.is_dir() {
        hasher.update(b"d");
        return Some(());
    }
    if file_type.is_file() {
        hasher.update(b"f");
        fingerprint_regular_file(hasher, path, &metadata)?;
        return Some(());
    }
    hasher.update(b"o");
    Some(())
}

fn fingerprint_regular_file(
    hasher: &mut Hasher,
    path: &Path,
    metadata: &fs::Metadata,
) -> Option<()> {
    hasher.update(&metadata.len().to_le_bytes());
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    hasher.update(&modified.as_secs().to_le_bytes());
    hasher.update(&modified.subsec_nanos().to_le_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hasher.update(&metadata.ino().to_le_bytes());
        hasher.update(&metadata.dev().to_le_bytes());
    }
    let mut file = fs::File::open(path).ok()?;
    let digest = if metadata.len() <= SMALL_FILE_FULL_HASH_LIMIT {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).ok()?;
        blake3::hash(&bytes)
    } else {
        let mut hasher = Hasher::new();
        let mut head = vec![0u8; LARGE_FILE_EDGE_HASH_BYTES as usize];
        let read = file.read(&mut head).ok()?;
        hasher.update(&head[..read]);
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::End(-(LARGE_FILE_EDGE_HASH_BYTES as i64)))
            .ok()?;
        let mut tail = vec![0u8; LARGE_FILE_EDGE_HASH_BYTES as usize];
        let read = file.read(&mut tail).ok()?;
        hasher.update(&tail[..read]);
        hasher.update(&metadata.len().to_le_bytes());
        hasher.finalize()
    };
    let after = fs::metadata(path).ok()?;
    if after.len() != metadata.len() || after.modified().ok()? != metadata.modified().ok()? {
        return None;
    }
    hasher.update(digest.as_bytes());
    Some(())
}

fn push_background_path(paths: &mut BTreeSet<String>, source: &BackgroundSource) {
    match source {
        BackgroundSource::Wallpaper { path: Some(path) }
        | BackgroundSource::Image { path: Some(path) }
            if !path.is_empty() =>
        {
            paths.insert(path.clone());
        }
        _ => {}
    }
}

pub(crate) fn referenced_asset_paths(project: &ProjectConfiguration) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    push_background_path(&mut paths, &project.background.source);
    if let Some(path) = &project.camera_picture
        && !path.is_empty()
    {
        paths.insert(path.clone());
    }
    if let Some(timeline) = &project.timeline {
        for segment in &timeline.image_segments {
            if !segment.path.is_empty() {
                paths.insert(segment.path.clone());
            }
        }
        for segment in &timeline.audio_segments {
            if !segment.path.is_empty() {
                paths.insert(segment.path.clone());
            }
        }
        for style in &timeline.style_segments {
            if let Some(background) = &style.overrides.background {
                push_background_path(&mut paths, &background.source);
            }
        }
    }
    paths
}

fn clean_asset_path(raw: &str) -> String {
    raw.replace("asset://localhost/", "/")
        .replace("asset://", "")
        .replace("localhost//", "/")
}

fn fingerprint_referenced_assets(
    hasher: &mut Hasher,
    project_root: &Path,
    project: &ProjectConfiguration,
) -> Option<()> {
    hasher.update(b"assets");
    for raw in referenced_asset_paths(project) {
        let cleaned = clean_asset_path(&raw);
        if cleaned.is_empty() {
            continue;
        }
        hasher.update(b"asset");
        let raw_bytes = raw.as_bytes();
        hasher.update(&(raw_bytes.len() as u64).to_le_bytes());
        hasher.update(raw_bytes);
        let path = PathBuf::from(&cleaned);
        let candidates = if path.is_absolute() {
            vec![path]
        } else {
            vec![project_root.join(&path), path]
        };
        let mut fingerprinted = false;
        for candidate in candidates {
            match fs::symlink_metadata(&candidate) {
                Ok(metadata) if metadata.is_file() || metadata.file_type().is_symlink() => {
                    hasher.update(b"present");
                    fingerprint_entry(hasher, &candidate, &candidate)?;
                    fingerprinted = true;
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
        if !fingerprinted {
            hasher.update(b"missing");
        }
    }
    Some(())
}

pub(crate) fn chunk_key_parts(
    identity: &ExportIdentity,
    source_digest: &[u8; 32],
    config_value: &Value,
    encoder_tag: &str,
    start_frame: u32,
    end_frame: u32,
    preroll: u32,
) -> String {
    let mut hasher = Hasher::new();
    hasher.update(b"cap-export-chunk-key\0");
    hasher.update(&CACHE_KEY_SCHEMA.to_le_bytes());
    identity.hash(&mut hasher);
    hasher.update(source_digest);
    hash_json(&mut hasher, config_value);
    hasher.update(b"encoder");
    hasher.update(&(encoder_tag.len() as u64).to_le_bytes());
    hasher.update(encoder_tag.as_bytes());
    hasher.update(&start_frame.to_le_bytes());
    hasher.update(&end_frame.to_le_bytes());
    hasher.update(&preroll.to_le_bytes());
    hasher.finalize().to_hex().to_string()
}

pub(crate) fn content_chunk_key_parts(
    identity: &ExportIdentity,
    source_digest: &[u8; 32],
    config_value: &Value,
    content_digest: &[u8; 32],
    encoder_tag: &str,
) -> String {
    let mut hasher = Hasher::new();
    hasher.update(b"cap-export-content-chunk-key\0");
    hasher.update(&CHUNK_KEY_SCHEMA.to_le_bytes());
    identity.hash(&mut hasher);
    hasher.update(source_digest);
    hash_json(&mut hasher, config_value);
    hasher.update(b"content");
    hasher.update(content_digest);
    hasher.update(b"encoder");
    hasher.update(&(encoder_tag.len() as u64).to_le_bytes());
    hasher.update(encoder_tag.as_bytes());
    hasher.finalize().to_hex().to_string()
}

pub(crate) fn chunk_local_config(
    project: &ProjectConfiguration,
    fps: u32,
    start_frame: u32,
    end_frame: u32,
    preroll: u32,
) -> Option<Value> {
    const LOOKBACK_SECS: f64 = 8.0;
    const LOOKAHEAD_SECS: f64 = 1.0;
    if !project.hidden_text_segments.is_empty() {
        return None;
    }
    let mut config = project.clone();
    config.markers.clear();
    if let Some(captions) = config.captions.as_mut() {
        captions.segments.clear();
    }
    if let Some(timeline) = config.timeline.as_mut() {
        let preroll_start = start_frame.saturating_sub(preroll);
        let window_start = preroll_start as f64 / f64::from(fps) - LOOKBACK_SECS;
        let window_end = end_frame as f64 / f64::from(fps) + LOOKAHEAD_SECS;
        let overlaps = |start: f64, end: f64| end > window_start && start < window_end;
        filter_timeline(timeline, overlaps);
    }
    let mut value = project_config_value(&config)?;
    if let Some(timeline) = value.get_mut("timeline").and_then(Value::as_object_mut) {
        timeline.insert(
            "duration".to_string(),
            serde_json::json!(
                project
                    .timeline
                    .as_ref()
                    .map(TimelineConfiguration::duration)
                    .map(f64::to_bits)
            ),
        );
    }
    Some(value)
}

fn filter_timeline(
    timeline: &mut TimelineConfiguration,
    overlaps: impl Fn(f64, f64) -> bool + Copy,
) {
    timeline
        .zoom_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    timeline
        .scene_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    timeline
        .mask_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    let fullscreen_texts = timeline
        .text_segments
        .iter()
        .filter(|segment| segment.enabled && segment.layout == cap_project::TextLayout::Fullscreen)
        .cloned()
        .collect::<Vec<_>>();
    timeline
        .text_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    for text in fullscreen_texts {
        if !timeline.text_segments.iter().any(|existing| {
            existing.start.to_bits() == text.start.to_bits()
                && existing.end.to_bits() == text.end.to_bits()
                && existing.track == text.track
                && existing.content == text.content
        }) {
            timeline.text_segments.push(text);
        }
    }
    timeline
        .caption_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    timeline
        .keyboard_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    timeline
        .audio_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    timeline
        .style_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    timeline
        .image_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    timeline
        .shape_segments
        .retain(|segment| overlaps(segment.start, segment.end));
    timeline
        .camera3d_segments
        .retain(|segment| overlaps(segment.start, segment.end));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4::ExportCompression;
    use cap_project::XY;

    fn identity() -> ExportIdentity {
        ExportIdentity {
            app_version: "test".to_string(),
            pipeline_version: EXPORT_PIPELINE_VERSION,
            os: "test-os",
            arch: "test-arch",
            os_release: "test-release".to_string(),
            ffmpeg_version: "test-ffmpeg".to_string(),
            ffmpeg_configuration: "test-config".to_string(),
            adapter_name: "test-gpu".to_string(),
            software_adapter: false,
        }
    }

    fn settings() -> Mp4ExportSettings {
        Mp4ExportSettings {
            fps: 30,
            resolution_base: XY::new(1920, 1080),
            compression: ExportCompression::Maximum,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: false,
        }
    }

    fn fixture() -> (tempfile::TempDir, PathBuf, ProjectConfiguration) {
        let directory = tempfile::tempdir().unwrap();
        let project_path = directory.path().join("project.cap");
        fs::create_dir_all(project_path.join("content")).unwrap();
        fs::write(project_path.join("content/display.mp4"), b"display source").unwrap();
        fs::write(
            project_path.join("recording-meta.json"),
            b"{\"pretty_name\":\"p\"}",
        )
        .unwrap();
        fs::write(project_path.join("project-config.json"), b"{}").unwrap();
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "background": { "source": { "type": "color", "value": [0, 0, 0], "alpha": 255 } },
            "captions": {
                "segments": [{ "id": "c", "start": 0.0, "end": 2.0, "text": "hello" }],
                "settings": { "enabled": true, "font": "System Sans-Serif" }
            },
            "timeline": {
                "segments": [{ "recordingSegment": 0, "start": 0.0, "end": 8.0, "timescale": 1.0 }],
                "zoomSegments": [{ "start": 1.0, "end": 3.0, "amount": 2.0, "mode": "auto" }],
                "captionSegments": [{ "id": "c", "start": 1.0, "end": 2.0, "text": "hello" }]
            }
        }))
        .unwrap();
        (directory, project_path, project)
    }

    fn key(
        identity: &ExportIdentity,
        project_path: &Path,
        project: &ProjectConfiguration,
        settings: &Mp4ExportSettings,
    ) -> Option<String> {
        export_key(
            identity,
            project_path,
            project,
            None,
            &project_path.join("output/result.mp4"),
            settings,
            "standard-v1",
        )
    }

    #[test]
    fn config_field_edits_invalidate_and_markers_do_not() {
        let (_directory, project_path, base_project) = fixture();
        let base = key(&identity(), &project_path, &base_project, &settings()).unwrap();

        let mut project = base_project.clone();
        project
            .markers
            .push(cap_project::TimelineMarker::new(0, 1.0));
        assert_eq!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let mut project = base_project.clone();
        project.timeline.as_mut().unwrap().caption_segments[0].text = "changed".to_string();
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let mut project = base_project.clone();
        project.captions.as_mut().unwrap().settings.enabled = false;
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let mut project = base_project.clone();
        project.timeline.as_mut().unwrap().zoom_segments[0].amount = 3.0;
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let mut project = base_project.clone();
        project.cursor.size = 64;
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let mut project = base_project.clone();
        project.background.padding = 24.0;
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let mut project = base_project.clone();
        project.audio.mute = true;
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let mut project = base_project.clone();
        project
            .timeline
            .as_mut()
            .unwrap()
            .audio_segments
            .push(cap_project::AudioTrackSegment {
                start: 0.0,
                end: 4.0,
                track: 0,
                path: "content/music.wav".to_string(),
                name: None,
                enabled: true,
                trim_start: 0.0,
                volume_db: 0.0,
                fade_in: 0.0,
                fade_out: 0.0,
                duration: None,
            });
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let mut project = base_project.clone();
        project.hidden_text_segments.push(0);
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let mut project = base_project.clone();
        project.screen_enhancement = cap_project::ScreenEnhancement::on();
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );
        project.screen_enhancement = cap_project::ScreenEnhancement::default();
        assert_eq!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );
    }

    #[test]
    fn export_setting_and_pipeline_edits_invalidate() {
        let (_directory, project_path, project) = fixture();
        let base = key(&identity(), &project_path, &project, &settings()).unwrap();

        let mut changed = settings();
        changed.resolution_base = XY::new(1280, 720);
        assert_ne!(
            key(&identity(), &project_path, &project, &changed).unwrap(),
            base
        );

        let mut changed = settings();
        changed.fps = 60;
        assert_ne!(
            key(&identity(), &project_path, &project, &changed).unwrap(),
            base
        );

        let mut changed = settings();
        changed.compression = ExportCompression::Web;
        assert_ne!(
            key(&identity(), &project_path, &project, &changed).unwrap(),
            base
        );

        let mut changed = settings();
        changed.custom_bpp = Some(0.2);
        assert_ne!(
            key(&identity(), &project_path, &project, &changed).unwrap(),
            base
        );

        let mut changed = settings();
        changed.optimize_filesize = true;
        assert_ne!(
            key(&identity(), &project_path, &project, &changed).unwrap(),
            base
        );

        let mut changed = settings();
        changed.force_ffmpeg_decoder = true;
        assert_ne!(
            key(&identity(), &project_path, &project, &changed).unwrap(),
            base
        );

        assert_ne!(
            export_key(
                &identity(),
                &project_path,
                &project,
                None,
                &project_path.join("output/result.mp4"),
                &settings(),
                "turbo-v1:different-plan",
            )
            .unwrap(),
            base
        );
    }

    #[test]
    fn source_media_and_referenced_asset_mutations_invalidate() {
        let (_directory, project_path, project) = fixture();
        let base = key(&identity(), &project_path, &project, &settings()).unwrap();

        fs::write(project_path.join("content/cursors.json"), b"events").unwrap();
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );
        fs::remove_file(project_path.join("content/cursors.json")).unwrap();
        assert_eq!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            base
        );

        let wallpaper = project_path.join("content/wallpaper.png");
        fs::write(&wallpaper, b"wallpaper one").unwrap();
        let mut project = project.clone();
        project.background.source = BackgroundSource::Wallpaper {
            path: Some("content/wallpaper.png".to_string()),
        };
        let wallpaper_key = key(&identity(), &project_path, &project, &settings()).unwrap();
        fs::write(&wallpaper, b"wallpaper two").unwrap();
        assert_ne!(
            key(&identity(), &project_path, &project, &settings()).unwrap(),
            wallpaper_key
        );

        fs::write(project_path.join("content/display.mp4"), b"mutated source").unwrap();
        let mutated = key(&identity(), &project_path, &project, &settings()).unwrap();
        assert_ne!(mutated, base);
    }

    #[test]
    fn identity_changes_invalidate_and_missing_projects_miss() {
        let (_directory, project_path, project) = fixture();
        let base = key(&identity(), &project_path, &project, &settings()).unwrap();

        let mutations: [fn(&mut ExportIdentity); 9] = [
            |value| value.app_version = "other".to_string(),
            |value| value.pipeline_version += 1,
            |value| value.os = "other-os",
            |value| value.arch = "other-arch",
            |value| value.os_release = "other-release".to_string(),
            |value| value.ffmpeg_version = "other-ffmpeg".to_string(),
            |value| value.ffmpeg_configuration = "other".to_string(),
            |value| value.adapter_name = "other-gpu".to_string(),
            |value| value.software_adapter = true,
        ];
        for mutate in mutations {
            let mut identity = identity();
            mutate(&mut identity);
            assert_ne!(
                key(&identity, &project_path, &project, &settings()).unwrap(),
                base
            );
        }

        assert!(
            key(
                &identity(),
                &project_path.join("missing"),
                &project,
                &settings()
            )
            .is_none()
        );
    }

    #[test]
    fn referenced_assets_prefer_project_relative_paths() {
        let directory = tempfile::tempdir().unwrap();
        let project_path = directory.path().join("project.cap");
        fs::create_dir_all(project_path.join("content/images")).unwrap();
        fs::write(project_path.join("content/images/overlay.png"), b"one").unwrap();
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "start": 0.0, "end": 2.0, "timescale": 1.0 }],
                "zoomSegments": [],
                "imageSegments": [{ "start": 0.0, "end": 1.0, "path": "content/images/overlay.png" }]
            }
        }))
        .unwrap();
        let output = project_path.join("output/result.mp4");
        let first = fingerprint_project(&project_path, &project, Some(&output)).unwrap();
        fs::write(project_path.join("content/images/overlay.png"), b"two").unwrap();
        let second = fingerprint_project(&project_path, &project, Some(&output)).unwrap();
        assert_ne!(first, second);
    }
}
