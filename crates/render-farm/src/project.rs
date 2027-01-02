use anyhow::{Context, Result, anyhow, bail};
use cap_project::{
    ProjectConfiguration, RecordingMeta, StudioRecordingMeta, TimelineConfiguration,
    TimelineFrameMapping, TimelineSource, XY,
};
use cap_rendering::{ProjectRecordingsMeta, ProjectUniforms, RenderOptions, Video};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// Largest source frame a cloud export accepts, the same limit the media
/// server holds uploads to. Recordings are uploaded by users, and decoding
/// allocates per pixel, so one oversized stream could exhaust a shared worker.
pub const MAX_SOURCE_PIXELS: u64 = 40_000_000;
pub const MAX_SOURCE_SIDE: u32 = 16_384;
/// FFmpeg checks whole macroblock rows and 64-byte aligned widths against
/// `max_pixels`, up to `(width + 63) * (height + 15)` for an accepted source.
pub const DECODE_MAX_PIXELS: i64 = MAX_SOURCE_PIXELS as i64 + 80 * MAX_SOURCE_SIDE as i64 + 1024;

fn check_source_size(kind: &str, clip: usize, video: &Video) -> Result<()> {
    let pixels = u64::from(video.width) * u64::from(video.height);
    if pixels > MAX_SOURCE_PIXELS || video.width.max(video.height) > MAX_SOURCE_SIDE {
        bail!(
            "the {kind} video of clip {} is {}x{}, larger than cloud export supports ({MAX_SOURCE_PIXELS} pixels, {MAX_SOURCE_SIDE} on a side)",
            clip + 1,
            video.width,
            video.height
        );
    }
    Ok(())
}

/// Everything a chunk needs to agree on with every other chunk of the same
/// export: the prepared config, the recording, and the frame count. Loading
/// it the same way as `ExporterBase` keeps the timeline identical to a
/// single-machine export.
pub struct LoadedProject {
    pub path: PathBuf,
    pub config: ProjectConfiguration,
    pub recording_meta: RecordingMeta,
    pub studio_meta: StudioRecordingMeta,
    pub recordings: Arc<ProjectRecordingsMeta>,
}

impl LoadedProject {
    pub fn load(path: &Path) -> Result<Self> {
        let mut config = ProjectConfiguration::load(path).context("project-config.json")?;
        let recording_meta = RecordingMeta::load_for_project(path)
            .map_err(|error| anyhow!("recording-meta.json: {error}"))?;
        let studio_meta = recording_meta
            .studio_meta()
            .ok_or_else(|| anyhow!("not a studio recording"))?
            .clone();
        let recordings = Arc::new(
            ProjectRecordingsMeta::new(&recording_meta.project_path, &studio_meta)
                .map_err(|error| anyhow!("recordings: {error}"))?,
        );
        for (clip, segment) in recordings.segments.iter().enumerate() {
            check_source_size("screen", clip, &segment.display)?;
            if let Some(camera) = &segment.camera {
                check_source_size("camera", clip, camera)?;
            }
        }
        cap_export::synthesize_default_timeline(&mut config, &recordings);
        cap_project::migrate_late_audio_alignment(&mut config, &studio_meta, || {
            recordings
                .segments
                .iter()
                .map(|segment| segment.display.duration)
                .collect()
        });
        cap_project::synchronize_legacy_keyboard(&recording_meta, &mut config);
        cap_project::synchronize_captions(
            &mut config,
            &recordings
                .segments
                .iter()
                .map(|segment| segment.display.duration)
                .collect::<Vec<_>>(),
        );
        Ok(Self {
            path: path.to_path_buf(),
            config,
            recording_meta,
            studio_meta,
            recordings,
        })
    }

    pub fn duration(&self) -> f64 {
        cap_rendering::get_duration(
            &self.recordings,
            &self.recording_meta,
            &self.studio_meta,
            &self.config,
        )
    }

    pub fn total_frames(&self, fps: u32) -> u32 {
        (fps as f64 * self.duration()).ceil() as u32
    }

