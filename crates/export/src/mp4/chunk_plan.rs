//! Chunk units are anchored to recording-local source content instead of
//! output frame numbers, so a trim, an insert or a reorder that only shifts
//! the timeline keeps every interior chunk's rendered frame sequence. Keys
//! describe a chunk relative to its own start (source spans and overlay
//! times), and the stitcher's existing per-chunk PTS offset puts a replayed
//! spool back at its new output position.

use std::ops::Range;

use blake3::Hasher;
use cap_project::{
    BackgroundSource, ClipTransitionType, ProjectConfiguration, TimelineConfiguration,
    TimelineFrameMapping,
};
use serde_json::Value;

pub(crate) const MIN_CHUNK_SECS: u32 = 4;
pub(crate) const MAX_CHUNK_SECS: u32 = 64;
const TARGET_CHUNKS: f64 = 32.0;
const LOOKBACK_SECS: f64 = 8.0;
const LOOKAHEAD_SECS: f64 = 1.0;
const CONTENT_SCHEMA: u32 = 1;

pub(crate) fn plan_chunks(
    project: &ProjectConfiguration,
    fps: u32,
    total_frames: u32,
) -> Vec<Range<u32>> {
    if total_frames == 0 {
        return Vec::new();
    }
    let fps = fps.max(1);
    let timeline = project
        .timeline
        .as_ref()
        .filter(|timeline| !timeline.segments.is_empty());
    let Some(timeline) = timeline else {
        return std::iter::once(0..total_frames).collect();
    };

    let period = anchor_period_secs(total_frames, fps);
    let period_frames = ((f64::from(period) * f64::from(fps)).round() as u32).max(1);
    let max_frames = period_frames.saturating_mul(2).max(fps);

    let mut chunks = Vec::new();
    let mut start = 0u32;
    let mut previous = anchor_at(project, timeline, fps, 0, f64::from(period));
    for frame in 1..total_frames {
        let current = anchor_at(project, timeline, fps, frame, f64::from(period));
        if current != previous || frame - start >= max_frames {
            chunks.push(start..frame);
            start = frame;
        }
        previous = current;
    }
    chunks.push(start..total_frames);
    chunks
}

