use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::{SystemTime, UNIX_EPOCH},
};

use cap_editor::AudioRenderer;
use cap_enc_ffmpeg::{aac::AACEncoder, h264::DEFAULT_KEYFRAME_INTERVAL_SECS};
use cap_media_info::ensure_even;
use cap_project::{ProjectConfiguration, RecordingMeta, StudioRecordingMeta};
use cap_rendering::{
    AudioLevels, ProjectRecordingsMeta, ProjectUniforms, RenderOptions,
    export_segment_key::{
        EvaluatedSegmentInputs, SegmentKeyClipInput, SegmentKeyContext, evaluate_segments,
        hash_json_value,
    },
};
use sha2::{Digest, Sha256};

use super::{
    encoder::CacheEncoderMode,
    plan::{ExportCachePlan, SegmentPlanEntry},
};
use crate::{
    mp4::{Mp4ExportSettings, encode_audio_for_export},
    segment_cache::CacheKey,
};

const VIDEO_KEY_FORMAT_VERSION: u32 = 1;
const AUDIO_KEY_FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BuildIdentity {
    path: PathBuf,
    file: FileIdentity,
}

impl BuildIdentity {
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
        let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        match FileIdentity::read_file(&resolved) {
            FileIdentityOutcome::File(file) => Some(Self {
                path: resolved,
                file,
            }),
            FileIdentityOutcome::Missing | FileIdentityOutcome::Unsupported => None,
        }
    }

    fn hash_into(&self, hasher: &mut Sha256) {
        self.file.hash_into(hasher, &self.path);
    }
}

static PROCESS_BUILD_IDENTITY: LazyLock<Option<BuildIdentity>> = LazyLock::new(|| {
    let exe = std::env::current_exe().ok()?;
    BuildIdentity::from_path(&exe)
});

pub(crate) fn process_build_identity() -> Option<&'static BuildIdentity> {
    PROCESS_BUILD_IDENTITY.as_ref()
}

fn system_time_parts(time: SystemTime) -> (i64, u32) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            (-(d.as_secs() as i64), d.subsec_nanos())
        }
    }
}

fn sample_file_hash_strict(path: &Path, len: u64) -> Option<[u8; 32]> {
    const CHUNK: usize = 4096;
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; CHUNK];
    if len <= (CHUNK as u64) * 3 {
        let mut remaining = len as usize;
        while remaining > 0 {
            let to_read = remaining.min(CHUNK);
            file.read_exact(&mut buf[..to_read]).ok()?;
            hasher.update(&buf[..to_read]);
            remaining -= to_read;
        }
    } else {
        for offset in [0u64, len / 2, len.saturating_sub(CHUNK as u64)] {
            file.seek(SeekFrom::Start(offset)).ok()?;
            file.read_exact(&mut buf).ok()?;
            hasher.update(offset.to_le_bytes().as_slice());
            hasher.update(&buf);
        }
    }
    Some(*hasher.finalize().as_bytes())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FileIdentityOutcome {
    File(FileIdentity),
    Missing,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileIdentity {
    len: u64,
    mtime_secs: i64,
    mtime_nanos: u32,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime_secs: i64,
    #[cfg(unix)]
    ctime_nanos: i64,
    sample_hash: [u8; 32],
}

impl FileIdentity {
    pub(super) fn read_file(path: &Path) -> FileIdentityOutcome {
        let meta = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return FileIdentityOutcome::Missing;
            }
            Err(_) => return FileIdentityOutcome::Unsupported,
        };
        if !meta.is_file() {
            return FileIdentityOutcome::Unsupported;
        }
        let len = meta.len();
        let Ok(modified) = meta.modified() else {
            return FileIdentityOutcome::Unsupported;
        };
        let (mtime_secs, mtime_nanos) = system_time_parts(modified);

        #[cfg(unix)]
        let (dev, ino, ctime_secs, ctime_nanos) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
        };

        let sample_hash = if len > 0 {
            let Some(hash) = sample_file_hash_strict(path, len) else {
                return FileIdentityOutcome::Unsupported;
            };
            hash
        } else {
            [0u8; 32]
        };

        FileIdentityOutcome::File(Self {
            len,
            mtime_secs,
            mtime_nanos,
            #[cfg(unix)]
            dev,
            #[cfg(unix)]
            ino,
            #[cfg(unix)]
            ctime_secs,
            #[cfg(unix)]
            ctime_nanos,
            sample_hash,
        })
    }

    fn hash_into(&self, hasher: &mut Sha256, path: &Path) {
        hash_str(hasher, &path.to_string_lossy());
        hasher.update([1u8]);
        hasher.update(self.len.to_le_bytes());
        hasher.update(self.mtime_secs.to_le_bytes());
        hasher.update(self.mtime_nanos.to_le_bytes());
        #[cfg(unix)]
        {
            hasher.update(self.dev.to_le_bytes());
            hasher.update(self.ino.to_le_bytes());
            hasher.update(self.ctime_secs.to_le_bytes());
            hasher.update(self.ctime_nanos.to_le_bytes());
        }
        hasher.update(self.sample_hash);
    }
}

