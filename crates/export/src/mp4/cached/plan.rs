use std::{
    collections::HashSet,
    fs,
    ops::Range,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

use cap_editor::{MusicTracks, music_track_ranges};
use cap_enc_ffmpeg::aac::AACEncoder;
use cap_project::{CursorEvents, ProjectConfiguration, StudioRecordingMeta, XY};
use cap_rendering::{HoverChanges, RenderOptions, export_segment_key::SegmentKeyClipInput};
use cap_utils::{disk_space::free_bytes_for_path, export_resources::DISK_RESERVE};
use rayon::prelude::*;
use tracing::warn;

use super::{
    encoder::CacheEncoderMode,
    key::{KeyInputs, build_export_cache_plan},
};
use crate::{
    ExporterBase, PreparedMp4Metadata,
    mp4::{Mp4ExportSettings, turbo},
    segment_cache::{
        CacheKey, CachedAudioTrack, CachedVideoSegment, SegmentCache, VerifiedVideoMeta,
    },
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
    pub fps: u32,
    pub gop: u32,
    pub total_frames: u32,
    pub segments: Vec<SegmentPlanEntry>,
    pub audio_key: CacheKey,
    pub missing_music: HashSet<String>,
}

impl ExportCachePlan {
    fn bytes_at(&self, bitrate: usize) -> u64 {
        bitrate as u64 / 8 * u64::from(self.total_frames) / u64::from(self.fps.max(1))
    }

    fn video_bytes(&self) -> u64 {
        self.bytes_at(self.encoder_mode.bitrate())
    }

    /// Includes a tenth more for the container and for encoders that exceed their average bitrate.
    pub(super) fn output_bytes(&self, cached_audio: Option<&CachedAudioTrack>) -> u64 {
        let audio = cached_audio.map_or_else(
            || self.bytes_at(AACEncoder::OUTPUT_BITRATE),
            CachedAudioTrack::stored_bytes,
        );
        let media = self.video_bytes() + audio;
        media + media / 10
    }

    /// The audio key records which music files were missing when it was made.
    pub(super) fn loaded_music_matches_key(
        &self,
        project: &ProjectConfiguration,
        loaded: &MusicTracks,
    ) -> bool {
        music_track_ranges(project)
            .into_keys()
            .all(|path| loaded.contains_key(path) != self.missing_music.contains(path))
    }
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
    cancelled: Option<&AtomicBool>,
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
        .map(|seg| {
            if cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return None;
            }
            cache.verify_video_segment(&seg.key, seg.frame_count(), keep_in_memory)
        })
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

const SEGMENTS_BEFORE_PROJECTING_SIZE: u64 = 30;

pub(super) struct CacheRoom {
    hit_keys: HashSet<CacheKey>,
    budget: u64,
    video_bytes: u64,
    total_frames: u64,
    settled_frames: u64,
    preparing: bool,
    frames: AtomicU64,
    bytes: AtomicU64,
    full: AtomicBool,
}

impl CacheRoom {
    pub(super) fn for_preparation(
        cache: &SegmentCache,
        plan: &ExportCachePlan,
        hits: &[bool],
    ) -> Self {
        Self::new(cache, plan, hits, u64::MAX, true)
    }

    pub(super) fn for_export(
        cache: &SegmentCache,
        plan: &ExportCachePlan,
        hits: &[bool],
        cached_audio: Option<&CachedAudioTrack>,
    ) -> Self {
        let spare_bytes = free_bytes_for_path(cache.directory())
            .unwrap_or(0)
            .saturating_sub(plan.output_bytes(cached_audio))
            .saturating_sub(DISK_RESERVE);
        Self::new(cache, plan, hits, spare_bytes, false)
    }

    pub(super) fn new(
        cache: &SegmentCache,
        plan: &ExportCachePlan,
        hits: &[bool],
        spare_bytes: u64,
        preparing: bool,
    ) -> Self {
        let mut frames = 0u64;
        let mut bytes = 0u64;
        let mut hit_keys = HashSet::new();
        for (segment, _) in plan.segments.iter().zip(hits).filter(|&(_, hit)| *hit) {
            hit_keys.insert(segment.key);
            frames += u64::from(segment.frame_count());
            bytes += fs::metadata(cache.video_path(&segment.key)).map_or(0, |m| m.len());
        }
        let room = Self {
            hit_keys,
            budget: cache.budget_bytes().min(bytes.saturating_add(spare_bytes)),
            video_bytes: plan.video_bytes(),
            total_frames: u64::from(plan.total_frames),
            settled_frames: u64::from(plan.gop) * SEGMENTS_BEFORE_PROJECTING_SIZE,
            preparing,
            frames: AtomicU64::new(frames),
            bytes: AtomicU64::new(bytes),
            full: AtomicBool::new(false),
        };
        if frames < room.total_frames {
            if bytes >= room.budget {
                room.mark_full();
            }
            room.project(frames, bytes);
        }
        room
    }

    pub(super) fn stored(&self, frames: u32, bytes: u64) {
        let frames = self.frames.fetch_add(frames.into(), Ordering::Relaxed) + u64::from(frames);
        let bytes = self.bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        self.project(frames, bytes);
    }

    fn project(&self, frames: u64, bytes: u64) {
        if bytes > self.budget || (!self.preparing && self.outgrows(frames, bytes)) {
            self.mark_full();
        }
    }

    fn outgrows(&self, frames: u64, bytes: u64) -> bool {
        frames >= self.settled_frames
            && u128::from(bytes) * u128::from(self.total_frames)
                > u128::from(self.budget) * u128::from(frames)
    }

    pub(super) fn store_audio(
        &self,
        cache: &SegmentCache,
        key: &CacheKey,
        track: &CachedAudioTrack,
    ) {
        if self.has_space_for(track.stored_bytes()) {
            let _ = self.writable(cache, 0, 0).put_audio_track(key, track);
        }
    }

    /// A preparation that looks too long to fit keeps the parts of other recordings.
    pub(super) fn writable(
        &self,
        cache: &SegmentCache,
        next_frames: u32,
        next_bytes: u64,
    ) -> SegmentCache {
        let (frames, bytes) = self.progress();
        let frames = frames + u64::from(next_frames);
        let bytes = bytes.saturating_add(next_bytes);
        let outgrows = if frames >= self.total_frames {
            bytes > self.budget
        } else {
            self.outgrows(frames, bytes)
        };
        if self.preparing && outgrows {
            cache.keeping_other_recordings()
        } else {
            cache.clone()
        }
    }

    fn progress(&self) -> (u64, u64) {
        (
            self.frames.load(Ordering::Relaxed),
            self.bytes.load(Ordering::Relaxed),
        )
    }

    pub(super) fn already_holds(&self, key: &CacheKey) -> bool {
        self.hit_keys.contains(key)
    }

    pub(super) fn has_space_for(&self, bytes: u64) -> bool {
        !self.is_full() && self.bytes.load(Ordering::Relaxed).saturating_add(bytes) <= self.budget
    }

    pub(super) fn mark_full(&self) {
        self.full.store(true, Ordering::Relaxed);
    }

    pub(super) fn is_full(&self) -> bool {
        self.full.load(Ordering::Relaxed)
    }

    pub(super) fn fits(&self) -> bool {
        if self.is_full() {
            return false;
        }
        let (frames, bytes) = self.progress();
        let missing = self.total_frames.saturating_sub(frames);
        if missing == 0 || frames >= self.settled_frames {
            return true;
        }
        let rest =
            u128::from(self.video_bytes) * u128::from(missing) / u128::from(self.total_frames);
        u128::from(bytes) + rest <= u128::from(self.budget)
    }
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
        cancelled: base.user_cancellation.as_deref(),
    };
    build_export_cache_plan(settings, &inputs, turbo)
}

pub(super) fn try_plan_fast_without_gpu(
    settings: Mp4ExportSettings,
    prepared: &PreparedMp4Metadata,
    turbo: bool,
) -> Result<Option<ExportCachePlan>, String> {
    let options = RenderOptions::for_video(&prepared.recordings.segments)
        .map_err(|error| error.to_string())?;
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
                let cursor = segment.cursor_events(&prepared.recording_meta);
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
        cancelled: prepared.cancellation.as_deref(),
    };

    build_export_cache_plan(settings, &inputs, turbo)
}
