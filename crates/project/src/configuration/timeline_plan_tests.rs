use serde_json::json;

use super::{
    CLIP_CURSOR_FADE_SECS, CLOSING_HOLD_TOLERANCE, ClipTransition, ClipTransitionType,
    ImageSegment, StyleSegment, TextLayout, TextSegment, TimelineConfiguration,
    TimelineConfigurationFields, TimelineFrameMapping, TimelineSegment, TimelineSource,
};

fn ref_clips_duration(timeline: &TimelineConfiguration) -> f64 {
    let segment_duration: f64 = timeline
        .segments
        .iter()
        .map(TimelineSegment::duration)
        .sum();
    if timeline.transitions.is_empty() {
        segment_duration
    } else {
        segment_duration
            - timeline
                .outgoing_transitions()
                .flatten()
                .map(|transition| transition.duration)
                .sum::<f64>()
    }
}

fn ref_hold_windows_until(
    timeline: &TimelineConfiguration,
    clips_end: impl FnOnce() -> f64,
) -> Vec<(f64, f64)> {
    if timeline.text_segments.is_empty() {
        return Vec::new();
    }
    let is_hold = |segment: &TextSegment| {
        segment.enabled
            && segment.layout == TextLayout::Fullscreen
            && segment.start >= 0.0
            && segment.end > segment.start
            && segment.end * 1000.0 <= f64::from(u32::MAX)
    };
    if let [title] = timeline.text_segments.as_slice() {
        if !is_hold(title) || title.start > clips_end() + CLOSING_HOLD_TOLERANCE {
            return Vec::new();
        }
        return vec![(title.start, title.end)];
    }
    let mut windows: Vec<(f64, f64)> = timeline
        .text_segments
        .iter()
        .filter(|segment| is_hold(segment))
        .map(|segment| (segment.start, segment.end))
        .collect();
    if windows.is_empty() {
        return windows;
    }
    windows.sort_by(|left, right| left.0.total_cmp(&right.0));
    windows.dedup_by(|next, previous| {
        if next.0 <= previous.1 {
            previous.1 = previous.1.max(next.1);
            true
        } else {
            false
        }
    });
    let clips_end = clips_end();
    let mut held = 0.0;
    for (index, &(start, end)) in windows.iter().enumerate() {
        if start - held > clips_end + CLOSING_HOLD_TOLERANCE {
            windows.truncate(index);
            break;
        }
        held += end - start;
    }
    windows
}

fn ref_hold_windows(timeline: &TimelineConfiguration) -> Vec<(f64, f64)> {
    ref_hold_windows_until(timeline, || ref_clips_duration(timeline))
}

fn ref_held_duration(timeline: &TimelineConfiguration) -> f64 {
    ref_hold_windows(timeline)
        .iter()
        .map(|(start, end)| end - start)
        .sum()
}

fn ref_video_duration(timeline: &TimelineConfiguration) -> f64 {
    let clips_end = ref_clips_duration(timeline);
    if timeline.text_segments.is_empty() {
        return clips_end;
    }
    clips_end + ref_held_duration(timeline)
}

fn ref_duration(timeline: &TimelineConfiguration) -> f64 {
    let mut end = ref_video_duration(timeline);
    let mut include = |start: f64, stop: f64| {
        if start >= 0.0 && stop > start && stop * 1000.0 <= f64::from(u32::MAX) {
            end = end.max(stop);
        }
    };
    for segment in &timeline.audio_segments {
        include(segment.start, segment.end);
    }
    for segment in &timeline.image_segments {
        include(segment.start, segment.end);
    }
    for segment in &timeline.text_segments {
        include(segment.start, segment.end);
    }
    for segment in &timeline.style_segments {
        include(segment.start, segment.end);
    }
    for segment in &timeline.shape_segments {
        include(segment.start, segment.end);
    }
    for segment in &timeline.mask_segments {
        include(segment.start, segment.end);
    }
    end
}

fn ref_last_source<'a>(timeline: &'a TimelineConfiguration) -> Option<TimelineSource<'a>> {
    let (segment_index, segment) = timeline
        .segments
        .iter()
        .enumerate()
        .rfind(|(_, segment)| segment.duration() > 0.0)?;
    Some(TimelineSource {
        source_time: segment.end.next_down(),
        segment_index,
        segment,
    })
}

