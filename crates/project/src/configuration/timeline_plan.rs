use std::{
    ops::Deref,
    sync::{Arc, Mutex, OnceLock},
};

use super::{
    CLIP_CURSOR_FADE_SECS, CLOSING_HOLD_TOLERANCE, ClipTransition, TextLayout,
    TimelineConfiguration, TimelineFrameMapping, TimelineSegment, TimelineSource,
    valid_track_interval,
};

const DEFAULT_JOIN_SAMPLE_RATE: u32 = 48_000;

#[derive(Clone, Debug, Default)]
pub struct HoldWindows(Option<Arc<[(f64, f64)]>>);

impl HoldWindows {
    fn new(windows: Vec<(f64, f64)>) -> Self {
        if windows.is_empty() {
            Self(None)
        } else {
            Self(Some(windows.into()))
        }
    }

    fn as_slice(&self) -> &[(f64, f64)] {
        self.0.as_deref().unwrap_or(&[])
    }
}

impl Deref for HoldWindows {
    type Target = [(f64, f64)];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl<'a> IntoIterator for &'a HoldWindows {
    type Item = &'a (f64, f64);
    type IntoIter = std::slice::Iter<'a, (f64, f64)>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

impl PartialEq for HoldWindows {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl serde::Serialize for HoldWindows {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.as_slice().serialize(serializer)
    }
}

impl PartialEq<Vec<(f64, f64)>> for HoldWindows {
    fn eq(&self, other: &Vec<(f64, f64)>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<const N: usize> PartialEq<[(f64, f64); N]> for HoldWindows {
    fn eq(&self, other: &[(f64, f64); N]) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl PartialEq<&[(f64, f64)]> for HoldWindows {
    fn eq(&self, other: &&[(f64, f64)]) -> bool {
        self.as_slice() == *other
    }
}

pub struct TimelinePlan {
    uses_transitions: bool,
    durations: Vec<f64>,
    outgoing: Vec<Option<ClipTransition>>,
    single_starts: Vec<f64>,
    single_ends: Vec<f64>,
    single_ends_held: Vec<f64>,
    transition_starts: Vec<f64>,
    transition_ends: Vec<f64>,
    transition_ends_held: Vec<f64>,
    mapping_fast: bool,
    no_transition_ends: Vec<f64>,
    no_transition_ends_monotonic: bool,
    holds: HoldWindows,
    held_prefix: Vec<f64>,
    held_effective_starts: Vec<f64>,
    held_duration: f64,
    clips_duration: f64,
    video_duration: f64,
    duration: f64,
    last_positive_segment: Option<usize>,
    cursor_has_hidden: bool,
    cursor_windows: Vec<(f64, f64)>,
    cursor_total: f64,
    cursor_windows_sorted: bool,
    reveals_camera: bool,
    hard_cut_output_times: Vec<f64>,
    join_cache_48k: OnceLock<Arc<[usize]>>,
    join_cache_other: Mutex<Vec<(u32, Arc<[usize]>)>>,
    audio_end_cache_48k: OnceLock<Arc<[usize]>>,
    audio_end_cache_other: Mutex<Vec<(u32, Arc<[usize]>)>>,
}

impl std::fmt::Debug for TimelinePlan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TimelinePlan")
            .field("uses_transitions", &self.uses_transitions)
            .field("segments", &self.single_ends.len())
            .field("holds", &self.holds.len())
            .field("duration", &self.duration)
            .finish()
    }
}

enum OutputDomain {
    Unheld,
    Held,
}

fn le(left: f64, right: f64) -> bool {
    left <= right
}

fn effective_to_output_exact(windows: &[(f64, f64)], effective: f64) -> f64 {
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

fn hold_windows_for(timeline: &TimelineConfiguration, clips_end: f64) -> Vec<(f64, f64)> {
    if timeline.text_segments.is_empty() {
        return Vec::new();
    }
    let is_hold = |segment: &super::TextSegment| {
        segment.enabled
            && segment.layout == TextLayout::Fullscreen
            && valid_track_interval(segment.start, segment.end)
    };
    if let [title] = timeline.text_segments.as_slice() {
        if !is_hold(title) || title.start > clips_end + CLOSING_HOLD_TOLERANCE {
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

impl TimelineConfiguration {
    pub(crate) fn build_timeline_plan(&self) -> TimelinePlan {
        let durations: Vec<f64> = self
            .segments
            .iter()
            .map(TimelineSegment::duration)
            .collect();
        let outgoing: Vec<Option<ClipTransition>> = self.outgoing_transitions().collect();
        let segment_duration: f64 = self.segments.iter().map(TimelineSegment::duration).sum();
        let clips_duration = if self.transitions.is_empty() {
            segment_duration
        } else {
            segment_duration
                - outgoing
                    .iter()
                    .flatten()
                    .map(|transition| transition.duration)
                    .sum::<f64>()
        };
        let holds = hold_windows_for(self, clips_duration);
        let held_duration: f64 = holds.iter().map(|(start, end)| end - start).sum::<f64>();
        let video_duration = if self.text_segments.is_empty() {
            clips_duration
        } else {
            clips_duration + held_duration
        };
        let mut duration = video_duration;
        let mut include = |start: f64, stop: f64| {
            if valid_track_interval(start, stop) {
                duration = duration.max(stop);
            }
        };
        for segment in &self.audio_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.image_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.text_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.style_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.shape_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.mask_segments {
            include(segment.start, segment.end);
        }

        let mut held_prefix = Vec::with_capacity(holds.len() + 1);
        held_prefix.push(if holds.is_empty() { -0.0 } else { 0.0 });
        let mut running_held = if holds.is_empty() { -0.0 } else { 0.0 };
        for &(start, end) in &holds {
            running_held += end - start;
            held_prefix.push(running_held);
        }
        let held_effective_starts: Vec<f64> = holds
            .iter()
            .enumerate()
            .map(|(index, &(start, _))| start - held_prefix[index])
            .collect();

        let mut no_transition_ends = Vec::with_capacity(self.segments.len());
        let mut no_transition_starts = Vec::with_capacity(self.segments.len());
        let mut accum = 0.0;
        for &segment_duration in &durations {
            no_transition_starts.push(accum);
            let end = accum + segment_duration;
            no_transition_ends.push(end);
            accum += segment_duration;
        }
        let no_transition_ends_monotonic =
            no_transition_ends.windows(2).all(|pair| pair[0] <= pair[1]);

        let uses_transitions = !self.transitions.is_empty();
        let mut single_starts = Vec::with_capacity(self.segments.len());
        let mut single_ends = Vec::with_capacity(self.segments.len());
        let mut transition_starts = Vec::new();
        let mut transition_ends = Vec::new();
        let mut mapping_fast = true;
        if uses_transitions {
            transition_starts.reserve(self.segments.len());
            transition_ends.reserve(self.segments.len());
            let mut segment_start = 0.0;
            for (index, &segment_duration) in durations.iter().enumerate() {
                let incoming = if index > 0 { outgoing[index - 1] } else { None };
                let incoming_duration = incoming.map_or(0.0, |transition| transition.duration);
                let single_start = segment_start + incoming_duration;
                let next_duration = outgoing[index].map_or(0.0, |transition| transition.duration);
                let output_end = segment_start + (segment_duration - next_duration);
                transition_starts.push(segment_start);
                transition_ends.push(segment_start + incoming_duration);
                single_starts.push(single_start);
                single_ends.push(output_end);
                if !(le(segment_start, single_start) && le(single_start, output_end)) {
                    mapping_fast = false;
                }
                if incoming.is_some() && !le(single_start, output_end) {
                    mapping_fast = false;
                }
                segment_start = output_end;
            }
            if transition_starts
                .windows(2)
                .any(|pair| !le(pair[0], pair[1]))
            {
                mapping_fast = false;
            }
        } else {
            single_starts.clone_from(&no_transition_starts);
            single_ends.clone_from(&no_transition_ends);
            mapping_fast = no_transition_ends_monotonic;
        }

        let single_ends_held: Vec<f64> = single_ends
            .iter()
            .map(|&end| effective_to_output_exact(&holds, end))
            .collect();
        let transition_ends_held: Vec<f64> = if uses_transitions {
            transition_ends
                .iter()
                .map(|&end| effective_to_output_exact(&holds, end))
                .collect()
        } else {
            Vec::new()
        };

        let last_positive_segment = self
            .segments
            .iter()
            .enumerate()
            .rfind(|(_, segment)| segment.duration() > 0.0)
            .map(|(index, _)| index);

        let mut cursor_windows: Vec<(f64, f64)> = Vec::new();
        let mut cursor_segment_start = 0.0;
        for (index, segment) in self.segments.iter().enumerate() {
            let next_duration = outgoing[index].map_or(0.0, |transition| transition.duration);
            let end = cursor_segment_start + segment.duration() - next_duration;
            if segment.hides_cursor() {
                match cursor_windows.last_mut() {
                    Some(last) if (last.1 - cursor_segment_start).abs() < 1e-9 => last.1 = end,
                    _ => cursor_windows.push((cursor_segment_start, end)),
                }
            }
            cursor_segment_start = end;
        }
        let cursor_has_hidden = self.segments.iter().any(TimelineSegment::hides_cursor);
        let cursor_windows_sorted = cursor_windows
            .iter()
            .all(|(start, end)| start.is_finite() && end.is_finite() && start <= end)
            && cursor_windows.windows(2).all(|pair| pair[0].1 <= pair[1].0);
        let reveals_camera = self.style_segments.iter().any(|segment| {
            segment.is_active_at(segment.start)
                && segment
                    .overrides
                    .camera
                    .as_ref()
                    .is_some_and(|camera| !camera.hide)
        });

        let mut hard_cut_output_times = Vec::new();
        if self.segments.len() >= 2 {
            let mut effective = 0.0;
            for (index, segment) in self.segments.iter().enumerate() {
                let transition = self
                    .effective_transition(index)
                    .map(|transition| transition.duration);
                effective -= transition.unwrap_or(0.0);
                if index > 0 && transition.is_none() {
                    let previous = &self.segments[index - 1];
                    let continues = previous.recording_clip == segment.recording_clip
                        && (previous.end - segment.start).abs() < 1e-6;
                    if !continues {
                        hard_cut_output_times.push(effective_to_output_exact(&holds, effective));
                    }
                }
                effective += segment.duration();
            }
        }

        TimelinePlan {
            uses_transitions,
            durations,
            outgoing,
            single_starts,
            single_ends,
            single_ends_held,
            transition_starts,
            transition_ends,
            transition_ends_held,
            mapping_fast,
            no_transition_ends,
            no_transition_ends_monotonic,
            holds: HoldWindows::new(holds),
            held_prefix,
            held_effective_starts,
            held_duration,
            clips_duration,
            video_duration,
            duration,
            last_positive_segment,
            cursor_has_hidden,
            cursor_windows,
            cursor_total: cursor_segment_start,
            cursor_windows_sorted,
            reveals_camera,
            hard_cut_output_times,
            join_cache_48k: OnceLock::new(),
            join_cache_other: Mutex::new(Vec::new()),
            audio_end_cache_48k: OnceLock::new(),
            audio_end_cache_other: Mutex::new(Vec::new()),
        }
    }
}

impl TimelinePlan {
    pub(crate) fn holds(&self) -> HoldWindows {
        self.holds.clone()
    }

    fn hold_slice(&self) -> &[(f64, f64)] {
        self.holds.as_slice()
    }

    pub(crate) fn clips_duration(&self) -> f64 {
        self.clips_duration
    }

    pub(crate) fn video_duration(&self) -> f64 {
        self.video_duration
    }

    pub(crate) fn duration(&self) -> f64 {
        self.duration
    }

    pub(crate) fn held_duration(&self) -> f64 {
        self.held_duration
    }

    pub(crate) fn reveals_camera(&self) -> bool {
        self.reveals_camera
    }

    pub(crate) fn held_time_before(&self, time: f64) -> f64 {
        if self.hold_slice().is_empty() {
            return -0.0;
        }
        if time.is_nan() {
            return self.held_prefix[self.hold_slice().len()];
        }
        let k = self
            .hold_slice()
            .partition_point(|(start, _)| *start <= time);
        if k > 0 && time < self.hold_slice()[k - 1].1 {
            self.held_prefix[k - 1] + (time - self.hold_slice()[k - 1].0)
        } else {
            self.held_prefix[k]
        }
    }

    pub(crate) fn active_hold_window(&self, time: f64) -> Option<(f64, f64)> {
        if self.hold_slice().is_empty() || !time.is_finite() {
            return None;
        }
        let k = self
            .hold_slice()
            .partition_point(|(start, _)| *start <= time);
        if k > 0 && time < self.hold_slice()[k - 1].1 {
            Some(self.hold_slice()[k - 1])
        } else {
            None
        }
    }

    pub(crate) fn effective_to_output(&self, effective: f64) -> f64 {
        if self.hold_slice().is_empty() {
            return effective;
        }
        let count = self
            .held_effective_starts
            .partition_point(|start| *start <= effective);
        effective + self.held_prefix[count]
    }

    fn last_source<'a>(&self, timeline: &'a TimelineConfiguration) -> Option<TimelineSource<'a>> {
        let segment_index = self.last_positive_segment?;
        let segment = &timeline.segments[segment_index];
        Some(TimelineSource {
            source_time: segment.end.next_down(),
            segment_index,
            segment,
        })
    }

    fn interpolate(&self, segment: &TimelineSegment, index: usize, tick: f64) -> Option<f64> {
        if tick > self.durations[index] {
            None
        } else {
            Some(segment.start + tick * segment.timescale)
        }
    }

    fn transition_mapping<'a>(
        &self,
        timeline: &'a TimelineConfiguration,
        frame_time: f64,
        segment_index: usize,
        transition: ClipTransition,
        output_domain: &OutputDomain,
    ) -> Option<TimelineFrameMapping<'a>> {
        let segment_start = self.transition_starts[segment_index];
        let elapsed = frame_time - segment_start;
        let outgoing_segment = &timeline.segments[segment_index - 1];
        let outgoing_tick = self.durations[segment_index - 1] - transition.duration + elapsed;
        let outgoing_time = self.interpolate(outgoing_segment, segment_index - 1, outgoing_tick)?;
        let segment = &timeline.segments[segment_index];
        let incoming_time = self.interpolate(segment, segment_index, elapsed)?;
        let output_end = match output_domain {
            OutputDomain::Unheld => self.transition_ends[segment_index],
            OutputDomain::Held => self.transition_ends_held[segment_index],
        };
        Some(TimelineFrameMapping::Transition {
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
        })
    }

    fn mapping_unheld<'a>(
        &self,
        timeline: &'a TimelineConfiguration,
        frame_time: f64,
        output_domain: OutputDomain,
    ) -> Option<TimelineFrameMapping<'a>> {
        if !self.uses_transitions {
            let index = if self.mapping_fast && frame_time.is_finite() {
                self.single_ends.partition_point(|end| *end <= frame_time)
            } else {
                self.single_ends.iter().position(|end| frame_time < *end)?
            };
            if index >= timeline.segments.len() {
                return None;
            }
            let segment = &timeline.segments[index];
            let source_time =
                self.interpolate(segment, index, frame_time - self.single_starts[index])?;
            let output_end = match output_domain {
                OutputDomain::Unheld => self.single_ends[index],
                OutputDomain::Held => self.single_ends_held[index],
            };
            return Some(TimelineFrameMapping::Single {
                source: TimelineSource {
                    source_time,
                    segment_index: index,
                    segment,
                },
                output_end,
            });
        }

        if self.mapping_fast && frame_time.is_finite() {
            let upper = self
                .transition_starts
                .partition_point(|start| *start <= frame_time);
            let index = upper.checked_sub(1)?;
            let segment_start = self.transition_starts[index];
            let incoming = if index > 0 {
                self.outgoing[index - 1]
            } else {
                None
            };
            if let Some(transition) = incoming {
                let transition_end = self.transition_ends[index];
                if frame_time >= segment_start && frame_time < transition_end {
                    return self.transition_mapping(
                        timeline,
                        frame_time,
                        index,
                        transition,
                        &output_domain,
                    );
                }
            }
            let single_start = self.single_starts[index];
            let single_end = self.single_ends[index];
            if frame_time >= single_start && frame_time < single_end {
                let segment = &timeline.segments[index];
                let source_time = self.interpolate(segment, index, frame_time - segment_start)?;
                let output_end = match output_domain {
                    OutputDomain::Unheld => single_end,
                    OutputDomain::Held => self.single_ends_held[index],
                };
                return Some(TimelineFrameMapping::Single {
                    source: TimelineSource {
                        source_time,
                        segment_index: index,
                        segment,
                    },
                    output_end,
                });
            }
            return None;
        }

        for index in 0..timeline.segments.len() {
            let segment_start = self.transition_starts[index];
            let incoming = if index > 0 {
                self.outgoing[index - 1]
            } else {
                None
            };
            if let Some(transition) = incoming {
                let transition_end = self.transition_ends[index];
                if frame_time >= segment_start && frame_time < transition_end {
                    return self.transition_mapping(
                        timeline,
                        frame_time,
                        index,
                        transition,
                        &output_domain,
                    );
                }
            }
            let single_start = self.single_starts[index];
            let single_end = self.single_ends[index];
            if frame_time >= single_start && frame_time < single_end {
                let segment = &timeline.segments[index];
                let source_time = self.interpolate(segment, index, frame_time - segment_start)?;
                let output_end = match output_domain {
                    OutputDomain::Unheld => single_end,
                    OutputDomain::Held => self.single_ends_held[index],
                };
                return Some(TimelineFrameMapping::Single {
                    source: TimelineSource {
                        source_time,
                        segment_index: index,
                        segment,
                    },
                    output_end,
                });
            }
        }
        None
    }

    pub(crate) fn get_frame_mapping<'a>(
        &self,
        timeline: &'a TimelineConfiguration,
        frame_time: f64,
    ) -> Option<TimelineFrameMapping<'a>> {
        if self.hold_slice().is_empty() {
            return self.mapping_unheld(timeline, frame_time, OutputDomain::Unheld);
        }