struct FileIdentityCache {
    entries: HashMap<PathBuf, FileIdentityOutcome>,
}

impl FileIdentityCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    fn lookup(&mut self, path: &Path) -> &FileIdentityOutcome {
        self.entries
            .entry(path.to_path_buf())
            .or_insert_with(|| FileIdentity::read_file(path))
    }

    fn hash_required_file(&mut self, hasher: &mut Sha256, path: &Path) -> bool {
        match self.lookup(path) {
            FileIdentityOutcome::File(id) => {
                id.hash_into(hasher, path);
                true
            }
            FileIdentityOutcome::Missing | FileIdentityOutcome::Unsupported => false,
        }
    }

    fn hash_optional_file(&mut self, hasher: &mut Sha256, path: &Path) -> bool {
        match self.lookup(path) {
            FileIdentityOutcome::File(id) => {
                id.hash_into(hasher, path);
                true
            }
            FileIdentityOutcome::Missing => {
                hash_str(hasher, &path.to_string_lossy());
                hasher.update([0u8]);
                true
            }
            FileIdentityOutcome::Unsupported => false,
        }
    }
}

pub(crate) struct KeyInputs<'a> {
    pub options: RenderOptions,
    pub is_software_adapter: bool,
    pub force_ffmpeg_decoder: bool,
    pub recording_meta: &'a RecordingMeta,
    pub studio_meta: &'a StudioRecordingMeta,
    pub recordings: &'a ProjectRecordingsMeta,
    pub project: &'a ProjectConfiguration,
    pub clips: &'a [SegmentKeyClipInput<'a>],
    pub audio_timing_repairs: &'a [cap_editor::SegmentAudioTimingRepair],
    pub audio_levels: Option<Arc<AudioLevels>>,
    pub has_recording_audio: bool,
    pub has_music: bool,
    pub has_input_sounds: bool,
}

pub(crate) fn build_export_cache_plan(
    settings: Mp4ExportSettings,
    inputs: &KeyInputs<'_>,
    turbo: bool,
) -> Result<Option<ExportCachePlan>, String> {
    build_export_cache_plan_with_build_identity(settings, inputs, turbo, process_build_identity())
}