fn ref_get_segment_time_without_transitions(
    timeline: &TimelineConfiguration,
    frame_time: f64,
) -> Option<(f64, &TimelineSegment, usize, f64)> {
    let mut accum_duration = 0.0;
    for (segment_index, segment) in timeline.segments.iter().enumerate() {
        if frame_time < accum_duration + segment.duration() {
            return segment
                .interpolate_time(frame_time - accum_duration)
                .map(|time| {
                    (
                        time,
                        segment,
                        segment_index,
                        accum_duration + segment.duration(),
                    )
                });
        }
        accum_duration += segment.duration();
    }
    None
}

fn ref_get_frame_mapping_unheld<'a>(
    timeline: &'a TimelineConfiguration,
    frame_time: f64,
) -> Option<TimelineFrameMapping<'a>> {
    if timeline.transitions.is_empty() {
        return ref_get_segment_time_without_transitions(timeline, frame_time).map(
            |(source_time, segment, segment_index, output_end)| TimelineFrameMapping::Single {
                source: TimelineSource {
                    source_time,
                    segment_index,
                    segment,
                },
                output_end,
            },
        );
    }
    let mut segment_start = 0.0;
    let mut incoming: Option<ClipTransition> = None;
    for (segment_index, (segment, next_transition)) in timeline
        .segments
        .iter()
        .zip(timeline.outgoing_transitions())
        .enumerate()
    {
        let incoming_duration = incoming.as_ref().map_or(0.0, |value| value.duration);
        if let Some(transition) = incoming {
            let output_end = segment_start + transition.duration;
            if frame_time >= segment_start && frame_time < output_end {
                let elapsed = frame_time - segment_start;
                let outgoing_segment = &timeline.segments[segment_index - 1];
                let outgoing_time = outgoing_segment.interpolate_time(
                    outgoing_segment.duration() - transition.duration + elapsed,
                )?;
                let incoming_time = segment.interpolate_time(elapsed)?;
                return Some(TimelineFrameMapping::Transition {
                    outgoing: TimelineSource {
                        source_time: outgoing_time,
                        segment_index: segment_index - 1,
                        segment: outgoing_segment,
                    },
                    incoming: TimelineSource {
                        source_time: incoming_time,
                        segment_index,
                        segment,
                    },
                    kind: transition.kind,
                    progress: (elapsed / transition.duration).clamp(0.0, 1.0),
                    duration: transition.duration,
                    output_end,
                });
            }
        }
        let next_duration = next_transition.as_ref().map_or(0.0, |value| value.duration);
        let single_start = segment_start + incoming_duration;
        let output_end = segment_start + (segment.duration() - next_duration);
        if frame_time >= single_start && frame_time < output_end {
            let source_time = segment.interpolate_time(frame_time - segment_start)?;
            return Some(TimelineFrameMapping::Single {
                source: TimelineSource {
                    source_time,
                    segment_index,
                    segment,
                },
                output_end,
            });
        }
        segment_start = output_end;
        incoming = next_transition;
    }
    None
}

fn ref_held_time_before(windows: &[(f64, f64)], time: f64) -> f64 {
    windows
        .iter()
        .map(|(start, end)| (time.min(*end) - start).max(0.0))
        .sum()
}

fn ref_active_hold_window(windows: &[(f64, f64)], time: f64) -> Option<(f64, f64)> {
    windows
        .iter()
        .find(|(start, end)| time >= *start && time < *end)
        .copied()
}

fn ref_effective_to_output(windows: &[(f64, f64)], effective: f64) -> f64 {
    let mut output = effective;
    for (start, end) in windows {
        if output >= *start {
            output += end - start;
        } else {
            break;
        }
    }
    output
}