    pub fn render_options(&self) -> Result<RenderOptions> {
        let first = self
            .recordings
            .segments
            .first()
            .ok_or_else(|| anyhow!("recording has no segments"))?;
        Ok(RenderOptions {
            screen_size: XY::new(first.display.width, first.display.height),
            camera_size: first
                .camera
                .as_ref()
                .map(|camera| XY::new(camera.width, camera.height)),
            preserve_screen_alpha: false,
        })
    }

    pub fn output_size(&self, resolution: [u32; 2]) -> Result<(u32, u32)> {
        Ok(ProjectUniforms::get_output_size(
            &self.render_options()?,
            &self.config,
            XY::new(resolution[0], resolution[1]),
        ))
    }
}

#[derive(Debug, PartialEq)]
pub struct ProbePlan {
    /// Source-time extent each output frame range reads, per recording clip.
    /// The coordinator widens these by keyframe distance and clip offsets to
    /// decide which bytes of each source a chunk worker has to download.
    pub spans: Vec<Vec<ClipSpan>>,
    /// Output sample positions where the timeline switches clip segment (or
    /// enters/leaves a hold or transition). The audio renderer starts every
    /// segment with fresh Studio Sound and speed state, so an audio section
    /// that begins at one of these points renders bit-identically to an
    /// unbroken export.
    pub audio_cuts: Vec<i64>,
}

pub fn plan(
    timeline: Option<&TimelineConfiguration>,
    fps: u32,
    total_frames: u32,
    span_step: u32,
    sample_rate: i64,
) -> ProbePlan {
    let mut plan = ProbePlan {
        spans: vec![Vec::new(); total_frames.div_ceil(span_step) as usize],
        audio_cuts: Vec::new(),
    };
    let Some(timeline) = timeline else {
        return plan;
    };
    let can_skip = timeline.hold_windows().is_empty()
        && timeline.segments.iter().all(|segment| {
            let duration = segment.duration();
            segment.timescale.is_finite()
                && segment.timescale > 0.0
                && duration.is_finite()
                && duration >= 0.0
        });
    let mut previous = None;
    let mut frame = 0u32;
    for spans in &mut plan.spans {
        let end = frame.saturating_add(span_step).min(total_frames);
        while frame < end {
            let mapping = timeline.get_frame_mapping(frame_time(frame, fps));
            let key = mapping.map(mapping_key);
            if frame > 0 && key != previous {
                plan.audio_cuts
                    .push(audio_cut(timeline, fps, sample_rate, frame, previous));
            }
            previous = key;
            if let Some(mapping) = mapping {
                include_sources(spans, mapping);
                if can_skip
                    && let Some((last, endpoint)) =
                        last_frame_in_mapping(timeline, fps, frame, end, mapping)
                {
                    include_sources(spans, endpoint);
                    frame = last;
                }
            }
            frame += 1;
        }
    }
    plan
}

fn frame_time(frame: u32, fps: u32) -> f64 {
    f64::from(frame) / f64::from(fps)
}

fn last_frame_in_mapping<'a>(
    timeline: &'a TimelineConfiguration,
    fps: u32,
    first: u32,
    mut end: u32,
    mapping: TimelineFrameMapping<'a>,
) -> Option<(u32, TimelineFrameMapping<'a>)> {
    let output_end = match mapping {
        TimelineFrameMapping::Single { output_end, .. }
        | TimelineFrameMapping::Transition { output_end, .. } => output_end,
        TimelineFrameMapping::Hold { .. } => return None,
    };
    // (31.0 / 30.0) * 30.0 rounds above 31, so ceil(output_end * fps) can cross a cut.
    let mut last = first;
    while end - last > 1 {
        let frame = last.midpoint(end);
        if frame_time(frame, fps) < output_end {
            last = frame;
        } else {
            end = frame;
        }
    }
    if last == first {
        return None;
    }
    let last_mapping = timeline.get_frame_mapping(frame_time(last, fps))?;
    (mapping_key(last_mapping) == mapping_key(mapping)).then_some((last, last_mapping))
}