pub(crate) fn build_export_cache_plan_with_build_identity(
    settings: Mp4ExportSettings,
    inputs: &KeyInputs<'_>,
    turbo: bool,
    build_identity: Option<&BuildIdentity>,
) -> Result<Option<ExportCachePlan>, String> {
    let Some(build_identity) = build_identity else {
        return Ok(None);
    };
    let fps = settings.fps;
    let output_size =
        ProjectUniforms::get_output_size(&inputs.options, inputs.project, settings.resolution_base);
    let output_size = (ensure_even(output_size.0), ensure_even(output_size.1));
    let Some(encoder_mode) =
        CacheEncoderMode::resolve(settings, output_size, inputs.is_software_adapter, turbo)
    else {
        return Ok(None);
    };
    let duration = cap_rendering::get_duration(
        inputs.recordings,
        inputs.recording_meta,
        inputs.studio_meta,
        inputs.project,
    );
    let total_frames = (fps as f64 * duration).ceil() as u32;
    if total_frames == 0 {
        return Ok(None);
    }
    let gop = (DEFAULT_KEYFRAME_INTERVAL_SECS * fps).max(1);

    let key_ctx = SegmentKeyContext {
        options: inputs.options,
        recording_meta: inputs.recording_meta,
        studio_meta: inputs.studio_meta,
        recordings: inputs.recordings,
        project: inputs.project,
        clips: inputs.clips,
        fps,
        resolution_base: settings.resolution_base,
        audio_levels: inputs.audio_levels.clone(),
    };
    let evaluated = evaluate_segments(&key_ctx, gop, total_frames).map_err(|e| e.to_string())?;

    let mut id_cache = FileIdentityCache::new();
    let Some(global_prefix) = build_global_video_prefix(
        settings,
        encoder_mode,
        output_size,
        gop,
        build_identity,
        inputs,
        &mut id_cache,
    )?
    else {
        return Ok(None);
    };

    let font_dirs_hash = evaluated
        .iter()
        .any(|s| s.uses_fonts)
        .then(hash_system_font_dirs);

    let mut segments = Vec::with_capacity(evaluated.len());
    for eval in evaluated {
        let Some(key) = finalize_video_segment_key(
            &global_prefix,
            &eval,
            inputs.recording_meta,
            inputs.studio_meta,
            inputs.project,
            font_dirs_hash,
            &mut id_cache,
        ) else {
            return Ok(None);
        };
        segments.push(SegmentPlanEntry {
            start_frame: eval.start_frame,
            end_frame: eval.end_frame,
            key,
            has_camera_blur: eval.has_camera_blur,
        });
    }

    let has_audio = encode_audio_for_export(
        false,
        inputs.has_recording_audio,
        inputs.has_music,
        inputs.has_input_sounds,
    );
    let Some(audio_key) = build_audio_key(
        settings,
        total_frames,
        has_audio,
        build_identity,
        inputs,
        &mut id_cache,
    )?
    else {
        return Ok(None);
    };

    Ok(Some(ExportCachePlan {
        encoder_mode,
        output_size,
        gop,
        total_frames,
        segments,
        audio_key,
        has_audio,
    }))
}

fn build_global_video_prefix(
    settings: Mp4ExportSettings,
    encoder_mode: CacheEncoderMode,
    output_size: (u32, u32),
    gop: u32,
    build_identity: &BuildIdentity,
    inputs: &KeyInputs<'_>,
    id_cache: &mut FileIdentityCache,
) -> Result<Option<Sha256>, String> {
    let mut hasher = Sha256::new();
    hasher.update(b"cap-export-video-seg-key");
    hasher.update(VIDEO_KEY_FORMAT_VERSION.to_le_bytes());
    hash_str(&mut hasher, env!("CARGO_PKG_NAME"));
    build_identity.hash_into(&mut hasher);
    hash_str(&mut hasher, std::env::consts::OS);
    hash_str(&mut hasher, std::env::consts::ARCH);

    encoder_mode.hash_into(&mut hasher, settings, gop);
    hasher.update(output_size.0.to_le_bytes());
    hasher.update(output_size.1.to_le_bytes());
    hasher.update(settings.fps.to_le_bytes());
    hasher.update(settings.resolution_base.x.to_le_bytes());
    hasher.update(settings.resolution_base.y.to_le_bytes());
    hasher.update(inputs.options.screen_size.x.to_le_bytes());
    hasher.update(inputs.options.screen_size.y.to_le_bytes());
    match inputs.options.camera_size {
        Some(size) => {
            hasher.update([1u8]);
            hasher.update(size.x.to_le_bytes());
            hasher.update(size.y.to_le_bytes());
        }
        None => hasher.update([0u8]),
    }
    hasher.update([
        u8::from(inputs.options.preserve_screen_alpha),
        u8::from(inputs.is_software_adapter),
        u8::from(settings.force_ffmpeg_decoder || inputs.force_ffmpeg_decoder),
    ]);

    hasher.update([u8::from(inputs.project.screen_enhancement.enabled)]);
    hasher.update(
        inputs
            .project
            .screen_enhancement
            .effective_strength()
            .to_bits()
            .to_le_bytes(),
    );

    let scrubbed_config = scrub_project_config_for_video_key(inputs.project)?;
    hash_json_value(&mut hasher, &scrubbed_config);

    let include_audio_meta = inputs.studio_meta.is_audio_only()
        && inputs
            .project
            .audio_visuals
            .as_ref()
            .is_some_and(|v| v.enabled);
    let scrubbed_meta =
        scrub_recording_meta_for_video_key(inputs.recording_meta, include_audio_meta)?;
    hash_json_value(&mut hasher, &scrubbed_meta);

    if let StudioRecordingMeta::MultipleSegments { inner } = inputs.studio_meta {
        match &inner.cursors {
            cap_project::Cursors::Correct(cursors) => {
                let ordered: BTreeMap<&String, &cap_project::CursorMeta> = cursors.iter().collect();
                hasher.update([1u8]);
                hasher.update((ordered.len() as u64).to_le_bytes());
                for (id, cursor_meta) in ordered {
                    hash_str(&mut hasher, id);
                    let path = inputs.recording_meta.path(&cursor_meta.image_path);
                    if !id_cache.hash_optional_file(&mut hasher, &path) {
                        return Ok(None);
                    }
                }
            }
            cap_project::Cursors::Old(cursors) => {
                let ordered: BTreeMap<&String, &String> = cursors.iter().collect();
                hasher.update([2u8]);
                hasher.update((ordered.len() as u64).to_le_bytes());
                for (id, rel_path) in ordered {
                    hash_str(&mut hasher, id);
                    let path = inputs.recording_meta.project_path.join(rel_path);
                    if !id_cache.hash_optional_file(&mut hasher, &path) {
                        return Ok(None);
                    }
                }
            }
        }
    }

    Ok(Some(hasher))
}

