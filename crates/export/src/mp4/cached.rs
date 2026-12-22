use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    time::{Duration, UNIX_EPOCH},
};

use cap_editor::{
    AudioRenderer, InputSounds, SegmentMedia, get_audio_segments, load_music_tracks_uncached,
};
use cap_enc_ffmpeg::{
    PacketQueue, PacketSink,
    aac::{AACEncoder, AacStreamParams},
    h264::{
        DEFAULT_KEYFRAME_INTERVAL_SECS, H264Encoder, H264EncoderBuilder, SoftwareEncoderTuning,
    },
};
use cap_media_info::{RawVideoFormat, VideoInfo, ensure_even};
use cap_project::{CursorEvents, ProjectConfiguration, RecordingMeta, StudioRecordingMeta, XY};
use cap_rendering::{
    AudioLevels, HoverChanges, ProjectRecordingsMeta, ProjectUniforms, RenderOptions,
    RenderSegment,
    export_segment_key::{
        EvaluatedSegmentInputs, SegmentKeyClipInput, SegmentKeyContext, evaluate_segments,
        hash_json_value, render_options_for_recordings,
    },
};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use super::*;
use crate::segment_cache::{
    CacheKey, CachedAudioTrack, CachedPacket, CachedVideoSegment, SegmentCache, VerifiedVideoMeta,
};

const VIDEO_KEY_FORMAT_VERSION: u32 = 1;
const AUDIO_KEY_FORMAT_VERSION: u32 = 1;
const IN_MEMORY_SEGMENT_BYTES_LIMIT: u64 = 128 * 1024 * 1024;
const STOPPED: &str = "Export cancelled";

