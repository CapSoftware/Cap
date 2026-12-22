use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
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

#[derive(Clone, Debug)]
struct FileIdentity {
    exists: bool,
    is_file: bool,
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
    fn read(path: &Path) -> Self {
        let Ok(meta) = fs::metadata(path) else {
            return Self {
                exists: false,
                is_file: false,
                len: 0,
                mtime_secs: 0,
                mtime_nanos: 0,
                #[cfg(unix)]
                dev: 0,
                #[cfg(unix)]
                ino: 0,
                #[cfg(unix)]
                ctime_secs: 0,
                #[cfg(unix)]
                ctime_nanos: 0,
                sample_hash: [0u8; 32],
            };
        };
        let is_file = meta.is_file();
        let len = meta.len();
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

        #[cfg(unix)]
        let (dev, ino, ctime_secs, ctime_nanos) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
        };

        let sample_hash = if is_file && len > 0 {
            sample_file_hash(path, len)
        } else {
            [0u8; 32]
        };

        Self {
            exists: true,
            is_file,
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
        }
    }

    fn hash_into(&self, hasher: &mut Sha256, path: &Path) {
        let path_str = path.to_string_lossy();
        hasher.update((path_str.len() as u64).to_le_bytes());
        hasher.update(path_str.as_bytes());
        hasher.update([u8::from(self.exists), u8::from(self.is_file)]);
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

fn sample_file_hash(path: &Path, len: u64) -> [u8; 32] {
    const CHUNK: usize = 4096;
    let Ok(mut file) = fs::File::open(path) else {
        return [0u8; 32];
    };
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; CHUNK];
    let offsets = if len <= (CHUNK as u64) * 3 {
        vec![0u64]
    } else {
        vec![0u64, len / 2, len.saturating_sub(CHUNK as u64)]
    };
    if offsets.len() == 1 {
        let mut remaining = len as usize;
        while remaining > 0 {
            let to_read = remaining.min(CHUNK);
            match file.read(&mut buf[..to_read]) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    hasher.update(&buf[..n]);
                    remaining -= n;
                }
            }
        }
    } else {
        for offset in offsets {
            if file.seek(SeekFrom::Start(offset)).is_ok()
                && let Ok(n) = file.read(&mut buf)
            {
                hasher.update(offset.to_le_bytes().as_slice());
                hasher.update(&buf[..n]);
            }
        }
    }
    *hasher.finalize().as_bytes()
}

struct FileIdentityCache {
    entries: HashMap<PathBuf, FileIdentity>,
}

impl FileIdentityCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    fn hash_path(&mut self, hasher: &mut Sha256, path: &Path) {
        let id = self
            .entries
            .entry(path.to_path_buf())
            .or_insert_with(|| FileIdentity::read(path));
        id.hash_into(hasher, path);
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
    let global_prefix = build_global_video_prefix(
        settings,
        encoder_mode,
        output_size,
        gop,
        inputs,
        &mut id_cache,
    )?;

    let font_dirs_hash = evaluated
        .iter()
        .any(|s| s.uses_fonts)
        .then(hash_system_font_dirs);

    let segments = evaluated
        .into_iter()
        .map(|eval| {
            let key = finalize_video_segment_key(
                &global_prefix,
                &eval,
                inputs.recording_meta,
                inputs.studio_meta,
                inputs.project,
                font_dirs_hash,
                &mut id_cache,
            );
            SegmentPlanEntry {
                start_frame: eval.start_frame,
                end_frame: eval.end_frame,
                key,
                has_camera_blur: eval.has_camera_blur,
            }
        })
        .collect();