fn anchor_period_secs(total_frames: u32, fps: u32) -> u32 {
    let duration = f64::from(total_frames) / f64::from(fps);
    let target = duration / TARGET_CHUNKS;
    let mut period = MIN_CHUNK_SECS;
    while (f64::from(period) < target) && period < MAX_CHUNK_SECS {
        period *= 2;
    }
    period.min(MAX_CHUNK_SECS)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Anchor {
    Missing,
    Tail(u32),
    Single { clip: u32, bucket: i64 },
    Transition { outgoing: u32, incoming: u32 },
    Hold { clip: u32 },
}

fn anchor_at(
    project: &ProjectConfiguration,
    timeline: &TimelineConfiguration,
    fps: u32,
    frame: u32,
    period_secs: f64,
) -> Anchor {
    let time = f64::from(frame) / f64::from(fps);
    match timeline.get_frame_mapping(time) {
        Some(TimelineFrameMapping::Single { source, .. }) => Anchor::Single {
            clip: source.segment.recording_clip,
            bucket: (source.source_time / period_secs).floor() as i64,
        },
        Some(TimelineFrameMapping::Transition {
            outgoing, incoming, ..
        }) => Anchor::Transition {
            outgoing: outgoing.segment.recording_clip,
            incoming: incoming.segment.recording_clip,
        },
        Some(TimelineFrameMapping::Hold { source, .. }) => Anchor::Hold {
            clip: source.segment.recording_clip,
        },
        None => match cap_rendering::timeline_tail_clip(project, time) {
            Some(clip) => Anchor::Tail(clip as u32),
            None => Anchor::Missing,
        },
    }
}

pub(crate) fn content_keys_eligible(project: &ProjectConfiguration) -> bool {
    if project.color_correction.screen.grain > 0.0 || project.color_correction.camera.grain > 0.0 {
        return false;
    }
    if animated_background(&project.background.source) {
        return false;
    }
    !project.timeline.as_ref().is_some_and(|timeline| {
        timeline.style_segments.iter().any(|segment| {
            segment
                .overrides
                .background
                .as_ref()
                .is_some_and(|background| animated_background(&background.source))
        })
    })
}

fn animated_background(source: &BackgroundSource) -> bool {
    matches!(
        source,
        BackgroundSource::AnimatedGradient { .. }
            | BackgroundSource::Gradient {
                animated: Some(true),
                ..
            }
    )
}

pub(crate) struct ChunkKeyMaterial {
    pub config: Value,
    pub content: [u8; 32],
}

pub(crate) fn chunk_key_material(
    project: &ProjectConfiguration,
    fps: u32,
    start: u32,
    end: u32,
    preroll: u32,
) -> Option<ChunkKeyMaterial> {
    Some(ChunkKeyMaterial {
        config: relative_config(project, fps, start, end, preroll)?,
        content: content_digest(project, fps, start, end, preroll)?,
    })
}

fn content_digest(
    project: &ProjectConfiguration,
    fps: u32,
    start: u32,
    end: u32,
    preroll: u32,
) -> Option<[u8; 32]> {
    let timeline = project.timeline.as_ref()?;
    let fps = fps.max(1);
    let window_start = start.saturating_sub(preroll);
    let mut hasher = Hasher::new();
    hasher.update(b"cap-export-chunk-content\0");
    hasher.update(&CONTENT_SCHEMA.to_le_bytes());
    hasher.update(&preroll.to_le_bytes());
    hasher.update(&(end - window_start).to_le_bytes());

    if project.cursor.stop_movement_in_last_seconds.is_some() {
        let video_end = (timeline.video_duration() * f64::from(fps)).round() as i64;
        hasher.update(b"tail-distance");
        hasher.update(&(video_end - i64::from(end)).to_le_bytes());
    }

    for frame in window_start..end {
        let time = f64::from(frame) / f64::from(fps);
        match timeline.get_frame_mapping(time) {
            Some(TimelineFrameMapping::Single { source, .. }) => {
                hasher.update(b"s");
                hash_source(&mut hasher, source);
            }
            Some(TimelineFrameMapping::Transition {
                outgoing,
                incoming,
                kind,
                progress,
                duration,
                ..
            }) => {
                hasher.update(b"t");
                hash_source(&mut hasher, outgoing);
                hash_source(&mut hasher, incoming);
                hasher.update(&[transition_kind_code(kind)]);
                hash_quantized(&mut hasher, progress);
                hash_quantized(&mut hasher, duration);
            }
            Some(TimelineFrameMapping::Hold { source, .. }) => {
                hasher.update(b"h");
                hash_source(&mut hasher, source);
            }
            None => {
                let clip = cap_rendering::timeline_tail_clip(project, time)?;
                hasher.update(b"z");
                hasher.update(&(clip as u32).to_le_bytes());
            }
        }
        hash_quantized(&mut hasher, timeline.cursor_visibility_at(time));
    }
    Some(*hasher.finalize().as_bytes())
}

fn hash_source(hasher: &mut Hasher, source: cap_project::TimelineSource<'_>) {
    hasher.update(&source.segment.recording_clip.to_le_bytes());
    hash_quantized(hasher, source.source_time);
    hash_quantized(hasher, source.segment.end);
    hasher.update(&source.segment.timescale.to_bits().to_le_bytes());
    hasher.update(&[u8::from(source.segment.hides_cursor())]);
}

fn hash_quantized(hasher: &mut Hasher, value: f64) {
    hasher.update(&quantize(value).to_le_bytes());
}

fn quantize(value: f64) -> i64 {
    if value.is_finite() {
        (value * 1_000_000.0).round() as i64
    } else {
        i64::MIN
    }
}

fn transition_kind_code(kind: ClipTransitionType) -> u8 {
    match kind {
        ClipTransitionType::CrossFade => 0,
        ClipTransitionType::FadeThroughBlack => 1,
        ClipTransitionType::FadeThroughWhite => 2,
        ClipTransitionType::PushLeft => 3,
        ClipTransitionType::PushRight => 4,
        ClipTransitionType::PushUp => 5,
        ClipTransitionType::PushDown => 6,
        ClipTransitionType::WipeLeft => 7,
        ClipTransitionType::WipeRight => 8,
        ClipTransitionType::WipeUp => 9,
        ClipTransitionType::WipeDown => 10,
        ClipTransitionType::Zoom => 11,
    }
}

fn relative_config(
    project: &ProjectConfiguration,
    fps: u32,
    start: u32,
    end: u32,
    preroll: u32,
) -> Option<Value> {
    if !project.hidden_text_segments.is_empty() {
        return None;
    }
    let fps = f64::from(fps.max(1));
    let chunk_start = f64::from(start) / fps;
    let window_start = f64::from(start.saturating_sub(preroll)) / fps - LOOKBACK_SECS;
    let window_end = f64::from(end) / fps + LOOKAHEAD_SECS;

    let mut config = project.clone();
    config.markers.clear();
    if let Some(captions) = config.captions.as_mut() {
        captions.segments.clear();
    }
    if let Some(timeline) = config.timeline.as_mut() {
        timeline.segments.clear();
        timeline.transitions.clear();
        retain_overlapping(timeline, |start, end| {
            end > window_start && start < window_end
        });
    }

    let mut value = crate::export_key::project_config_value(&config)?;
    if let Some(timeline) = value.get_mut("timeline").and_then(Value::as_object_mut) {
        for field in OVERLAY_TRACKS {
            shift_track_times(timeline, field, chunk_start);
        }
    }
    Some(value)
}

const OVERLAY_TRACKS: [&str; 12] = [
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
    "transitions",
];

fn shift_track_times(timeline: &mut serde_json::Map<String, Value>, track: &str, offset: f64) {
    let Some(items) = timeline.get_mut(track).and_then(Value::as_array_mut) else {
        return;
    };
    for item in items {
        let Some(object) = item.as_object_mut() else {
            continue;
        };
        for field in ["start", "end"] {
            let Some(current) = object.get(field).and_then(Value::as_f64) else {
                continue;
            };
            object.insert(field.to_string(), Value::from(round_time(current - offset)));
        }
    }
}

fn round_time(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let rounded = (value * 1_000_000.0).round() / 1_000_000.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

pub(crate) fn retain_overlapping(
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
    timeline
        .text_segments
        .retain(|segment| overlaps(segment.start, segment.end));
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
    use crate::export_key::{ExportIdentity, content_chunk_key_parts, fingerprint_project};
    fn identity() -> ExportIdentity {
        ExportIdentity {
            app_version: "test".to_string(),
            pipeline_version: 1,
            os: "test",
            arch: "test",
            os_release: "test".to_string(),
            ffmpeg_version: "test".to_string(),
            ffmpeg_configuration: "test".to_string(),
            adapter_name: "test".to_string(),
            software_adapter: false,
        }
    }

    fn project(segments: Value, overlays: Value) -> ProjectConfiguration {
        let mut timeline = serde_json::json!({
            "segments": segments,
            "zoomSegments": [],
        });
        if let (Some(timeline), Some(overlays)) = (timeline.as_object_mut(), overlays.as_object()) {
            for (key, value) in overlays {
                timeline.insert(key.clone(), value.clone());
            }
        }
        serde_json::from_value(serde_json::json!({ "timeline": timeline })).unwrap()
    }

    fn total_frames(project: &ProjectConfiguration, fps: u32) -> u32 {
        (project.timeline.as_ref().unwrap().duration() * f64::from(fps)).ceil() as u32
    }

    fn key(project: &ProjectConfiguration, fps: u32, chunk: &Range<u32>) -> String {
        let preroll = if chunk.start == 0 {
            0
        } else {
            (fps / 2).max(16).min(chunk.start)
        };
        let material = chunk_key_material(project, fps, chunk.start, chunk.end, preroll).unwrap();
        content_chunk_key_parts(
            &identity(),
            &[7u8; 32],
            &material.config,
            &material.content,
            "encoder",
        )
    }

    fn keys(project: &ProjectConfiguration, fps: u32) -> Vec<(Range<u32>, String)> {
        let total = total_frames(project, fps);
        plan_chunks(project, fps, total)
            .into_iter()
            .map(|chunk| {
                let key = key(project, fps, &chunk);
                (chunk, key)
            })
            .collect()
    }

    #[test]
    fn content_chunk_keys_survive_trimming_the_leading_seconds() {
        let fps = 30;
        let original = project(
            serde_json::json!([{ "recordingSegment": 0, "start": 0.0, "end": 20.0, "timescale": 1.0 }]),
            serde_json::json!({}),
        );
        let trimmed = project(
            serde_json::json!([{ "recordingSegment": 0, "start": 2.0, "end": 20.0, "timescale": 1.0 }]),
            serde_json::json!({}),
        );
        let original_keys = keys(&original, fps);
        let trimmed_keys = keys(&trimmed, fps);
        assert!(original_keys.len() > 2);
        assert_eq!(original_keys.len(), trimmed_keys.len());

        let original_set = original_keys
            .iter()
            .map(|(_, key)| key.as_str())
            .collect::<Vec<_>>();
        let reused = trimmed_keys
            .iter()
            .skip(1)
            .filter(|(_, key)| original_set.contains(&key.as_str()))
            .count();
        assert_eq!(
            reused,
            trimmed_keys.len() - 1,
            "every chunk after the trimmed boundary should reuse its shifted original"
        );
        assert_ne!(trimmed_keys[0].1, original_keys[0].1);
    }

    #[test]
    fn content_chunk_keys_survive_deleting_an_earlier_clip() {
        let fps = 30;
        let two_clips = project(
            serde_json::json!([
                { "recordingSegment": 0, "start": 0.0, "end": 8.0, "timescale": 1.0 },
                { "recordingSegment": 1, "start": 0.0, "end": 12.0, "timescale": 1.0 }
            ]),
            serde_json::json!({}),
        );
        let later_only = project(
            serde_json::json!([
                { "recordingSegment": 1, "start": 0.0, "end": 12.0, "timescale": 1.0 }
            ]),
            serde_json::json!({}),
        );
        let before = keys(&two_clips, fps);
        let after = keys(&later_only, fps);
        let before_set = before
            .iter()
            .map(|(_, key)| key.as_str())
            .collect::<Vec<_>>();
        let after_later = &after[1..];
        assert!(after_later.len() >= 2);
        assert!(
            after_later
                .iter()
                .all(|(_, key)| before_set.contains(&key.as_str())),
            "chunks after the deleted clip's first boundary keep their content keys"
        );
        assert_ne!(after[0].1, before[0].1);
    }

    #[test]
    fn content_chunk_keys_survive_reordering_clips() {
        let fps = 30;
        let ordered = project(
            serde_json::json!([
                { "recordingSegment": 0, "start": 0.0, "end": 10.0, "timescale": 1.0 },
                { "recordingSegment": 1, "start": 0.0, "end": 10.0, "timescale": 1.0 }
            ]),
            serde_json::json!({}),
        );
        let reordered = project(
            serde_json::json!([
                { "recordingSegment": 1, "start": 0.0, "end": 10.0, "timescale": 1.0 },
                { "recordingSegment": 0, "start": 0.0, "end": 10.0, "timescale": 1.0 }
            ]),
            serde_json::json!({}),
        );
        let before = keys(&ordered, fps);
        let after = keys(&reordered, fps);
        let before_set = before
            .iter()
            .map(|(_, key)| key.as_str())
            .collect::<Vec<_>>();
        let reused = after
            .iter()
            .filter(|(_, key)| before_set.contains(&key.as_str()))
            .count();
        assert!(
            reused + 2 >= after.len(),
            "only the first and last boundaries should need new keys: reused {reused} of {}",
            after.len()
        );
    }

    #[test]
    fn timeline_shifts_invalidate_overlays_that_keep_absolute_times() {
        let fps = 30;
        let zoom = serde_json::json!({
            "zoomSegments": [{ "start": 12.0, "end": 14.0, "amount": 2.0, "mode": "auto" }]
        });
        let original = project(
            serde_json::json!([{ "recordingSegment": 0, "start": 0.0, "end": 20.0, "timescale": 1.0 }]),
            zoom.clone(),
        );
        let shifted = project(
            serde_json::json!([{ "recordingSegment": 0, "start": 2.0, "end": 20.0, "timescale": 1.0 }]),
            zoom,
        );
        let original_keys = keys(&original, fps);
        let shifted_keys = keys(&shifted, fps);
        let original_late = original_keys
            .iter()
            .find(|(chunk, _)| chunk.contains(&(12 * fps)))
            .unwrap();
        let shifted_late = shifted_keys
            .iter()
            .find(|(chunk, _)| chunk.contains(&(12 * fps)))
            .unwrap();
        assert_ne!(original_late.1, shifted_late.1);
    }

    #[test]
    fn absolute_time_visuals_opt_out_of_content_keys() {
        let mut base = project(
            serde_json::json!([{ "recordingSegment": 0, "start": 0.0, "end": 20.0, "timescale": 1.0 }]),
            serde_json::json!({}),
        );
        assert!(content_keys_eligible(&base));
        base.color_correction.screen.grain = 0.2;
        assert!(!content_keys_eligible(&base));

        let mut gradient = project(
            serde_json::json!([{ "recordingSegment": 0, "start": 0.0, "end": 20.0, "timescale": 1.0 }]),
            serde_json::json!({}),
        );
        gradient.background.source = BackgroundSource::AnimatedGradient {
            config: Default::default(),
        };
        assert!(!content_keys_eligible(&gradient));
    }

    #[test]
    fn plans_cover_every_frame_and_stay_within_bounds() {
        for (seconds, fps, expected_max) in [(12u32, 30u32, 32usize), (20, 30, 32), (600, 30, 32)] {
            let project = project(
                serde_json::json!([{ "recordingSegment": 0, "start": 0.0, "end": f64::from(seconds), "timescale": 1.0 }]),
                serde_json::json!({}),
            );
            let total = seconds * fps;
            let chunks = plan_chunks(&project, fps, total);
            assert_eq!(chunks.first().unwrap().start, 0);
            assert_eq!(chunks.last().unwrap().end, total);
            for pair in chunks.windows(2) {
                assert_eq!(pair[0].end, pair[1].start);
            }
            for chunk in &chunks {
                let seconds = f64::from(chunk.end - chunk.start) / f64::from(fps);
                assert!(seconds <= 128.0, "chunk spans {seconds}s");
            }
            assert!(chunks.len() <= expected_max, "{} chunks", chunks.len());
        }
    }

    #[test]
    fn source_fingerprint_still_covers_media_assets() {
        let directory = tempfile::tempdir().unwrap();
        let project_path = directory.path().join("project.cap");
        std::fs::create_dir_all(project_path.join("content")).unwrap();
        std::fs::write(project_path.join("content/display.mp4"), b"one").unwrap();
        let config = ProjectConfiguration::default();
        let output = project_path.join("output/result.mp4");
        let first = fingerprint_project(&project_path, &config, Some(&output)).unwrap();
        std::fs::write(project_path.join("content/display.mp4"), b"two").unwrap();
        let second = fingerprint_project(&project_path, &config, Some(&output)).unwrap();
        assert_ne!(first, second);
    }
}