#[derive(Clone)]
pub struct CachedExportOptions {
    pub cache: SegmentCache,
    pub turbo: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrepareProgress {
    pub ready_frames: u32,
    pub total_frames: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrepareOutcome {
    Ready,
    Stopped,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CacheEncoderMode {
    #[cfg(target_os = "macos")]
    VideoToolboxHw { bitrate: usize, max_bitrate: usize },
    Libx264Turbo {
        threads: usize,
        capped_crf: u8,
        max_bitrate: usize,
    },
    Libx264Standard {
        threads: usize,
        bitrate: usize,
        max_bitrate: usize,
    },
}

impl CacheEncoderMode {
    fn resolve(
        settings: Mp4ExportSettings,
        output_size: (u32, u32),
        is_software_adapter: bool,
        turbo: bool,
    ) -> Option<Self> {
        if settings.optimize_filesize || settings.fps == 0 || output_size.0 < 2 || output_size.1 < 2
        {
            return None;
        }
        let width = ensure_even(output_size.0);
        let height = ensure_even(output_size.1);
        let bpp = settings.effective_bpp();
        let bitrate = H264EncoderBuilder::bitrate_for(width, height, settings.fps as f32, bpp);
        let max_bitrate = bitrate * 3 / 2;
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);

        let mut video_info = VideoInfo::from_raw(RawVideoFormat::Nv12, width, height, settings.fps);
        video_info.time_base = ffmpeg::Rational::new(1, settings.fps as i32);

        if turbo {
            ffmpeg::codec::encoder::find_by_name("libx264")?;
            let capped_crf = turbo::constant_quality(bpp, settings.fps);
            return Some(Self::Libx264Turbo {
                threads,
                capped_crf,
                max_bitrate: bitrate,
            });
        }

        #[cfg(target_os = "macos")]
        {
            if H264EncoderBuilder::force_software_encoder_env() {
                ffmpeg::codec::encoder::find_by_name("libx264")?;
                return Some(Self::Libx264Standard {
                    threads,
                    bitrate,
                    max_bitrate,
                });
            }
            if is_software_adapter || cap_rendering::zero_copy_export_disabled() {
                return None;
            }
            let builder = H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings();
            if builder.can_use_videotoolbox_hw_input() {
                return Some(Self::VideoToolboxHw {
                    bitrate,
                    max_bitrate,
                });
            }
            None
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = is_software_adapter;
            let builder = H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_priority()
                .with_export_settings();
            if builder.selected_codec_name().as_deref() == Some("libx264") {
                return Some(Self::Libx264Standard {
                    threads,
                    bitrate,
                    max_bitrate,
                });
            }
            None
        }
    }

    fn bitrate(&self) -> usize {
        match *self {
            #[cfg(target_os = "macos")]
            Self::VideoToolboxHw { bitrate, .. } => bitrate,
            Self::Libx264Turbo { max_bitrate, .. } => max_bitrate,
            Self::Libx264Standard { bitrate, .. } => bitrate,
        }
    }

    fn hash_into(&self, hasher: &mut Sha256, settings: Mp4ExportSettings, gop: u32) {
        hasher.update(settings.effective_bpp().to_bits().to_le_bytes());
        hasher.update(gop.to_le_bytes());
        hasher.update(DEFAULT_KEYFRAME_INTERVAL_SECS.to_le_bytes());
        hasher.update(b"bt709-mpeg-yuv420p");
        match *self {
            #[cfg(target_os = "macos")]
            Self::VideoToolboxHw {
                bitrate,
                max_bitrate,
            } => {
                hasher.update(b"h264_videotoolbox_hw:realtime=false:profile=main:allow_sw=0");
                hasher.update((bitrate as u64).to_le_bytes());
                hasher.update((max_bitrate as u64).to_le_bytes());
            }
            Self::Libx264Turbo {
                threads,
                capped_crf,
                max_bitrate,
            } => {
                hasher.update(
                    b"libx264_turbo:preset=veryfast:bf=0:rc-lookahead=10:b-adapt=0:aq-mode=1:ref=2:subme=2:trellis=0",
                );
                hasher.update((threads as u64).to_le_bytes());
                hasher.update([capped_crf]);
                hasher.update((max_bitrate as u64).to_le_bytes());
                hasher.update((max_bitrate.saturating_mul(2) as u64).to_le_bytes());
            }
            Self::Libx264Standard {
                threads,
                bitrate,
                max_bitrate,
            } => {
                hasher.update(
                    b"libx264_std:preset=veryfast:bf=0:rc-lookahead=10:b-adapt=0:aq-mode=1:ref=2:subme=2:trellis=0",
                );
                hasher.update((threads as u64).to_le_bytes());
                hasher.update((bitrate as u64).to_le_bytes());
                hasher.update((max_bitrate as u64).to_le_bytes());
            }
        }
    }

    fn open_detached(
        &self,
        video_info: VideoInfo,
        settings: Mp4ExportSettings,
    ) -> Result<H264Encoder, String> {
        let bpp = settings.effective_bpp();
        let encoder = match *self {
            #[cfg(target_os = "macos")]
            Self::VideoToolboxHw { .. } => H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings()
                .build_videotoolbox_hw_input_detached()
                .map_err(|e| e.to_string())?,
            Self::Libx264Turbo {
                threads,
                capped_crf,
                ..
            } => H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings()
                .with_external_conversion()
                .with_encoder_priority_override(&["libx264"])
                .with_software_tuning(SoftwareEncoderTuning {
                    threads,
                    capped_crf: Some(capped_crf),
                })
                .build_software_detached()
                .map_err(|e| e.to_string())?,
            Self::Libx264Standard { threads, .. } => H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings()
                .with_external_conversion()
                .with_encoder_priority_override(&["libx264"])
                .with_software_tuning(SoftwareEncoderTuning {
                    threads,
                    capped_crf: None,
                })
                .build_software_detached()
                .map_err(|e| e.to_string())?,
        };
        if encoder.has_b_frames() {
            return Err("Encoder uses B-frames".to_string());
        }
        Ok(encoder)
    }

    fn open_attached(
        &self,
        video_info: VideoInfo,
        settings: Mp4ExportSettings,
        output: &mut ffmpeg::format::context::Output,
    ) -> Result<H264Encoder, String> {
        let bpp = settings.effective_bpp();
        let encoder = match *self {
            #[cfg(target_os = "macos")]
            Self::VideoToolboxHw { .. } => H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings()
                .build_videotoolbox_hw_input(output)
                .map_err(|e| e.to_string())?,
            Self::Libx264Turbo {
                threads,
                capped_crf,
                ..
            } => H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings()
                .with_external_conversion()
                .with_encoder_priority_override(&["libx264"])
                .with_software_tuning(SoftwareEncoderTuning {
                    threads,
                    capped_crf: Some(capped_crf),
                })
                .build(output)
                .map_err(|e| e.to_string())?,
            Self::Libx264Standard { threads, .. } => H264Encoder::builder(video_info)
                .with_bpp(bpp)
                .with_export_settings()
                .with_external_conversion()
                .with_encoder_priority_override(&["libx264"])
                .with_software_tuning(SoftwareEncoderTuning {
                    threads,
                    capped_crf: None,
                })
                .build(output)
                .map_err(|e| e.to_string())?,
        };
        if encoder.has_b_frames() {
            return Err("Encoder uses B-frames".to_string());
        }
        Ok(encoder)
    }

    fn is_videotoolbox_hw(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            matches!(self, Self::VideoToolboxHw { .. })
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }
}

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

    pub(crate) fn hash_into(&self, hasher: &mut Sha256) {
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
enum FileIdentityOutcome {
    File(FileIdentity),
    Missing,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileIdentity {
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
    fn read_file(path: &Path) -> FileIdentityOutcome {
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
        let (mtime_secs, mtime_nanos) = match modified.duration_since(UNIX_EPOCH) {
            Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                (-(d.as_secs() as i64), d.subsec_nanos())
            }
        };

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
        let path_str = path.to_string_lossy();
        hasher.update((path_str.len() as u64).to_le_bytes());
        hasher.update(path_str.as_bytes());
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
                let path_str = path.to_string_lossy();
                hasher.update((path_str.len() as u64).to_le_bytes());
                hasher.update(path_str.as_bytes());
                hasher.update([0u8]);
                true
            }
            FileIdentityOutcome::Unsupported => false,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SegmentPlanEntry {
    pub start_frame: u32,
    pub end_frame: u32,
    pub key: CacheKey,
    pub has_camera_blur: bool,
}

impl SegmentPlanEntry {
    pub(crate) fn frame_count(&self) -> u32 {
        self.end_frame - self.start_frame
    }
}

pub(crate) struct ExportCachePlan {
    pub encoder_mode: CacheEncoderMode,
    pub output_size: (u32, u32),
    pub gop: u32,
    pub total_frames: u32,
    pub segments: Vec<SegmentPlanEntry>,
    pub audio_key: CacheKey,
    pub has_audio: bool,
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
        match studio_meta {
            StudioRecordingMeta::SingleSegment { segment } if clip_index == 0 => {
                let display_path = recording_meta.path(&segment.display.path);
                let ok = if display_hidden {
                    id_cache.hash_optional_file(&mut hasher, &display_path)
                } else {
                    id_cache.hash_required_file(&mut hasher, &display_path)
                };
                if !ok {
                    return None;
                }
                if let Some(camera) = &segment.camera
                    && !id_cache.hash_optional_file(&mut hasher, &recording_meta.path(&camera.path))
                {
                    return None;
                }
                if let Some(cursor) = &segment.cursor
                    && !id_cache.hash_optional_file(&mut hasher, &recording_meta.path(cursor))
                {
                    return None;
                }
                if include_audio_files
                    && let Some(audio) = &segment.audio
                    && !id_cache.hash_optional_file(&mut hasher, &recording_meta.path(&audio.path))
                {
                    return None;
                }
            }
            StudioRecordingMeta::MultipleSegments { inner } => {
                if let Some(segment) = inner.segments.get(clip_index) {
                    let display_path = recording_meta.path(&segment.display.path);
                    let ok = if display_hidden {
                        id_cache.hash_optional_file(&mut hasher, &display_path)
                    } else {
                        id_cache.hash_required_file(&mut hasher, &display_path)
                    };
                    if !ok {
                        return None;
                    }
                    if let Some(camera) = &segment.camera
                        && !id_cache
                            .hash_optional_file(&mut hasher, &recording_meta.path(&camera.path))
                    {
                        return None;
                    }
                    if let Some(cursor) = &segment.cursor
                        && !id_cache.hash_optional_file(&mut hasher, &recording_meta.path(cursor))
                    {
                        return None;
                    }
                    if include_audio_files {
                        if let Some(mic) = &segment.mic
                            && !id_cache
                                .hash_optional_file(&mut hasher, &recording_meta.path(&mic.path))
                        {
                            return None;
                        }
                        if let Some(sys) = segment.usable_system_audio()
                            && !id_cache
                                .hash_optional_file(&mut hasher, &recording_meta.path(&sys.path))
                        {
                            return None;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    hasher.update((eval.referenced_assets.len() as u64).to_le_bytes());
    for asset in &eval.referenced_assets {
        if !id_cache.hash_optional_file(&mut hasher, asset) {
            return None;
        }
    }

    if eval.uses_fonts
        && let Some(digest) = font_dirs_hash
    {
        hasher.update([1u8]);
        hasher.update(digest);
    } else {
        hasher.update([0u8]);
    }

    Some(hasher.finalize().into())
}

fn hash_dir_identity(hasher: &mut Sha256, dir: &Path) {
    let path_str = dir.to_string_lossy();
    hasher.update((path_str.len() as u64).to_le_bytes());
    hasher.update(path_str.as_bytes());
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
        .map(|t| match t.duration_since(UNIX_EPOCH) {
            Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                (-(d.as_secs() as i64), d.subsec_nanos())
            }
        })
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
            if let Some(audio) = &segment.audio {
                let meta = serde_json::to_value(audio).map_err(|e| e.to_string())?;
                hash_json_value(&mut hasher, &meta);
                if !id_cache
                    .hash_optional_file(&mut hasher, &inputs.recording_meta.path(&audio.path))
                {
                    return Ok(None);
                }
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
                if let Some(mic) = &segment.mic {
                    hasher.update([1u8]);
                    let meta = serde_json::to_value(mic).map_err(|e| e.to_string())?;
                    hash_json_value(&mut hasher, &meta);
                    if !id_cache
                        .hash_optional_file(&mut hasher, &inputs.recording_meta.path(&mic.path))
                    {
                        return Ok(None);
                    }
                } else {
                    hasher.update([0u8]);
                }
                if let Some(sys) = segment.usable_system_audio() {
                    hasher.update([1u8]);
                    let meta = serde_json::to_value(sys).map_err(|e| e.to_string())?;
                    hash_json_value(&mut hasher, &meta);
                    if !id_cache
                        .hash_optional_file(&mut hasher, &inputs.recording_meta.path(&sys.path))
                    {
                        return Ok(None);
                    }
                } else {
                    hasher.update([0u8]);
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

struct MonotonicProgress<F> {
    inner: Mutex<(Option<u32>, bool, F)>,
    total_frames: u32,
}

impl<F: FnMut(u32) -> bool> MonotonicProgress<F> {
    fn new(total_frames: u32, callback: F) -> Self {
        Self {
            inner: Mutex::new((None, false, callback)),
            total_frames,
        }
    }

    fn report(&self, frame: u32) -> bool {
        if self.total_frames == 0 {
            return true;
        }
        let clamped = frame.min(self.total_frames - 1);
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.1 {
            return false;
        }
        if let Some(last) = guard.0
            && clamped <= last
        {
            return true;
        }
        guard.0 = Some(clamped);
        let keep_going = (guard.2)(clamped);
        if !keep_going {
            guard.1 = true;
        }
        keep_going
    }

    fn finish(&self) -> bool {
        if self.total_frames == 0 {
            return true;
        }
        self.report(self.total_frames - 1)
    }

    fn was_cancelled(&self) -> bool {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).1
    }
}

enum CachedExportError {
    Cancelled,
    Unsupported,
    Fallback(String),
    Fatal(String),
}

fn is_cancelled(stop: &AtomicBool, user: Option<&Arc<AtomicBool>>) -> bool {
    stop.load(Ordering::Relaxed) || user.is_some_and(|u| u.load(Ordering::Relaxed))
}

fn missing_runs(hits: &[bool]) -> Vec<Range<usize>> {
    let mut runs = Vec::new();
    let mut index = 0;
    while index < hits.len() {
        if !hits[index] {
            let start = index;
            while index < hits.len() && !hits[index] {
                index += 1;
            }
            runs.push(start..index);
        } else {
            index += 1;
        }
    }
    runs
}

fn verify_hit_segments(
    cache: &SegmentCache,
    plan: &ExportCachePlan,
) -> (
    Vec<Option<VerifiedVideoMeta>>,
    Vec<Option<CachedVideoSegment>>,
) {
    let total_file_bytes: u64 = plan
        .segments
        .iter()
        .filter_map(|seg| fs::metadata(cache.video_path(&seg.key)).ok())
        .map(|meta| meta.len())
        .sum();
    let keep_packets = total_file_bytes <= IN_MEMORY_SEGMENT_BYTES_LIMIT;

    let verified: Vec<Option<(VerifiedVideoMeta, Option<CachedVideoSegment>)>> = plan
        .segments
        .par_iter()
        .map(|seg| cache.verify_video_segment(&seg.key, seg.frame_count(), keep_packets))
        .collect();

    let mut metas = Vec::with_capacity(verified.len());
    let mut loaded = Vec::with_capacity(verified.len());
    for entry in verified {
        match entry {
            Some((meta, seg)) => {
                metas.push(Some(meta));
                loaded.push(seg);
            }
            None => {
                metas.push(None);
                loaded.push(None);
            }
        }
    }
    (metas, loaded)
}

type ParamSetRef = (Vec<u8>, Vec<u8>);

fn check_parameter_sets_match(
    metas: &[Option<VerifiedVideoMeta>],
) -> Result<Option<ParamSetRef>, Vec<usize>> {
    let mut reference: Option<(Vec<u8>, Vec<u8>)> = None;
    let mut mismatched = Vec::new();

    for (index, meta) in metas.iter().enumerate() {
        let Some(meta) = meta else { continue };
        let sets = turbo::parameter_sets(&meta.first_packet);
        if sets.is_empty() {
            mismatched.push(index);
            continue;
        }
        match &reference {
            None => {
                reference = Some((meta.extradata.clone(), meta.first_packet.clone()));
            }
            Some((ref_extradata, ref_first)) => {
                if meta.extradata != *ref_extradata
                    || !turbo::same_parameter_sets(Some(ref_first), Some(&meta.first_packet))
                {
                    mismatched.push(index);
                }
            }
        }
    }

    if mismatched.is_empty() {
        Ok(reference)
    } else {
        Err(mismatched)
    }
}

fn resolve_hit_parameter_sets(
    cache: &SegmentCache,
    plan: &ExportCachePlan,
    metas: &mut [Option<VerifiedVideoMeta>],
    loaded: &mut [Option<CachedVideoSegment>],
) -> Option<(Vec<u8>, Vec<u8>)> {
    match check_parameter_sets_match(metas) {
        Ok(reference) => reference,
        Err(mismatched) => {
            warn!(
                count = mismatched.len(),
                "Cached video segments have mismatched H.264 parameter sets; invalidating them"
            );
            for index in mismatched {
                cache.delete_video_segment(&plan.segments[index].key);
                metas[index] = None;
                loaded[index] = None;
            }
            check_parameter_sets_match(metas).ok().flatten()
        }
    }
}

fn build_plan_from_base(
    settings: Mp4ExportSettings,
    base: &ExporterBase,
    turbo: bool,
    has_recording_audio: bool,
    has_music: bool,
    has_input_sounds: bool,
) -> Result<Option<ExportCachePlan>, String> {
    let clips: Vec<SegmentKeyClipInput<'_>> = base
        .segments
        .iter()
        .enumerate()
        .map(|(index, segment)| {
            let (sw, sh) = segment.decoders.screen_video_dimensions();
            let camera_size = segment
                .decoders
                .camera_video_dimensions()
                .map(|(w, h)| XY::new(w, h))
                .or_else(|| {
                    base.recordings
                        .segments
                        .get(index)
                        .and_then(|s| s.camera.as_ref())
                        .map(|c| XY::new(c.width, c.height))
                });
            SegmentKeyClipInput {
                cursor: &segment.cursor,
                hover_changes: &segment.hover_changes,
                screen_size: XY::new(sw, sh),
                camera_size,
            }
        })
        .collect();
    let repairs: Vec<cap_editor::SegmentAudioTimingRepair> = base
        .segments
        .iter()
        .map(|s| s.audio_timing_repair)
        .collect();
    let inputs = KeyInputs {
        options: base.render_constants.options,
        is_software_adapter: base.render_constants.is_software_adapter,
        force_ffmpeg_decoder: settings.force_ffmpeg_decoder || base.force_ffmpeg_decoder,
        recording_meta: &base.recording_meta,
        studio_meta: &base.studio_meta,
        recordings: &base.recordings,
        project: &base.project_config,
        clips: &clips,
        audio_timing_repairs: &repairs,
        audio_levels: base.render_constants.audio_levels(),
        has_recording_audio,
        has_music,
        has_input_sounds,
    };
    build_export_cache_plan(settings, &inputs, turbo)
}

fn render_segments_from_media(segments: &[SegmentMedia]) -> Vec<RenderSegment> {
    segments
        .iter()
        .map(|s| RenderSegment {
            cursor: s.cursor.clone(),
            hover_changes: s.hover_changes.clone(),
            keyboard: s.keyboard.clone(),
            decoders: s.decoders.clone(),
            render_display: true,
        })
        .collect()
}

fn encode_jpeg_from_nv12(
    nv12_data: Vec<u8>,
    width: u32,
    height: u32,
    y_stride: u32,
) -> Option<Vec<u8>> {
    let y_plane_size = (y_stride as usize) * (height as usize);
    if y_plane_size >= nv12_data.len() {
        return None;
    }
    let (y_data, uv_data) = nv12_data.split_at(y_plane_size);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    cap_rendering::cpu_yuv::nv12_to_rgba_simd(
        y_data,
        uv_data,
        width,
        height,
        y_stride,
        width,
        &mut rgba,
        cap_rendering::cpu_yuv::YuvMatrix::Bt709,
    );
    drop(nv12_data);
    let rgb = ImageBuffer::<image::Rgb<u8>, Vec<u8>>::from_raw(width, height, rgba_into_rgb(rgba))?;
    let mut bytes = std::io::Cursor::new(Vec::new());
    rgb.write_to(&mut bytes, image::ImageFormat::Jpeg).ok()?;
    Some(bytes.into_inner())
}

fn write_thumbnail_bytes(project_path: &Path, jpeg: &[u8]) {
    if jpeg.is_empty() {
        return;
    }
    let dir = project_path.join("screenshots");
    if fs::create_dir_all(&dir).is_ok() {
        let _ = fs::write(dir.join("display.jpg"), jpeg);
    }
}

fn decode_thumbnail_from_keyframe(keyframe_annex_b: &[u8], extradata: &[u8], project_path: &Path) {
    let Some(codec) = ffmpeg::codec::decoder::find(ffmpeg::codec::Id::H264) else {
        return;
    };
    let mut ctx = ffmpeg::codec::context::Context::new_with_codec(codec);
    if !extradata.is_empty() {
        unsafe {
            let buf = ffmpeg::ffi::av_mallocz(
                extradata.len() + ffmpeg::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize,
            )
            .cast::<u8>();
            if !buf.is_null() {
                std::ptr::copy_nonoverlapping(extradata.as_ptr(), buf, extradata.len());
                (*ctx.as_mut_ptr()).extradata = buf;
                (*ctx.as_mut_ptr()).extradata_size = extradata.len() as i32;
            }
        }
    }
    let Ok(mut decoder) = ctx.decoder().video() else {
        return;
    };
    let packet = ffmpeg::Packet::copy(keyframe_annex_b);
    if decoder.send_packet(&packet).is_err() {
        return;
    }
    let _ = decoder.send_eof();
    let mut frame = ffmpeg::frame::Video::empty();
    if decoder.receive_frame(&mut frame).is_err() || frame.width() == 0 || frame.height() == 0 {
        return;
    }
    let width = frame.width();
    let height = frame.height();
    let Ok(mut scaler) = ffmpeg::software::scaling::Context::get(
        frame.format(),
        width,
        height,
        ffmpeg::format::Pixel::RGB24,
        width,
        height,
        ffmpeg::software::scaling::flag::Flags::BILINEAR,
    ) else {
        return;
    };
    let mut rgb_frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGB24, width, height);
    if scaler.run(&frame, &mut rgb_frame).is_err() {
        return;
    }
    let stride = rgb_frame.stride(0);
    let mut rgb_bytes = Vec::with_capacity((width * height * 3) as usize);
    let data = rgb_frame.data(0);
    for row in 0..height as usize {
        let start = row * stride;
        rgb_bytes.extend_from_slice(&data[start..start + width as usize * 3]);
    }
    if let Some(img) = ImageBuffer::<image::Rgb<u8>, Vec<u8>>::from_raw(width, height, rgb_bytes) {
        let dir = project_path.join("screenshots");
        if fs::create_dir_all(&dir).is_ok() {
            let _ = img.save(dir.join("display.jpg"));
        }
    }
}

unsafe fn set_codecpar_extradata(
    par: *mut ffmpeg::ffi::AVCodecParameters,
    data: &[u8],
) -> Result<(), String> {
    let size = data.len();
    let buf = unsafe {
        ffmpeg::ffi::av_mallocz(size + ffmpeg::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
            .cast::<u8>()
    };
    if buf.is_null() {
        return Err("Failed to allocate codec extradata".to_string());
    }
    unsafe {
        if !(*par).extradata.is_null() {
            ffmpeg::ffi::av_free((*par).extradata.cast());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), buf, size);
        (*par).extradata = buf;
        (*par).extradata_size = size as i32;
    }
    Ok(())
}

fn open_mp4_output(
    output_path: &Path,
    reserved_path: Option<&Path>,
) -> Result<ffmpeg::format::context::Output, String> {
    if let Some(reserved) = reserved_path {
        crate::check_reserved_path(reserved).map_err(|e| e.to_string())?;
        ffmpeg::format::output_as(reserved, "mp4").map_err(|e| e.to_string())
    } else {
        let mut path = output_path.to_path_buf();
        path.set_extension("mp4");
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        ffmpeg::format::output(&path).map_err(|e| e.to_string())
    }
}

fn add_cached_video_stream(
    output: &mut ffmpeg::format::context::Output,
    output_size: (u32, u32),
    fps: u32,
    bitrate: usize,
    extradata: &[u8],
) -> Result<usize, String> {
    let mut stream = output
        .add_stream(ffmpeg::codec::Id::H264)
        .map_err(|e| e.to_string())?;
    let index = stream.index();
    stream.set_time_base((1, H264Encoder::TIME_BASE));
    stream.set_rate((fps as i32, 1));
    unsafe {
        let raw = stream.as_mut_ptr();
        (*raw).r_frame_rate = ffmpeg::Rational::new(fps as i32, 1).into();
        (*raw).avg_frame_rate = ffmpeg::Rational::new(fps as i32, 1).into();
        let par = (*raw).codecpar;
        (*par).codec_type = ffmpeg::ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;
        (*par).codec_id = ffmpeg::ffi::AVCodecID::AV_CODEC_ID_H264;
        (*par).codec_tag = 0;
        (*par).width = output_size.0 as i32;
        (*par).height = output_size.1 as i32;
        (*par).format = ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
        (*par).bit_rate = bitrate as i64;
        (*par).color_range = ffmpeg::ffi::AVColorRange::AVCOL_RANGE_MPEG;
        (*par).color_primaries = ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709;
        (*par).color_trc = ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        (*par).color_space = ffmpeg::ffi::AVColorSpace::AVCOL_SPC_BT709;
        (*par).chroma_location = ffmpeg::ffi::AVChromaLocation::AVCHROMA_LOC_LEFT;
        if !extradata.is_empty() {
            set_codecpar_extradata(par, extradata)?;
        }
    }
    Ok(index)
}

fn add_cached_audio_stream(
    output: &mut ffmpeg::format::context::Output,
    params: &AacStreamParams,
) -> Result<usize, String> {
    let mut stream = output
        .add_stream(ffmpeg::codec::Id::AAC)
        .map_err(|e| e.to_string())?;
    let index = stream.index();
    stream.set_time_base(params.time_base);
    unsafe {
        let par = (*stream.as_mut_ptr()).codecpar;
        (*par).codec_type = ffmpeg::ffi::AVMediaType::AVMEDIA_TYPE_AUDIO;
        (*par).codec_id = ffmpeg::ffi::AVCodecID::AV_CODEC_ID_AAC;
        (*par).codec_tag = 0;
        (*par).sample_rate = params.sample_rate as i32;
        (*par).bit_rate = params.bit_rate;
        (*par).frame_size = params.frame_size as i32;
        (*par).initial_padding = params.initial_padding;
        ffmpeg::ffi::av_channel_layout_default(&mut (*par).ch_layout, i32::from(params.channels));
        if !params.extradata.is_empty() {
            set_codecpar_extradata(par, &params.extradata)?;
        }
    }
    Ok(index)
}

fn write_faststart_header(output: &mut ffmpeg::format::context::Output) -> Result<(), String> {
    let mut opts = ffmpeg::Dictionary::new();
    opts.set("movflags", "+faststart");
    output
        .write_header_with(opts)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

struct PureMuxInput<'a> {
    encoder_output_path: &'a Path,
    reserved_encoder_path: Option<&'a Path>,
    project_path: Option<&'a Path>,
    cache: &'a SegmentCache,
    plan: &'a ExportCachePlan,
    fps: u32,
    extradata: &'a [u8],
    loaded_segments: Vec<Option<CachedVideoSegment>>,
    cached_audio: Option<CachedAudioTrack>,
    stop: Arc<AtomicBool>,
    user_cancellation: Option<Arc<AtomicBool>>,
}

fn pure_mux<F: FnMut(u32) -> bool>(
    input: PureMuxInput<'_>,
    progress: &MonotonicProgress<F>,
) -> Result<(), CachedExportError> {
    ffmpeg::init().map_err(|e| CachedExportError::Fallback(e.to_string()))?;

    if is_cancelled(&input.stop, input.user_cancellation.as_ref()) {
        return Err(CachedExportError::Cancelled);
    }

    let mut output = open_mp4_output(input.encoder_output_path, input.reserved_encoder_path)
        .map_err(CachedExportError::Fallback)?;

    let video_stream_idx = add_cached_video_stream(
        &mut output,
        input.plan.output_size,
        input.fps,
        input.plan.encoder_mode.bitrate(),
        input.extradata,
    )
    .map_err(CachedExportError::Fallback)?;

    let audio_stream_info = match input.cached_audio.as_ref().and_then(|a| a.params.as_ref()) {
        Some(params) => {
            let idx = add_cached_audio_stream(&mut output, params)
                .map_err(CachedExportError::Fallback)?;
            Some((idx, params.time_base))
        }
        None => None,
    };

    write_faststart_header(&mut output).map_err(CachedExportError::Fallback)?;

    let video_in_tb = ffmpeg::Rational::new(1, input.fps as i32);
    let video_out_tb = output.stream_time_base(video_stream_idx);
    let audio_out_tb = audio_stream_info.map(|(idx, _)| output.stream_time_base(idx));

    let audio_packets = input
        .cached_audio
        .as_ref()
        .map(|a| a.packets.as_slice())
        .unwrap_or(&[]);
    let mut audio_cursor = 0usize;

    let mut write_audio_until = |target_secs: f64,
                                 output: &mut ffmpeg::format::context::Output|
     -> Result<(), CachedExportError> {
        let Some((audio_idx, audio_in_tb)) = audio_stream_info else {
            return Ok(());
        };
        let audio_out_tb = audio_out_tb.unwrap();
        let in_rate =
            f64::from(audio_in_tb.numerator()) / f64::from(audio_in_tb.denominator().max(1));
        while audio_cursor < audio_packets.len() {
            let ap = &audio_packets[audio_cursor];
            let ap_secs = ap.dts as f64 * in_rate;
            if ap_secs > target_secs {
                break;
            }
            let mut pkt = ffmpeg::Packet::copy(&ap.data);
            pkt.set_pts(Some(ap.pts));
            pkt.set_dts(Some(ap.dts));
            pkt.set_duration(ap.duration);
            if ap.is_key {
                pkt.set_flags(ffmpeg::packet::Flags::KEY);
            }
            pkt.set_stream(audio_idx);
            pkt.rescale_ts(audio_in_tb, audio_out_tb);
            pkt.write_interleaved(output)
                .map_err(|e| CachedExportError::Fallback(e.to_string()))?;
            audio_cursor += 1;
        }
        Ok(())
    };

    let mut first_segment_thumb: Option<(Vec<u8>, Vec<u8>)> = None;

    let any_streaming_from_disk = input.loaded_segments.iter().any(Option::is_none);
    let mut prefetch_rx: Option<mpsc::Receiver<Option<CachedVideoSegment>>> = None;
    let mut prefetch_handle: Option<std::thread::JoinHandle<()>> = None;
    let mut direct_loaded = Vec::new();
    if any_streaming_from_disk {
        let (tx, rx) = mpsc::sync_channel::<Option<CachedVideoSegment>>(4);
        let reader_cache = input.cache.clone();
        let reader_stop = Arc::clone(&input.stop);
        let reader_cancel = input.user_cancellation.clone();
        let tasks: Vec<(CacheKey, u32, Option<CachedVideoSegment>)> = input
            .plan
            .segments
            .iter()
            .zip(input.loaded_segments)
            .map(|(seg_plan, preloaded)| (seg_plan.key, seg_plan.frame_count(), preloaded))
            .collect();
        let handle = std::thread::Builder::new()
            .name("segment-cache-prefetch".to_string())
            .spawn(move || {
                for (key, frame_count, preloaded) in tasks {
                    if is_cancelled(&reader_stop, reader_cancel.as_ref()) {
                        break;
                    }
                    let seg =
                        preloaded.or_else(|| reader_cache.get_video_segment(&key, frame_count));
                    if tx.send(seg).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn segment cache prefetch thread");
        prefetch_rx = Some(rx);
        prefetch_handle = Some(handle);
    } else {
        direct_loaded = input.loaded_segments;
    }

    let mut direct_iter = direct_loaded.into_iter();

    let mux_result: Result<(), CachedExportError> = (|| {
        for (seg_idx, seg_plan) in input.plan.segments.iter().enumerate() {
            if is_cancelled(&input.stop, input.user_cancellation.as_ref()) {
                return Err(CachedExportError::Cancelled);
            }
            let segment = if let Some(ref rx) = prefetch_rx {
                rx.recv().ok().flatten().ok_or_else(|| {
                    CachedExportError::Fallback(format!(
                        "Cached segment {seg_idx} disappeared during stitch"
                    ))
                })?
            } else {
                direct_iter.next().flatten().ok_or_else(|| {
                    CachedExportError::Fallback(format!(
                        "Cached segment {seg_idx} disappeared during stitch"
                    ))
                })?
            };
            if seg_idx == 0 && input.project_path.is_some() {
                let keyframe = segment
                    .packets
                    .first()
                    .map(|p| p.data.clone())
                    .unwrap_or_default();
                first_segment_thumb = Some((segment.thumbnail_jpeg.clone(), keyframe));
            }

            for (local_idx, vp) in segment.packets.iter().enumerate() {
                let global_frame = seg_plan.start_frame + local_idx as u32;
                let global_i64 = i64::from(global_frame);
                let pts = ffmpeg::Rescale::rescale(&global_i64, video_in_tb, video_out_tb);
                let next_pts =
                    ffmpeg::Rescale::rescale(&(global_i64 + 1), video_in_tb, video_out_tb);
                let mut pkt = ffmpeg::Packet::copy(&vp.data);
                pkt.set_pts(Some(pts));
                pkt.set_dts(Some(pts));
                pkt.set_duration((next_pts - pts).max(1));
                if vp.is_key {
                    pkt.set_flags(ffmpeg::packet::Flags::KEY);
                }
                pkt.set_stream(video_stream_idx);
                pkt.write_interleaved(&mut output)
                    .map_err(|e| CachedExportError::Fallback(e.to_string()))?;

                let video_secs = f64::from(global_frame + 1) / f64::from(input.fps);
                write_audio_until(video_secs, &mut output)?;
            }

            if !progress.report(seg_plan.end_frame.saturating_sub(1)) {
                return Err(CachedExportError::Cancelled);
            }
        }
        Ok(())
    })();

    drop(prefetch_rx);
    if let Some(handle) = prefetch_handle {
        let _ = handle.join();
    }
    mux_result?;

    write_audio_until(f64::INFINITY, &mut output)?;

    if is_cancelled(&input.stop, input.user_cancellation.as_ref()) {
        return Err(CachedExportError::Cancelled);
    }

    output
        .write_trailer()
        .map_err(|e| CachedExportError::Fallback(e.to_string()))?;

    if let (Some(project_path), Some((thumb_jpeg, keyframe))) =
        (input.project_path, first_segment_thumb)
    {
        if !thumb_jpeg.is_empty() {
            write_thumbnail_bytes(project_path, &thumb_jpeg);
        } else if !keyframe.is_empty() {
            decode_thumbnail_from_keyframe(&keyframe, input.extradata, project_path);
        }
    }

    if !progress.finish() {
        return Err(CachedExportError::Cancelled);
    }

    Ok(())
}

struct RunSegmentSink {
    time_base: ffmpeg::Rational,
    plan_segments: Vec<SegmentPlanEntry>,
    extradata: Vec<u8>,
    thumbnail_rx: Option<mpsc::Receiver<Option<Vec<u8>>>>,
    current_seg_offset: usize,
    current_packets: Vec<CachedPacket>,
    cache_tx: mpsc::SyncSender<(CacheKey, CachedVideoSegment)>,
    reference_first_packet: Option<Vec<u8>>,
    mismatch_detected: bool,
    b_frame_detected: bool,
    completed_segments: Vec<(usize, VerifiedVideoMeta)>,
    committed_frames: Option<Arc<AtomicU32>>,
}

impl RunSegmentSink {
    fn commit_current_segment(&mut self) {
        let Some(seg_plan) = self.plan_segments.get(self.current_seg_offset) else {
            return;
        };
        let packets = std::mem::take(&mut self.current_packets);
        if packets.len() != seg_plan.frame_count() as usize || packets.is_empty() {
            return;
        }
        if !packets[0].is_key || turbo::parameter_sets(&packets[0].data).is_empty() {
            self.mismatch_detected = true;
            return;
        }
        if let Some(ref_first) = &self.reference_first_packet {
            if !turbo::same_parameter_sets(Some(ref_first), Some(&packets[0].data)) {
                self.mismatch_detected = true;
            }
        } else {
            self.reference_first_packet = Some(packets[0].data.clone());
        }

        let thumbnail_jpeg = if seg_plan.start_frame == 0 {
            self.thumbnail_rx
                .take()
                .and_then(|rx| rx.recv().ok().flatten())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let first_packet = packets[0].data.clone();
        let cached = CachedVideoSegment {
            frame_count: seg_plan.frame_count(),
            extradata: self.extradata.clone(),
            thumbnail_jpeg,
            packets,
        };
        let _ = self.cache_tx.send((seg_plan.key, cached));
        if let Some(counter) = &self.committed_frames {
            counter.fetch_add(seg_plan.frame_count(), Ordering::Relaxed);
        }
        self.completed_segments.push((
            self.current_seg_offset,
            VerifiedVideoMeta {
                extradata: self.extradata.clone(),
                first_packet,
            },
        ));
        self.current_seg_offset += 1;
    }
}

impl PacketSink for RunSegmentSink {
    fn stream_time_base(&self, _stream_index: usize) -> ffmpeg::Rational {
        self.time_base
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        if self.b_frame_detected {
            return Ok(());
        }
        if packet.pts() != packet.dts() {
            self.b_frame_detected = true;
            return Err(ffmpeg::Error::InvalidData);
        }
        let Some(seg_plan) = self.plan_segments.get(self.current_seg_offset) else {
            return Ok(());
        };
        let local_idx = self.current_packets.len() as i64;
        self.current_packets.push(CachedPacket {
            pts: local_idx,
            dts: local_idx,
            duration: 1,
            is_key: packet.is_key(),
            data: packet.data().unwrap_or_default().to_vec(),
        });
        if self.current_packets.len() == seg_plan.frame_count() as usize {
            self.commit_current_segment();
        }
        Ok(())
    }
}

struct DirectTeeSink<'a> {
    output: &'a mut ffmpeg::format::context::Output,
    plan_segments: &'a [SegmentPlanEntry],
    extradata: Vec<u8>,
    thumbnail_rx: Option<mpsc::Receiver<Option<Vec<u8>>>>,
    current_seg_idx: usize,
    current_packets: Vec<CachedPacket>,
    cache_tx: mpsc::SyncSender<(CacheKey, CachedVideoSegment)>,
    caching_enabled: bool,
}

impl PacketSink for DirectTeeSink<'_> {
    fn stream_time_base(&self, stream_index: usize) -> ffmpeg::Rational {
        self.output.stream_time_base(stream_index)
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        if self.caching_enabled {
            if packet.pts() != packet.dts() {
                self.caching_enabled = false;
                self.current_packets.clear();
            } else if let Some(seg_plan) = self.plan_segments.get(self.current_seg_idx) {
                let local_idx = self.current_packets.len() as i64;
                self.current_packets.push(CachedPacket {
                    pts: local_idx,
                    dts: local_idx,
                    duration: 1,
                    is_key: packet.is_key(),
                    data: packet.data().unwrap_or_default().to_vec(),
                });
                if self.current_packets.len() == seg_plan.frame_count() as usize {
                    let packets = std::mem::take(&mut self.current_packets);
                    if packets[0].is_key && !turbo::parameter_sets(&packets[0].data).is_empty() {
                        let thumbnail_jpeg = if seg_plan.start_frame == 0 {
                            self.thumbnail_rx
                                .take()
                                .and_then(|rx| rx.recv().ok().flatten())
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        let cached = CachedVideoSegment {
                            frame_count: seg_plan.frame_count(),
                            extradata: self.extradata.clone(),
                            thumbnail_jpeg,
                            packets,
                        };
                        let _ = self.cache_tx.send((seg_plan.key, cached));
                    } else {
                        self.caching_enabled = false;
                    }
                    self.current_seg_idx += 1;
                }
            }
        }
        packet.write_interleaved(self.output)
    }
}

fn spawn_cache_writer(
    cache: SegmentCache,
) -> (
    mpsc::SyncSender<(CacheKey, CachedVideoSegment)>,
    std::thread::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::sync_channel::<(CacheKey, CachedVideoSegment)>(16);
    let handle = std::thread::Builder::new()
        .name("segment-cache-writer".to_string())
        .spawn(move || {
            for (key, seg) in rx {
                if let Err(error) = cache.put_video_segment(&key, &seg) {
                    warn!(%error, "Failed to write video segment to cache");
                }
            }
        })
        .expect("spawn cache writer thread");
    (tx, handle)
}

fn queue_input_frame(
    encoder: &mut H264Encoder,
    input: &ExportFrame,
    pts: i64,
    force_keyframe: bool,
    reusable_frame: &mut ffmpeg::frame::Video,
    converted_frame: &mut Option<ffmpeg::frame::Video>,
    sink: &mut impl PacketSink,
) -> Result<(), String> {
    let kind = if force_keyframe {
        ffmpeg::picture::Type::I
    } else {
        ffmpeg::picture::Type::None
    };
    match &input.payload {
        ExportFramePayload::Cpu(nv12_data) => {
            fill_nv12_frame_direct(
                reusable_frame,
                nv12_data,
                input.width,
                input.height,
                input.y_stride,
                pts,
            );
            reusable_frame.set_kind(kind);
            encoder
                .queue_frame_reusable(reusable_frame, converted_frame, Duration::MAX, sink)
                .map_err(|e| e.to_string())
        }
        #[cfg(target_os = "macos")]
        ExportFramePayload::Surface(surface) => {
            if encoder.is_videotoolbox_hw_input() {
                let mut frame = unsafe {
                    encoder.wrap_videotoolbox_pixel_buffer(surface.as_pixel_buffer_ptr())
                }
                .map_err(|e| e.to_string())?;
                frame.set_pts(Some(pts));
                frame.set_kind(kind);
                encoder
                    .queue_frame_reusable(&mut frame, converted_frame, Duration::MAX, sink)
                    .map_err(|e| e.to_string())
            } else {
                fill_nv12_frame_from_surface(
                    reusable_frame,
                    surface,
                    input.width,
                    input.height,
                    pts,
                )
                .ok_or_else(|| "failed to lock NV12 surface for encoding".to_string())?;
                reusable_frame.set_kind(kind);
                encoder
                    .queue_frame_reusable(reusable_frame, converted_frame, Duration::MAX, sink)
                    .map_err(|e| e.to_string())
            }
        }
    }
}

struct AudioCacheTee {
    worker: ExportAudioWorker,
    params: AacStreamParams,
    recorded: Vec<CachedPacket>,
    audio_stream_idx: usize,
}

impl AudioCacheTee {
    fn write_ready(
        &mut self,
        output: &mut ffmpeg::format::context::Output,
    ) -> Result<(), Mp4PipelineError> {
        loop {
            let packets = if self.worker.requested - self.worker.completed > self.worker.lag_limit {
                self.worker.packets.recv().ok()
            } else {
                match self.worker.packets.try_recv() {
                    Ok(packets) => Some(packets),
                    Err(mpsc::TryRecvError::Empty) => return Ok(()),
                    Err(mpsc::TryRecvError::Disconnected) => None,
                }
            };
            let Some(packets) = packets else {
                return Err(self
                    .worker
                    .thread
                    .take()
                    .and_then(|t| join_audio_thread(t).err())
                    .unwrap_or_else(|| {
                        Mp4PipelineError::Failure("Export audio thread stopped early".to_string())
                    }));
            };
            self.worker.completed += 1;
            for mut packet in packets {
                self.recorded.push(CachedPacket {
                    pts: packet.pts().unwrap_or(0),
                    dts: packet.dts().unwrap_or(0),
                    duration: packet.duration(),
                    is_key: packet.is_key(),
                    data: packet.data().unwrap_or_default().to_vec(),
                });
                packet.set_stream(self.audio_stream_idx);
                packet
                    .write_interleaved(output)
                    .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;
            }
        }
    }

    fn finish(
        mut self,
        output: &mut ffmpeg::format::context::Output,
    ) -> Result<CachedAudioTrack, Mp4PipelineError> {
        let ExportAudioWorker {
            jobs,
            packets,
            thread,
            ..
        } = self.worker;
        drop(jobs);
        for batch in packets.iter() {
            for mut packet in batch {
                self.recorded.push(CachedPacket {
                    pts: packet.pts().unwrap_or(0),
                    dts: packet.dts().unwrap_or(0),
                    duration: packet.duration(),
                    is_key: packet.is_key(),
                    data: packet.data().unwrap_or_default().to_vec(),
                });
                packet.set_stream(self.audio_stream_idx);
                packet
                    .write_interleaved(output)
                    .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;
            }
        }
        let thread = thread.ok_or_else(|| {
            Mp4PipelineError::Failure("Export audio thread stopped early".to_string())
        })?;
        let mut encoder = join_audio_thread(thread)?;
        let mut flush_queue = PacketQueue::new(output.stream_time_base(self.audio_stream_idx));
        encoder
            .flush_to(&mut flush_queue)
            .map_err(|e| Mp4PipelineError::Failure(format!("Audio encoding failed: {e}")))?;
        for mut packet in flush_queue.take() {
            self.recorded.push(CachedPacket {
                pts: packet.pts().unwrap_or(0),
                dts: packet.dts().unwrap_or(0),
                duration: packet.duration(),
                is_key: packet.is_key(),
                data: packet.data().unwrap_or_default().to_vec(),
            });
            packet.set_stream(self.audio_stream_idx);
            packet
                .write_interleaved(output)
                .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;
        }
        Ok(CachedAudioTrack {
            params: Some(self.params),
            packets: self.recorded,
        })
    }
}

async fn encode_audio_detached_to_cache(
    base: &mut ExporterBase,
    plan: &ExportCachePlan,
    fps: u32,
    cache: &SegmentCache,
    stop: Arc<AtomicBool>,
    user_cancellation: Option<Arc<AtomicBool>>,
) -> Result<CachedAudioTrack, CachedExportError> {
    let input_sounds = InputSounds::for_segments(&base.project_config, &base.segments);
    let mut streaming_audio = base
        .streaming_audio
        .take()
        .map(|audio| audio.with_input_sounds(input_sounds.clone()));
    let unused_audio = streaming_audio
        .as_mut()
        .and_then(|audio| audio.take_unused_sources(&base.project_config));
    let audio_segments = get_audio_segments(&base.segments).await;
    let music = load_music_tracks_uncached(&base.project_config, &base.project_path);

    let project = base.project_config.clone();
    let total_frames = plan.total_frames;
    let has_audio = plan.has_audio;
    let audio_key = plan.audio_key;
    let cache = cache.clone();

    tokio::task::spawn_blocking(move || {
        if let Some(validation) = unused_audio {
            validation.validate_to_end().map_err(|err| {
                let pipe_err = Mp4PipelineError::from(err);
                match pipe_err {
                    Mp4PipelineError::Interrupted => CachedExportError::Cancelled,
                    other => CachedExportError::Fatal(other.message()),
                }
            })?;
        }

        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }

        if !has_audio {
            if let Some(mut streaming) = streaming_audio {
                streaming.validate_to_end().map_err(|err| {
                    let pipe_err = Mp4PipelineError::from(err);
                    match pipe_err {
                        Mp4PipelineError::Interrupted => CachedExportError::Cancelled,
                        other => CachedExportError::Fatal(other.message()),
                    }
                })?;
            }
            let track = CachedAudioTrack {
                params: None,
                packets: Vec::new(),
            };
            let _ = cache.put_audio_track(&audio_key, &track);
            return Ok(track);
        }

        let audio_encoder = AACEncoder::init_for_export_detached(AudioRenderer::info())
            .map_err(|e| CachedExportError::Fallback(e.to_string()))?;
        let params = audio_encoder.stream_params();
        let source = match streaming_audio.take() {
            Some(audio) => ExportAudioSource::Streaming(audio),
            None => ExportAudioSource::Renderer(
                AudioRenderer::new(audio_segments)
                    .with_music(music)
                    .with_input_sounds(input_sounds),
            ),
        };
        let worker_stop = stop.clone();
        let worker_user = user_cancellation.clone();
        let mut worker = ExportAudioWorker::spawn(
            params.time_base,
            audio_encoder,
            source,
            ExportAudioTimeline {
                project,
                fps,
                sampled: false,
            },
            move || is_cancelled(&worker_stop, worker_user.as_ref()),
        )
        .map_err(|e| match e {
            Mp4PipelineError::Interrupted => CachedExportError::Cancelled,
            other => CachedExportError::Fallback(other.message()),
        })?;

        let mut recorded = Vec::new();
        for frame in 0..total_frames {
            if is_cancelled(&stop, user_cancellation.as_ref()) {
                return Err(CachedExportError::Cancelled);
            }
            worker.request(frame, frame);
            while worker.requested - worker.completed > worker.lag_limit {
                let Some(batch) = worker.packets.recv().ok() else {
                    let err = worker
                        .thread
                        .take()
                        .and_then(|t| join_audio_thread(t).err())
                        .unwrap_or_else(|| {
                            Mp4PipelineError::Failure(
                                "Export audio thread stopped early".to_string(),
                            )
                        });
                    return Err(match err {
                        Mp4PipelineError::Interrupted => CachedExportError::Cancelled,
                        Mp4PipelineError::AudioSourceFailure { message, .. } => {
                            CachedExportError::Fatal(message)
                        }
                        other => CachedExportError::Fallback(other.message()),
                    });
                };
                worker.completed += 1;
                for packet in batch {
                    recorded.push(CachedPacket {
                        pts: packet.pts().unwrap_or(0),
                        dts: packet.dts().unwrap_or(0),
                        duration: packet.duration(),
                        is_key: packet.is_key(),
                        data: packet.data().unwrap_or_default().to_vec(),
                    });
                }
            }
        }
        let ExportAudioWorker {
            jobs,
            packets,
            thread,
            ..
        } = worker;
        drop(jobs);
        for batch in packets.iter() {
            for packet in batch {
                recorded.push(CachedPacket {
                    pts: packet.pts().unwrap_or(0),
                    dts: packet.dts().unwrap_or(0),
                    duration: packet.duration(),
                    is_key: packet.is_key(),
                    data: packet.data().unwrap_or_default().to_vec(),
                });
            }
        }
        let thread = thread.ok_or_else(|| {
            CachedExportError::Fallback("Export audio thread stopped early".to_string())
        })?;
        let mut encoder = join_audio_thread(thread).map_err(|err| match err {
            Mp4PipelineError::Interrupted => CachedExportError::Cancelled,
            Mp4PipelineError::AudioSourceFailure { message, .. } => {
                CachedExportError::Fatal(message)
            }
            other => CachedExportError::Fallback(other.message()),
        })?;
        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }
        let mut flush_queue = PacketQueue::new(params.time_base);
        encoder
            .flush_to(&mut flush_queue)
            .map_err(|e| CachedExportError::Fallback(format!("Audio encoding failed: {e}")))?;
        for packet in flush_queue.take() {
            recorded.push(CachedPacket {
                pts: packet.pts().unwrap_or(0),
                dts: packet.dts().unwrap_or(0),
                duration: packet.duration(),
                is_key: packet.is_key(),
                data: packet.data().unwrap_or_default().to_vec(),
            });
        }
        let track = CachedAudioTrack {
            params: Some(params),
            packets: recorded,
        };
        let _ = cache.put_audio_track(&audio_key, &track);
        Ok(track)
    })
    .await
    .map_err(|e| CachedExportError::Fallback(e.to_string()))?
}

struct MissingRunParams<'a> {
    settings: Mp4ExportSettings,
    base: &'a ExporterBase,
    plan: &'a ExportCachePlan,
    run_segs: Range<usize>,
    cache: &'a SegmentCache,
    capture_thumbnail_on_frame_zero: bool,
    reference_first_packet: Option<Vec<u8>>,
    committed_frames: Option<Arc<AtomicU32>>,
    stop: Arc<AtomicBool>,
    user_cancellation: Option<Arc<AtomicBool>>,
}

fn missing_run_window_and_preroll(
    plan: &ExportCachePlan,
    run_segs: Range<usize>,
    fps: u32,
) -> (cap_rendering::FrameWindows, u32) {
    let run_start_frame = plan.segments[run_segs.start].start_frame;
    let run_end_frame = plan.segments[run_segs.end - 1].end_frame;
    let any_camera_blur = plan.segments[run_segs].iter().any(|s| s.has_camera_blur);
    let preroll = if any_camera_blur {
        turbo::preroll_frames(fps, run_start_frame)
    } else if run_start_frame > 0 {
        1
    } else {
        0
    };
    let window = cap_rendering::FrameWindows::new(
        std::iter::once((run_start_frame - preroll)..run_end_frame).collect(),
    );
    (window, preroll)
}

async fn render_and_encode_missing_run(
    params: MissingRunParams<'_>,
    mut on_frame_rendered: impl FnMut() -> bool + Send + 'static,
) -> Result<(Vec<(usize, VerifiedVideoMeta)>, bool), CachedExportError> {
    let MissingRunParams {
        settings,
        base,
        plan,
        run_segs,
        cache,
        capture_thumbnail_on_frame_zero,
        reference_first_packet,
        committed_frames,
        stop,
        user_cancellation,
    } = params;
    let run_start_frame = plan.segments[run_segs.start].start_frame;
    let (window, preroll) = missing_run_window_and_preroll(plan, run_segs.clone(), settings.fps);
    let (frame_tx, frame_rx) = mpsc::sync_channel::<ExportFrame>(4);

    let mut video_info = VideoInfo::from_raw(
        RawVideoFormat::Nv12,
        plan.output_size.0,
        plan.output_size.1,
        settings.fps,
    );
    video_info.time_base = ffmpeg::Rational::new(1, settings.fps as i32);

    let run_plan_segments: Vec<SegmentPlanEntry> = plan.segments[run_segs.clone()].to_vec();
    let encoder_mode = plan.encoder_mode;
    let gop = plan.gop;
    let enc_stop = stop.clone();
    let enc_user = user_cancellation.clone();
    let enc_cache = cache.clone();
    let want_thumb = capture_thumbnail_on_frame_zero && run_start_frame == 0;

    let encode_task = tokio::task::spawn_blocking(move || {
        let first_frame = frame_rx.recv().ok();
        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }
        #[cfg(target_os = "macos")]
        if encoder_mode.is_videotoolbox_hw()
            && !matches!(
                first_frame.as_ref().map(|f| &f.payload),
                Some(ExportFramePayload::Surface(_))
            )
        {
            return Err(CachedExportError::Fallback(
                "Renderer did not produce IOSurface frames for zero-copy VideoToolbox".to_string(),
            ));
        }

        let mut encoder = encoder_mode
            .open_detached(video_info, settings)
            .map_err(CachedExportError::Fallback)?;
        let extradata = encoder.extradata();
        let (cache_tx, writer_handle) = spawn_cache_writer(enc_cache);
        let (thumb_tx, thumb_rx) = mpsc::sync_channel::<Option<Vec<u8>>>(1);
        let mut thumb_tx = want_thumb.then_some(thumb_tx);
        let mut sink = RunSegmentSink {
            time_base: video_info.time_base,
            plan_segments: run_plan_segments,
            extradata,
            thumbnail_rx: want_thumb.then_some(thumb_rx),
            current_seg_offset: 0,
            current_packets: Vec::new(),
            cache_tx,
            reference_first_packet,
            mismatch_detected: false,
            b_frame_detected: false,
            completed_segments: Vec::new(),
            committed_frames,
        };

        let mut reusable_frame = ffmpeg::frame::Video::new(
            ffmpeg::format::Pixel::NV12,
            video_info.width,
            video_info.height,
        );
        let mut converted_frame = None;
        let mut thumb_thread: Option<std::thread::JoinHandle<()>> = None;

        for input in first_frame
            .into_iter()
            .chain(std::iter::from_fn(|| frame_rx.recv().ok()))
        {
            if is_cancelled(&enc_stop, enc_user.as_ref()) {
                enc_stop.store(true, Ordering::Relaxed);
                drop(sink.cache_tx);
                let _ = writer_handle.join();
                if let Some(t) = thumb_thread.take() {
                    let _ = t.join();
                }
                return Err(CachedExportError::Cancelled);
            }
            let Some(run_local_frame) = input.frame_number.checked_sub(preroll) else {
                continue;
            };
            if run_local_frame == 0
                && let Some(tx) = thumb_tx.take()
            {
                if let Some((data, y_stride)) = input.materialize_nv12() {
                    let width = input.width;
                    let height = input.height;
                    thumb_thread = std::thread::Builder::new()
                        .name("segment-thumb".to_string())
                        .spawn(move || {
                            let _ = tx.send(encode_jpeg_from_nv12(data, width, height, y_stride));
                        })
                        .ok();
                } else {
                    let _ = tx.send(None);
                }
            }
            let force_key = run_local_frame.is_multiple_of(gop);
            if let Err(err) = queue_input_frame(
                &mut encoder,
                &input,
                i64::from(run_local_frame),
                force_key,
                &mut reusable_frame,
                &mut converted_frame,
                &mut sink,
            ) {
                enc_stop.store(true, Ordering::Relaxed);
                drop(sink.cache_tx);
                let _ = writer_handle.join();
                if let Some(t) = thumb_thread.take() {
                    let _ = t.join();
                }
                return Err(CachedExportError::Fallback(err));
            }
        }

        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            drop(sink.cache_tx);
            let _ = writer_handle.join();
            if let Some(t) = thumb_thread.take() {
                let _ = t.join();
            }
            return Err(CachedExportError::Cancelled);
        }

        if let Err(err) = encoder.flush_to(&mut sink) {
            drop(sink.cache_tx);
            let _ = writer_handle.join();
            if let Some(t) = thumb_thread.take() {
                let _ = t.join();
            }
            return Err(CachedExportError::Fallback(format!(
                "Video encoding failed: {err}"
            )));
        }

        if let Some(t) = thumb_thread.take() {
            let _ = t.join();
        }
        let completed = sink.completed_segments;
        let mismatch = sink.mismatch_detected || sink.b_frame_detected;
        drop(sink.cache_tx);
        let _ = writer_handle.join();

        if mismatch {
            return Ok((completed, true));
        }
        Ok((completed, false))
    });

    let render_stop = stop.clone();
    let render_user = user_cancellation.clone();
    let render_task = Box::pin(export_render_to_channel(
        &base.render_constants,
        &base.project_config,
        frame_tx,
        &base.recording_meta,
        &base.studio_meta,
        render_segments_from_media(&base.segments),
        settings.fps,
        settings.resolution_base,
        &base.recordings,
        Some(window),
        None,
        None,
        move |frame_idx| {
            if is_cancelled(&render_stop, render_user.as_ref()) {
                return false;
            }
            if frame_idx < preroll {
                true
            } else {
                let keep = on_frame_rendered();
                if !keep {
                    render_stop.store(true, Ordering::Relaxed);
                }
                keep
            }
        },
        None,
    ));

    let (encode_res, render_res) = tokio::join!(encode_task, render_task);
    let encode_res = encode_res.map_err(|e| CachedExportError::Fallback(e.to_string()))?;

    if is_cancelled(&stop, user_cancellation.as_ref()) {
        return Err(CachedExportError::Cancelled);
    }

    let (completed, mismatch) = encode_res?;
    if let Err(err) = render_res {
        if matches!(&err, cap_rendering::RenderingError::ImageLoadError(msg) if msg == STOPPED) {
            return Err(CachedExportError::Cancelled);
        }
        return Err(CachedExportError::Fallback(err.to_string()));
    }

    let mapped: Vec<(usize, VerifiedVideoMeta)> = completed
        .into_iter()
        .map(|(local_offset, meta)| (run_segs.start + local_offset, meta))
        .collect();
    if mapped.len() != run_segs.len() {
        return Err(CachedExportError::Fallback(format!(
            "Encoded {} of {} segments in run",
            mapped.len(),
            run_segs.len()
        )));
    }
    Ok((mapped, mismatch))
}

struct DirectMuxParams<'a, F> {
    settings: Mp4ExportSettings,
    plan: &'a ExportCachePlan,
    cached_audio: Option<CachedAudioTrack>,
    cache: &'a SegmentCache,
    progress: Arc<MonotonicProgress<F>>,
    stop: Arc<AtomicBool>,
    user_cancellation: Option<Arc<AtomicBool>>,
}

async fn direct_mux_and_tee<F: FnMut(u32) -> bool + Send + 'static>(
    base: &mut ExporterBase,
    params: DirectMuxParams<'_, F>,
) -> Result<(), CachedExportError> {
    let DirectMuxParams {
        settings,
        plan,
        cached_audio,
        cache,
        progress,
        stop,
        user_cancellation,
    } = params;
    let output_path = base.output_path.clone();
    let temporary_output = base.staged_output.clone();
    let reserved_encoder_path = base.reserved_encoder_path.clone();
    let encoder_output_path = temporary_output
        .as_ref()
        .map(|p| p.to_path_buf())
        .unwrap_or(output_path);

    let input_sounds = InputSounds::for_segments(&base.project_config, &base.segments);
    let mut streaming_audio = if cached_audio.is_none() {
        base.streaming_audio
            .take()
            .map(|audio| audio.with_input_sounds(input_sounds.clone()))
    } else {
        base.streaming_audio.take();
        None
    };
    let unused_audio = streaming_audio
        .as_mut()
        .and_then(|audio| audio.take_unused_sources(&base.project_config));
    let validation_failure = unused_audio.as_ref().map(|_| Arc::new(Notify::new()));
    let audio_validation = unused_audio.map(|validation| {
        let abort = stop.clone();
        let failure = validation_failure.as_ref().unwrap().clone();
        let worker_abort = abort.clone();
        let worker_failure = failure.clone();
        let temporary_output_guard = temporary_output.clone();
        let task = tokio::task::spawn_blocking(move || {
            let _temporary_output_guard = temporary_output_guard;
            let result = validation.validate_to_end().map_err(Mp4PipelineError::from);
            if result.is_err() {
                worker_abort.store(true, Ordering::Relaxed);
                worker_failure.notify_one();
            }
            result
        });
        (task, abort, failure)
    });

    let (audio_segments, music) =
        if cached_audio.is_none() && streaming_audio.is_none() && plan.has_audio {
            (
                get_audio_segments(&base.segments).await,
                load_music_tracks_uncached(&base.project_config, &base.project_path),
            )
        } else {
            (Vec::new(), Default::default())
        };

    let (frame_tx, frame_rx) = mpsc::sync_channel::<ExportFrame>(4);

    let mut video_info = VideoInfo::from_raw(
        RawVideoFormat::Nv12,
        plan.output_size.0,
        plan.output_size.1,
        settings.fps,
    );
    video_info.time_base = ffmpeg::Rational::new(1, settings.fps as i32);

    let plan_segments = plan.segments.clone();
    let encoder_mode = plan.encoder_mode;
    let gop = plan.gop;
    let has_audio = plan.has_audio;
    let audio_key = plan.audio_key;
    let project_for_audio = base.project_config.clone();
    let enc_stop = stop.clone();
    let enc_user = user_cancellation.clone();
    let enc_cache = cache.clone();
    let enc_temp_guard = temporary_output.clone();
    let want_thumb = base.reserved_encoder_path.is_none();
    let screenshot_project_path = want_thumb.then(|| base.project_path.clone());

    let encoder_task = tokio::task::spawn_blocking(move || {
        let _temporary_output_guard = enc_temp_guard;
        let first_frame = frame_rx.recv().ok();
        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            return Err(Mp4PipelineError::Interrupted);
        }
        #[cfg(target_os = "macos")]
        if encoder_mode.is_videotoolbox_hw()
            && !matches!(
                first_frame.as_ref().map(|f| &f.payload),
                Some(ExportFramePayload::Surface(_))
            )
        {
            return Err(Mp4PipelineError::Failure(
                "Renderer did not produce IOSurface frames for zero-copy VideoToolbox".to_string(),
            ));
        }

        let mut output = open_mp4_output(&encoder_output_path, reserved_encoder_path.as_deref())
            .map_err(Mp4PipelineError::Failure)?;
        let mut video_encoder = encoder_mode
            .open_attached(video_info, settings, &mut output)
            .map_err(Mp4PipelineError::Failure)?;
        let extradata = video_encoder.extradata();

        let mut live_audio_init = None;
        let mut cached_audio_stream: Option<(usize, ffmpeg::Rational)> = None;
        if let Some(ref cached_track) = cached_audio {
            if let Some(ref params) = cached_track.params {
                let idx = add_cached_audio_stream(&mut output, params)
                    .map_err(Mp4PipelineError::Failure)?;
                cached_audio_stream = Some((idx, params.time_base));
            }
        } else if has_audio {
            let audio_encoder = AACEncoder::init_for_export(AudioRenderer::info(), &mut output)
                .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;
            let mut params = audio_encoder.stream_params();
            let stream_idx = audio_encoder.stream_index();
            params.time_base = output.stream_time_base(stream_idx);
            live_audio_init = Some((audio_encoder, params, stream_idx));
        }

        write_faststart_header(&mut output).map_err(Mp4PipelineError::Failure)?;

        let mut audio_tee = match live_audio_init {
            Some((audio_encoder, mut params, stream_idx)) => {
                let out_tb = output.stream_time_base(stream_idx);
                params.time_base = out_tb;
                let source = match streaming_audio.take() {
                    Some(audio) => ExportAudioSource::Streaming(audio),
                    None => ExportAudioSource::Renderer(
                        AudioRenderer::new(audio_segments)
                            .with_music(music)
                            .with_input_sounds(input_sounds),
                    ),
                };
                let worker_stop = enc_stop.clone();
                let worker_user = enc_user.clone();
                let worker = ExportAudioWorker::spawn(
                    out_tb,
                    audio_encoder,
                    source,
                    ExportAudioTimeline {
                        project: project_for_audio,
                        fps: settings.fps,
                        sampled: false,
                    },
                    move || is_cancelled(&worker_stop, worker_user.as_ref()),
                )?;
                Some(AudioCacheTee {
                    worker,
                    params,
                    recorded: Vec::new(),
                    audio_stream_idx: stream_idx,
                })
            }
            None => None,
        };

        let cached_audio_out_tb = cached_audio_stream.map(|(idx, _)| output.stream_time_base(idx));
        let cached_audio_packets = cached_audio
            .as_ref()
            .map(|a| a.packets.as_slice())
            .unwrap_or(&[]);
        let mut cached_audio_cursor = 0usize;

        let (cache_tx, writer_handle) = spawn_cache_writer(enc_cache.clone());
        let (thumb_tx, thumb_rx) = mpsc::sync_channel::<Option<Vec<u8>>>(1);
        let mut thumb_tx = want_thumb.then_some(thumb_tx);
        let mut thumb_thread: Option<std::thread::JoinHandle<()>> = None;

        let mut reusable_frame = ffmpeg::frame::Video::new(
            ffmpeg::format::Pixel::NV12,
            video_info.width,
            video_info.height,
        );
        let mut converted_frame = None;

        let mut tee_sink = DirectTeeSink {
            output: &mut output,
            plan_segments: &plan_segments,
            extradata,
            thumbnail_rx: want_thumb.then_some(thumb_rx),
            current_seg_idx: 0,
            current_packets: Vec::new(),
            cache_tx,
            caching_enabled: true,
        };

        let mut failed_or_cancelled: Option<Mp4PipelineError> = None;

        for input in first_frame
            .into_iter()
            .chain(std::iter::from_fn(|| frame_rx.recv().ok()))
        {
            if is_cancelled(&enc_stop, enc_user.as_ref()) {
                failed_or_cancelled = Some(Mp4PipelineError::Interrupted);
                break;
            }
            if input.frame_number == 0
                && let Some(tx) = thumb_tx.take()
            {
                if let Some((data, y_stride)) = input.materialize_nv12() {
                    let width = input.width;
                    let height = input.height;
                    let screenshot_path = screenshot_project_path.clone();
                    thumb_thread = std::thread::Builder::new()
                        .name("segment-thumb".to_string())
                        .spawn(move || {
                            let jpeg = encode_jpeg_from_nv12(data, width, height, y_stride);
                            if let (Some(pp), Some(bytes)) =
                                (screenshot_path.as_deref(), jpeg.as_deref())
                            {
                                write_thumbnail_bytes(pp, bytes);
                            }
                            let _ = tx.send(jpeg);
                        })
                        .ok();
                } else {
                    let _ = tx.send(None);
                }
            }

            if let Some(ref mut audio) = audio_tee {
                audio
                    .worker
                    .request(input.frame_number, input.timeline_frame);
            }

            let force_key = input.frame_number.is_multiple_of(gop);
            if let Err(err) = queue_input_frame(
                &mut video_encoder,
                &input,
                i64::from(input.frame_number),
                force_key,
                &mut reusable_frame,
                &mut converted_frame,
                &mut tee_sink,
            ) {
                failed_or_cancelled = Some(Mp4PipelineError::Failure(err));
                break;
            }

            if let Some(ref mut audio) = audio_tee
                && let Err(err) = audio.write_ready(tee_sink.output)
            {
                failed_or_cancelled = Some(err);
                break;
            }
            if let (Some((audio_idx, audio_in_tb)), Some(audio_out_tb)) =
                (cached_audio_stream, cached_audio_out_tb)
            {
                let target_secs = f64::from(input.frame_number + 1) / f64::from(settings.fps);
                let in_rate = f64::from(audio_in_tb.numerator())
                    / f64::from(audio_in_tb.denominator().max(1));
                while cached_audio_cursor < cached_audio_packets.len() {
                    let ap = &cached_audio_packets[cached_audio_cursor];
                    if ap.dts as f64 * in_rate > target_secs {
                        break;
                    }
                    let mut pkt = ffmpeg::Packet::copy(&ap.data);
                    pkt.set_pts(Some(ap.pts));
                    pkt.set_dts(Some(ap.dts));
                    pkt.set_duration(ap.duration);
                    if ap.is_key {
                        pkt.set_flags(ffmpeg::packet::Flags::KEY);
                    }
                    pkt.set_stream(audio_idx);
                    pkt.rescale_ts(audio_in_tb, audio_out_tb);
                    if let Err(err) = pkt.write_interleaved(tee_sink.output) {
                        failed_or_cancelled = Some(Mp4PipelineError::Failure(err.to_string()));
                        break;
                    }
                    cached_audio_cursor += 1;
                }
                if failed_or_cancelled.is_some() {
                    break;
                }
            }
        }

        if let Some(err) = failed_or_cancelled {
            enc_stop.store(true, Ordering::Relaxed);
            drop(tee_sink);
            let _ = writer_handle.join();
            if let Some(t) = thumb_thread.take() {
                let _ = t.join();
            }
            return Err(err);
        }

        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            drop(tee_sink);
            let _ = writer_handle.join();
            if let Some(t) = thumb_thread.take() {
                let _ = t.join();
            }
            return Err(Mp4PipelineError::Interrupted);
        }

        let video_flush = video_encoder.flush_to(&mut tee_sink);
        drop(tee_sink);
        let _ = writer_handle.join();
        if let Some(t) = thumb_thread.take() {
            let _ = t.join();
        }
        video_flush
            .map_err(|e| Mp4PipelineError::Failure(format!("Video encoding failed: {e}")))?;

        let mut recorded_audio: Option<CachedAudioTrack> = None;
        if let Some(audio) = audio_tee.take() {
            recorded_audio = Some(audio.finish(&mut output)?);
        } else if let (Some((audio_idx, audio_in_tb)), Some(audio_out_tb)) =
            (cached_audio_stream, cached_audio_out_tb)
        {
            while cached_audio_cursor < cached_audio_packets.len() {
                let ap = &cached_audio_packets[cached_audio_cursor];
                let mut pkt = ffmpeg::Packet::copy(&ap.data);
                pkt.set_pts(Some(ap.pts));
                pkt.set_dts(Some(ap.dts));
                pkt.set_duration(ap.duration);
                if ap.is_key {
                    pkt.set_flags(ffmpeg::packet::Flags::KEY);
                }
                pkt.set_stream(audio_idx);
                pkt.rescale_ts(audio_in_tb, audio_out_tb);
                pkt.write_interleaved(&mut output)
                    .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;
                cached_audio_cursor += 1;
            }
        } else if let Some(ref mut streaming) = streaming_audio {
            streaming
                .validate_to_end()
                .map_err(Mp4PipelineError::from)?;
            recorded_audio = Some(CachedAudioTrack {
                params: None,
                packets: Vec::new(),
            });
        } else if cached_audio.is_none() {
            recorded_audio = Some(CachedAudioTrack {
                params: None,
                packets: Vec::new(),
            });
        }

        if is_cancelled(&enc_stop, enc_user.as_ref()) {
            return Err(Mp4PipelineError::Interrupted);
        }

        output
            .write_trailer()
            .map_err(|e| Mp4PipelineError::Failure(e.to_string()))?;

        Ok::<_, Mp4PipelineError>((recorded_audio, audio_key))
    })
    .then({
        let stop = stop.clone();
        move |res| async move {
            let result = res
                .map_err(|e| Mp4PipelineError::Failure(e.to_string()))
                .and_then(|v| v);
            if result.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
            result
        }
    });

    let render_stop = stop.clone();
    let render_user = user_cancellation.clone();
    let render_progress = progress.clone();
    let render_task = Box::pin(export_render_to_channel(
        &base.render_constants,
        &base.project_config,
        frame_tx,
        &base.recording_meta,
        &base.studio_meta,
        render_segments_from_media(&base.segments),
        settings.fps,
        settings.resolution_base,
        &base.recordings,
        None,
        None,
        None,
        move |frame| {
            let keep =
                !is_cancelled(&render_stop, render_user.as_ref()) && render_progress.report(frame);
            if !keep {
                render_stop.store(true, Ordering::Relaxed);
            }
            keep
        },
        None,
    ))
    .then({
        let stop = stop.clone();
        move |res| async move {
            let result = res.map_err(|error| match &error {
                cap_rendering::RenderingError::ImageLoadError(msg) if msg == STOPPED => {
                    Mp4PipelineError::Interrupted
                }
                _ => Mp4PipelineError::Failure(error.to_string()),
            });
            if result.is_err() {
                stop.store(true, Ordering::Relaxed);
            }
            result
        }
    });

    let validation_fut = async move {
        match audio_validation {
            Some((task, abort, failure)) => complete_audio_validation(task, abort, failure).await,
            None => Ok(()),
        }
    };

    let (encoder_res, render_res, validation_res) = tokio::join!(
        encoder_task,
        render_until_audio_failure(render_task, validation_failure),
        validation_fut,
    );

    let (recorded_audio, enc_err) = match encoder_res {
        Ok(recorded) => (Some(recorded), Ok(PathBuf::new())),
        Err(err) => (None, Err(err)),
    };

    if let Err(err) = resolve_pipeline_results(enc_err, render_res, validation_res) {
        if err == STOPPED
            || progress.was_cancelled()
            || user_cancellation
                .as_ref()
                .is_some_and(|u| u.load(Ordering::Relaxed))
        {
            return Err(CachedExportError::Cancelled);
        }
        return Err(CachedExportError::Fallback(err));
    }

    if is_cancelled(&stop, user_cancellation.as_ref()) || progress.was_cancelled() {
        return Err(CachedExportError::Cancelled);
    }

    if let Some((Some(track), key)) = recorded_audio {
        let _ = cache.put_audio_track(&key, &track);
    }

    if !progress.finish() {
        return Err(CachedExportError::Cancelled);
    }

    Ok(())
}

impl Mp4ExportSettings {
    pub async fn prepare_segments(
        self,
        base: Mp4ExporterBase,
        options: CachedExportOptions,
        mut on_progress: impl FnMut(PrepareProgress) -> bool + Send + 'static,
    ) -> Result<PrepareOutcome, String> {
        let mut base = base.0;
        if base.sample_windows.is_some() || base.sample_timing.is_some() {
            return Ok(PrepareOutcome::Unsupported);
        }

        let has_recording_audio = !base.segments.is_empty() && !base.project_config.audio.mute;
        let has_music = !cap_editor::music_track_ranges(&base.project_config).is_empty();
        let has_input_sounds = cap_project::input_sounds::key_sounds_enabled(&base.project_config)
            || cap_project::input_sounds::click_sounds_enabled(&base.project_config);

        let Some(plan) = build_plan_from_base(
            self,
            &base,
            options.turbo,
            has_recording_audio,
            has_music,
            has_input_sounds,
        )?
        else {
            return Ok(PrepareOutcome::Unsupported);
        };

        let cache = options.cache.for_recording(&base.project_path);

        let pin_keys = plan
            .segments
            .iter()
            .map(|s| s.key)
            .chain(std::iter::once(plan.audio_key));
        let _pin = cache.pin(pin_keys);

        let user_cancellation = base.user_cancellation.clone();
        let stop = Arc::new(AtomicBool::new(false));
        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Ok(PrepareOutcome::Stopped);
        }

        let (mut metas, mut loaded) = verify_hit_segments(&cache, &plan);
        let reference = resolve_hit_parameter_sets(&cache, &plan, &mut metas, &mut loaded);
        drop(loaded);

        let hits: Vec<bool> = metas.iter().map(Option::is_some).collect();
        let initial_ready: u32 = plan
            .segments
            .iter()
            .zip(&hits)
            .filter(|&(_, hit)| *hit)
            .map(|(seg, _)| seg.frame_count())
            .sum();
        let total_frames = plan.total_frames;

        if !on_progress(PrepareProgress {
            ready_frames: initial_ready,
            total_frames,
        }) {
            return Ok(PrepareOutcome::Stopped);
        }

        let runs = missing_runs(&hits);
        let ready_counter = Arc::new(AtomicU32::new(initial_ready));
        let progress_cb = Arc::new(Mutex::new(on_progress));
        let mut ref_first = reference.map(|(_, first)| first);

        for run in runs {
            if is_cancelled(&stop, user_cancellation.as_ref()) {
                return Ok(PrepareOutcome::Stopped);
            }
            let ready_counter_clone = Arc::clone(&ready_counter);
            let progress_cb_clone = Arc::clone(&progress_cb);
            let result = Box::pin(render_and_encode_missing_run(
                MissingRunParams {
                    settings: self,
                    base: &base,
                    plan: &plan,
                    run_segs: run,
                    cache: &cache,
                    capture_thumbnail_on_frame_zero: base.reserved_encoder_path.is_none(),
                    reference_first_packet: ref_first.clone(),
                    committed_frames: Some(Arc::clone(&ready_counter)),
                    stop: stop.clone(),
                    user_cancellation: user_cancellation.clone(),
                },
                move || {
                    let ready = ready_counter_clone
                        .load(Ordering::Relaxed)
                        .min(total_frames);
                    (progress_cb_clone
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner))(
                        PrepareProgress {
                            ready_frames: ready,
                            total_frames,
                        },
                    )
                },
            ))
            .await;

            match result {
                Ok((completed, mismatch)) => {
                    if ref_first.is_none()
                        && let Some((_, meta)) = completed.first()
                    {
                        ref_first = Some(meta.first_packet.clone());
                    }
                    if mismatch {
                        return Ok(PrepareOutcome::Unsupported);
                    }
                }
                Err(CachedExportError::Cancelled) => return Ok(PrepareOutcome::Stopped),
                Err(CachedExportError::Unsupported) => return Ok(PrepareOutcome::Unsupported),
                Err(CachedExportError::Fallback(err) | CachedExportError::Fatal(err)) => {
                    warn!(%err, "Segment preparation failed");
                    return Err(err);
                }
            }
        }

        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Ok(PrepareOutcome::Stopped);
        }

        if !cache.has_valid_audio_track(&plan.audio_key) {
            match Box::pin(encode_audio_detached_to_cache(
                &mut base,
                &plan,
                self.fps,
                &cache,
                stop.clone(),
                user_cancellation.clone(),
            ))
            .await
            {
                Ok(_) => {}
                Err(CachedExportError::Cancelled) => return Ok(PrepareOutcome::Stopped),
                Err(CachedExportError::Fallback(err)) => {
                    warn!(%err, "Audio preparation skipped during prepare_segments");
                }
                Err(CachedExportError::Fatal(err)) => return Err(err),
                Err(CachedExportError::Unsupported) => return Ok(PrepareOutcome::Unsupported),
            }
        }

        if !(progress_cb.lock().unwrap_or_else(PoisonError::into_inner))(PrepareProgress {
            ready_frames: total_frames,
            total_frames,
        }) {
            return Ok(PrepareOutcome::Stopped);
        }

        Ok(PrepareOutcome::Ready)
    }