fn scrub_project_config_for_video_key(
    project: &ProjectConfiguration,
) -> Result<serde_json::Value, String> {
    let mut value = serde_json::to_value(project).map_err(|e| e.to_string())?;
    let Some(root) = value.as_object_mut() else {
        return Ok(value);
    };

    root.remove("audio");
    root.remove("markers");
    root.remove("captions");
    root.remove("keyboard");

    if let Some(cursor) = root.get_mut("cursor").and_then(|v| v.as_object_mut()) {
        cursor.remove("clickSounds");
        cursor.remove("clickSoundType");
        cursor.remove("clickSoundVolume");
    }

    if let Some(clips) = root.get_mut("clips").and_then(|v| v.as_array_mut()) {
        for clip in clips {
            if let Some(obj) = clip.as_object_mut() {
                obj.remove("offsetsAutoCalculated");
                if let Some(offsets) = obj.get_mut("offsets").and_then(|v| v.as_object_mut()) {
                    offsets.remove("mic");
                    offsets.remove("system_audio");
                    offsets.remove("camera");
                }
            }
        }
    }

    if let Some(timeline) = root.get_mut("timeline").and_then(|v| v.as_object_mut()) {
        for key in [
            "segments",
            "transitions",
            "zoomSegments",
            "sceneSegments",
            "maskSegments",
            "textSegments",
            "captionSegments",
            "keyboardSegments",
            "audioSegments",
            "styleSegments",
            "imageSegments",
            "shapeSegments",
            "camera3dSegments",
        ] {
            timeline.remove(key);
        }
    }

    Ok(value)
}

fn scrub_recording_meta_for_video_key(
    recording_meta: &RecordingMeta,
    include_audio_meta: bool,
) -> Result<serde_json::Value, String> {
    let mut value = serde_json::to_value(recording_meta).map_err(|e| e.to_string())?;
    let Some(root) = value.as_object_mut() else {
        return Ok(value);
    };
    root.remove("pretty_name");
    root.remove("sharing");
    root.remove("upload");

    if !include_audio_meta {
        root.remove("audio");
        if let Some(segments) = root.get_mut("segments").and_then(|v| v.as_array_mut()) {
            for segment in segments {
                if let Some(obj) = segment.as_object_mut() {
                    obj.remove("mic");
                    obj.remove("system_audio");
                    obj.remove("audio");
                }
            }
        }
    }

    Ok(value)
}