fn ref_get_frame_mapping<'a>(
    timeline: &'a TimelineConfiguration,
    frame_time: f64,
) -> Option<TimelineFrameMapping<'a>> {
    if timeline.text_segments.is_empty() {
        return ref_get_frame_mapping_unheld(timeline, frame_time);
    }
    let holds = ref_hold_windows(timeline);
    if holds.is_empty() {
        return ref_get_frame_mapping_unheld(timeline, frame_time);
    }
    if let Some((hold_start, hold_end)) = ref_active_hold_window(&holds, frame_time) {
        let effective = hold_start - ref_held_time_before(&holds, hold_start);
        let source = match ref_get_frame_mapping_unheld(timeline, effective) {
            Some(
                TimelineFrameMapping::Single { source, .. }
                | TimelineFrameMapping::Hold { source, .. },
            ) => source,
            Some(TimelineFrameMapping::Transition { incoming, .. }) => incoming,
            None if (effective - ref_clips_duration(timeline)).abs() <= CLOSING_HOLD_TOLERANCE => {
                ref_last_source(timeline)?
            }
            None => return None,
        };
        return Some(TimelineFrameMapping::Hold {
            source,
            output_end: hold_end,
        });
    }
    let effective = frame_time - ref_held_time_before(&holds, frame_time);
    let next_hold_start = holds
        .iter()
        .map(|(start, _)| *start)
        .find(|start| *start > frame_time);
    let clamp_end = |output_end: f64| {
        let output_end = ref_effective_to_output(&holds, output_end);
        next_hold_start.map_or(output_end, |hold| output_end.min(hold))
    };
    Some(match ref_get_frame_mapping_unheld(timeline, effective)? {
        TimelineFrameMapping::Single { source, output_end } => TimelineFrameMapping::Single {
            source,
            output_end: clamp_end(output_end),
        },
        TimelineFrameMapping::Transition {
            outgoing,
            incoming,
            kind,
            progress,
            duration,
            output_end,
        } => TimelineFrameMapping::Transition {
            outgoing,
            incoming,
            kind,
            progress,
            duration,
            output_end: clamp_end(output_end),
        },
        hold @ TimelineFrameMapping::Hold { .. } => hold,
    })
}

fn ref_cursor_visibility_at(timeline: &TimelineConfiguration, output_time: f64) -> f64 {
    if !timeline.segments.iter().any(TimelineSegment::hides_cursor) {
        return 1.0;
    }
    let mut windows: Vec<(f64, f64)> = Vec::new();
    let mut segment_start = 0.0;
    for (segment, transition) in timeline
        .segments
        .iter()
        .zip(timeline.outgoing_transitions())
    {
        let next_duration = transition.map_or(0.0, |transition| transition.duration);
        let end = segment_start + segment.duration() - next_duration;
        if segment.hides_cursor() {
            match windows.last_mut() {
                Some(last) if (last.1 - segment_start).abs() < 1e-9 => last.1 = end,
                _ => windows.push((segment_start, end)),
            }
        }
        segment_start = end;
    }
    let total = segment_start;
    let holds = ref_hold_windows(timeline);
    let time = output_time - ref_held_time_before(&holds, output_time);
    for &(start, end) in &windows {
        if time < start || time >= end {
            continue;
        }
        let from_start = if start <= 1e-9 {
            f64::INFINITY
        } else {
            time - start
        };
        let from_end = if end >= total - 1e-9 {
            f64::INFINITY
        } else {
            end - time
        };
        let edge = from_start.min(from_end);
        if edge >= CLIP_CURSOR_FADE_SECS {
            return 0.0;
        }
        let t = (edge / CLIP_CURSOR_FADE_SECS).clamp(0.0, 1.0);
        return 1.0 - t * t * (3.0 - 2.0 * t);
    }
    1.0
}

#[derive(Debug, PartialEq)]
struct SourceSnapshot {
    source_time: u64,
    segment_index: usize,
    segment_address: usize,
}

fn source_snapshot(source: TimelineSource<'_>) -> SourceSnapshot {
    SourceSnapshot {
        source_time: source.source_time.to_bits(),
        segment_index: source.segment_index,
        segment_address: source.segment as *const TimelineSegment as usize,
    }
}

#[derive(Debug, PartialEq)]
enum MappingSnapshot {
    Single {
        source: SourceSnapshot,
        output_end: u64,
    },
    Transition {
        outgoing: SourceSnapshot,
        incoming: SourceSnapshot,
        kind: ClipTransitionType,
        progress: u64,
        duration: u64,
        output_end: u64,
    },
    Hold {
        source: SourceSnapshot,
        output_end: u64,
    },
}