    pub async fn export_prepared_cached(
        self,
        base: Mp4ExporterBase,
        options: CachedExportOptions,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        let _export_activity = cap_rendering::ExportActivity::begin();
        let mut base = base.0;
        let total_frames = base.total_frames(self.fps);
        let progress = Arc::new(MonotonicProgress::new(total_frames, on_progress));

        if base.sample_windows.is_some() || base.sample_timing.is_some() {
            return Box::pin(self.fallback_after_cached(base, options.turbo, progress)).await;
        }

        let streaming_cancellation = base.audio_cancellation.as_ref().map(|c| c.user.clone());

        base.stage_mp4_output()?;

        match Box::pin(self.export_prepared_cached_inner(&mut base, &options, progress.clone()))
            .await
        {
            Ok(path) => base.finish_mp4_output(path),
            Err(CachedExportError::Cancelled) => Err(STOPPED.to_string()),
            Err(CachedExportError::Fatal(err)) => Err(err),
            Err(CachedExportError::Unsupported) => {
                Box::pin(self.fallback_after_cached(base, options.turbo, progress)).await
            }
            Err(CachedExportError::Fallback(err)) => {
                warn!(%err, "Cached MP4 export failed, falling back to standard pipeline");
                if progress.was_cancelled()
                    || base
                        .user_cancellation
                        .as_ref()
                        .is_some_and(|u| u.load(Ordering::Relaxed))
                {
                    return Err(STOPPED.to_string());
                }
                Box::pin(base.reopen_streaming(streaming_cancellation)).await?;
                Box::pin(self.fallback_after_cached(base, options.turbo, progress)).await
            }
        }
    }