fn hash_clip_media(
    hasher: &mut Sha256,
    id_cache: &mut FileIdentityCache,
    display_hidden: bool,
    display_path: &Path,
    camera_path: Option<PathBuf>,
    cursor_path: Option<PathBuf>,
    audio_paths: &[PathBuf],
) -> bool {
    let display_ok = if display_hidden {
        id_cache.hash_optional_file(hasher, display_path)
    } else {
        id_cache.hash_required_file(hasher, display_path)
    };
    display_ok
        && camera_path
            .iter()
            .chain(cursor_path.iter())
            .chain(audio_paths.iter())
            .all(|path| id_cache.hash_optional_file(hasher, path))
}

fn finalize_video_segment_key(
    global_prefix: &Sha256,
    eval: &EvaluatedSegmentInputs,
    recording_meta: &RecordingMeta,
    studio_meta: &StudioRecordingMeta,
    project: &ProjectConfiguration,
    font_dirs_hash: Option<[u8; 32]>,
    id_cache: &mut FileIdentityCache,
) -> Option<CacheKey> {
    let mut hasher = global_prefix.clone();
    hasher.update(eval.frame_inputs_hash);

    let include_audio_files =
        studio_meta.is_audio_only() && project.audio_visuals.as_ref().is_some_and(|v| v.enabled);

    hasher.update((eval.referenced_clips.len() as u64).to_le_bytes());
    for &clip_index in &eval.referenced_clips {
        hasher.update((clip_index as u32).to_le_bytes());
        let display_hidden = studio_meta.segment_hides_display(clip_index);
        let ok = match studio_meta {
            StudioRecordingMeta::SingleSegment { segment } if clip_index == 0 => {
                let audio_paths: Vec<PathBuf> = include_audio_files
                    .then(|| segment.audio.as_ref().map(|a| recording_meta.path(&a.path)))
                    .flatten()
                    .into_iter()
                    .collect();
                hash_clip_media(
                    &mut hasher,
                    id_cache,
                    display_hidden,
                    &recording_meta.path(&segment.display.path),
                    segment
                        .camera
                        .as_ref()
                        .map(|c| recording_meta.path(&c.path)),
                    segment.cursor.as_ref().map(|c| recording_meta.path(c)),
                    &audio_paths,
                )
            }
            StudioRecordingMeta::MultipleSegments { inner } => {
                if let Some(segment) = inner.segments.get(clip_index) {
                    let mut audio_paths = Vec::new();
                    if include_audio_files {
                        if let Some(mic) = &segment.mic {
                            audio_paths.push(recording_meta.path(&mic.path));
                        }
                        if let Some(sys) = segment.usable_system_audio() {
                            audio_paths.push(recording_meta.path(&sys.path));
                        }
                    }
                    hash_clip_media(
                        &mut hasher,
                        id_cache,
                        display_hidden,
                        &recording_meta.path(&segment.display.path),
                        segment
                            .camera
                            .as_ref()
                            .map(|c| recording_meta.path(&c.path)),
                        segment.cursor.as_ref().map(|c| recording_meta.path(c)),
                        &audio_paths,
                    )
                } else {
                    true
                }
            }
            _ => true,
        };
        if !ok {
            return None;
        }
    }

    hasher.update((eval.referenced_assets.len() as u64).to_le_bytes());
    for asset in &eval.referenced_assets {
        if !id_cache.hash_optional_file(&mut hasher, asset) {
            return None;
        }
    }

    if let (true, Some(digest)) = (eval.uses_fonts, font_dirs_hash) {
        hasher.update([1u8]);
        hasher.update(digest);
    } else {
        hasher.update([0u8]);
    }

    Some(hasher.finalize().into())
}

fn hash_dir_identity(hasher: &mut Sha256, dir: &Path) {
    hash_str(hasher, &dir.to_string_lossy());
    let Ok(meta) = fs::metadata(dir) else {
        hasher.update([0u8]);
        return;
    };
    if !meta.is_dir() {
        hasher.update([0u8]);
        return;
    }
    hasher.update([1u8]);
    let (mtime_secs, mtime_nanos) = meta
        .modified()
        .ok()
        .map(system_time_parts)
        .unwrap_or((0, 0));
    hasher.update(mtime_secs.to_le_bytes());
    hasher.update(mtime_nanos.to_le_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hasher.update(meta.dev().to_le_bytes());
        hasher.update(meta.ino().to_le_bytes());
    }
}