        if frame_time.is_finite() {
            let k = self
                .hold_slice()
                .partition_point(|(start, _)| *start <= frame_time);
            if k > 0 && frame_time < self.hold_slice()[k - 1].1 {
                let (_, hold_end) = self.hold_slice()[k - 1];
                let effective = self.held_effective_starts[k - 1];
                let source = match self.mapping_unheld(timeline, effective, OutputDomain::Unheld) {
                    Some(
                        TimelineFrameMapping::Single { source, .. }
                        | TimelineFrameMapping::Hold { source, .. },
                    ) => source,
                    Some(TimelineFrameMapping::Transition { incoming, .. }) => incoming,
                    None if (effective - self.clips_duration).abs() <= CLOSING_HOLD_TOLERANCE => {
                        self.last_source(timeline)?
                    }
                    None => return None,
                };
                return Some(TimelineFrameMapping::Hold {
                    source,
                    output_end: hold_end,
                });
            }
            let held_before = self.held_prefix[k];
            let effective = frame_time - held_before;
            let next_hold_start = self.hold_slice().get(k).map(|(start, _)| *start);
            let clamp_end =
                |output_end: f64| next_hold_start.map_or(output_end, |hold| output_end.min(hold));
            return Some(
                match self.mapping_unheld(timeline, effective, OutputDomain::Held)? {
                    TimelineFrameMapping::Single { source, output_end } => {
                        TimelineFrameMapping::Single {
                            source,
                            output_end: clamp_end(output_end),
                        }
                    }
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
                },
            );
        }