    async fn fallback_after_cached<F: FnMut(u32) -> bool + Send + 'static>(
        self,
        base: ExporterBase,
        turbo: bool,
        progress: Arc<MonotonicProgress<F>>,
    ) -> Result<PathBuf, String> {
        let forward_progress = move |frame| progress.report(frame);
        if turbo && base.reserved_encoder_path.is_none() {
            Box::pin(self.export_prepared_turbo(
                Mp4ExporterBase(base),
                turbo::TurboOptions::default(),
                forward_progress,
            ))
            .await
        } else {
            let output_size = ProjectUniforms::get_output_size(
                &base.render_constants.options,
                &base.project_config,
                self.resolution_base,
            );
            Box::pin(self.export_nv12(
                base,
                output_size,
                self.fps,
                forward_progress,
                ExportNv12Mode::default(),
            ))
            .await
        }
    }

    async fn export_prepared_cached_inner<F: FnMut(u32) -> bool + Send + 'static>(
        self,
        base: &mut ExporterBase,
        options: &CachedExportOptions,
        progress: Arc<MonotonicProgress<F>>,
    ) -> Result<PathBuf, CachedExportError> {
        let has_recording_audio = !base.segments.is_empty() && !base.project_config.audio.mute;
        let has_music = !cap_editor::music_track_ranges(&base.project_config).is_empty();
        let has_input_sounds = cap_project::input_sounds::key_sounds_enabled(&base.project_config)
            || cap_project::input_sounds::click_sounds_enabled(&base.project_config);

        let plan_start = std::time::Instant::now();
        let Some(plan) = build_plan_from_base(
            self,
            base,
            options.turbo,
            has_recording_audio,
            has_music,
            has_input_sounds,
        )
        .map_err(CachedExportError::Fallback)?
        else {
            return Err(CachedExportError::Unsupported);
        };
        let plan_ms = plan_start.elapsed().as_millis() as u64;

        let cache = options.cache.for_recording(&base.project_path);

        let pin_keys = plan
            .segments
            .iter()
            .map(|s| s.key)
            .chain(std::iter::once(plan.audio_key));
        let _pin = cache.pin(pin_keys);

        let user_cancellation = base.user_cancellation.clone();
        let stop = base
            .audio_cancellation
            .as_ref()
            .map(|c| c.stop.clone())
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));

        let (mut metas, mut loaded) = verify_hit_segments(&cache, &plan);
        let reference = resolve_hit_parameter_sets(&cache, &plan, &mut metas, &mut loaded);
        let cached_audio = cache.get_audio_track(&plan.audio_key);

        let hits: Vec<bool> = metas.iter().map(Option::is_some).collect();
        let hit_count = hits.iter().filter(|&&h| h).count();
        let total_segments = plan.segments.len();

        info!(
            hit_segments = hit_count,
            total_segments,
            audio_hit = cached_audio.is_some(),
            turbo = options.turbo,
            plan_ms,
            "Exporting MP4 with segment cache"
        );

        let output_path = base.output_path.clone();

        if hit_count == 0 {
            Box::pin(direct_mux_and_tee(
                base,
                DirectMuxParams {
                    settings: self,
                    plan: &plan,
                    cached_audio,
                    cache: &cache,
                    progress,
                    stop,
                    user_cancellation,
                },
            ))
            .await?;
            return Ok(output_path);
        }

        if hit_count < total_segments {
            let runs = missing_runs(&hits);
            let mut ref_first = reference.as_ref().map(|(_, first)| first.clone());
            let mut rendered_frames = 0u32;
            let total_missing_frames: u32 = plan
                .segments
                .iter()
                .zip(&hits)
                .filter(|&(_, hit)| !hit)
                .map(|(s, _)| s.frame_count())
                .sum();
            let mut any_mismatch = false;

            for run in runs {
                let run_progress = progress.clone();
                let total_frames = plan.total_frames;
                let shared_rendered = Arc::new(AtomicU32::new(rendered_frames));
                let shared_rendered_cb = Arc::clone(&shared_rendered);
                let (completed, mismatch) = Box::pin(render_and_encode_missing_run(
                    MissingRunParams {
                        settings: self,
                        base,
                        plan: &plan,
                        run_segs: run.clone(),
                        cache: &cache,
                        capture_thumbnail_on_frame_zero: base.reserved_encoder_path.is_none(),
                        reference_first_packet: ref_first.clone(),
                        committed_frames: None,
                        stop: stop.clone(),
                        user_cancellation: user_cancellation.clone(),
                    },
                    move || {
                        let done = shared_rendered_cb.fetch_add(1, Ordering::Relaxed) + 1;
                        let mapped = if total_missing_frames > 0 {
                            ((u64::from(done) * u64::from(total_frames.saturating_sub(1)))
                                / u64::from(total_missing_frames))
                            .min(u64::from(total_frames.saturating_sub(1)))
                                as u32
                        } else {
                            0
                        };
                        run_progress.report(mapped.min(total_frames.saturating_sub(2)))
                    },
                ))
                .await?;
                rendered_frames = shared_rendered.load(Ordering::Relaxed);
                for (seg_idx, meta) in completed {
                    if ref_first.is_none() {
                        ref_first = Some(meta.first_packet.clone());
                    }
                    metas[seg_idx] = Some(meta);
                }
                if mismatch {
                    any_mismatch = true;
                    break;
                }
            }

            if any_mismatch || check_parameter_sets_match(&metas).is_err() {
                warn!(
                    "Parameter sets mismatched between cached and newly rendered segments; re-rendering all segments"
                );
                for seg in &plan.segments {
                    cache.delete_video_segment(&seg.key);
                }
                Box::pin(direct_mux_and_tee(
                    base,
                    DirectMuxParams {
                        settings: self,
                        plan: &plan,
                        cached_audio,
                        cache: &options.cache,
                        progress,
                        stop,
                        user_cancellation,
                    },
                ))
                .await?;
                return Ok(output_path);
            }
        }

        let audio_track = match cached_audio {
            Some(track) => track,
            None => {
                Box::pin(encode_audio_detached_to_cache(
                    base,
                    &plan,
                    self.fps,
                    &cache,
                    stop.clone(),
                    user_cancellation.clone(),
                ))
                .await?
            }
        };

        let extradata = metas
            .first()
            .and_then(|m| m.as_ref())
            .map(|m| m.extradata.clone())
            .unwrap_or_default();
        let encoder_output_path = base
            .staged_output
            .as_ref()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| output_path.clone());
        let reserved_path = base.reserved_encoder_path.clone();
        let project_path = base
            .reserved_encoder_path
            .is_none()
            .then(|| base.project_path.clone());
        let fps = self.fps;

        tokio::task::spawn_blocking(move || {
            pure_mux(
                PureMuxInput {
                    encoder_output_path: &encoder_output_path,
                    reserved_encoder_path: reserved_path.as_deref(),
                    project_path: project_path.as_deref(),
                    cache: &cache,
                    plan: &plan,
                    fps,
                    extradata: &extradata,
                    loaded_segments: loaded,
                    cached_audio: Some(audio_track),
                    stop,
                    user_cancellation,
                },
                &progress,
            )
        })
        .await
        .map_err(|e| CachedExportError::Fallback(e.to_string()))??;

        Ok(output_path)
    }

    pub async fn export_prepared_metadata_cached(
        self,
        mut prepared: crate::PreparedMp4Metadata,
        options: CachedExportOptions,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        let _export_activity = cap_rendering::ExportActivity::begin();
        let total_frames = prepared.total_frames(self.fps);
        let progress = Arc::new(MonotonicProgress::new(total_frames, on_progress));

        let scoped_cache = options.cache.for_recording(&prepared.project_path);
        let can_fast_path = scoped_cache.has_any_video_entries()
            && !(prepared.studio_meta.is_audio_only()
                && prepared
                    .project_config
                    .audio_visuals
                    .as_ref()
                    .is_some_and(|v| v.enabled));

        let fast_plan_start = std::time::Instant::now();
        if can_fast_path
            && let Ok(Some(fast_plan)) = try_plan_fast_without_gpu(self, &prepared, options.turbo)
        {
            let plan_ms = fast_plan_start.elapsed().as_millis() as u64;
            let pin_keys = fast_plan
                .segments
                .iter()
                .map(|s| s.key)
                .chain(std::iter::once(fast_plan.audio_key));
            let _pin = scoped_cache.pin(pin_keys);

            let (mut metas, loaded) = verify_hit_segments(&scoped_cache, &fast_plan);
            let all_video_hit = metas.iter().all(Option::is_some);
            let params_ok = all_video_hit && check_parameter_sets_match(&metas).is_ok();
            let cached_audio = if params_ok {
                scoped_cache.get_audio_track(&fast_plan.audio_key)
            } else {
                None
            };

            if params_ok && let Some(audio_track) = cached_audio {
                info!(
                    total_segments = fast_plan.segments.len(),
                    plan_ms, "Fast-path stitching fully cached MP4 export"
                );
                if prepared.reserved_encoder_path.is_none() && prepared.staged_output.is_none() {
                    prepared.output_path.set_extension("mp4");
                    prepared.staged_output =
                        Some(TemporaryExportOutput::stage(&prepared.output_path)?);
                }
                let output_path = prepared.output_path.clone();
                let encoder_output_path = prepared
                    .staged_output
                    .as_ref()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| output_path.clone());
                let reserved_path = prepared.reserved_encoder_path.clone();
                let project_path = reserved_path
                    .is_none()
                    .then(|| prepared.project_path.clone());
                let extradata = metas
                    .first_mut()
                    .and_then(Option::take)
                    .map(|m| m.extradata)
                    .unwrap_or_default();
                let cache = scoped_cache.clone();
                let fps = self.fps;
                let stop = Arc::new(AtomicBool::new(false));
                let mux_cancel = prepared.cancellation.clone();
                let mux_progress = Arc::clone(&progress);

                let mux_res = tokio::task::spawn_blocking(move || {
                    pure_mux(
                        PureMuxInput {
                            encoder_output_path: &encoder_output_path,
                            reserved_encoder_path: reserved_path.as_deref(),
                            project_path: project_path.as_deref(),
                            cache: &cache,
                            plan: &fast_plan,
                            fps,
                            extradata: &extradata,
                            loaded_segments: loaded,
                            cached_audio: Some(audio_track),
                            stop,
                            user_cancellation: mux_cancel,
                        },
                        &mux_progress,
                    )
                })
                .await
                .map_err(|e| e.to_string())?;

                match mux_res {
                    Ok(()) => {
                        if prepared
                            .cancellation
                            .as_ref()
                            .is_some_and(|c| c.load(Ordering::Relaxed))
                        {
                            return Err(STOPPED.to_string());
                        }
                        if let Some(staged) = prepared.staged_output.take() {
                            staged.publish(&output_path)?;
                        }
                        return Ok(output_path);
                    }
                    Err(CachedExportError::Cancelled) => return Err(STOPPED.to_string()),
                    Err(CachedExportError::Fallback(err) | CachedExportError::Fatal(err)) => {
                        warn!(%err, "Fast cached stitch failed; continuing with full cached export");
                    }
                    Err(CachedExportError::Unsupported) => {}
                }
            }
        }

        let base = Box::pin(prepared.finish_build_for_mp4())
            .await
            .map_err(|e| format!("Exporter build error: {e}"))?;
        let forward_progress = move |frame| progress.report(frame);
        Box::pin(self.export_prepared_cached(base, options, forward_progress)).await
    }
}