    let has_audio = encode_audio_for_export(
        false,
        inputs.has_recording_audio,
        inputs.has_music,
        inputs.has_input_sounds,
    );
    let audio_key = build_audio_key(settings, total_frames, has_audio, inputs, &mut id_cache)?;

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
    inputs: &KeyInputs<'_>,
    id_cache: &mut FileIdentityCache,
) -> Result<Sha256, String> {
    let mut hasher = Sha256::new();
    hasher.update(b"cap-export-video-seg-key");
    hasher.update(VIDEO_KEY_FORMAT_VERSION.to_le_bytes());
    hash_str(&mut hasher, env!("CARGO_PKG_NAME"));
    hash_str(&mut hasher, env!("CARGO_PKG_VERSION"));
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
                    id_cache.hash_path(&mut hasher, &path);
                }
            }
            cap_project::Cursors::Old(cursors) => {
                let ordered: BTreeMap<&String, &String> = cursors.iter().collect();
                hasher.update([2u8]);
                hasher.update((ordered.len() as u64).to_le_bytes());
                for (id, rel_path) in ordered {
                    hash_str(&mut hasher, id);
                    let path = inputs.recording_meta.project_path.join(rel_path);
                    id_cache.hash_path(&mut hasher, &path);
                }
            }
        }
    }

    Ok(hasher)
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
) -> CacheKey {
    let mut hasher = global_prefix.clone();
    hasher.update(eval.frame_inputs_hash);

    let include_audio_files =
        studio_meta.is_audio_only() && project.audio_visuals.as_ref().is_some_and(|v| v.enabled);

    hasher.update((eval.referenced_clips.len() as u64).to_le_bytes());
    for &clip_index in &eval.referenced_clips {
        hasher.update((clip_index as u32).to_le_bytes());
        match studio_meta {
            StudioRecordingMeta::SingleSegment { segment } if clip_index == 0 => {
                id_cache.hash_path(&mut hasher, &recording_meta.path(&segment.display.path));
                if let Some(camera) = &segment.camera {
                    id_cache.hash_path(&mut hasher, &recording_meta.path(&camera.path));
                }
                if let Some(cursor) = &segment.cursor {
                    id_cache.hash_path(&mut hasher, &recording_meta.path(cursor));
                }
                if include_audio_files && let Some(audio) = &segment.audio {
                    id_cache.hash_path(&mut hasher, &recording_meta.path(&audio.path));
                }
            }
            StudioRecordingMeta::MultipleSegments { inner } => {
                if let Some(segment) = inner.segments.get(clip_index) {
                    id_cache.hash_path(&mut hasher, &recording_meta.path(&segment.display.path));
                    if let Some(camera) = &segment.camera {
                        id_cache.hash_path(&mut hasher, &recording_meta.path(&camera.path));
                    }
                    if let Some(cursor) = &segment.cursor {
                        id_cache.hash_path(&mut hasher, &recording_meta.path(cursor));
                    }
                    if include_audio_files {
                        if let Some(mic) = &segment.mic {
                            id_cache.hash_path(&mut hasher, &recording_meta.path(&mic.path));
                        }
                        if let Some(sys) = segment.usable_system_audio() {
                            id_cache.hash_path(&mut hasher, &recording_meta.path(&sys.path));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    hasher.update((eval.referenced_assets.len() as u64).to_le_bytes());
    for asset in &eval.referenced_assets {
        id_cache.hash_path(&mut hasher, asset);
    }

    if eval.uses_fonts
        && let Some(digest) = font_dirs_hash
    {
        hasher.update([1u8]);
        hasher.update(digest);
    } else {
        hasher.update([0u8]);
    }

    hasher.finalize().into()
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
        let id = FileIdentity::read(&dir);
        id.hash_into(&mut hasher, &dir);
    }
    hasher.finalize().into()
}

fn build_audio_key(
    settings: Mp4ExportSettings,
    total_frames: u32,
    has_audio: bool,
    inputs: &KeyInputs<'_>,
    id_cache: &mut FileIdentityCache,
) -> Result<CacheKey, String> {
    let mut hasher = Sha256::new();
    hasher.update(b"cap-export-audio-key");
    hasher.update(AUDIO_KEY_FORMAT_VERSION.to_le_bytes());
    hash_str(&mut hasher, env!("CARGO_PKG_NAME"));
    hash_str(&mut hasher, env!("CARGO_PKG_VERSION"));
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
            let mode = serde_json::to_value(&seg.speed_audio_mode).map_err(|e| e.to_string())?;
            hash_json_value(&mut hasher, &mode);
            match seg.volume {
                Some(v) => {
                    hasher.update([1u8]);
                    hasher.update(v.to_bits().to_le_bytes());
                }
                None => hasher.update([0u8]),
            }
            let eq = serde_json::to_value(&seg.voice_eq).map_err(|e| e.to_string())?;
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
            id_cache.hash_path(&mut hasher, &resolved);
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
                id_cache.hash_path(&mut hasher, &inputs.recording_meta.path(&audio.path));
            }
            if clicks_on && let Some(cursor) = &segment.cursor {
                id_cache.hash_path(&mut hasher, &inputs.recording_meta.path(cursor));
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
                    id_cache.hash_path(&mut hasher, &inputs.recording_meta.path(&mic.path));
                } else {
                    hasher.update([0u8]);
                }
                if let Some(sys) = segment.usable_system_audio() {
                    hasher.update([1u8]);
                    let meta = serde_json::to_value(sys).map_err(|e| e.to_string())?;
                    hash_json_value(&mut hasher, &meta);
                    id_cache.hash_path(&mut hasher, &inputs.recording_meta.path(&sys.path));
                } else {
                    hasher.update([0u8]);
                }
                if clicks_on && let Some(cursor) = &segment.cursor {
                    id_cache.hash_path(&mut hasher, &inputs.recording_meta.path(cursor));
                }
                if keys_on {
                    if let Some(kb) = &segment.keyboard {
                        id_cache.hash_path(&mut hasher, &inputs.recording_meta.path(kb));
                    }
                    if let Some(latest) = segment.latest_start_time() {
                        hasher.update(latest.to_bits().to_le_bytes());
                    }
                }
            }
        }
    }

    Ok(hasher.finalize().into())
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

fn check_parameter_sets_match(
    metas: &[Option<VerifiedVideoMeta>],
) -> Result<Option<(Vec<u8>, Vec<u8>)>, Vec<usize>> {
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

    for (seg_idx, (seg_plan, preloaded)) in input
        .plan
        .segments
        .iter()
        .zip(input.loaded_segments.into_iter())
        .enumerate()
    {
        if is_cancelled(&input.stop, input.user_cancellation.as_ref()) {
            return Err(CachedExportError::Cancelled);
        }
        let segment = match preloaded {
            Some(seg) => seg,
            None => input
                .cache
                .get_video_segment(&seg_plan.key, seg_plan.frame_count())
                .ok_or_else(|| {
                    CachedExportError::Fallback(format!(
                        "Cached segment {seg_idx} disappeared during stitch"
                    ))
                })?,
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
            let next_pts = ffmpeg::Rescale::rescale(&(global_i64 + 1), video_in_tb, video_out_tb);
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
    let (tx, rx) = mpsc::sync_channel::<(CacheKey, CachedVideoSegment)>(4);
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
    stop: Arc<AtomicBool>,
    user_cancellation: Option<Arc<AtomicBool>>,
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
        stop,
        user_cancellation,
    } = params;
    let run_start_frame = plan.segments[run_segs.start].start_frame;
    let run_end_frame = plan.segments[run_segs.end - 1].end_frame;
    let any_camera_blur = plan.segments[run_segs.clone()]
        .iter()
        .any(|s| s.has_camera_blur);
    let preroll = if any_camera_blur {
        turbo::preroll_frames(settings.fps, run_start_frame)
    } else if run_start_frame > 0 {
        1
    } else {
        0
    };
    let window = cap_rendering::FrameWindows::new(vec![(run_start_frame - preroll)..run_end_frame]);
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
    let render_task = export_render_to_channel(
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
    );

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

    let (audio_segments, music) = if cached_audio.is_none() && plan.has_audio {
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
    let render_task = export_render_to_channel(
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
    )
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

        let pin_keys = plan
            .segments
            .iter()
            .map(|s| s.key)
            .chain(std::iter::once(plan.audio_key));
        let _pin = options.cache.pin(pin_keys);

        let user_cancellation = base.user_cancellation.clone();
        let stop = Arc::new(AtomicBool::new(false));
        if is_cancelled(&stop, user_cancellation.as_ref()) {
            return Ok(PrepareOutcome::Stopped);
        }

        let (mut metas, mut loaded) = verify_hit_segments(&options.cache, &plan);
        let reference = resolve_hit_parameter_sets(&options.cache, &plan, &mut metas, &mut loaded);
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
            let result = render_and_encode_missing_run(
                MissingRunParams {
                    settings: self,
                    base: &base,
                    plan: &plan,
                    run_segs: run,
                    cache: &options.cache,
                    capture_thumbnail_on_frame_zero: base.reserved_encoder_path.is_none(),
                    reference_first_packet: ref_first.clone(),
                    stop: stop.clone(),
                    user_cancellation: user_cancellation.clone(),
                },
                move || {
                    let next =
                        (ready_counter_clone.fetch_add(1, Ordering::Relaxed) + 1).min(total_frames);
                    (progress_cb_clone
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner))(
                        PrepareProgress {
                            ready_frames: next,
                            total_frames,
                        },
                    )
                },
            )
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

        if !options.cache.has_valid_audio_track(&plan.audio_key) {
            match encode_audio_detached_to_cache(
                &mut base,
                &plan,
                self.fps,
                &options.cache,
                stop.clone(),
                user_cancellation.clone(),
            )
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
            return self
                .fallback_after_cached(base, options.turbo, progress)
                .await;
        }

        let streaming_cancellation = base.audio_cancellation.as_ref().map(|c| c.user.clone());

        base.stage_mp4_output()?;

        match self
            .export_prepared_cached_inner(&mut base, &options, progress.clone())
            .await
        {
            Ok(path) => base.finish_mp4_output(path),
            Err(CachedExportError::Cancelled) => Err(STOPPED.to_string()),
            Err(CachedExportError::Fatal(err)) => Err(err),
            Err(CachedExportError::Unsupported) => {
                self.fallback_after_cached(base, options.turbo, progress)
                    .await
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
                base.reopen_streaming(streaming_cancellation).await?;
                self.fallback_after_cached(base, options.turbo, progress)
                    .await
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
            self.export_prepared_turbo(
                Mp4ExporterBase(base),
                turbo::TurboOptions::default(),
                forward_progress,
            )
            .await
        } else {
            let output_size = ProjectUniforms::get_output_size(
                &base.render_constants.options,
                &base.project_config,
                self.resolution_base,
            );
            self.export_nv12(
                base,
                output_size,
                self.fps,
                forward_progress,
                ExportNv12Mode::default(),
            )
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

        let pin_keys = plan
            .segments
            .iter()
            .map(|s| s.key)
            .chain(std::iter::once(plan.audio_key));
        let _pin = options.cache.pin(pin_keys);

        let user_cancellation = base.user_cancellation.clone();
        let stop = base
            .audio_cancellation
            .as_ref()
            .map(|c| c.stop.clone())
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));

        let (mut metas, mut loaded) = verify_hit_segments(&options.cache, &plan);
        let reference = resolve_hit_parameter_sets(&options.cache, &plan, &mut metas, &mut loaded);
        let cached_audio = options.cache.get_audio_track(&plan.audio_key);

        let hits: Vec<bool> = metas.iter().map(Option::is_some).collect();
        let hit_count = hits.iter().filter(|&&h| h).count();
        let total_segments = plan.segments.len();

        info!(
            hit_segments = hit_count,
            total_segments,
            audio_hit = cached_audio.is_some(),
            turbo = options.turbo,
            "Exporting MP4 with segment cache"
        );

        let output_path = base.output_path.clone();

        if hit_count == 0 {
            direct_mux_and_tee(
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
            )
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
                let (completed, mismatch) = render_and_encode_missing_run(
                    MissingRunParams {
                        settings: self,
                        base,
                        plan: &plan,
                        run_segs: run.clone(),
                        cache: &options.cache,
                        capture_thumbnail_on_frame_zero: base.reserved_encoder_path.is_none(),
                        reference_first_packet: ref_first.clone(),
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
                )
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
                    options.cache.delete_video_segment(&seg.key);
                }
                direct_mux_and_tee(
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
                )
                .await?;
                return Ok(output_path);
            }
        }

        let audio_track = match cached_audio {
            Some(track) => track,
            None => {
                encode_audio_detached_to_cache(
                    base,
                    &plan,
                    self.fps,
                    &options.cache,
                    stop.clone(),
                    user_cancellation.clone(),
                )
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
        let cache = options.cache.clone();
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

        let can_fast_path = !(prepared.studio_meta.is_audio_only()
            && prepared
                .project_config
                .audio_visuals
                .as_ref()
                .is_some_and(|v| v.enabled));

        if can_fast_path
            && let Ok(Some(fast_plan)) = try_plan_fast_without_gpu(self, &prepared, options.turbo)
        {
            let pin_keys = fast_plan
                .segments
                .iter()
                .map(|s| s.key)
                .chain(std::iter::once(fast_plan.audio_key));
            let _pin = options.cache.pin(pin_keys);

            let (mut metas, loaded) = verify_hit_segments(&options.cache, &fast_plan);
            let all_video_hit = metas.iter().all(Option::is_some);
            let params_ok = all_video_hit && check_parameter_sets_match(&metas).is_ok();
            let cached_audio = if params_ok {
                options.cache.get_audio_track(&fast_plan.audio_key)
            } else {
                None
            };

            if params_ok && let Some(audio_track) = cached_audio {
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
                let cache = options.cache.clone();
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

        let base = prepared
            .finish_build_for_mp4()
            .await
            .map_err(|e| format!("Exporter build error: {e}"))?;
        let forward_progress = move |frame| progress.report(frame);
        self.export_prepared_cached(base, options, forward_progress)
            .await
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