fn mapping_snapshot(mapping: Option<TimelineFrameMapping<'_>>) -> Option<MappingSnapshot> {
    mapping.map(|mapping| match mapping {
        TimelineFrameMapping::Single { source, output_end } => MappingSnapshot::Single {
            source: source_snapshot(source),
            output_end: output_end.to_bits(),
        },
        TimelineFrameMapping::Transition {
            outgoing,
            incoming,
            kind,
            progress,
            duration,
            output_end,
        } => MappingSnapshot::Transition {
            outgoing: source_snapshot(outgoing),
            incoming: source_snapshot(incoming),
            kind,
            progress: progress.to_bits(),
            duration: duration.to_bits(),
            output_end: output_end.to_bits(),
        },
        TimelineFrameMapping::Hold { source, output_end } => MappingSnapshot::Hold {
            source: source_snapshot(source),
            output_end: output_end.to_bits(),
        },
    })
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn chance(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

fn text_segment(start: f64, end: f64, layout: TextLayout, enabled: bool) -> TextSegment {
    let mut segment: TextSegment = serde_json::from_value(json!({
        "start": 0.0,
        "end": 1.0,
        "layout": "overlay",
        "enabled": enabled,
    }))
    .unwrap();
    segment.start = start;
    segment.end = end;
    segment.layout = layout;
    segment.enabled = enabled;
    segment
}

fn random_timeline(rng: &mut Rng) -> TimelineConfiguration {
    let segment_count = rng.below(14) as usize;
    let mut segments = Vec::with_capacity(segment_count);
    for index in 0..segment_count {
        let base_start = (index as f64) * 0.25 + (rng.below(4) as f64) * 0.125;
        let base_end = base_start + 0.25 + (rng.below(16) as f64) * 0.25;
        let (start, end) = if rng.chance(29) {
            match rng.below(8) {
                0 => (f64::NAN, 1.0),
                1 => (0.0, f64::NAN),
                2 => (0.0, f64::INFINITY),
                3 => (-1.0, 2.0),
                4 => (3.0, 1.0),
                5 => (0.0, 0.0),
                6 => (f64::NEG_INFINITY, 1.0),
                _ => (0.0, f64::INFINITY),
            }
        } else {
            (base_start, base_end)
        };
        let timescale = if rng.chance(37) {
            [0.0, -1.0, f64::NAN, f64::INFINITY, 1e-100][rng.below(5) as usize]
        } else {
            [0.25, 0.5, 1.0, 1.5, 2.0, 8.0][rng.below(6) as usize]
        };
        segments.push(TimelineSegment {
            recording_clip: rng.below(3) as u32,
            timescale,
            start,
            end,
            name: None,
            speed_audio_mode: None,
            volume: None,
            hide_cursor: match rng.below(5) {
                0 => Some(true),
                1 => Some(false),
                _ => None,
            },
            voice_eq: None,
        });
    }

    let mut transitions = Vec::new();
    if segment_count >= 2 && rng.chance(2) {
        for index in 1..segment_count {
            if rng.chance(3) {
                let duration = if rng.chance(11) {
                    [0.0, -0.25, 1e-9, f64::NAN, f64::INFINITY, 10.0][rng.below(6) as usize]
                } else {
                    [0.05, 0.1, 0.25, 0.5, 1.0][rng.below(5) as usize]
                };
                transitions.push(ClipTransition {
                    segment_index: index as u32,
                    kind: ClipTransitionType::ALL[rng.below(12) as usize],
                    duration,
                });
            }
        }
    }

    let text_count = if rng.chance(2) {
        0
    } else {
        rng.below(8) as usize
    };
    let mut text_segments = Vec::with_capacity(text_count);
    for index in 0..text_count {
        let mut start = (index as f64) * 0.75 + (rng.below(8) as f64) * 0.25;
        let mut end = start + 0.25 + (rng.below(12) as f64) * 0.25;
        if rng.chance(19) {
            match rng.below(8) {
                0 => start = f64::NAN,
                1 => end = f64::NAN,
                2 => end = f64::INFINITY,
                3 => start = -1.0,
                4 => {
                    start = 3.0;
                    end = 2.0;
                }
                5 => {
                    start = 1.0;
                    end = 1.0;
                }
                6 => start = 1e10,
                _ => end = 1e10,
            }
        }
        let layout = if rng.below(5) < 4 {
            TextLayout::Fullscreen
        } else {
            TextLayout::Overlay
        };
        let enabled = !rng.chance(6);
        text_segments.push(text_segment(start, end, layout, enabled));
    }

    let mut style_segments = Vec::new();
    if rng.chance(3) {
        let start = (rng.below(12) as f64) * 0.5 - 0.25;
        let end = start + (rng.below(10) as f64) * 0.5;
        style_segments.push(StyleSegment {
            start,
            end,
            ..Default::default()
        });
    }
    let mut image_segments = Vec::new();
    if rng.chance(3) {
        let start = (rng.below(12) as f64) * 0.5 - 0.25;
        let end = start + (rng.below(10) as f64) * 0.5;
        image_segments.push(ImageSegment {
            start,
            end,
            ..Default::default()
        });
    }

    TimelineConfiguration::new(TimelineConfigurationFields {
        segments,
        transitions,
        text_segments,
        style_segments,
        image_segments,
        ..Default::default()
    })
}

fn sample_times(timeline: &TimelineConfiguration) -> Vec<f64> {
    let duration = ref_duration(timeline);
    let mut times = vec![
        -1.0,
        -0.0,
        0.0,
        f64::MIN_POSITIVE,
        0.01,
        0.5,
        1.0,
        2.0,
        5.0,
        15.0,
        60.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    for (start, end) in ref_hold_windows(timeline) {
        times.extend([start, end, start + (end - start) * 0.5, start - 1e-9]);
    }
    if duration.is_finite() && duration.abs() < 1e9 && duration > 0.0 {
        for index in 0..64 {
            times.push(duration * index as f64 / 48.0);
        }
    }
    times
}

fn assert_timeline_matches_reference(timeline: &TimelineConfiguration, label: &str) {
    let holds = timeline.hold_windows();
    let ref_holds = ref_hold_windows(timeline);
    let bits = |windows: &[(f64, f64)]| {
        windows
            .iter()
            .map(|(start, end)| (start.to_bits(), end.to_bits()))
            .collect::<Vec<_>>()
    };
    assert_eq!(bits(&holds), bits(&ref_holds), "{label} holds");
    assert_eq!(
        timeline.held_duration().to_bits(),
        ref_held_duration(timeline).to_bits(),
        "{label} held_duration"
    );
    assert_eq!(
        timeline.clips_duration().to_bits(),
        ref_clips_duration(timeline).to_bits(),
        "{label} clips_duration"
    );
    assert_eq!(
        timeline.video_duration().to_bits(),
        ref_video_duration(timeline).to_bits(),
        "{label} video_duration"
    );
    assert_eq!(
        timeline.duration().to_bits(),
        ref_duration(timeline).to_bits(),
        "{label} duration"
    );
    let times = sample_times(timeline);
    for &time in &times {
        assert_eq!(
            mapping_snapshot(timeline.get_frame_mapping(time)),
            mapping_snapshot(ref_get_frame_mapping(timeline, time)),
            "{label} mapping at {time:?}"
        );
        assert_eq!(
            timeline.cursor_visibility_at(time).to_bits(),
            ref_cursor_visibility_at(timeline, time).to_bits(),
            "{label} cursor visibility at {time:?}"
        );
        assert_eq!(
            timeline.plan().held_time_before(time).to_bits(),
            ref_held_time_before(&ref_holds, time).to_bits(),
            "{label} held_time_before at {time:?}"
        );
    }
}

#[test]
fn timeline_plan_matches_reference_across_randomized_timelines() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for iteration in 0..250 {
        let timeline = random_timeline(&mut rng);
        assert_timeline_matches_reference(&timeline, &format!("iteration {iteration}"));
    }
}

#[test]
fn timeline_plan_invalidates_after_mutation() {
    let mut timeline = random_timeline(&mut Rng(0x1234_5678_9abc_def0));
    assert_timeline_matches_reference(&timeline, "initial");
    timeline.segments.truncate(1);
    timeline.text_segments.clear();
    timeline.transitions.clear();
    assert_timeline_matches_reference(&timeline, "after truncate");
    timeline.segments.push(TimelineSegment {
        recording_clip: 2,
        timescale: 1.0,
        start: 1.0,
        end: 3.0,
        ..Default::default()
    });
    assert_timeline_matches_reference(&timeline, "after push");
    if let Some(segment) = timeline.segments.first_mut() {
        segment.end = 9.0;
    }
    assert_timeline_matches_reference(&timeline, "after element mutation");
    timeline
        .text_segments
        .push(text_segment(0.0, 1.0, TextLayout::Fullscreen, true));
    assert_timeline_matches_reference(&timeline, "after adding hold");
    timeline.segments[0].hide_cursor = Some(true);
    assert_timeline_matches_reference(&timeline, "after hide cursor mutation");
}

#[test]
fn timeline_plan_cloning_preserves_cached_plan_and_mutation_safety() {
    let timeline = random_timeline(&mut Rng(0xdead_beef_cafe_f00d));
    let mut clone = timeline.clone();
    assert_timeline_matches_reference(&clone, "clone");
    clone.text_segments.clear();
    clone.transitions.clear();
    assert_timeline_matches_reference(&clone, "mutated clone");
    assert_timeline_matches_reference(&timeline, "original");
}