fn hash_system_font_dirs() -> [u8; 32] {
    let mut dirs: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Library/Fonts"));
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join("Library/Fonts"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join(".local/share/fonts"));
        }
    }
    #[cfg(windows)]
    {
        if let Some(windir) = std::env::var_os("WINDIR") {
            dirs.push(PathBuf::from(windir).join("Fonts"));
        }
    }
    let mut hasher = Sha256::new();
    for dir in dirs {
        hash_dir_identity(&mut hasher, &dir);
    }
    hasher.finalize().into()
}

fn hash_audio_source_entry(
    hasher: &mut Sha256,
    id_cache: &mut FileIdentityCache,
    recording_meta: &RecordingMeta,
    audio: Option<&cap_project::AudioMeta>,
    tag_presence: bool,
) -> Result<bool, String> {
    match audio {
        Some(audio) => {
            if tag_presence {
                hasher.update([1u8]);
            }
            let meta = serde_json::to_value(audio).map_err(|e| e.to_string())?;
            hash_json_value(hasher, &meta);
            Ok(id_cache.hash_optional_file(hasher, &recording_meta.path(&audio.path)))
        }
        None => {
            if tag_presence {
                hasher.update([0u8]);
            }
            Ok(true)
        }
    }
}

fn build_audio_key(
    settings: Mp4ExportSettings,
    total_frames: u32,
    has_audio: bool,
    build_identity: &BuildIdentity,
    inputs: &KeyInputs<'_>,
    id_cache: &mut FileIdentityCache,
) -> Result<Option<CacheKey>, String> {
    let mut hasher = Sha256::new();
    hasher.update(b"cap-export-audio-key");
    hasher.update(AUDIO_KEY_FORMAT_VERSION.to_le_bytes());
    hash_str(&mut hasher, env!("CARGO_PKG_NAME"));
    build_identity.hash_into(&mut hasher);
    hash_str(&mut hasher, std::env::consts::OS);
    hash_str(&mut hasher, std::env::consts::ARCH);

    hasher.update(AudioRenderer::SAMPLE_RATE.to_le_bytes());
    hasher.update(AudioRenderer::CHANNELS.to_le_bytes());
    hasher.update((AACEncoder::OUTPUT_BITRATE as u64).to_le_bytes());
    hasher.update([u8::from(cfg!(target_os = "macos")), u8::from(has_audio)]);
    hasher.update(settings.fps.to_le_bytes());
    hasher.update(total_frames.to_le_bytes());

    let audio_val = serde_json::to_value(&inputs.project.audio).map_err(|e| e.to_string())?;
    hash_json_value(&mut hasher, &audio_val);

    hasher.update((inputs.project.clips.len() as u64).to_le_bytes());
    for clip in &inputs.project.clips {
        hasher.update(clip.index.to_le_bytes());
        hasher.update(clip.offsets.mic.to_bits().to_le_bytes());
        hasher.update(clip.offsets.system_audio.to_bits().to_le_bytes());
    }

    hasher.update((inputs.audio_timing_repairs.len() as u64).to_le_bytes());
    for repair in inputs.audio_timing_repairs {
        hasher.update(repair.mic_offset_secs.to_bits().to_le_bytes());
        hasher.update(repair.system_audio_offset_secs.to_bits().to_le_bytes());
    }

    if let Some(timeline) = &inputs.project.timeline {
        hasher.update([1u8]);
        hasher.update((timeline.segments.len() as u64).to_le_bytes());
        for seg in &timeline.segments {
            hasher.update(seg.recording_clip.to_le_bytes());
            hasher.update(seg.start.to_bits().to_le_bytes());
            hasher.update(seg.end.to_bits().to_le_bytes());
            hasher.update(seg.timescale.to_bits().to_le_bytes());
            let mode = serde_json::to_value(seg.speed_audio_mode).map_err(|e| e.to_string())?;
            hash_json_value(&mut hasher, &mode);
            match seg.volume {
                Some(v) => {
                    hasher.update([1u8]);
                    hasher.update(v.to_bits().to_le_bytes());
                }
                None => hasher.update([0u8]),
            }
            let eq = serde_json::to_value(seg.voice_eq).map_err(|e| e.to_string())?;
            hash_json_value(&mut hasher, &eq);
        }

        let transitions = serde_json::to_value(&timeline.transitions).map_err(|e| e.to_string())?;
        hash_json_value(&mut hasher, &transitions);

        let holds = timeline.hold_windows();
        hasher.update((holds.len() as u64).to_le_bytes());
        for (start, end) in holds {
            hasher.update(start.to_bits().to_le_bytes());
            hasher.update(end.to_bits().to_le_bytes());
        }

        let audio_segs =
            serde_json::to_value(&timeline.audio_segments).map_err(|e| e.to_string())?;
        hash_json_value(&mut hasher, &audio_segs);

        let mut music_paths: Vec<&str> = cap_editor::music_track_ranges(inputs.project)
            .into_keys()
            .collect();
        music_paths.sort_unstable();
        hasher.update((music_paths.len() as u64).to_le_bytes());
        for rel in music_paths {
            let candidate = Path::new(rel);
            let resolved = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                inputs.recording_meta.project_path.join(candidate)
            };
            if !id_cache.hash_optional_file(&mut hasher, &resolved) {
                return Ok(None);
            }
        }
    } else {
        hasher.update([0u8]);
    }

    hasher.update([u8::from(inputs.project.cursor.click_sounds)]);
    let click_type =
        serde_json::to_value(inputs.project.cursor.click_sound_type).map_err(|e| e.to_string())?;
    hash_json_value(&mut hasher, &click_type);
    hasher.update(
        inputs
            .project
            .cursor
            .click_sound_volume
            .to_bits()
            .to_le_bytes(),
    );

    if let Some(keyboard) = &inputs.project.keyboard {
        hasher.update([1u8, u8::from(keyboard.settings.key_sounds)]);
        let key_type =
            serde_json::to_value(keyboard.settings.key_sound_type).map_err(|e| e.to_string())?;
        hash_json_value(&mut hasher, &key_type);
        hasher.update(keyboard.settings.key_sound_volume.to_bits().to_le_bytes());
    } else {
        hasher.update([0u8]);
    }

    let clicks_on = cap_project::input_sounds::click_sounds_enabled(inputs.project);
    let keys_on = cap_project::input_sounds::key_sounds_enabled(inputs.project);

    match inputs.studio_meta {
        StudioRecordingMeta::SingleSegment { segment } => {
            hasher.update([0u8]);
            if !hash_audio_source_entry(
                &mut hasher,
                id_cache,
                inputs.recording_meta,
                segment.audio.as_ref(),
                false,
            )? {
                return Ok(None);
            }
            if clicks_on
                && let Some(cursor) = &segment.cursor
                && !id_cache.hash_optional_file(&mut hasher, &inputs.recording_meta.path(cursor))
            {
                return Ok(None);
            }
        }
        StudioRecordingMeta::MultipleSegments { inner } => {
            hasher.update([1u8]);
            hasher.update((inner.segments.len() as u64).to_le_bytes());
            for segment in &inner.segments {
                if !hash_audio_source_entry(
                    &mut hasher,
                    id_cache,
                    inputs.recording_meta,
                    segment.mic.as_ref(),
                    true,
                )? || !hash_audio_source_entry(
                    &mut hasher,
                    id_cache,
                    inputs.recording_meta,
                    segment.usable_system_audio(),
                    true,
                )? {
                    return Ok(None);
                }
                if clicks_on
                    && let Some(cursor) = &segment.cursor
                    && !id_cache
                        .hash_optional_file(&mut hasher, &inputs.recording_meta.path(cursor))
                {
                    return Ok(None);
                }
                if keys_on {
                    if let Some(kb) = &segment.keyboard
                        && !id_cache
                            .hash_optional_file(&mut hasher, &inputs.recording_meta.path(kb))
                    {
                        return Ok(None);
                    }
                    if let Some(latest) = segment.latest_start_time() {
                        hasher.update(latest.to_bits().to_le_bytes());
                    }
                }
            }
        }
    }

    Ok(Some(hasher.finalize().into()))
}

fn hash_str(hasher: &mut Sha256, s: &str) {
    hasher.update((s.len() as u64).to_le_bytes());
    hasher.update(s.as_bytes());
}