fn include_sources(spans: &mut Vec<ClipSpan>, mapping: TimelineFrameMapping<'_>) {
    let mut include = |source: TimelineSource<'_>| {
        let clip = source.segment.recording_clip;
        match spans.iter_mut().find(|span| span.clip == clip) {
            Some(span) => {
                span.start = span.start.min(source.source_time);
                span.end = span.end.max(source.source_time);
            }
            None => spans.push(ClipSpan {
                clip,
                start: source.source_time,
                end: source.source_time,
            }),
        }
    };
    match mapping {
        TimelineFrameMapping::Single { source, .. } | TimelineFrameMapping::Hold { source, .. } => {
            include(source)
        }
        TimelineFrameMapping::Transition {
            outgoing, incoming, ..
        } => {
            include(outgoing);
            include(incoming);
        }
    }
}

fn mapping_key(mapping: TimelineFrameMapping<'_>) -> (u8, usize) {
    match mapping {
        TimelineFrameMapping::Single { source, .. } => (0, source.segment_index),
        TimelineFrameMapping::Hold { source, .. } => (1, source.segment_index),
        TimelineFrameMapping::Transition { incoming, .. } => (2, incoming.segment_index),
    }
}

fn audio_cut(
    timeline: &TimelineConfiguration,
    fps: u32,
    sample_rate: i64,
    frame: u32,
    previous: Option<(u8, usize)>,
) -> i64 {
    let mut low = frame_time(frame - 1, fps);
    let mut high = frame_time(frame, fps);
    while high - low > 0.25 / sample_rate as f64 {
        let middle = (low + high) / 2.0;
        if timeline.get_frame_mapping(middle).map(mapping_key) == previous {
            low = middle;
        } else {
            high = middle;
        }
    }
    (high * sample_rate as f64).ceil() as i64
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
pub struct ClipSpan {
    pub clip: u32,
    pub start: f64,
    pub end: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_project::{ClipTransition, ClipTransitionType, TimelineSegment};

    fn timeline(second_clip: u32) -> TimelineConfiguration {
        TimelineConfiguration {
            segments: vec![
                TimelineSegment {
                    recording_clip: 0,
                    start: 0.0,
                    end: 6.0,
                    timescale: 1.0,
                    ..Default::default()
                },
                TimelineSegment {
                    recording_clip: second_clip,
                    start: 10.0,
                    end: 16.0,
                    timescale: 1.0,
                    ..Default::default()
                },
            ],
            transitions: vec![ClipTransition {
                segment_index: 1,
                kind: ClipTransitionType::CrossFade,
                duration: 2.0,
            }],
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

    fn check_against_every_frame(
        timeline: &TimelineConfiguration,
        fps: u32,
        total: u32,
        step: u32,
    ) -> ProbePlan {
        let actual = plan(Some(timeline), fps, total, step, 48_000);
        let mapping = |frame| timeline.get_frame_mapping(frame as f64 / fps as f64);
        let mut expected = Vec::new();
        for start in (0..total).step_by(step as usize) {
            let mut spans = Vec::new();
            for frame in start..start.saturating_add(step).min(total) {
                if let Some(mapping) = mapping(frame) {
                    include_sources(&mut spans, mapping);
                }
            }
            expected.push(spans);
        }
        assert_eq!(actual.spans, expected, "fps={fps}, step={step}");

        let mut cuts = Vec::new();
        for frame in 1..total {
            let previous = mapping(frame - 1).map(mapping_key);
            if mapping(frame).map(mapping_key) != previous {
                cuts.push(audio_cut(timeline, fps, 48_000, frame, previous));
            }
        }
        assert_eq!(actual.audio_cuts, cuts, "fps={fps}, step={step}");
        actual
    }

    #[test]
    fn transition_chunk_includes_both_sources_from_its_first_frame() {
        let plan = check_against_every_frame(&timeline(1), 30, 180, 60);
        assert_eq!(plan.audio_cuts, [192_000]);
        let spans = &plan.spans[2];
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].clip, 0);
        assert_eq!(spans[0].start, 4.0);
        assert!((spans[0].end - (6.0 - 1.0 / 30.0)).abs() < 1e-9);
        assert_eq!(spans[1].clip, 1);
        assert_eq!(spans[1].start, 10.0);
        assert!((spans[1].end - (12.0 - 1.0 / 30.0)).abs() < 1e-9);
    }

    #[test]
    fn transition_between_edits_of_one_clip_unions_both_time_ranges() {
        let plan = check_against_every_frame(&timeline(0), 30, 121, 60);
        let spans = &plan.spans[2];
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start, 4.0);
        assert_eq!(spans[0].end, 10.0);
    }

    #[test]
    fn frames_after_transition_only_need_incoming_clip() {
        let plan = check_against_every_frame(&timeline(1), 30, 181, 60);
        assert_eq!(plan.audio_cuts, [192_000, 288_000]);
        let spans = &plan.spans[3];
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].clip, 1);
        assert_eq!(spans[0].start, 12.0);
    }

    #[test]
    fn fractional_edges_use_the_same_frame_times_as_the_mapper() {
        let mut timeline = timeline(1);
        timeline.transitions.clear();
        for (frame, cuts) in [(11, [17_600, 17_600, 17_601]), (31, [49_601; 3])] {
            let edge = frame as f64 / 30.0;
            for (end, cut) in [edge.next_down(), edge, edge.next_up()]
                .into_iter()
                .zip(cuts)
            {
                timeline.segments[0].end = end;
                let plan = check_against_every_frame(&timeline, 30, 61, 60);
                let last = if end > edge { frame } else { frame - 1 };
                assert_eq!(plan.spans[0][0].end, last as f64 / 30.0);
                assert_eq!(plan.audio_cuts, [cut]);
            }
        }
    }

    #[test]
    fn subframe_edits_only_cut_at_the_first_change_between_sampled_frames() {
        let mut timeline = timeline(0);
        timeline.transitions.clear();
        timeline.segments[0].end = 0.101;
        timeline.segments.insert(
            1,
            TimelineSegment {
                recording_clip: 1,
                start: 0.0,
                end: 0.0025,
                timescale: 1.0,
                ..Default::default()
            },
        );
        let plan = check_against_every_frame(&timeline, 30, 14, 5);
        assert_eq!(plan.spans[0].len(), 1);
        assert_eq!(plan.audio_cuts, [4_849]);
    }

    #[test]
    fn retimed_clips_and_adjacent_transitions_match_across_group_sizes() {
        let mut timeline = timeline(1);
        timeline.segments[0].timescale = 1.5;
        timeline.segments[1].timescale = 0.75;
        timeline.segments.push(TimelineSegment {
            recording_clip: 0,
            start: 20.0,
            end: 21.3,
            timescale: 2.25,
            ..Default::default()
        });
        timeline.transitions[0].duration = 0.37;
        timeline.transitions.push(ClipTransition {
            segment_index: 2,
            kind: ClipTransitionType::FadeThroughBlack,
            duration: 2.0,
        });
        for fps in [24, 30, 60] {
            let total = (timeline.duration() * fps as f64).ceil() as u32;
            for step in [1, 17, 2 * fps, u32::MAX] {
                check_against_every_frame(&timeline, fps, total, step);
            }
        }
    }

    #[test]
    fn fullscreen_holds_pause_a_transition_and_extend_the_last_clip() {
        let mut timeline = timeline(1);
        timeline.text_segments = serde_json::from_value(serde_json::json!([
            {"start": 4.5, "end": 5.5, "layout": "fullscreen"},
            {"start": 11.0, "end": 11.5, "layout": "fullscreen"},
            {"start": 12.0, "end": 13.0}
        ]))
        .unwrap();
        let plan = check_against_every_frame(&timeline, 30, 390, 15);
        assert_eq!(
            plan.audio_cuts,
            [192_000, 216_000, 264_000, 336_000, 528_000, 552_000]
        );
        assert_eq!(
            plan.spans[9],
            [ClipSpan {
                clip: 1,
                start: 10.5,
                end: 10.5
            }]
        );
        assert!(plan.spans[23].is_empty());
    }

    #[test]
    fn missing_or_malformed_mappings_preserve_group_positions() {
        let empty = plan(None, 30, 61, 60, 48_000);
        assert_eq!(empty.spans.len(), 2);
        assert!(empty.spans.iter().all(Vec::is_empty));
        assert!(empty.audio_cuts.is_empty());

        let mut timeline = timeline(1);
        check_against_every_frame(&timeline, 30, 0, 60);
        timeline.transitions[0].duration = f64::NAN;
        for speed in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            timeline.segments[0].timescale = speed;
            check_against_every_frame(&timeline, 30, 121, 60);
        }
    }
}
