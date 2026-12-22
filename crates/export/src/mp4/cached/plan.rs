use std::{fs, ops::Range};

use cap_project::{CursorEvents, StudioRecordingMeta, XY};
use cap_rendering::{
    HoverChanges,
    export_segment_key::{SegmentKeyClipInput, render_options_for_recordings},
};
use rayon::prelude::*;
use tracing::warn;

use super::{
    encoder::CacheEncoderMode,
    key::{KeyInputs, build_export_cache_plan},
};
use crate::{
    ExporterBase, PreparedMp4Metadata,
    mp4::{Mp4ExportSettings, turbo},
    segment_cache::{CacheKey, CachedVideoSegment, SegmentCache, VerifiedVideoMeta},
};

const IN_MEMORY_SEGMENT_BYTES_LIMIT: u64 = 128 * 1024 * 1024;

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

pub(super) fn missing_runs(hits: &[bool]) -> Vec<Range<usize>> {
    let mut runs = Vec::new();
    let mut idx = 0;
    while idx < hits.len() {
        if hits[idx] {
            idx += 1;
            continue;
        }
        let start = idx;
        while idx < hits.len() && !hits[idx] {
            idx += 1;
        }
        runs.push(start..idx);
    }
    runs
}

pub(super) fn verify_hit_segments(
    cache: &SegmentCache,
    plan: &ExportCachePlan,
) -> (
    Vec<Option<VerifiedVideoMeta>>,
    Vec<Option<CachedVideoSegment>>,
) {
    let total_disk_bytes: u64 = plan
        .segments
        .iter()
        .map(|seg| {
            fs::metadata(cache.video_path(&seg.key))
                .map(|m| m.len())
                .unwrap_or(0)
        })
        .sum();
    let keep_in_memory = total_disk_bytes <= IN_MEMORY_SEGMENT_BYTES_LIMIT;

    let results: Vec<Option<(VerifiedVideoMeta, Option<CachedVideoSegment>)>> = plan
        .segments
        .par_iter()
        .map(|seg| cache.verify_video_segment(&seg.key, seg.frame_count(), keep_in_memory))
        .collect();

    let mut metas = Vec::with_capacity(results.len());
    let mut loaded = Vec::with_capacity(results.len());
    for item in results {
        match item {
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

pub(super) type ParameterSetReference = (Vec<u8>, Vec<u8>);

pub(super) fn check_parameter_sets_match(
    metas: &[Option<VerifiedVideoMeta>],
) -> Result<Option<ParameterSetReference>, Vec<usize>> {
    let mut reference: Option<(Vec<u8>, Vec<u8>)> = None;
    let mut mismatched = Vec::new();
    for (index, meta) in metas.iter().enumerate() {
        let Some(meta) = meta else {
            continue;
        };
        if turbo::parameter_sets(&meta.first_packet).is_empty() {
            mismatched.push(index);
            continue;
        }
        match &reference {
            None => {
                reference = Some((meta.extradata.clone(), meta.first_packet.clone()));
            }
            Some((ref_extra, ref_first)) => {
                if &meta.extradata != ref_extra
                    || !turbo::same_parameter_sets(
                        Some(ref_first.as_slice()),
                        Some(meta.first_packet.as_slice()),
                    )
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

pub(super) fn resolve_hit_parameter_sets(
    cache: &SegmentCache,
    plan: &ExportCachePlan,
    metas: &mut [Option<VerifiedVideoMeta>],
    loaded: &mut [Option<CachedVideoSegment>],
) -> Option<ParameterSetReference> {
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

pub(super) fn clip_inputs_from_base(base: &ExporterBase) -> Vec<SegmentKeyClipInput<'_>> {
    base.segments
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
        .collect()
}

pub(super) fn build_plan_from_base(
    settings: Mp4ExportSettings,
    base: &ExporterBase,
    turbo: bool,
) -> Result<Option<ExportCachePlan>, String> {
    let clips = clip_inputs_from_base(base);
    let repairs: Vec<cap_editor::SegmentAudioTimingRepair> = base
        .segments
        .iter()
        .map(|s| s.audio_timing_repair)
        .collect();
    let has_recording_audio = !base.segments.is_empty() && !base.project_config.audio.mute;
    let has_music = !cap_editor::music_track_ranges(&base.project_config).is_empty();
    let has_input_sounds = cap_project::input_sounds::key_sounds_enabled(&base.project_config)
        || cap_project::input_sounds::click_sounds_enabled(&base.project_config);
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

pub(super) fn try_plan_fast_without_gpu(
    settings: Mp4ExportSettings,
    prepared: &PreparedMp4Metadata,
    turbo: bool,
) -> Result<Option<ExportCachePlan>, String> {
    let options = render_options_for_recordings(&prepared.recordings, &prepared.studio_meta);
    let is_software_adapter = cap_rendering::force_software_wgpu_adapter();

    let legacy_log = fs::read_to_string(prepared.project_path.join("recording-logs.log")).ok();
    let repairs =
        cap_editor::segment_audio_timing_repairs(&prepared.studio_meta, legacy_log.as_deref());

    let segment_count = match &prepared.studio_meta {
        StudioRecordingMeta::SingleSegment { .. } => 1,
        StudioRecordingMeta::MultipleSegments { inner } => inner.segments.len(),
    };
    let mut cursors = Vec::with_capacity(segment_count);
    let mut hover_changes = Vec::with_capacity(segment_count);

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