        let mut sum = -0.0_f64;
        for &(start, end) in self.hold_slice() {
            sum += (frame_time.min(end) - start).max(0.0);
        }
        let next_hold_start = self
            .hold_slice()
            .iter()
            .map(|(start, _)| *start)
            .find(|start| *start > frame_time);
        let effective = frame_time - sum;
        let clamp_end =
            |output_end: f64| next_hold_start.map_or(output_end, |hold| output_end.min(hold));
        Some(
            match self.mapping_unheld(timeline, effective, OutputDomain::Held)? {
                TimelineFrameMapping::Single { source, output_end } => {
                    TimelineFrameMapping::Single {
                        source,
                        output_end: clamp_end(output_end),
                    }
                }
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
            },
        )
    }

    pub(crate) fn cursor_visibility_at(&self, output_time: f64) -> f64 {
        if !self.cursor_has_hidden {
            return 1.0;
        }
        let time = output_time - self.held_time_before(output_time);
        let window = |start: f64, end: f64| {
            Self::cursor_visibility_in_window(time, start, end, self.cursor_total)
        };
        if self.cursor_windows_sorted && time.is_finite() {
            let upper = self
                .cursor_windows
                .partition_point(|(start, _)| *start <= time);
            if let Some(index) = upper.checked_sub(1) {
                let (start, end) = self.cursor_windows[index];
                if time >= start && time < end {
                    return window(start, end);
                }
            }
            return 1.0;
        }
        for &(start, end) in &self.cursor_windows {
            if time < start || time >= end {
                continue;
            }
            return window(start, end);
        }
        1.0
    }

    fn cursor_visibility_in_window(time: f64, start: f64, end: f64, total: f64) -> f64 {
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
        1.0 - t * t * (3.0 - 2.0 * t)
    }

    pub(crate) fn hard_cut_joins(&self, sample_rate: u32) -> Arc<[usize]> {
        if sample_rate == DEFAULT_JOIN_SAMPLE_RATE {
            let joins = self
                .join_cache_48k
                .get_or_init(|| self.compute_join_samples(sample_rate));
            return Arc::clone(joins);
        }
        let mut cache = self.join_cache_other.lock().unwrap();
        if let Some((_, joins)) = cache.iter().find(|(rate, _)| *rate == sample_rate) {
            return Arc::clone(joins);
        }
        let joins = self.compute_join_samples(sample_rate);
        cache.push((sample_rate, Arc::clone(&joins)));
        joins
    }

    fn compute_join_samples(&self, sample_rate: u32) -> Arc<[usize]> {
        let mut joins: Vec<usize> = self
            .hard_cut_output_times
            .iter()
            .map(|time| (*time * f64::from(sample_rate)).round() as usize)
            .collect();
        joins.sort_unstable();
        joins.into()
    }

    pub(crate) fn audio_end_samples(&self, sample_rate: u32) -> Arc<[usize]> {
        if sample_rate == DEFAULT_JOIN_SAMPLE_RATE {
            let ends = self
                .audio_end_cache_48k
                .get_or_init(|| self.compute_audio_end_samples(sample_rate));
            return Arc::clone(ends);
        }
        let mut cache = self.audio_end_cache_other.lock().unwrap();
        if let Some((_, ends)) = cache.iter().find(|(rate, _)| *rate == sample_rate) {
            return Arc::clone(ends);
        }
        let ends = self.compute_audio_end_samples(sample_rate);
        cache.push((sample_rate, Arc::clone(&ends)));
        ends
    }

    fn compute_audio_end_samples(&self, sample_rate: u32) -> Arc<[usize]> {
        self.no_transition_ends
            .iter()
            .map(|end| (*end * f64::from(sample_rate)).round() as usize)
            .collect::<Vec<_>>()
            .into()
    }

    pub(crate) fn audio_cursor_time(
        &self,
        timeline: &TimelineConfiguration,
        elapsed_samples: usize,
        sample_rate: u32,
    ) -> Option<(usize, usize, f64)> {
        let ends = self.audio_end_samples(sample_rate);
        let index = if self.no_transition_ends_monotonic {
            ends.partition_point(|end| *end <= elapsed_samples)
        } else {
            ends.iter().position(|end| elapsed_samples < *end)?
        };
        if index >= timeline.segments.len() {
            return None;
        }
        let segment_end_samples = ends[index];
        let segment_start_samples = if index == 0 { 0 } else { ends[index - 1] };
        let local_samples = elapsed_samples - segment_start_samples;
        let local_time = local_samples as f64 / f64::from(sample_rate);
        let segment = &timeline.segments[index];
        let segment_time = segment.start + local_time * segment.timescale;
        Some((segment_end_samples, index, segment_time))
    }
}