fn try_plan_fast_without_gpu(
    settings: Mp4ExportSettings,
    prepared: &crate::PreparedMp4Metadata,
    turbo: bool,
) -> Result<Option<ExportCachePlan>, String> {
    let options = render_options_for_recordings(&prepared.recordings, &prepared.studio_meta);
    let is_software_adapter = cap_rendering::force_software_wgpu_adapter();

    let legacy_log = fs::read_to_string(prepared.project_path.join("recording-logs.log")).ok();
    let legacy_log = legacy_log.as_deref();

    let segment_count = match &prepared.studio_meta {
        StudioRecordingMeta::SingleSegment { .. } => 1,
        StudioRecordingMeta::MultipleSegments { inner } => inner.segments.len(),
    };

    let mut cursors: Vec<CursorEvents> = Vec::with_capacity(segment_count);
    let mut hover_changes: Vec<HoverChanges> = Vec::with_capacity(segment_count);
    let repairs = cap_editor::segment_audio_timing_repairs(&prepared.studio_meta, legacy_log);

    match &prepared.studio_meta {
        StudioRecordingMeta::SingleSegment { segment } => {
            let cursor = segment
                .cursor
                .as_ref()
                .and_then(|p| CursorEvents::load_from_file(&prepared.recording_meta.path(p)).ok())
                .unwrap_or_default();
            let display_path = prepared.recording_meta.path(&segment.display.path);
            let hover = HoverChanges::new(
                cap_editor::hover_analysis::cached_changes(&display_path).unwrap_or_default(),
            );
            cursors.push(cursor);
            hover_changes.push(hover);
        }
        StudioRecordingMeta::MultipleSegments { inner } => {
            for segment in &inner.segments {
                let mut cursor = segment.cursor_events(&prepared.recording_meta);
                prepared
                    .studio_meta
                    .stabilize_cursor_shapes(Some(segment), &mut cursor);
                let display_path = prepared.recording_meta.path(&segment.display.path);
                let hover = HoverChanges::new(
                    cap_editor::hover_analysis::cached_changes(&display_path).unwrap_or_default(),
                );
                cursors.push(cursor);
                hover_changes.push(hover);
            }
        }
    }

    let clips: Vec<SegmentKeyClipInput<'_>> = (0..segment_count)
        .map(|index| {
            let rec = &prepared.recordings.segments[index];
            SegmentKeyClipInput {
                cursor: &cursors[index],
                hover_changes: &hover_changes[index],
                screen_size: XY::new(rec.display.width, rec.display.height),
                camera_size: rec.camera.as_ref().map(|c| XY::new(c.width, c.height)),
            }
        })
        .collect();

    let has_recording_audio =
        !prepared.recordings.segments.is_empty() && !prepared.project_config.audio.mute;
    let has_music = !cap_editor::music_track_ranges(&prepared.project_config).is_empty();
    let has_input_sounds = cap_project::input_sounds::key_sounds_enabled(&prepared.project_config)
        || cap_project::input_sounds::click_sounds_enabled(&prepared.project_config);

    let inputs = KeyInputs {
        options,
        is_software_adapter,
        force_ffmpeg_decoder: settings.force_ffmpeg_decoder || prepared.force_ffmpeg_decoder,
        recording_meta: &prepared.recording_meta,
        studio_meta: &prepared.studio_meta,
        recordings: &prepared.recordings,
        project: &prepared.project_config,
        clips: &clips,
        audio_timing_repairs: &repairs,
        audio_levels: None,
        has_recording_audio,
        has_music,
        has_input_sounds,
    };

    build_export_cache_plan(settings, &inputs, turbo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    use cap_project::{
        AspectRatio, AudioTrackSegment, BackgroundSource, BorderConfiguration, Camera3DBlur,
        Camera3DBlurMode, Camera3DProperties, Camera3DSegment, CameraPosition, CameraShape,
        CameraXPosition, CameraYPosition, CaptionSettings, CaptionTrackSegment, CaptionWord,
        ClipConfiguration, ClipOffsets, ClipTransition, ClipTransitionType, Crop, CursorClickEvent,
        CursorMoveEvent, CursorType, FrameConfiguration, FrameStyle, FrameTheme, GlideDirection,
        ImageSegment, KeyPressDisplay, KeyboardData, KeyboardSettings, KeyboardTrackSegment,
        MaskKeyframes, MaskKind, MaskScalarKeyframe, MaskSegment, MaskVectorKeyframe,
        NotchConfiguration, SceneMode, SceneSegment, ScreenEnhancement, ShadowConfiguration,
        ShapeArrowHead, ShapeKind, ShapeSegment, StyleOverrides, StyleSegment, TextAnimation,
        TextBackgroundStyle, TextLayout, TextSegment, TimelineConfiguration, TimelineSegment,
        ZoomMode, ZoomSegment,
    };

    fn empty_timeline(segments: Vec<TimelineSegment>) -> TimelineConfiguration {
        TimelineConfiguration {
            segments,
            transitions: Vec::new(),
            zoom_segments: Vec::new(),
            scene_segments: Vec::new(),
            mask_segments: Vec::new(),
            text_segments: Vec::new(),
            caption_segments: Vec::new(),
            keyboard_segments: Vec::new(),
            audio_segments: Vec::new(),
            style_segments: Vec::new(),
            image_segments: Vec::new(),
            shape_segments: Vec::new(),
            camera3d_segments: Vec::new(),
        }
    }

    fn make_text_segment(start: f64, end: f64, content: impl Into<String>) -> TextSegment {
        serde_json::from_value(serde_json::json!({
            "start": start,
            "end": end,
            "content": content.into(),
        }))
        .unwrap()
    }

    fn make_zoom_segment(start: f64, end: f64, amount: f64, mode: ZoomMode) -> ZoomSegment {
        ZoomSegment {
            start,
            end,
            amount,
            mode,
            glide_direction: GlideDirection::None,
            glide_speed: 0.5,
            instant_animation: false,
            instant_in: false,
            instant_out: false,
            edge_snap_ratio: 0.25,
            in_speed: 1.0,
            out_speed: 1.0,
            separate_transition_speeds: false,
        }
    }

    struct XorShift64(u64);

    impl XorShift64 {
        fn new(seed: u64) -> Self {
            Self(seed.max(1))
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn range_usize(&mut self, upper: usize) -> usize {
            (self.next_u64() as usize) % upper.max(1)
        }

        fn f64_range(&mut self, min: f64, max: f64) -> f64 {
            let unit = (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64);
            min + unit * (max - min)
        }

        fn bool(&mut self) -> bool {
            self.next_u64() & 1 == 1
        }
    }

    fn run_ffmpeg_ok(args: &[&str]) {
        let output = Command::new("ffmpeg").args(args).output().unwrap();
        assert!(
            output.status.success(),
            "ffmpeg {:?} failed:\n{}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write_test_png(path: &Path, r: u8, g: u8, b: u8) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut img = image::RgbaImage::new(32, 32);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgba([
                r.wrapping_add((x * 4) as u8),
                g.wrapping_add((y * 4) as u8),
                b,
                255,
            ]);
        }
        img.save(path).unwrap();
    }

    fn create_two_clip_project(dir: &Path, clip_secs: u32, fps: u32) {
        for clip_idx in 0..2usize {
            let seg_dir = dir.join(format!("content/segments/segment-{clip_idx}"));
            fs::create_dir_all(&seg_dir).unwrap();
            let display = seg_dir.join("display.mp4");
            let camera = seg_dir.join("camera.mp4");
            let cursor = seg_dir.join("cursor.json");
            let disp_src = if clip_idx == 0 {
                format!("testsrc2=size=160x120:rate={fps}:duration={clip_secs}")
            } else {
                format!("smptebars=size=160x120:rate={fps}:duration={clip_secs}")
            };
            let cam_src = if clip_idx == 0 {
                format!("color=c=blue:size=80x60:rate={fps}:duration={clip_secs}")
            } else {
                format!("color=c=green:size=80x60:rate={fps}:duration={clip_secs}")
            };
            run_ffmpeg_ok(&[
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                &disp_src,
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-g",
                &fps.to_string(),
                display.to_str().unwrap(),
            ]);
            run_ffmpeg_ok(&[
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                &cam_src,
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-g",
                &fps.to_string(),
                camera.to_str().unwrap(),
            ]);

            let mut moves = Vec::new();
            let mut clicks = Vec::new();
            for step in 0..(clip_secs * 10) {
                let t = f64::from(step) * 100.0;
                let frac = f64::from(step) / f64::from(clip_secs * 10);
                moves.push(CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: "0".to_string(),
                    time_ms: t,
                    x: 0.15 + 0.7 * frac,
                    y: 0.2 + 0.6 * ((frac * std::f64::consts::TAU).sin() * 0.5 + 0.5),
                });
                if step % 8 == 3 {
                    clicks.push(CursorClickEvent {
                        active_modifiers: vec![],
                        cursor_num: 0,
                        cursor_id: "0".to_string(),
                        time_ms: t,
                        down: true,
                    });
                    clicks.push(CursorClickEvent {
                        active_modifiers: vec![],
                        cursor_num: 0,
                        cursor_id: "0".to_string(),
                        time_ms: t + 80.0,
                        down: false,
                    });
                }
            }
            let events = CursorEvents { clicks, moves };
            fs::write(&cursor, serde_json::to_vec(&events).unwrap()).unwrap();
        }

        write_test_png(&dir.join("assets/overlay_a.png"), 220, 40, 40);
        write_test_png(&dir.join("assets/overlay_b.png"), 40, 200, 80);
        write_test_png(&dir.join("assets/bg_a.png"), 30, 60, 180);
        write_test_png(&dir.join("assets/bg_b.png"), 180, 90, 20);

        fs::write(
            dir.join("recording-meta.json"),
            serde_json::to_vec(&serde_json::json!({
                "pretty_name": "Two clip cache test",
                "segments": [
                    {
                        "display": { "path": "content/segments/segment-0/display.mp4", "fps": fps },
                        "camera": { "path": "content/segments/segment-0/camera.mp4", "fps": fps },
                        "cursor": "content/segments/segment-0/cursor.json"
                    },
                    {
                        "display": { "path": "content/segments/segment-1/display.mp4", "fps": fps },
                        "camera": { "path": "content/segments/segment-1/camera.mp4", "fps": fps },
                        "cursor": "content/segments/segment-1/cursor.json"
                    }
                ],
                "cursors": {},
                "status": { "status": "Complete" }
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn base_two_clip_config(clip_secs: f64) -> ProjectConfiguration {
        ProjectConfiguration {
            clips: vec![
                ClipConfiguration {
                    index: 0,
                    offsets: ClipOffsets::default(),
                    offsets_auto_calculated: false,
                },
                ClipConfiguration {
                    index: 1,
                    offsets: ClipOffsets::default(),
                    offsets_auto_calculated: false,
                },
            ],
            timeline: Some(empty_timeline(vec![
                TimelineSegment {
                    recording_clip: 0,
                    timescale: 1.0,
                    start: 0.0,
                    end: clip_secs,
                    ..Default::default()
                },
                TimelineSegment {
                    recording_clip: 1,
                    timescale: 1.0,
                    start: 0.0,
                    end: clip_secs,
                    ..Default::default()
                },
            ])),
            ..Default::default()
        }
    }

    fn plan_for_config(
        base: &ExporterBase,
        config: &ProjectConfiguration,
        settings: Mp4ExportSettings,
    ) -> ExportCachePlan {
        let mut cloned = base.project_config.clone();
        let _ = std::mem::replace(&mut cloned, config.clone());
        let clips: Vec<SegmentKeyClipInput<'_>> = base
            .segments
            .iter()
            .enumerate()
            .map(|(index, segment)| {
                let (sw, sh) = segment.decoders.screen_video_dimensions();
                let camera_size = segment
                    .decoders
                    .camera_video_dimensions()
                    .map(|(w, h)| XY::new(w, h))
                    .or_else(|| {
                        base.recordings
                            .segments
                            .get(index)
                            .and_then(|s| s.camera.as_ref())
                            .map(|c| XY::new(c.width, c.height))
                    });
                SegmentKeyClipInput {
                    cursor: &segment.cursor,
                    hover_changes: &segment.hover_changes,
                    screen_size: XY::new(sw, sh),
                    camera_size,
                }
            })
            .collect();
        let repairs: Vec<cap_editor::SegmentAudioTimingRepair> = base
            .segments
            .iter()
            .map(|s| s.audio_timing_repair)
            .collect();
        let has_recording_audio = !base.segments.is_empty() && !config.audio.mute;
        let has_music = !cap_editor::music_track_ranges(config).is_empty();
        let has_input_sounds = cap_project::input_sounds::key_sounds_enabled(config)
            || cap_project::input_sounds::click_sounds_enabled(config);
        let inputs = KeyInputs {
            options: base.render_constants.options,
            is_software_adapter: base.render_constants.is_software_adapter,
            force_ffmpeg_decoder: settings.force_ffmpeg_decoder || base.force_ffmpeg_decoder,
            recording_meta: &base.recording_meta,
            studio_meta: &base.studio_meta,
            recordings: &base.recordings,
            project: config,
            clips: &clips,
            audio_timing_repairs: &repairs,
            audio_levels: base.render_constants.audio_levels(),
            has_recording_audio,
            has_music,
            has_input_sounds,
        };
        build_export_cache_plan(settings, &inputs, true)
            .unwrap()
            .expect("supported plan")
    }

    fn hash_nv12_frame(frame: &Nv12RenderedFrame) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&frame.width.to_le_bytes());
        hasher.update(&frame.height.to_le_bytes());
        let width = frame.width as usize;
        let height = frame.height as usize;
        #[cfg(target_os = "macos")]
        if let Some(surface) = &frame.surface {
            let hash = surface
                .with_locked_planes(|y_plane, y_stride, uv_plane, uv_stride| {
                    for row in 0..height {
                        let start = row * y_stride;
                        hasher.update(&y_plane[start..start + width]);
                    }
                    for row in 0..(height / 2) {
                        let start = row * uv_stride;
                        hasher.update(&uv_plane[start..start + width]);
                    }
                    *hasher.finalize().as_bytes()
                })
                .expect("lock NV12 surface planes");
            return hash;
        }
        let stride = frame.y_stride as usize;
        let bytes: &[u8] = &frame.data;
        for row in 0..height {
            let start = row * stride;
            hasher.update(&bytes[start..start + width]);
        }
        let uv_offset = stride * height;
        for row in 0..(height / 2) {
            let start = uv_offset + row * stride;
            hasher.update(&bytes[start..start + width]);
        }
        *hasher.finalize().as_bytes()
    }

    async fn render_all_nv12_hashes(
        base: &ExporterBase,
        config: &ProjectConfiguration,
        settings: Mp4ExportSettings,
    ) -> Vec<[u8; 32]> {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(Nv12RenderedFrame, u32)>(8);
        let render_segments = render_segments_from_media(&base.segments);
        let consumer = tokio::spawn(async move {
            let mut hashes = Vec::new();
            while let Some((frame, _progress_frame)) = rx.recv().await {
                let idx = frame.frame_number as usize;
                if hashes.len() <= idx {
                    hashes.resize(idx + 1, [0u8; 32]);
                }
                hashes[idx] = hash_nv12_frame(&frame);
            }
            hashes
        });
        cap_rendering::render_video_to_channel_nv12(
            &base.render_constants,
            config,
            tx,
            &base.recording_meta,
            &base.studio_meta,
            render_segments,
            settings.fps,
            settings.resolution_base,
            &base.recordings,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        consumer.await.unwrap()
    }

    #[tokio::test]
    async fn precision_edits_invalidate_only_expected_segments() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project.cap");
        create_two_clip_project(&project, 4, 10);
        let base_config = base_two_clip_config(4.0);
        let settings = Mp4ExportSettings {
            fps: 10,
            resolution_base: XY::new(160, 120),
            compression: ExportCompression::Web,
            custom_bpp: None,
            force_ffmpeg_decoder: true,
            optimize_filesize: false,
        };
        let base = Box::pin(
            ExporterBase::builder(project)
                .with_config(base_config.clone())
                .with_force_ffmpeg_decoder(true)
                .with_output_path(dir.path().join("out.mp4"))
                .build(),
        )
        .await
        .unwrap();

        let baseline = plan_for_config(&base, &base_config, settings);
        assert_eq!(baseline.segments.len(), 4);

        let changed_indices = |other: &ExportCachePlan| -> Vec<usize> {
            baseline
                .segments
                .iter()
                .zip(&other.segments)
                .enumerate()
                .filter_map(|(i, (a, b))| (a.key != b.key).then_some(i))
                .collect()
        };

        let mut text_edit = base_config.clone();
        text_edit
            .timeline
            .as_mut()
            .unwrap()
            .text_segments
            .push(make_text_segment(4.4, 5.4, "Local text"));
        let text_plan = plan_for_config(&base, &text_edit, settings);
        assert_eq!(changed_indices(&text_plan), vec![2]);
        assert_eq!(text_plan.audio_key, baseline.audio_key);

        let mut mask_edit = base_config.clone();
        mask_edit
            .timeline
            .as_mut()
            .unwrap()
            .mask_segments
            .push(MaskSegment {
                start: 2.3,
                end: 3.5,
                track: 0,
                enabled: true,
                mask_type: MaskKind::Sensitive,
                center: XY::new(0.5, 0.5),
                size: XY::new(0.3, 0.3),
                feather: 0.1,
                opacity: 1.0,
                pixelation: 12.0,
                darkness: 0.4,
                fade_duration: 0.1,
                keyframes: Default::default(),
            });
        let mask_plan = plan_for_config(&base, &mask_edit, settings);
        assert_eq!(changed_indices(&mask_plan), vec![1]);
        assert_eq!(mask_plan.audio_key, baseline.audio_key);

        let mut zoom_edit = base_config.clone();
        zoom_edit
            .timeline
            .as_mut()
            .unwrap()
            .zoom_segments
            .push(make_zoom_segment(
                4.5,
                5.0,
                1.8,
                ZoomMode::Manual { x: 0.4, y: 0.4 },
            ));
        let zoom_plan = plan_for_config(&base, &zoom_edit, settings);
        let zoom_changed = changed_indices(&zoom_plan);
        assert!(zoom_changed.contains(&2));
        assert!(!zoom_changed.contains(&0));
        assert!(!zoom_changed.contains(&1));
        assert_eq!(zoom_plan.audio_key, baseline.audio_key);

        let mut audio_edit = base_config.clone();
        audio_edit.audio.mic_volume_db = 4.5;
        audio_edit.audio.system_volume_db = -3.0;
        audio_edit.audio.improve = true;
        audio_edit.cursor.click_sounds = true;
        audio_edit.clips[0].offsets.mic = 0.25;
        audio_edit
            .timeline
            .as_mut()
            .unwrap()
            .audio_segments
            .push(AudioTrackSegment {
                start: 1.0,
                end: 3.0,
                track: 0,
                path: "missing.wav".to_string(),
                name: None,
                enabled: true,
                trim_start: 0.0,
                volume_db: -2.0,
                fade_in: 0.1,
                fade_out: 0.1,
                duration: Some(2.0),
            });
        let audio_plan = plan_for_config(&base, &audio_edit, settings);
        assert!(
            changed_indices(&audio_plan).is_empty(),
            "audio-only edits must not invalidate any video segment"
        );
        assert_ne!(
            audio_plan.audio_key, baseline.audio_key,
            "audio-only edits must invalidate audio key"
        );

        let mut bg_edit = base_config.clone();
        bg_edit.background.source = BackgroundSource::Color {
            value: [20, 40, 200],
            alpha: 255,
        };
        let bg_plan = plan_for_config(&base, &bg_edit, settings);
        assert_eq!(changed_indices(&bg_plan), vec![0, 1, 2, 3]);
        assert_eq!(bg_plan.audio_key, baseline.audio_key);
    }

    fn apply_random_edit(
        config: &mut ProjectConfiguration,
        project_dir: &Path,
        rng: &mut XorShift64,
        category: usize,
    ) -> &'static str {
        let total_dur = config
            .timeline
            .as_ref()
            .map(|t| t.duration())
            .unwrap_or(6.0)
            .max(1.0);
        let rand_window = |rng: &mut XorShift64| -> (f64, f64) {
            let start = rng.f64_range(0.0, (total_dur - 0.6).max(0.1));
            let end = (start + rng.f64_range(0.4, 1.8)).min(total_dur);
            (start, end)
        };

        match category % 32 {
            0 => {
                config.background.source = match rng.range_usize(4) {
                    0 => BackgroundSource::Color {
                        value: [
                            rng.range_usize(256) as u16,
                            rng.range_usize(256) as u16,
                            rng.range_usize(256) as u16,
                        ],
                        alpha: 255,
                    },
                    1 => BackgroundSource::Gradient {
                        from: [rng.range_usize(256) as u16, 40, 120],
                        to: [20, rng.range_usize(256) as u16, 220],
                        angle: rng.range_usize(360) as u16,
                        noise_intensity: Some(rng.f64_range(0.0, 0.3) as f32),
                        noise_scale: Some(2.0),
                        animated: Some(rng.bool()),
                        animation_speed: Some(1.0),
                    },
                    2 => BackgroundSource::Image {
                        path: Some(
                            project_dir
                                .join(if rng.bool() {
                                    "assets/bg_a.png"
                                } else {
                                    "assets/bg_b.png"
                                })
                                .to_string_lossy()
                                .into_owned(),
                        ),
                    },
                    _ => BackgroundSource::Color {
                        value: [255, 255, 255],
                        alpha: 255,
                    },
                };
                "background.source"
            }
            1 => {
                config.background.padding = rng.f64_range(0.0, 24.0);
                config.background.rounding = rng.f64_range(0.0, 30.0);
                config.background.blur = rng.f64_range(0.0, 20.0);
                config.background.shadow = rng.f64_range(0.0, 80.0) as f32;
                "background.layout"
            }
            2 => {
                config.background.border = if rng.bool() {
                    Some(BorderConfiguration {
                        enabled: true,
                        width: rng.f64_range(1.0, 8.0) as f32,
                        color: [rng.range_usize(256) as u16, 120, 220],
                        opacity: rng.f64_range(30.0, 100.0) as f32,
                    })
                } else {
                    None
                };
                config.background.frame = if rng.bool() {
                    Some(FrameConfiguration {
                        style: match rng.range_usize(4) {
                            0 => FrameStyle::MacOS,
                            1 => FrameStyle::Windows,
                            2 => FrameStyle::Browser,
                            _ => FrameStyle::None,
                        },
                        theme: if rng.bool() {
                            FrameTheme::Dark
                        } else {
                            FrameTheme::Light
                        },
                        url: format!("cap.so/{}", rng.range_usize(100)),
                        title: format!("Title {}", rng.range_usize(100)),
                    })
                } else {
                    None
                };
                config.background.notch = if rng.bool() {
                    Some(NotchConfiguration {
                        enabled: true,
                        x: None,
                        width: None,
                        height: None,
                    })
                } else {
                    None
                };
                "background.chrome"
            }
            3 => {
                config.camera.hide = rng.bool();
                config.camera.mirror = rng.bool();
                config.camera.size = rng.f64_range(15.0, 45.0) as f32;
                config.camera.rounding = rng.f64_range(0.0, 100.0) as f32;
                config.camera.shape = if rng.bool() {
                    CameraShape::Square
                } else {
                    CameraShape::Source
                };
                config.camera.position = CameraPosition {
                    x: if rng.bool() {
                        CameraXPosition::Left
                    } else {
                        CameraXPosition::Right
                    },
                    y: if rng.bool() {
                        CameraYPosition::Top
                    } else {
                        CameraYPosition::Bottom
                    },
                };
                "camera.global"
            }
            4 => {
                config.cursor.hide = rng.bool();
                config.cursor.hide_when_idle = rng.bool();
                config.cursor.size = rng.range_usize(150) as u32 + 80;
                config.cursor.raw = rng.bool();
                config.cursor.motion_blur = rng.f64_range(0.0, 0.8) as f32;
                config.cursor.use_svg = rng.bool();
                config.cursor.base_rotation = rng.f64_range(-20.0, 20.0) as f32;
                config.cursor.set_cursor_type(match rng.range_usize(4) {
                    0 => CursorType::Auto,
                    1 => CursorType::Pointer,
                    2 => CursorType::Circle,
                    _ => CursorType::MacOS,
                });
                config.cursor.ripple.enabled = rng.bool();
                "cursor.global"
            }
            5 => {
                config.color_correction.screen.intensity = 1.0;
                config.color_correction.screen.exposure = rng.f64_range(-0.5, 0.5) as f32;
                config.color_correction.screen.contrast = rng.f64_range(-0.4, 0.4) as f32;
                config.color_correction.screen.saturation = rng.f64_range(-0.5, 0.5) as f32;
                config.color_correction.screen.grain = if rng.bool() {
                    rng.f64_range(0.0, 0.4) as f32
                } else {
                    0.0
                };
                config.color_correction.camera.exposure = rng.f64_range(-0.4, 0.4) as f32;
                config.color_correction.grade_cursor = rng.bool();
                "color_correction"
            }
            6 => {
                config.screen_motion_blur = rng.f64_range(0.0, 0.8) as f32;
                config.screen_enhancement = ScreenEnhancement {
                    enabled: rng.bool(),
                    strength: rng.f64_range(0.2, 0.8) as f32,
                };
                "screen_motion_and_enhance"
            }
            7 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.text_segments.is_empty() {
                    tl.text_segments.remove(0);
                } else {
                    let mut seg =
                        make_text_segment(start, end, format!("Txt {}", rng.range_usize(1000)));
                    seg.font_size = rng.f64_range(24.0, 64.0) as f32;
                    seg.color = format!(
                        "#{:02x}{:02x}ff",
                        rng.range_usize(256),
                        rng.range_usize(256)
                    );
                    seg.background_style = match rng.range_usize(3) {
                        0 => TextBackgroundStyle::Box,
                        1 => TextBackgroundStyle::Pill,
                        _ => TextBackgroundStyle::Highlight,
                    };
                    tl.text_segments.push(seg);
                }
                "timeline.text_segments"
            }
            8 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.zoom_segments.is_empty() {
                    tl.zoom_segments.clear();
                } else {
                    let mut z = make_zoom_segment(
                        start,
                        end,
                        rng.f64_range(1.2, 2.2),
                        if rng.bool() {
                            ZoomMode::Auto
                        } else {
                            ZoomMode::Manual {
                                x: rng.f64_range(0.2, 0.8) as f32,
                                y: rng.f64_range(0.2, 0.8) as f32,
                            }
                        },
                    );
                    z.glide_direction = if rng.bool() {
                        GlideDirection::None
                    } else {
                        GlideDirection::Right
                    };
                    z.glide_speed = 0.4;
                    z.instant_animation = rng.bool();
                    tl.zoom_segments = vec![z];
                }
                "timeline.zoom_segments"
            }
            9 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.mask_segments.is_empty() {
                    tl.mask_segments.remove(0);
                } else {
                    tl.mask_segments.push(MaskSegment {
                        start,
                        end,
                        track: 0,
                        enabled: true,
                        mask_type: if rng.bool() {
                            MaskKind::Sensitive
                        } else {
                            MaskKind::Highlight
                        },
                        center: XY::new(rng.f64_range(0.2, 0.8), rng.f64_range(0.2, 0.8)),
                        size: XY::new(rng.f64_range(0.15, 0.4), rng.f64_range(0.15, 0.4)),
                        feather: rng.f64_range(0.0, 0.2),
                        opacity: rng.f64_range(0.4, 1.0),
                        pixelation: rng.f64_range(4.0, 20.0),
                        darkness: rng.f64_range(0.0, 0.8),
                        fade_duration: 0.1,
                        keyframes: Default::default(),
                    });
                }
                "timeline.mask_segments"
            }
            10 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.shape_segments.is_empty() {
                    tl.shape_segments.remove(0);
                } else {
                    tl.shape_segments.push(ShapeSegment {
                        start,
                        end,
                        kind: match rng.range_usize(6) {
                            0 => ShapeKind::Arrow,
                            1 => ShapeKind::Line,
                            2 => ShapeKind::Rectangle,
                            3 => ShapeKind::Ellipse,
                            4 => ShapeKind::Highlight,
                            _ => ShapeKind::Badge,
                        },
                        from: XY::new(rng.f64_range(0.1, 0.4), rng.f64_range(0.1, 0.4)),
                        to: XY::new(rng.f64_range(0.5, 0.9), rng.f64_range(0.5, 0.9)),
                        stroke_width: rng.f64_range(2.0, 10.0) as f32,
                        arrow_head: ShapeArrowHead::Filled,
                        number: (rng.range_usize(9) + 1) as u32,
                        ..Default::default()
                    });
                }
                "timeline.shape_segments"
            }
            11 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.scene_segments.is_empty() {
                    tl.scene_segments.clear();
                } else {
                    tl.scene_segments = vec![SceneSegment {
                        start,
                        end,
                        mode: match rng.range_usize(4) {
                            0 => SceneMode::CameraOnly,
                            1 => SceneMode::HideCamera,
                            2 => SceneMode::SplitScreen,
                            _ => SceneMode::Floating,
                        },
                        split_layout: None,
                        transition_in: 0.2,
                        transition_out: 0.2,
                    }];
                }
                "timeline.scene_segments"
            }
            12 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.image_segments.is_empty() {
                    tl.image_segments.remove(0);
                } else {
                    tl.image_segments.push(ImageSegment {
                        start,
                        end,
                        path: if rng.bool() {
                            "assets/overlay_a.png".to_string()
                        } else {
                            "assets/overlay_b.png".to_string()
                        },
                        center: XY::new(rng.f64_range(0.2, 0.8), rng.f64_range(0.2, 0.8)),
                        size: XY::new(0.25, 0.25),
                        opacity: rng.f64_range(0.5, 1.0) as f32,
                        rotation: rng.f64_range(-30.0, 30.0) as f32,
                        ..Default::default()
                    });
                }
                "timeline.image_segments"
            }
            13 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.style_segments.is_empty() {
                    tl.style_segments.clear();
                } else {
                    let mut bg = config.background.clone();
                    bg.source = BackgroundSource::Color {
                        value: [rng.range_usize(256) as u16, 180, 40],
                        alpha: 255,
                    };
                    bg.padding = rng.f64_range(4.0, 20.0);
                    tl.style_segments = vec![StyleSegment {
                        start,
                        end,
                        overrides: StyleOverrides {
                            background: Some(bg),
                            ..Default::default()
                        },
                        ..Default::default()
                    }];
                }
                "timeline.style_segments"
            }
            14 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.camera3d_segments.is_empty() {
                    tl.camera3d_segments.clear();
                } else {
                    tl.camera3d_segments = vec![Camera3DSegment {
                        start,
                        end,
                        enabled: true,
                        properties: Camera3DProperties {
                            tilt_x: rng.f64_range(-15.0, 15.0),
                            tilt_y: rng.f64_range(-15.0, 15.0),
                            zoom: rng.f64_range(0.9, 1.3),
                            ..Default::default()
                        },
                        blur: Camera3DBlur {
                            mode: if rng.bool() {
                                Camera3DBlurMode::Radial
                            } else {
                                Camera3DBlurMode::None
                            },
                            strength: 0.3,
                            ..Default::default()
                        },
                        tracks: Default::default(),
                        transition_in: 0.2,
                        transition_out: 0.2,
                    }];
                }
                "timeline.camera3d_segments"
            }
            15 => {
                let (start, end) = rand_window(rng);
                let settings = CaptionSettings {
                    enabled: true,
                    size: rng.range_usize(30) as u32 + 24,
                    color: format!(
                        "#ff{:02x}{:02x}",
                        rng.range_usize(256),
                        rng.range_usize(256)
                    ),
                    ..Default::default()
                };
                config.captions = Some(cap_project::CaptionsData {
                    segments: vec![],
                    settings,
                    source_timed: false,
                });
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.caption_segments.is_empty() {
                    tl.caption_segments.remove(0);
                } else {
                    let mid = (start + end) * 0.5;
                    tl.caption_segments.push(CaptionTrackSegment {
                        id: format!("cap-{}", rng.range_usize(1000)),
                        start,
                        end,
                        text: format!("Hello {}", rng.range_usize(100)),
                        words: vec![
                            CaptionWord {
                                text: "Hello".to_string(),
                                start: start as f32,
                                end: mid as f32,
                            },
                            CaptionWord {
                                text: "world".to_string(),
                                start: mid as f32,
                                end: end as f32,
                            },
                        ],
                        fade_duration_override: None,
                        linger_duration_override: None,
                        position_override: None,
                        color_override: None,
                        background_color_override: None,
                        font_size_override: None,
                    });
                }
                "timeline.caption_segments"
            }
            16 => {
                let (start, end) = rand_window(rng);
                let settings = KeyboardSettings {
                    enabled: true,
                    style: if rng.bool() {
                        "auto".to_string()
                    } else {
                        "classic".to_string()
                    },
                    ..Default::default()
                };
                config.keyboard = Some(KeyboardData { settings });
                let tl = config.timeline.as_mut().unwrap();
                if rng.bool() && !tl.keyboard_segments.is_empty() {
                    tl.keyboard_segments.remove(0);
                } else {
                    tl.keyboard_segments.push(KeyboardTrackSegment {
                        id: format!("kb-{}", rng.range_usize(1000)),
                        start,
                        end,
                        display_text: format!(
                            "Cmd+{}",
                            (b'A' + (rng.range_usize(26) as u8)) as char
                        ),
                        keys: vec![KeyPressDisplay {
                            key: "Cmd".to_string(),
                            time_offset: 0.0,
                        }],
                        fade_duration_override: None,
                        position_override: None,
                        color_override: rng.bool().then(|| "#ff5500".to_string()),
                        background_color_override: None,
                        font_size_override: None,
                        uppercase_override: None,
                    });
                }
                "timeline.keyboard_segments"
            }
            17 => {
                let tl = config.timeline.as_mut().unwrap();
                let timescale = match rng.range_usize(3) {
                    0 => 1.0,
                    1 => 1.25,
                    _ => 0.85,
                };
                let trim_start = rng.f64_range(0.0, 0.5);
                let trim_end = rng.f64_range(2.2, 3.0);
                tl.segments = vec![
                    TimelineSegment {
                        recording_clip: 0,
                        timescale,
                        start: trim_start,
                        end: trim_end,
                        hide_cursor: Some(rng.bool()),
                        ..Default::default()
                    },
                    TimelineSegment {
                        recording_clip: 1,
                        timescale: 1.0,
                        start: 0.0,
                        end: 3.0,
                        hide_cursor: Some(rng.bool()),
                        ..Default::default()
                    },
                ];
                tl.transitions.clear();
                "timeline.segments_speed_cut"
            }
            18 => {
                let tl = config.timeline.as_mut().unwrap();
                if tl.segments.len() >= 2 {
                    if rng.bool() {
                        let kinds = ClipTransitionType::ALL;
                        let kind = kinds[rng.range_usize(kinds.len())];
                        tl.transitions = vec![ClipTransition {
                            segment_index: 1,
                            kind,
                            duration: rng.f64_range(0.2, 0.6),
                        }];
                    } else {
                        tl.transitions.clear();
                    }
                }
                "timeline.transitions"
            }
            19 => {
                config.audio.mic_volume_db = rng.f64_range(-12.0, 12.0) as f32;
                config.audio.system_volume_db = rng.f64_range(-12.0, 12.0) as f32;
                config.audio.improve = rng.bool();
                config.audio.mute = rng.bool();
                config.cursor.click_sounds = rng.bool();
                config.clips[0].offsets.mic = rng.f64_range(-0.3, 0.3) as f32;
                "audio_only"
            }
            20 => {
                config.clips[0].offsets.camera = rng.f64_range(-0.2, 0.2) as f32;
                config.clips[1].offsets.camera = rng.f64_range(-0.2, 0.2) as f32;
                "clips.camera_offset"
            }
            21 => {
                config.background.display_position = if rng.bool() {
                    Some(XY::new(
                        rng.f64_range(0.35, 0.65),
                        rng.f64_range(0.35, 0.65),
                    ))
                } else {
                    None
                };
                "background.display_position"
            }
            22 => {
                config.camera.scale_during_zoom = rng.f64_range(0.5, 1.0) as f32;
                config.camera.shadow = rng.f64_range(0.0, 80.0) as f32;
                "camera.zoom_and_shadow"
            }
            23 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                tl.audio_segments.push(AudioTrackSegment {
                    start,
                    end,
                    track: 0,
                    path: "bg.wav".to_string(),
                    name: None,
                    enabled: true,
                    trim_start: 0.0,
                    volume_db: rng.f64_range(-10.0, 0.0) as f32,
                    fade_in: 0.1,
                    fade_out: 0.1,
                    duration: Some(end - start),
                });
                "timeline.audio_segments"
            }
            24 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                let mut seg =
                    make_text_segment(start, end, format!("Split {}", rng.range_usize(100)));
                seg.layout = match rng.range_usize(3) {
                    0 => TextLayout::Fullscreen,
                    1 => TextLayout::SplitLeft,
                    _ => TextLayout::SplitRight,
                };
                tl.text_segments.push(seg);
                "timeline.text_takeover"
            }
            25 => {
                config.cursor.tension = rng.f64_range(200.0, 600.0) as f32;
                config.cursor.friction = rng.f64_range(30.0, 90.0) as f32;
                config.cursor.mass = rng.f64_range(1.0, 5.0) as f32;
                "cursor.spring"
            }
            26 => {
                config.screen_movement_spring.stiffness = rng.f64_range(120.0, 320.0) as f32;
                config.screen_movement_spring.damping = rng.f64_range(20.0, 60.0) as f32;
                "screen_movement_spring"
            }
            27 => {
                config.background.crop = if rng.bool() {
                    Some(Crop {
                        position: XY::new(10, 10),
                        size: XY::new(130, 96),
                    })
                } else {
                    None
                };
                config.background.inset = rng.range_usize(12) as u32;
                config.background.advanced_shadow = if rng.bool() {
                    Some(ShadowConfiguration {
                        size: rng.f64_range(4.0, 20.0) as f32,
                        opacity: rng.f64_range(20.0, 80.0) as f32,
                        blur: rng.f64_range(2.0, 14.0) as f32,
                    })
                } else {
                    None
                };
                config.aspect_ratio = match rng.range_usize(3) {
                    0 => None,
                    1 => Some(AspectRatio::Wide),
                    _ => Some(AspectRatio::Square),
                };
                "background.crop_inset_aspect"
            }
            28 => {
                config.camera.manual_position = if rng.bool() {
                    Some(XY::new(rng.f64_range(0.2, 0.8), rng.f64_range(0.2, 0.8)))
                } else {
                    None
                };
                config.camera.zoom_size = if rng.bool() {
                    Some(rng.f64_range(35.0, 65.0) as f32)
                } else {
                    None
                };
                "camera.manual_and_zoom_size"
            }
            29 => {
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                tl.mask_segments.push(MaskSegment {
                    start,
                    end,
                    track: 0,
                    enabled: true,
                    mask_type: MaskKind::Sensitive,
                    center: XY::new(0.4, 0.4),
                    size: XY::new(0.25, 0.25),
                    feather: 0.08,
                    opacity: 0.9,
                    pixelation: 14.0,
                    darkness: 0.3,
                    fade_duration: 0.1,
                    keyframes: MaskKeyframes {
                        position: vec![
                            MaskVectorKeyframe {
                                time: start,
                                x: 0.3,
                                y: 0.3,
                            },
                            MaskVectorKeyframe {
                                time: end,
                                x: 0.7,
                                y: 0.7,
                            },
                        ],
                        size: vec![],
                        intensity: vec![MaskScalarKeyframe {
                            time: (start + end) * 0.5,
                            value: rng.f64_range(4.0, 24.0),
                        }],
                    },
                });
                let mut seg =
                    make_text_segment(start, end, format!("Glow {}", rng.range_usize(100)));
                seg.stroke_width = rng.f64_range(0.0, 4.0) as f32;
                seg.glow = rng.f64_range(0.0, 0.8) as f32;
                seg.gradient_color = rng.bool().then(|| "#00ffcc".to_string());
                seg.animation_in = if rng.bool() {
                    TextAnimation::SlideUp
                } else {
                    TextAnimation::Fade
                };
                seg.animation_out = TextAnimation::Fade;
                tl.text_segments.push(seg);
                "mask_keyframes_and_text_fx"
            }
            30 => {
                config.camera_picture = if rng.bool() {
                    Some("assets/overlay_a.png".to_string())
                } else {
                    None
                };
                let (start, end) = rand_window(rng);
                let tl = config.timeline.as_mut().unwrap();
                let mut cam = config.camera.clone();
                cam.size = rng.f64_range(20.0, 40.0) as f32;
                let mut cur = config.cursor.clone();
                cur.size = rng.range_usize(100) as u32 + 100;
                tl.style_segments = vec![StyleSegment {
                    start,
                    end,
                    overrides: StyleOverrides {
                        background: None,
                        camera: Some(cam),
                        cursor: Some(cur),
                        camera_only_padding: Some(rng.f64_range(0.0, 15.0)),
                    },
                    ..Default::default()
                }];
                "camera_picture_and_style_cam_cursor"
            }
            _ => {
                let tl = config.timeline.as_mut().unwrap();
                if tl.text_segments.len() > 2 {
                    tl.text_segments.truncate(1);
                }
                if tl.mask_segments.len() > 2 {
                    tl.mask_segments.truncate(1);
                }
                if tl.shape_segments.len() > 2 {
                    tl.shape_segments.truncate(1);
                }
                if tl.image_segments.len() > 2 {
                    tl.image_segments.truncate(1);
                }
                if tl.caption_segments.len() > 2 {
                    tl.caption_segments.truncate(1);
                }
                if tl.keyboard_segments.len() > 2 {
                    tl.keyboard_segments.truncate(1);
                }
                if tl.audio_segments.len() > 2 {
                    tl.audio_segments.truncate(1);
                }
                "prune_overlays"
            }
        }
    }

    #[tokio::test]
    async fn soundness_fuzz_equal_key_implies_bit_identical_nv12() {
        let edits: usize = std::env::var("CAP_CACHE_FUZZ_EDITS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(32);
        run_soundness_fuzz(XY::new(160, 120), edits, 0x00C0_FFEE_5EED_CAFE, "small").await;
    }

    #[cfg(target_os = "macos")]
    fn measure_ssim_psnr(
        distorted: &Path,
        reference: &Path,
        stats_dir: &Path,
        label: &str,
    ) -> (f64, f64, f64, f64) {
        let ssim_log = stats_dir.join(format!("{label}_ssim.log"));
        let psnr_log = stats_dir.join(format!("{label}_psnr.log"));
        let filter = format!(
            "[0:v][1:v]ssim=stats_file={};[0:v][1:v]psnr=stats_file={}",
            ssim_log.display(),
            psnr_log.display()
        );
        run_ffmpeg_ok(&[
            "-v",
            "error",
            "-i",
            distorted.to_str().unwrap(),
            "-i",
            reference.to_str().unwrap(),
            "-lavfi",
            &filter,
            "-f",
            "null",
            "-",
        ]);
        let mut ssim_vals = Vec::new();
        for line in fs::read_to_string(&ssim_log).unwrap().lines() {
            if let Some(part) = line.split("All:").nth(1)
                && let Some(num) = part.split_whitespace().next()
                && let Ok(v) = num.parse::<f64>()
            {
                ssim_vals.push(v);
            }
        }
        let mut psnr_vals = Vec::new();
        for line in fs::read_to_string(&psnr_log).unwrap().lines() {
            if let Some(part) = line.split("psnr_avg:").nth(1)
                && let Some(num) = part.split_whitespace().next()
                && let Ok(v) = num.parse::<f64>()
                && v.is_finite()
            {
                psnr_vals.push(v);
            }
        }
        assert!(!ssim_vals.is_empty() && !psnr_vals.is_empty());
        let ssim_mean = ssim_vals.iter().sum::<f64>() / ssim_vals.len() as f64;
        let ssim_min = ssim_vals.iter().copied().fold(f64::INFINITY, f64::min);
        let psnr_mean = psnr_vals.iter().sum::<f64>() / psnr_vals.len() as f64;
        let psnr_min = psnr_vals.iter().copied().fold(f64::INFINITY, f64::min);
        (ssim_mean, ssim_min, psnr_mean, psnr_min)
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn videotoolbox_stitched_ssim_and_psnr_match_fresh_against_lossless() {
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project.cap");
        create_two_clip_project(&project, 3, 15);
        let config = base_two_clip_config(3.0);
        let settings = Mp4ExportSettings {
            fps: 15,
            resolution_base: XY::new(320, 180),
            compression: ExportCompression::Maximum,
            custom_bpp: None,
            force_ffmpeg_decoder: true,
            optimize_filesize: false,
        };

        let render_base = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(true)
                .with_output_path(dir.path().join("dummy.mp4"))
                .build(),
        )
        .await
        .unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(Nv12RenderedFrame, u32)>(8);
        let raw_nv12_path = dir.path().join("lossless.nv12");
        let raw_writer_path = raw_nv12_path.clone();
        let writer = tokio::spawn(async move {
            let mut out = std::io::BufWriter::new(fs::File::create(&raw_writer_path).unwrap());
            let mut dims = (0u32, 0u32);
            while let Some((frame, _)) = rx.recv().await {
                dims = (frame.width, frame.height);
                let w = frame.width as usize;
                let h = frame.height as usize;
                if let Some(surface) = &frame.surface {
                    surface
                        .with_locked_planes(|y, ys, uv, uvs| {
                            for r in 0..h {
                                out.write_all(&y[r * ys..r * ys + w]).unwrap();
                            }
                            for r in 0..(h / 2) {
                                out.write_all(&uv[r * uvs..r * uvs + w]).unwrap();
                            }
                        })
                        .unwrap();
                } else {
                    let s = frame.y_stride as usize;
                    let data: &[u8] = &frame.data;
                    for r in 0..h {
                        out.write_all(&data[r * s..r * s + w]).unwrap();
                    }
                    for r in 0..(h / 2) {
                        out.write_all(&data[s * h + r * s..s * h + r * s + w])
                            .unwrap();
                    }
                }
            }
            out.flush().unwrap();
            dims
        });
        cap_rendering::render_video_to_channel_nv12(
            &render_base.render_constants,
            &config,
            tx,
            &render_base.recording_meta,
            &render_base.studio_meta,
            render_segments_from_media(&render_base.segments),
            settings.fps,
            settings.resolution_base,
            &render_base.recordings,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let (w, h) = writer.await.unwrap();
        let lossless_path = dir.path().join("lossless.mkv");
        let size_arg = format!("{w}x{h}");
        run_ffmpeg_ok(&[
            "-v",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "nv12",
            "-s",
            &size_arg,
            "-r",
            "15",
            "-color_range",
            "tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-i",
            raw_nv12_path.to_str().unwrap(),
            "-c:v",
            "ffv1",
            lossless_path.to_str().unwrap(),
        ]);

        let build = |out: PathBuf| {
            let project = project.clone();
            let config = config.clone();
            async move {
                Box::pin(
                    ExporterBase::builder(project)
                        .with_config(config)
                        .with_force_ffmpeg_decoder(true)
                        .with_output_path(out)
                        .build_for_mp4(Default::default()),
                )
                .await
                .unwrap()
            }
        };

        let fresh_path = Box::pin(
            settings.export_prepared(build(dir.path().join("vt_fresh.mp4")).await, |_| true),
        )
        .await
        .unwrap();

        let cache_dir = dir.path().join("vt_cache");
        let cache = SegmentCache::open(cache_dir.clone(), 128 * 1024 * 1024).unwrap();
        let opts = CachedExportOptions {
            cache,
            turbo: false,
        };
        Box::pin(settings.export_prepared_cached(
            build(dir.path().join("vt_seed.mp4")).await,
            opts.clone(),
            |_| true,
        ))
        .await
        .unwrap();

        let mut vsegs: Vec<PathBuf> = fs::read_dir(&cache_dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("vseg"))
            .collect();
        vsegs.sort();
        assert_eq!(vsegs.len(), 3);
        fs::remove_file(&vsegs[1]).unwrap();

        let stitched_path = Box::pin(settings.export_prepared_cached(
            build(dir.path().join("vt_stitched.mp4")).await,
            opts,
            |_| true,
        ))
        .await
        .unwrap();

        let (fresh_ssim_mean, fresh_ssim_min, fresh_psnr_mean, fresh_psnr_min) =
            measure_ssim_psnr(&fresh_path, &lossless_path, dir.path(), "vt_fresh");
        let (stitch_ssim_mean, stitch_ssim_min, stitch_psnr_mean, stitch_psnr_min) =
            measure_ssim_psnr(&stitched_path, &lossless_path, dir.path(), "vt_stitched");

        eprintln!(
            "VT QUALITY vs LOSSLESS: fresh(ssim_mean={fresh_ssim_mean:.6}, ssim_min={fresh_ssim_min:.6}, psnr_mean={fresh_psnr_mean:.3}dB, psnr_min={fresh_psnr_min:.3}dB) vs stitched(ssim_mean={stitch_ssim_mean:.6}, ssim_min={stitch_ssim_min:.6}, psnr_mean={stitch_psnr_mean:.3}dB, psnr_min={stitch_psnr_min:.3}dB)"
        );
        assert!(
            stitch_ssim_mean >= fresh_ssim_mean - 0.005,
            "stitched mean SSIM {stitch_ssim_mean} worse than fresh {fresh_ssim_mean}"
        );
        assert!(
            stitch_ssim_min >= fresh_ssim_min - 0.015,
            "stitched worst-frame SSIM {stitch_ssim_min} worse than fresh {fresh_ssim_min}"
        );
        assert!(
            stitch_psnr_mean >= fresh_psnr_mean - 0.5,
            "stitched mean PSNR {stitch_psnr_mean} worse than fresh {fresh_psnr_mean}"
        );
        assert!(
            stitch_psnr_min >= fresh_psnr_min - 1.5,
            "stitched worst-frame PSNR {stitch_psnr_min} worse than fresh {fresh_psnr_min}"
        );
    }

    #[tokio::test]
    async fn build_identity_changes_all_video_and_audio_keys() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project.cap");
        create_two_clip_project(&project, 3, 10);
        let config = base_two_clip_config(3.0);
        let settings = Mp4ExportSettings {
            fps: 10,
            resolution_base: XY::new(160, 120),
            compression: ExportCompression::Web,
            custom_bpp: None,
            force_ffmpeg_decoder: true,
            optimize_filesize: false,
        };
        let base = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(true)
                .with_output_path(dir.path().join("out.mp4"))
                .build(),
        )
        .await
        .unwrap();

        let bin_a = dir.path().join("cap-build-a");
        let bin_b = dir.path().join("cap-build-b");
        fs::write(&bin_a, b"cap binary v1 contents").unwrap();
        fs::write(&bin_b, b"cap binary v2 contents with shader update").unwrap();
        let id_a = BuildIdentity::from_path(&bin_a).expect("build id A");
        let id_b = BuildIdentity::from_path(&bin_b).expect("build id B");
        assert!(BuildIdentity::from_path(&dir.path().join("missing-bin")).is_none());
        assert!(BuildIdentity::from_path(dir.path()).is_none());

        let clips: Vec<SegmentKeyClipInput<'_>> = base
            .segments
            .iter()
            .enumerate()
            .map(|(index, segment)| {
                let (sw, sh) = segment.decoders.screen_video_dimensions();
                let camera_size = segment
                    .decoders
                    .camera_video_dimensions()
                    .map(|(w, h)| XY::new(w, h))
                    .or_else(|| {
                        base.recordings
                            .segments
                            .get(index)
                            .and_then(|s| s.camera.as_ref())
                            .map(|c| XY::new(c.width, c.height))
                    });
                SegmentKeyClipInput {
                    cursor: &segment.cursor,
                    hover_changes: &segment.hover_changes,
                    screen_size: XY::new(sw, sh),
                    camera_size,
                }
            })
            .collect();
        let repairs: Vec<cap_editor::SegmentAudioTimingRepair> = base
            .segments
            .iter()
            .map(|s| s.audio_timing_repair)
            .collect();
        let inputs = KeyInputs {
            options: base.render_constants.options,
            is_software_adapter: base.render_constants.is_software_adapter,
            force_ffmpeg_decoder: settings.force_ffmpeg_decoder || base.force_ffmpeg_decoder,
            recording_meta: &base.recording_meta,
            studio_meta: &base.studio_meta,
            recordings: &base.recordings,
            project: &config,
            clips: &clips,
            audio_timing_repairs: &repairs,
            audio_levels: base.render_constants.audio_levels(),
            has_recording_audio: true,
            has_music: false,
            has_input_sounds: false,
        };

        let plan_a =
            build_export_cache_plan_with_build_identity(settings, &inputs, true, Some(&id_a))
                .unwrap()
                .expect("plan A");
        let plan_b =
            build_export_cache_plan_with_build_identity(settings, &inputs, true, Some(&id_b))
                .unwrap()
                .expect("plan B");

        assert!(!plan_a.segments.is_empty());
        assert_eq!(plan_a.segments.len(), plan_b.segments.len());
        for (i, (seg_a, seg_b)) in plan_a.segments.iter().zip(&plan_b.segments).enumerate() {
            assert_ne!(
                seg_a.key, seg_b.key,
                "segment {i} key must differ across build identities"
            );
        }
        assert_ne!(
            plan_a.audio_key, plan_b.audio_key,
            "audio key must differ across build identities"
        );

        let missing =
            build_export_cache_plan_with_build_identity(settings, &inputs, true, None).unwrap();
        assert!(
            missing.is_none(),
            "missing build identity must be Unsupported"
        );
    }

    #[tokio::test]
    async fn force_ffmpeg_decoder_changes_all_video_keys() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project.cap");
        create_two_clip_project(&project, 3, 10);
        let config = base_two_clip_config(3.0);
        let settings_hw = Mp4ExportSettings {
            fps: 10,
            resolution_base: XY::new(160, 120),
            compression: ExportCompression::Web,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: false,
        };
        let settings_ffmpeg = Mp4ExportSettings {
            force_ffmpeg_decoder: true,
            ..settings_hw
        };
        let base_hw = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(false)
                .with_output_path(dir.path().join("out_hw.mp4"))
                .build(),
        )
        .await
        .unwrap();
        let base_ffmpeg = Box::pin(
            ExporterBase::builder(project)
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(true)
                .with_output_path(dir.path().join("out_ff.mp4"))
                .build(),
        )
        .await
        .unwrap();

        let plan_hw = plan_for_config(&base_hw, &config, settings_hw);
        let plan_settings_ff = plan_for_config(&base_hw, &config, settings_ffmpeg);
        let plan_builder_ff = plan_for_config(&base_ffmpeg, &config, settings_hw);

        assert!(!plan_hw.segments.is_empty());
        assert_eq!(plan_hw.segments.len(), plan_settings_ff.segments.len());
        assert_eq!(plan_hw.segments.len(), plan_builder_ff.segments.len());
        for (i, ((hw, sff), bff)) in plan_hw
            .segments
            .iter()
            .zip(&plan_settings_ff.segments)
            .zip(&plan_builder_ff.segments)
            .enumerate()
        {
            assert_ne!(
                hw.key, sff.key,
                "segment {i} key must differ when settings.force_ffmpeg_decoder changes"
            );
            assert_eq!(
                sff.key, bff.key,
                "segment {i} key must match when force_ffmpeg_decoder is set via settings or builder"
            );
        }
    }

    #[tokio::test]
    async fn non_regular_and_unreadable_media_files_return_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project.cap");
        create_two_clip_project(&project, 3, 10);
        let config = base_two_clip_config(3.0);
        let settings = Mp4ExportSettings {
            fps: 10,
            resolution_base: XY::new(160, 120),
            compression: ExportCompression::Web,
            custom_bpp: None,
            force_ffmpeg_decoder: true,
            optimize_filesize: false,
        };
        let base = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(true)
                .with_output_path(dir.path().join("out.mp4"))
                .build(),
        )
        .await
        .unwrap();

        let make_plan = |studio_meta: &StudioRecordingMeta| {
            let clips: Vec<SegmentKeyClipInput<'_>> = base
                .segments
                .iter()
                .enumerate()
                .map(|(index, segment)| {
                    let (sw, sh) = segment.decoders.screen_video_dimensions();
                    let camera_size = segment
                        .decoders
                        .camera_video_dimensions()
                        .map(|(w, h)| XY::new(w, h))
                        .or_else(|| {
                            base.recordings
                                .segments
                                .get(index)
                                .and_then(|s| s.camera.as_ref())
                                .map(|c| XY::new(c.width, c.height))
                        });
                    SegmentKeyClipInput {
                        cursor: &segment.cursor,
                        hover_changes: &segment.hover_changes,
                        screen_size: XY::new(sw, sh),
                        camera_size,
                    }
                })
                .collect();
            let repairs: Vec<cap_editor::SegmentAudioTimingRepair> = base
                .segments
                .iter()
                .map(|s| s.audio_timing_repair)
                .collect();
            let inputs = KeyInputs {
                options: base.render_constants.options,
                is_software_adapter: base.render_constants.is_software_adapter,
                force_ffmpeg_decoder: true,
                recording_meta: &base.recording_meta,
                studio_meta,
                recordings: &base.recordings,
                project: &config,
                clips: &clips,
                audio_timing_repairs: &repairs,
                audio_levels: base.render_constants.audio_levels(),
                has_recording_audio: true,
                has_music: false,
                has_input_sounds: false,
            };
            build_export_cache_plan(settings, &inputs, true).unwrap()
        };

        assert!(make_plan(&base.studio_meta).is_some());

        let fake_dir = project.join("not-a-file-dir");
        fs::create_dir_all(&fake_dir).unwrap();
        let fake_rel = "not-a-file-dir";

        for field in ["display", "camera", "cursor", "mic"] {
            let mut mutated = base.studio_meta.clone();
            if let StudioRecordingMeta::MultipleSegments { inner } = &mut mutated {
                match field {
                    "display" => inner.segments[0].display.path = fake_rel.into(),
                    "camera" => {
                        inner.segments[0].camera.as_mut().unwrap().path = fake_rel.into();
                    }
                    "cursor" => inner.segments[0].cursor = Some(fake_rel.into()),
                    "mic" => {
                        inner.segments[0].mic = Some(
                            serde_json::from_value(serde_json::json!({ "path": fake_rel }))
                                .unwrap(),
                        );
                    }
                    _ => unreachable!(),
                }
            }
            assert!(
                make_plan(&mutated).is_none(),
                "directory at {field} path must return Unsupported"
            );
        }

        let mut missing_optional = base.studio_meta.clone();
        if let StudioRecordingMeta::MultipleSegments { inner } = &mut missing_optional {
            inner.segments[0].cursor = Some("does-not-exist-cursor.json".into());
        }
        assert!(
            make_plan(&missing_optional).is_some(),
            "missing optional cursor file may remain hashed as absent"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let unreadable = project.join("unreadable-cursor.json");
            fs::write(&unreadable, b"{}").unwrap();
            fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
            let can_still_open = fs::File::open(&unreadable).is_ok();
            if !can_still_open {
                assert_eq!(
                    FileIdentity::read_file(&unreadable),
                    FileIdentityOutcome::Unsupported
                );
                let mut mutated = base.studio_meta.clone();
                if let StudioRecordingMeta::MultipleSegments { inner } = &mut mutated {
                    inner.segments[0].cursor = Some("unreadable-cursor.json".into());
                }
                assert!(
                    make_plan(&mutated).is_none(),
                    "unreadable file must return Unsupported instead of hashing zeros"
                );
            }
            fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644)).unwrap();
        }
    }

    fn hash_export_frame(frame: &ExportFrame) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&frame.width.to_le_bytes());
        hasher.update(&frame.height.to_le_bytes());
        let width = frame.width as usize;
        let height = frame.height as usize;
        match &frame.payload {
            ExportFramePayload::Cpu(bytes) => {
                let stride = frame.y_stride as usize;
                for row in 0..height {
                    let start = row * stride;
                    hasher.update(&bytes[start..start + width]);
                }
                let uv_offset = stride * height;
                for row in 0..(height / 2) {
                    let start = uv_offset + row * stride;
                    hasher.update(&bytes[start..start + width]);
                }
                *hasher.finalize().as_bytes()
            }
            #[cfg(target_os = "macos")]
            ExportFramePayload::Surface(surface) => surface
                .with_locked_planes(|y_plane, y_stride, uv_plane, uv_stride| {
                    for row in 0..height {
                        let start = row * y_stride;
                        hasher.update(&y_plane[start..start + width]);
                    }
                    for row in 0..(height / 2) {
                        let start = row * uv_stride;
                        hasher.update(&uv_plane[start..start + width]);
                    }
                    *hasher.finalize().as_bytes()
                })
                .expect("lock export NV12 surface planes"),
        }
    }

    async fn render_export_channel_hashes(
        base: &ExporterBase,
        config: &ProjectConfiguration,
        settings: Mp4ExportSettings,
        window: Option<cap_rendering::FrameWindows>,
        preroll: u32,
    ) -> Vec<[u8; 32]> {
        let (frame_tx, frame_rx) = mpsc::sync_channel::<ExportFrame>(4);
        let consumer = tokio::task::spawn_blocking(move || {
            let mut hashes = Vec::new();
            for frame in frame_rx {
                let Some(local_idx) = frame.frame_number.checked_sub(preroll) else {
                    continue;
                };
                let idx = local_idx as usize;
                if hashes.len() <= idx {
                    hashes.resize(idx + 1, [0u8; 32]);
                }
                hashes[idx] = hash_export_frame(&frame);
            }
            hashes
        });
        Box::pin(export_render_to_channel(
            &base.render_constants,
            config,
            frame_tx,
            &base.recording_meta,
            &base.studio_meta,
            render_segments_from_media(&base.segments),
            settings.fps,
            settings.resolution_base,
            &base.recordings,
            window,
            None,
            None,
            |_| true,
            None,
        ))
        .await
        .unwrap();
        consumer.await.unwrap()
    }

    async fn run_soundness_fuzz(resolution_base: XY<u32>, edits: usize, seed: u64, label: &str) {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project.cap");
        create_two_clip_project(&project, 3, 10);
        let mut config = base_two_clip_config(3.0);
        let settings = Mp4ExportSettings {
            fps: 10,
            resolution_base,
            compression: ExportCompression::Web,
            custom_bpp: None,
            force_ffmpeg_decoder: true,
            optimize_filesize: false,
        };
        let base = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(true)
                .with_output_path(dir.path().join("out.mp4"))
                .build(),
        )
        .await
        .unwrap();

        type SeenEntry = (usize, String, ProjectConfiguration, Vec<[u8; 32]>);
        let mut seen: HashMap<CacheKey, SeenEntry> = HashMap::new();
        let mut rng = XorShift64::new(seed);
        let mut total_segments_checked = 0usize;
        let mut equal_key_verifications = 0usize;

        let check_state = |config: &ProjectConfiguration,
                           plan: &ExportCachePlan,
                           frame_hashes: &[[u8; 32]],
                           seen: &mut HashMap<CacheKey, SeenEntry>,
                           total_segments_checked: &mut usize,
                           equal_key_verifications: &mut usize,
                           edit_idx: usize,
                           edit_name: &str| {
            for (seg_idx, seg) in plan.segments.iter().enumerate() {
                *total_segments_checked += 1;
                let end = (seg.end_frame as usize).min(frame_hashes.len());
                let start = (seg.start_frame as usize).min(end);
                let seg_hashes = frame_hashes[start..end].to_vec();
                if let Some((prev_edit, prev_name, prev_cfg, prev_hashes)) = seen.get(&seg.key) {
                    *equal_key_verifications += 1;
                    if prev_hashes != &seg_hashes {
                        let diff_frames: Vec<usize> = prev_hashes
                            .iter()
                            .zip(&seg_hashes)
                            .enumerate()
                            .filter_map(|(i, (a, b))| (a != b).then_some(start + i))
                            .collect();
                        return Some((
                            edit_idx,
                            edit_name.to_string(),
                            *prev_edit,
                            prev_name.clone(),
                            seg_idx,
                            seg.start_frame,
                            seg.end_frame,
                            diff_frames,
                            prev_cfg.clone(),
                            config.clone(),
                        ));
                    }
                } else {
                    seen.insert(
                        seg.key,
                        (edit_idx, edit_name.to_string(), config.clone(), seg_hashes),
                    );
                }
            }
            None
        };

        let init_plan = plan_for_config(&base, &config, settings);
        let init_hashes = Box::pin(render_all_nv12_hashes(&base, &config, settings)).await;
        assert!(
            check_state(
                &config,
                &init_plan,
                &init_hashes,
                &mut seen,
                &mut total_segments_checked,
                &mut equal_key_verifications,
                0,
                "initial",
            )
            .is_none()
        );

        let mut prev_config = config.clone();
        for edit_idx in 1..=edits {
            if edit_idx % 9 == 0 {
                config = prev_config.clone();
                let plan = plan_for_config(&base, &config, settings);
                let hashes = Box::pin(render_all_nv12_hashes(&base, &config, settings)).await;
                if let Some(m) = check_state(
                    &config,
                    &plan,
                    &hashes,
                    &mut seen,
                    &mut total_segments_checked,
                    &mut equal_key_verifications,
                    edit_idx,
                    "revert",
                ) {
                    panic!(
                        "SOUNDNESS MISMATCH ({label}) at edit {} ({}) vs edit {} ({}): seg {} [{}..{}) diff_frames={:?}",
                        m.0, m.1, m.2, m.3, m.4, m.5, m.6, m.7
                    );
                }
                continue;
            }
            prev_config = config.clone();
            let category = if edit_idx <= 32 {
                edit_idx - 1
            } else {
                rng.range_usize(32)
            };
            let edit_name = apply_random_edit(&mut config, &project, &mut rng, category);
            let plan = plan_for_config(&base, &config, settings);
            let hashes = Box::pin(render_all_nv12_hashes(&base, &config, settings)).await;
            if let Some(m) = check_state(
                &config,
                &plan,
                &hashes,
                &mut seen,
                &mut total_segments_checked,
                &mut equal_key_verifications,
                edit_idx,
                edit_name,
            ) {
                panic!(
                    "SOUNDNESS MISMATCH ({label}) at edit {} ({}) vs edit {} ({}): seg {} [{}..{}) diff_frames={:?}\nprev_cfg={:?}\ncurr_cfg={:?}",
                    m.0, m.1, m.2, m.3, m.4, m.5, m.6, m.7, m.8, m.9
                );
            }
        }

        eprintln!(
            "FUZZ RESULT ({label} {}x{}): edits={edits}, segments_checked={total_segments_checked}, equal_key_verifications={equal_key_verifications}, unique_keys={}, mismatches=0",
            resolution_base.x,
            resolution_base.y,
            seen.len()
        );
        assert!(
            equal_key_verifications > 0,
            "fuzz test must exercise equal-key verifications"
        );
    }

    #[tokio::test]
    async fn soundness_fuzz_720p_equal_key_implies_bit_identical_nv12() {
        let edits: usize = std::env::var("CAP_CACHE_FUZZ_720P_EDITS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(6);
        run_soundness_fuzz(XY::new(1280, 720), edits, 0x0072_0BAD_F00D_1234, "720p").await;
    }

    #[tokio::test]
    async fn middle_start_missing_run_matches_full_render_bit_for_bit() {
        let count: usize = std::env::var("CAP_CACHE_MIDDLE_START_CONFIGS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(8);

        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project.cap");
        create_two_clip_project(&project, 3, 10);
        let settings = Mp4ExportSettings {
            fps: 10,
            resolution_base: XY::new(320, 240),
            compression: ExportCompression::Web,
            custom_bpp: None,
            force_ffmpeg_decoder: true,
            optimize_filesize: false,
        };
        let base_cfg = base_two_clip_config(3.0);
        let base = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(base_cfg.clone())
                .with_force_ffmpeg_decoder(true)
                .with_output_path(dir.path().join("out.mp4"))
                .build(),
        )
        .await
        .unwrap();

        let mut rng = XorShift64::new(0x004D_1DD1_E57A_7001);
        let mut total_frames_verified = 0usize;

        for idx in 0..count {
            let mut config = base_two_clip_config(3.0);
            let label: String = match idx {
                0 => {
                    config.screen_motion_blur = 0.85;
                    config.cursor.motion_blur = 0.85;
                    config.timeline.as_mut().unwrap().zoom_segments = vec![make_zoom_segment(
                        1.4,
                        3.8,
                        2.2,
                        ZoomMode::Manual { x: 0.65, y: 0.35 },
                    )];
                    "motion_blur_and_zoom".to_string()
                }
                1 => {
                    config.camera.background_blur.mode = cap_project::BackgroundBlurMode::Heavy;
                    config.camera.hide = false;
                    "camera_blur_heavy".to_string()
                }
                2 => {
                    config.camera.background_blur.mode = cap_project::BackgroundBlurMode::Remove;
                    config.camera.hide = false;
                    "camera_blur_remove".to_string()
                }
                3 => {
                    config.background.source = BackgroundSource::Gradient {
                        from: [20, 40, 220],
                        to: [240, 80, 140],
                        angle: 60,
                        noise_intensity: Some(35.0),
                        noise_scale: Some(2.0),
                        animated: Some(true),
                        animation_speed: Some(1.5),
                    };
                    "animated_gradient_noise".to_string()
                }
                4 => {
                    config.captions = Some(cap_project::CaptionsData {
                        segments: Vec::new(),
                        settings: CaptionSettings {
                            enabled: true,
                            active_word_highlight: true,
                            fade_duration: 0.25,
                            ..CaptionSettings::default()
                        },
                        source_timed: false,
                    });
                    config.timeline.as_mut().unwrap().caption_segments =
                        vec![CaptionTrackSegment {
                            id: "cap-mid".to_string(),
                            start: 1.5,
                            end: 4.2,
                            text: "Middle start caption parity check".to_string(),
                            words: vec![
                                CaptionWord {
                                    text: "Middle".to_string(),
                                    start: 1.5,
                                    end: 2.2,
                                },
                                CaptionWord {
                                    text: "start".to_string(),
                                    start: 2.2,
                                    end: 2.9,
                                },
                                CaptionWord {
                                    text: "caption".to_string(),
                                    start: 2.9,
                                    end: 3.5,
                                },
                                CaptionWord {
                                    text: "parity".to_string(),
                                    start: 3.5,
                                    end: 4.2,
                                },
                            ],
                            fade_duration_override: None,
                            linger_duration_override: None,
                            position_override: None,
                            color_override: None,
                            background_color_override: None,
                            font_size_override: None,
                        }];
                    "captions_word_highlight".to_string()
                }
                5 => {
                    config.keyboard = Some(KeyboardData {
                        settings: KeyboardSettings {
                            enabled: true,
                            fade_duration: 0.2,
                            ..KeyboardSettings::default()
                        },
                    });
                    config.timeline.as_mut().unwrap().keyboard_segments = vec![
                        KeyboardTrackSegment {
                            id: "kb-1".to_string(),
                            start: 1.6,
                            end: 2.4,
                            display_text: "⌘C".to_string(),
                            keys: vec![KeyPressDisplay {
                                key: "C".to_string(),
                                time_offset: 0.0,
                            }],
                            fade_duration_override: None,
                            position_override: None,
                            color_override: None,
                            background_color_override: None,
                            font_size_override: None,
                            uppercase_override: None,
                        },
                        KeyboardTrackSegment {
                            id: "kb-2".to_string(),
                            start: 2.35,
                            end: 3.4,
                            display_text: "⌘V".to_string(),
                            keys: vec![KeyPressDisplay {
                                key: "V".to_string(),
                                time_offset: 0.0,
                            }],
                            fade_duration_override: None,
                            position_override: None,
                            color_override: None,
                            background_color_override: None,
                            font_size_override: None,
                            uppercase_override: None,
                        },
                    ];
                    "keyboard_handoff".to_string()
                }
                6 => {
                    config.timeline.as_mut().unwrap().transitions = vec![ClipTransition {
                        segment_index: 1,
                        kind: ClipTransitionType::PushLeft,
                        duration: 0.8,
                    }];
                    "clip_transition_push".to_string()
                }
                7 => {
                    config.screen_motion_blur = 0.7;
                    config.cursor.motion_blur = 0.7;
                    config.camera.background_blur.mode = cap_project::BackgroundBlurMode::Light;
                    config.background.source = BackgroundSource::Gradient {
                        from: [15, 180, 120],
                        to: [120, 40, 220],
                        angle: 135,
                        noise_intensity: Some(20.0),
                        noise_scale: Some(1.5),
                        animated: Some(true),
                        animation_speed: Some(1.0),
                    };
                    config.timeline.as_mut().unwrap().transitions = vec![ClipTransition {
                        segment_index: 1,
                        kind: ClipTransitionType::CrossFade,
                        duration: 0.6,
                    }];
                    config.timeline.as_mut().unwrap().zoom_segments =
                        vec![make_zoom_segment(1.5, 3.5, 1.8, ZoomMode::Auto)];
                    "combined_all_stateful".to_string()
                }
                8 => {
                    config.background.source = BackgroundSource::AnimatedGradient {
                        config: cap_project::AnimatedGradientConfig::default(),
                    };
                    "animated_gradient_shader".to_string()
                }
                _ => {
                    let mut names = Vec::new();
                    for _ in 0..4 {
                        let cat = rng.range_usize(32);
                        let n = apply_random_edit(&mut config, &project, &mut rng, cat);
                        names.push(n);
                    }
                    if idx % 3 == 0 {
                        config.screen_motion_blur = 0.6;
                        config.cursor.motion_blur = 0.6;
                    }
                    if idx % 4 == 0 {
                        config.camera.background_blur.mode = cap_project::BackgroundBlurMode::Light;
                    }
                    if idx % 5 == 0
                        && config
                            .timeline
                            .as_ref()
                            .is_some_and(|t| t.segments.len() >= 2)
                    {
                        config.timeline.as_mut().unwrap().transitions = vec![ClipTransition {
                            segment_index: 1,
                            kind: match idx % 4 {
                                0 => ClipTransitionType::CrossFade,
                                1 => ClipTransitionType::WipeLeft,
                                2 => ClipTransitionType::Zoom,
                                _ => ClipTransitionType::FadeThroughBlack,
                            },
                            duration: 0.6,
                        }];
                    }
                    format!("rand_{idx}_{}", names.join("+"))
                }
            };

            let plan = plan_for_config(&base, &config, settings);
            assert!(
                plan.segments.len() >= 2,
                "config {idx} ({label}) produced <2 segments"
            );
            let seg_idx = (plan.segments.len() / 2).max(1);
            let seg = &plan.segments[seg_idx];
            let (window, preroll) =
                missing_run_window_and_preroll(&plan, seg_idx..(seg_idx + 1), settings.fps);

            let full_hashes = Box::pin(render_export_channel_hashes(
                &base, &config, settings, None, 0,
            ))
            .await;
            let middle_hashes = Box::pin(render_export_channel_hashes(
                &base,
                &config,
                settings,
                Some(window),
                preroll,
            ))
            .await;

            let expected_len = seg.frame_count() as usize;
            assert_eq!(
                middle_hashes.len(),
                expected_len,
                "config {idx} ({label}): middle run frame count mismatch"
            );
            let start = seg.start_frame as usize;
            let end = seg.end_frame as usize;
            let diff_frames: Vec<usize> = middle_hashes
                .iter()
                .zip(&full_hashes[start..end])
                .enumerate()
                .filter_map(|(i, (m, f))| (m != f).then_some(start + i))
                .collect();
            assert!(
                diff_frames.is_empty(),
                "MIDDLE-START MISMATCH on config {idx} ({label}), seg {seg_idx} [{start}..{end}), preroll={preroll}, has_camera_blur={}: diff_frames={diff_frames:?}",
                seg.has_camera_blur
            );
            total_frames_verified += expected_len;
        }

        eprintln!(
            "MIDDLE-START RESULT: configs={count}, middle_frames_verified={total_frames_verified}, mismatches=0"
        );
    }
}
