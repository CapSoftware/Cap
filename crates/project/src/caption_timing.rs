use crate::caption_words::{MAX_CAPTION_WORD_DURATION, caption_text_from_words};
use crate::{
    CaptionSegment, CaptionTrackSegment, CaptionWord, ProjectConfiguration, TimelineConfiguration,
};
use either::Either;
use std::{
    collections::{HashMap, VecDeque},
    sync::{LazyLock, Mutex},
};

#[cfg(test)]
mod unordered_projection_tests;

pub(crate) fn clip_timeline_offsets(timeline: &TimelineConfiguration) -> Vec<f64> {
    let mut offset = 0.0;
    timeline
        .segments
        .iter()
        .enumerate()
        .map(|(index, segment)| {
            offset -= timeline
                .effective_transition(index)
                .map_or(0.0, |transition| transition.duration);
            let start = offset;
            offset += segment.duration();
            start
        })
        .collect()
}

const CAPTION_EDL_SEPARATOR: &str = "::edl";

pub fn source_caption_id(track_id: &str) -> &str {
    track_id
        .find(CAPTION_EDL_SEPARATOR)
        .map_or(track_id, |index| &track_id[..index])
}

fn mapped_caption_segment_id(base_id: &str, index: usize, total: usize) -> String {
    if total == 1 {
        base_id.to_string()
    } else {
        format!("{base_id}{CAPTION_EDL_SEPARATOR}{index}")
    }
}

fn clamp_caption_segment_words(segment: &CaptionSegment) -> CaptionSegment {
    if segment.words.is_empty() {
        return segment.clone();
    }

    let clamped_words: Vec<CaptionWord> = segment
        .words
        .iter()
        .map(|word| CaptionWord {
            text: word.text.clone(),
            start: word.start,
            end: word.end.min(word.start + MAX_CAPTION_WORD_DURATION),
        })
        .collect();

    let last_word_end = clamped_words.last().map_or(segment.end, |word| word.end);

    CaptionSegment {
        id: segment.id.clone(),
        start: segment.start,
        end: segment.end.min(last_word_end),
        text: segment.text.clone(),
        words: clamped_words,
        recording_clip: segment.recording_clip,
    }
}

struct SourceToEditedMapping {
    source_start: f64,
    source_end: f64,
    edited_start: f64,
    timescale: f64,
}

impl SourceToEditedMapping {
    fn edited_end(&self) -> f64 {
        self.edited_start + (self.source_end - self.source_start) / self.timescale
    }
}

fn source_time_at(mappings: &[SourceToEditedMapping], effective: f64) -> Option<f32> {
    let end = mappings.partition_point(|mapping| mapping.edited_start <= effective);
    let mapping = mappings
        .get(end.checked_sub(1)?)
        .filter(|mapping| effective <= mapping.edited_end())?;
    Some((mapping.source_start + (effective - mapping.edited_start) * mapping.timescale) as f32)
}

fn build_source_to_edited_mappings(
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<SourceToEditedMapping> {
    let mut recording_offsets = Vec::with_capacity(recording_durations.len());
    let mut cumulative = 0.0;
    for duration in recording_durations {
        recording_offsets.push(cumulative);
        cumulative += duration;
    }

    let edited_offsets = clip_timeline_offsets(timeline);

    timeline
        .segments
        .iter()
        .zip(edited_offsets)
        .map(|(segment, edited_start)| {
            let recording_offset = recording_offsets
                .get(segment.recording_clip as usize)
                .copied()
                .unwrap_or(0.0);
            SourceToEditedMapping {
                source_start: recording_offset + segment.start,
                source_end: recording_offset + segment.end,
                edited_start,
                timescale: segment.timescale,
            }
        })
        .collect()
}

/// A clip trimmed past its media end (a migrated late-audio clip, see
/// `migrate_late_audio_alignment`) holds its last frame there; the source
/// clock beyond its end belongs to the next recording clip, whose captions
/// must not show twice. The last clip has no next one, so its captions past
/// the media end (audio running longer than the screen) still show.
fn end_mappings_at_media(
    mappings: &mut [SourceToEditedMapping],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) {
    for (mapping, segment) in mappings.iter_mut().zip(&timeline.segments) {
        let clip = segment.recording_clip as usize;
        if clip + 1 < recording_durations.len()
            && let Some(&duration) = recording_durations.get(clip)
            && segment.end > duration
        {
            let media_end = mapping.source_start - segment.start + duration;
            mapping.source_end = media_end.max(mapping.source_start);
        }
    }
}

/// The clip a caption placed on recording clip `recording_clip` must be tied
/// to (`CaptionSegment::recording_clip`): that clip when the caption ends past
/// its media end, into a held tail where the shared source clock already
/// belongs to the next clip, otherwise none.
pub fn held_tail_clip(
    recording_clip: u32,
    source_end: f64,
    recording_durations: &[f64],
) -> Option<u32> {
    let clip = recording_clip as usize;
    let media_end = recording_durations.get(..=clip)?.iter().sum::<f64>();
    (source_end > media_end).then_some(recording_clip)
}

pub fn transcription_source_ranges(
    timeline: Option<&TimelineConfiguration>,
    recording_durations: &[f64],
) -> Vec<std::ops::Range<f64>> {
    let Some(timeline) = timeline else {
        let duration = recording_durations.iter().sum();
        return if duration > 0.0 {
            vec![0.0..duration]
        } else {
            Vec::new()
        };
    };
    let mut ranges: Vec<_> = build_source_to_edited_mappings(timeline, recording_durations)
        .into_iter()
        .zip(&timeline.segments)
        .filter_map(|(mapping, segment)| {
            let duration = *recording_durations.get(segment.recording_clip as usize)?;
            let offset = mapping.source_start - segment.start;
            let start = segment.start.max(0.0);
            let end = segment.end.min(duration);
            (start < end).then_some(offset + start..offset + end)
        })
        .collect();
    ranges.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut merged: Vec<std::ops::Range<f64>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

pub fn transcription_ranges_cover(
    transcribed: &[std::ops::Range<f64>],
    required: &[std::ops::Range<f64>],
) -> bool {
    required.iter().all(|range| {
        transcribed
            .iter()
            .any(|source| source.start <= range.start && source.end >= range.end)
    })
}

fn map_time_range_within_mapping(
    start: f64,
    end: f64,
    mapping: &SourceToEditedMapping,
) -> Option<(f64, f64)> {
    let overlap_start = start.max(mapping.source_start);
    let overlap_end = end.min(mapping.source_end);
    if overlap_start >= overlap_end {
        return None;
    }
    Some((
        mapping.edited_start + (overlap_start - mapping.source_start) / mapping.timescale,
        mapping.edited_start + (overlap_end - mapping.source_start) / mapping.timescale,
    ))
}

struct IndexedSourceMapping {
    mapping_index: usize,
    maximum_end: f64,
}

fn index_source_mappings(mappings: &[SourceToEditedMapping]) -> Option<Vec<IndexedSourceMapping>> {
    if !mappings.iter().all(|mapping| {
        mapping.source_start.is_finite()
            && mapping.source_end.is_finite()
            && mapping.source_end >= mapping.source_start
    }) {
        return None;
    }
    let mut index: Vec<_> = mappings
        .iter()
        .enumerate()
        .map(|(mapping_index, mapping)| IndexedSourceMapping {
            mapping_index,
            maximum_end: mapping.source_end,
        })
        .collect();
    index.sort_unstable_by(|left, right| {
        mappings[left.mapping_index]
            .source_start
            .total_cmp(&mappings[right.mapping_index].source_start)
    });
    let mut maximum_end = f64::NEG_INFINITY;
    for entry in &mut index {
        maximum_end = maximum_end.max(entry.maximum_end);
        entry.maximum_end = maximum_end;
    }
    Some(index)
}

fn effective_to_output(holds: &[(f64, f64)], effective: f64) -> f64 {
    let mut output = effective;
    for (start, end) in holds {
        if output >= *start {
            output += end - start;
        } else {
            break;
        }
    }
    output
}

fn effective_to_output_end(holds: &[(f64, f64)], effective: f64) -> f64 {
    let mut output = effective;
    for (start, end) in holds {
        if output > *start {
            output += end - start;
        } else {
            break;
        }
    }
    output
}

struct MappedCaption {
    id: String,
    start: f64,
    end: f64,
    text: String,
    words: Vec<CaptionWord>,
}

fn map_captions_to_edited_timeline(
    raw_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<MappedCaption> {
    if timeline.segments.is_empty() || recording_durations.is_empty() {
        return raw_segments
            .iter()
            .map(clamp_caption_segment_words)
            .map(|segment| MappedCaption {
                id: segment.id,
                start: f64::from(segment.start),
                end: f64::from(segment.end),
                text: segment.text,
                words: segment.words,
            })
            .collect();
    }

    let mut mappings = build_source_to_edited_mappings(timeline, recording_durations);
    // A caption tied to its clip (one in a held tail) reads that clip's
    // timeline segments only, past the media end too.
    let clip_mappings: Vec<(u32, SourceToEditedMapping)> = if raw_segments
        .iter()
        .any(|caption| caption.recording_clip.is_some())
    {
        build_source_to_edited_mappings(timeline, recording_durations)
            .into_iter()
            .zip(&timeline.segments)
            .map(|(mapping, segment)| (segment.recording_clip, mapping))
            .collect()
    } else {
        Vec::new()
    };
    end_mappings_at_media(&mut mappings, timeline, recording_durations);
    let mappings_ordered = mappings
        .iter()
        .all(|mapping| mapping.source_start.is_finite() && mapping.source_end.is_finite())
        && mappings.windows(2).all(|pair| {
            pair[0].source_start <= pair[1].source_start && pair[0].source_end <= pair[1].source_end
        });
    let source_index = if !mappings_ordered && mappings.len() >= 32 && raw_segments.len() >= 16 {
        index_source_mappings(&mappings)
    } else {
        None
    };
    let mut candidates = Vec::new();
    let holds = timeline.hold_windows();
    let hold_adjusted = |start: f64, end: f64| {
        if holds.is_empty() {
            (start, end)
        } else {
            (
                effective_to_output(&holds, start),
                effective_to_output_end(&holds, end),
            )
        }
    };

    let mut result = Vec::new();

    for caption in raw_segments {
        let first_mapped = result.len();
        let word_bounds = if caption.words.is_empty() {
            None
        } else {
            caption.words.iter().try_fold(
                (f64::INFINITY, f64::NEG_INFINITY),
                |(start, end), word| {
                    let word_start = f64::from(word.start);
                    let word_end = f64::from(word.end.min(word.start + MAX_CAPTION_WORD_DURATION));
                    if word_start.is_nan() || word_end.is_nan() {
                        None
                    } else {
                        Some((start.min(word_start), end.max(word_end)))
                    }
                },
            )
        };

        let bounds = if caption.words.is_empty() {
            Some((f64::from(caption.start), f64::from(caption.end)))
        } else {
            word_bounds
        };
        let caption_mappings = match (caption.recording_clip, bounds, source_index.as_deref()) {
            (Some(clip), _, _) => Either::Right(
                clip_mappings
                    .iter()
                    .filter(move |(recording_clip, _)| *recording_clip == clip)
                    .map(|(_, mapping)| mapping),
            ),
            (None, bounds, source_index) => Either::Left(match (bounds, source_index) {
                (Some((start, end)), _)
                    if mappings_ordered && start.is_finite() && end.is_finite() =>
                {
                    let first = mappings.partition_point(|mapping| mapping.source_end <= start);
                    let count =
                        mappings[first..].partition_point(|mapping| mapping.source_start < end);
                    Either::Left(mappings[first..first + count].iter())
                }
                (Some((start, end)), Some(index))
                    if start.is_finite() && end.is_finite() && start < end =>
                {
                    let first = index.partition_point(|entry| entry.maximum_end <= start);
                    let count = index[first..]
                        .partition_point(|entry| mappings[entry.mapping_index].source_start < end);
                    if count >= mappings.len() / 2 {
                        Either::Left(mappings.iter())
                    } else {
                        candidates.clear();
                        candidates.extend(index[first..first + count].iter().filter_map(|entry| {
                            (mappings[entry.mapping_index].source_end > start)
                                .then_some(entry.mapping_index)
                        }));
                        candidates.sort_unstable();
                        Either::Right(candidates.iter().map(|index| &mappings[*index]))
                    }
                }
                _ => Either::Left(mappings.iter()),
            }),
        };

        for mapping in caption_mappings {
            if !caption.words.is_empty() {
                if let Some((word_start, word_end)) = word_bounds
                    && (word_end <= mapping.source_start || word_start >= mapping.source_end)
                {
                    continue;
                }

                let mut mapped_words = Vec::new();
                for word in &caption.words {
                    let Some((start, end)) = map_time_range_within_mapping(
                        f64::from(word.start),
                        f64::from(word.end.min(word.start + MAX_CAPTION_WORD_DURATION)),
                        mapping,
                    ) else {
                        continue;
                    };
                    let (start, end) = hold_adjusted(start, end);
                    mapped_words.push(CaptionWord {
                        text: word.text.clone(),
                        start: start as f32,
                        end: end as f32,
                    });
                }

                if mapped_words.is_empty() {
                    continue;
                }

                let start = mapped_words
                    .first()
                    .map_or(f64::from(caption.start), |word| f64::from(word.start));
                let end = mapped_words
                    .last()
                    .map_or(f64::from(caption.end), |word| f64::from(word.end));
                result.push(MappedCaption {
                    id: String::new(),
                    start,
                    end,
                    text: caption_text_from_words(&mapped_words),
                    words: mapped_words,
                });
            } else {
                let Some((start, end)) = map_time_range_within_mapping(
                    f64::from(caption.start),
                    f64::from(caption.end),
                    mapping,
                ) else {
                    continue;
                };
                let (start, end) = hold_adjusted(start, end);
                result.push(MappedCaption {
                    id: String::new(),
                    start,
                    end,
                    text: caption.text.clone(),
                    words: Vec::new(),
                });
            }
        }

        let total = result.len() - first_mapped;
        for (index, segment) in result[first_mapped..].iter_mut().enumerate() {
            segment.id = mapped_caption_segment_id(&caption.id, index, total);
        }
    }

    result
}

pub fn derive_caption_track_segments(
    source_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<CaptionTrackSegment> {
    let overrides_by_source_id = timeline
        .caption_segments
        .iter()
        .any(|segment| {
            segment.fade_duration_override.is_some()
                || segment.linger_duration_override.is_some()
                || segment.position_override.is_some()
                || segment.color_override.is_some()
                || segment.background_color_override.is_some()
                || segment.font_size_override.is_some()
        })
        .then(|| {
            let mut overrides = HashMap::new();
            for segment in &timeline.caption_segments {
                overrides
                    .entry(source_caption_id(&segment.id))
                    .or_insert(segment);
            }
            overrides
        });

    let mut mapped =
        map_captions_to_edited_timeline(source_segments, timeline, recording_durations);
    mapped.sort_by(|a, b| a.start.total_cmp(&b.start));

    mapped
        .into_iter()
        .map(|segment| {
            let overrides = overrides_by_source_id
                .as_ref()
                .and_then(|by_id| by_id.get(source_caption_id(&segment.id)));
            CaptionTrackSegment {
                id: segment.id,
                start: segment.start,
                end: segment.end,
                text: segment.text,
                words: segment.words,
                fade_duration_override: overrides.and_then(|o| o.fade_duration_override),
                linger_duration_override: overrides.and_then(|o| o.linger_duration_override),
                position_override: overrides.and_then(|o| o.position_override.clone()),
                color_override: overrides.and_then(|o| o.color_override.clone()),
                background_color_override: overrides
                    .and_then(|o| o.background_color_override.clone()),
                font_size_override: overrides.and_then(|o| o.font_size_override),
            }
        })
        .collect()
}

struct HoldPrefix {
    starts: Vec<f64>,
    ends: Vec<f64>,
    prefix: Vec<f64>,
}

impl HoldPrefix {
    fn new(holds: &[(f64, f64)]) -> Self {
        let mut starts = Vec::with_capacity(holds.len());
        let mut ends = Vec::with_capacity(holds.len());
        let mut prefix = Vec::with_capacity(holds.len() + 1);
        prefix.push(-0.0);
        for &(start, end) in holds {
            starts.push(start);
            ends.push(end);
            let held = prefix[prefix.len() - 1] + (end - start);
            prefix.push(held);
        }
        Self {
            starts,
            ends,
            prefix,
        }
    }

    fn held_time(&self, output: f64) -> f64 {
        if self.starts.is_empty() {
            return self.prefix[0];
        }
        if output.is_nan() {
            return self.prefix[self.prefix.len() - 1];
        }
        let count = self.starts.partition_point(|start| *start < output);
        if count == 0 {
            return 0.0;
        }
        let index = count - 1;
        let partial = (output.min(self.ends[index]) - self.starts[index]).max(0.0);
        self.prefix[index] + partial
    }
}

const CAPTION_SYNC_CACHE_CAPACITY: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
struct CaptionProjectionSignature {
    input: u64,
    track: u64,
}

static CAPTION_SYNC_CACHE: LazyLock<Mutex<VecDeque<CaptionProjectionSignature>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));

struct ProjectionFingerprint(u64);

impl ProjectionFingerprint {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    #[inline]
    fn mix(&mut self, value: u64) {
        self.0 = (self.0 ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn mix_bool(&mut self, value: bool) {
        self.mix(u64::from(value));
    }

    #[inline]
    fn mix_u32(&mut self, value: u32) {
        self.mix(u64::from(value));
    }

    #[inline]
    fn mix_u64(&mut self, value: u64) {
        self.mix(value);
    }

    #[inline]
    fn mix_usize(&mut self, value: usize) {
        self.mix(value as u64);
    }

    #[inline]
    fn mix_f32(&mut self, value: f32) {
        self.mix(u64::from(value.to_bits()));
    }

    #[inline]
    fn mix_f64(&mut self, value: f64) {
        self.mix(value.to_bits());
    }

    #[inline]
    fn mix_f32_pair(&mut self, first: f32, second: f32) {
        let packed = (u64::from(first.to_bits()) << 32) | u64::from(second.to_bits());
        self.mix(packed);
    }

    #[inline]
    fn read_u64(bytes: &[u8]) -> u64 {
        let mut chunk = [0u8; 8];
        chunk.copy_from_slice(&bytes[..8]);
        u64::from_le_bytes(chunk)
    }

    fn mix_str(&mut self, value: &str) {
        let bytes = value.as_bytes();
        let len = bytes.len();
        if len <= 7 {
            let mut chunk = [0u8; 8];
            chunk[..len].copy_from_slice(bytes);
            chunk[7] = len as u8;
            self.mix(u64::from_le_bytes(chunk));
            return;
        }
        if len <= 15 {
            let mut chunk = [0u8; 16];
            chunk[..len].copy_from_slice(bytes);
            chunk[15] = len as u8;
            let low = Self::read_u64(&chunk[..8]);
            let high = Self::read_u64(&chunk[8..]);
            self.mix(low ^ high.rotate_left(32));
            return;
        }
        self.mix_usize(len);
        let mut index = 0;
        while index + 32 <= len {
            let first = Self::read_u64(&bytes[index..]);
            let second = Self::read_u64(&bytes[index + 8..]);
            let third = Self::read_u64(&bytes[index + 16..]);
            let fourth = Self::read_u64(&bytes[index + 24..]);
            self.mix(
                first ^ second.rotate_left(17) ^ third.rotate_left(34) ^ fourth.rotate_left(51),
            );
            index += 32;
        }
        if index + 16 <= len {
            let low = Self::read_u64(&bytes[index..]);
            let high = Self::read_u64(&bytes[index + 8..]);
            self.mix(low ^ high.rotate_left(32));
            index += 16;
        }
        if index + 8 <= len {
            self.mix(Self::read_u64(&bytes[index..]));
            index += 8;
        }
        if index < len {
            let mut chunk = [0u8; 8];
            chunk[..len - index].copy_from_slice(&bytes[index..]);
            self.mix(u64::from_le_bytes(chunk));
        }
    }

    #[inline]
    fn mix_word(&mut self, text: &str, start: f32, end: f32) {
        let floats = (u64::from(start.to_bits()) << 32) | u64::from(end.to_bits());
        let bytes = text.as_bytes();
        if bytes.len() <= 7 {
            let mut chunk = [0u8; 8];
            chunk[..bytes.len()].copy_from_slice(bytes);
            chunk[7] = bytes.len() as u8;
            self.mix(u64::from_le_bytes(chunk).rotate_left(32) ^ floats);
        } else {
            self.mix_str(text);
            self.mix(floats);
        }
    }

    fn finish(self) -> u64 {
        let value = self.0;
        value ^ (value >> 33)
    }
}

fn caption_projection_signature(
    project: &ProjectConfiguration,
    recording_durations: &[f64],
) -> Option<CaptionProjectionSignature> {
    let captions = project.captions.as_ref()?;
    let timeline = project.timeline.as_ref()?;
    if !captions.source_timed || recording_durations.is_empty() || timeline.segments.is_empty() {
        return None;
    }
    let mut input = ProjectionFingerprint::new(0x9e37_79b9_7f4a_7c15);
    input.mix_u32(1);
    input.mix_usize(captions.segments.len());
    for segment in &captions.segments {
        input.mix_str(&segment.id);
        let clip = match segment.recording_clip {
            Some(clip) => u64::from(clip) + 1,
            None => 0,
        };
        input.mix_u64((clip << 32) | u64::from(segment.words.len() as u32));
        if segment.words.is_empty() {
            input.mix_f32_pair(segment.start, segment.end);
            input.mix_str(&segment.text);
            continue;
        }
        for word in &segment.words {
            input.mix_word(&word.text, word.start, word.end);
        }
    }
    input.mix_usize(timeline.segments.len());
    for segment in &timeline.segments {
        input.mix_u32(segment.recording_clip);
        input.mix_f64(segment.start);
        input.mix_f64(segment.end);
        input.mix_f64(segment.timescale);
    }
    input.mix_usize(timeline.transitions.len());
    for transition in &timeline.transitions {
        input.mix_u32(transition.segment_index);
        input.mix_u32(transition.kind as u32);
        input.mix_f64(transition.duration);
    }
    for segment in &timeline.text_segments {
        let is_hold = segment.enabled
            && segment.layout == crate::TextLayout::Fullscreen
            && segment.start >= 0.0
            && segment.end > segment.start
            && segment.end * 1000.0 <= f64::from(u32::MAX);
        input.mix_bool(is_hold);
        if is_hold {
            input.mix_f64(segment.start);
            input.mix_f64(segment.end);
        }
    }
    input.mix_usize(recording_durations.len());
    for duration in recording_durations {
        input.mix_f64(*duration);
    }

    let mut track = ProjectionFingerprint::new(0x243f_6a88_85a3_08d3);
    track.mix_u32(2);
    track.mix_usize(timeline.caption_segments.len());
    for segment in &timeline.caption_segments {
        track.mix_str(&segment.id);
        track.mix_f64(segment.start);
        track.mix_f64(segment.end);
        track.mix_str(&segment.text);
        for word in &segment.words {
            track.mix_word(&word.text, word.start, word.end);
        }
        let overrides = u32::from(segment.fade_duration_override.is_some())
            | (u32::from(segment.linger_duration_override.is_some()) << 1)
            | (u32::from(segment.position_override.is_some()) << 2)
            | (u32::from(segment.color_override.is_some()) << 3)
            | (u32::from(segment.background_color_override.is_some()) << 4)
            | (u32::from(segment.font_size_override.is_some()) << 5);
        track.mix_u64(u64::from(overrides) | ((segment.words.len() as u64) << 32));
        if let Some(value) = segment.fade_duration_override {
            track.mix_f32(value);
        }
        if let Some(value) = segment.linger_duration_override {
            track.mix_f32(value);
        }
        if let Some(value) = &segment.position_override {
            track.mix_str(value);
        }
        if let Some(value) = &segment.color_override {
            track.mix_str(value);
        }
        if let Some(value) = &segment.background_color_override {
            track.mix_str(value);
        }
        if let Some(value) = segment.font_size_override {
            track.mix_u32(value);
        }
    }
    Some(CaptionProjectionSignature {
        input: input.finish(),
        track: track.finish(),
    })
}

fn captions_already_synchronized(
    project: &ProjectConfiguration,
    recording_durations: &[f64],
) -> bool {
    let Some(signature) = caption_projection_signature(project, recording_durations) else {
        return false;
    };
    CAPTION_SYNC_CACHE
        .lock()
        .ok()
        .is_some_and(|cache| cache.contains(&signature))
}

fn remember_caption_projection(project: &ProjectConfiguration, recording_durations: &[f64]) {
    let Some(signature) = caption_projection_signature(project, recording_durations) else {
        return;
    };
    if let Ok(mut cache) = CAPTION_SYNC_CACHE.lock() {
        cache.retain(|entry| *entry != signature);
        cache.push_back(signature);
        while cache.len() > CAPTION_SYNC_CACHE_CAPACITY {
            let _ = cache.pop_front();
        }
    }
}

fn synchronize_captions_uncached(
    project: &mut ProjectConfiguration,
    recording_durations: &[f64],
) -> bool {
    let (Some(captions), Some(timeline)) = (&mut project.captions, &mut project.timeline) else {
        return false;
    };
    if recording_durations.is_empty() || timeline.segments.is_empty() {
        return false;
    }
    if !captions.source_timed {
        let holds = timeline.hold_windows();
        let hold_prefix = HoldPrefix::new(&holds);
        let mappings = build_source_to_edited_mappings(timeline, recording_durations);
        let mappings_ordered = mappings.len() >= 128
            && mappings.iter().all(|mapping| {
                mapping.edited_start.is_finite()
                    && mapping.edited_end().is_finite()
                    && mapping.edited_end() >= mapping.edited_start
            })
            && mappings.windows(2).all(|pair| {
                pair[0].edited_start <= pair[1].edited_start
                    && pair[0].edited_end() <= pair[1].edited_end()
            });
        let output_end = timeline.duration() as f32;
        let to_source = |output: f32| -> Option<f32> {
            if output == output_end {
                return mappings.last().map(|mapping| mapping.source_end as f32);
            }
            let output = f64::from(output);
            let effective = output - hold_prefix.held_time(output);
            if mappings_ordered {
                return source_time_at(&mappings, effective);
            }
            mappings.iter().rev().find_map(|mapping| {
                let end = mapping.edited_start
                    + (mapping.source_end - mapping.source_start) / mapping.timescale;
                (effective >= mapping.edited_start && effective <= end).then_some({
                    (mapping.source_start + (effective - mapping.edited_start) * mapping.timescale)
                        as f32
                })
            })
        };
        captions.segments = captions
            .segments
            .iter()
            .filter_map(|caption| {
                let start = to_source(caption.start)?;
                let end = to_source(caption.end)?;
                let words = caption
                    .words
                    .iter()
                    .filter_map(|word| {
                        Some(CaptionWord {
                            text: word.text.clone(),
                            start: to_source(word.start)?,
                            end: to_source(word.end)?,
                        })
                    })
                    .collect();
                Some(CaptionSegment {
                    id: caption.id.clone(),
                    start,
                    end,
                    text: caption.text.clone(),
                    words,
                    recording_clip: None,
                })
            })
            .collect();
        captions
            .segments
            .sort_by(|a, b| a.start.total_cmp(&b.start));
        captions.source_timed = true;
    }
    timeline.caption_segments =
        derive_caption_track_segments(&captions.segments, timeline, recording_durations);
    true
}

pub fn synchronize_captions(project: &mut ProjectConfiguration, recording_durations: &[f64]) {
    if captions_already_synchronized(project, recording_durations) {
        return;
    }
    if synchronize_captions_uncached(project, recording_durations) {
        remember_caption_projection(project, recording_durations);
    }
}

#[cfg(test)]
mod projection_tests;

#[cfg(test)]
mod migration_lookup_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CaptionsData;

    #[test]
    fn transcription_ranges_follow_source_cuts_independent_of_speed_and_clip_order() {
        let timeline = serde_json::from_value(serde_json::json!({
            "segments": [
                {"recordingSegment":1,"start":1.0,"end":3.0,"timescale":0.5},
                {"recordingSegment":0,"start":5.0,"end":6.0,"timescale":2.0},
                {"recordingSegment":0,"start":1.0,"end":3.0,"timescale":1.0},
                {"recordingSegment":0,"start":2.0,"end":4.0,"timescale":1.0},
                {"recordingSegment":0,"start":4.0,"end":4.5,"timescale":1.0},
                {"recordingSegment":0,"start":1.0,"end":3.0,"timescale":2.0}
            ], "zoomSegments": []
        }))
        .unwrap();
        assert_eq!(
            transcription_source_ranges(Some(&timeline), &[10.0, 4.0]),
            vec![1.0..4.5, 5.0..6.0, 11.0..13.0]
        );
    }

    #[test]
    fn transcription_ranges_preserve_empty_timelines_and_clip_to_sources() {
        let mut timeline: TimelineConfiguration =
            serde_json::from_value(serde_json::json!({"segments": [], "zoomSegments": []}))
                .unwrap();
        assert!(transcription_source_ranges(Some(&timeline), &[30.0]).is_empty());
        assert_eq!(
            transcription_source_ranges(None, &[30.0, 10.0]),
            vec![0.0..40.0]
        );
        timeline.segments = serde_json::from_value(serde_json::json!([
            {"recordingSegment":0,"start":-1.0,"end":4.0,"timescale":1.0},
            {"recordingSegment":0,"start":8.0,"end":40.0,"timescale":1.0},
            {"recordingSegment":2,"start":0.0,"end":3.0,"timescale":1.0},
            {"recordingSegment":0,"start":5.0,"end":5.0,"timescale":1.0}
        ]))
        .unwrap();
        assert_eq!(
            transcription_source_ranges(Some(&timeline), &[10.0]),
            vec![0.0..4.0, 8.0..10.0]
        );
    }

    #[test]
    fn transcription_coverage_accepts_identical_ranges() {
        let ranges = [1.0..4.0, 6.0..10.0];
        assert!(transcription_ranges_cover(&ranges, &ranges));
    }

    #[test]
    fn transcription_coverage_accepts_further_trims_and_reordered_clips() {
        let timeline = serde_json::from_value(serde_json::json!({
            "segments": [
                {"start":7.0,"end":9.0,"timescale":2.0},
                {"start":2.0,"end":3.0,"timescale":0.5}
            ], "zoomSegments": []
        }))
        .unwrap();
        let current = transcription_source_ranges(Some(&timeline), &[10.0]);
        assert!(transcription_ranges_cover(&[1.0..4.0, 6.0..10.0], &current));
    }

    #[test]
    fn transcription_coverage_rejects_audio_restored_by_undo() {
        let timeline = serde_json::from_value(serde_json::json!({
            "segments": [{"start":0.0,"end":10.0,"timescale":1.0}],
            "zoomSegments": []
        }))
        .unwrap();
        let current = transcription_source_ranges(Some(&timeline), &[10.0]);
        assert!(!transcription_ranges_cover(
            &[0.0..4.0, 6.0..10.0],
            &current
        ));
        assert!(!transcription_ranges_cover(&[1.0..10.0], &current));
        assert!(!transcription_ranges_cover(&[0.0..9.0], &current));
        assert!(!transcription_ranges_cover(&[], &current));
        assert!(!transcription_ranges_cover(
            &[0.0..4.0],
            &[0.0..4.0, 6.0..10.0]
        ));
    }

    #[test]
    fn transcription_coverage_accepts_an_empty_timeline() {
        assert!(transcription_ranges_cover(&[0.0..10.0], &[]));
        assert!(transcription_ranges_cover(&[], &[]));
    }

    fn project(source_timed: bool, start: f32, end: f32) -> ProjectConfiguration {
        ProjectConfiguration {
            timeline: Some(serde_json::from_value(serde_json::json!({
                "segments":[{"start":0.0,"end":5.0,"timescale":1.0},{"start":6.0,"end":10.0,"timescale":1.0}],
                "zoomSegments":[]
            })).unwrap()),
            captions: Some(CaptionsData { source_timed, segments:vec![CaptionSegment { id:"spoken".into(),start,end,text:"hello".into(),words:vec![CaptionWord { text:"hello".into(),start,end }], recording_clip: None }], ..Default::default() }),
            ..Default::default()
        }
    }

    #[test]
    fn source_captions_follow_a_cut_on_load_and_export() {
        let mut project = project(true, 8.0, 9.0);
        synchronize_captions(&mut project, &[10.0]);
        let track = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(track[0].start, 7.0);
        assert_eq!(track[0].end, 8.0);
        assert_eq!(track[0].words[0].start, 7.0);
        let saved = serde_json::to_string(&project).unwrap();
        let mut reopened: ProjectConfiguration = serde_json::from_str(&saved).unwrap();
        synchronize_captions(&mut reopened, &[10.0]);
        assert_eq!(serde_json::to_string(&reopened).unwrap(), saved);
    }

    #[test]
    fn legacy_caption_migration_accounts_for_fullscreen_holds() {
        let mut project = project(false, 9.0, 10.0);
        project.timeline.as_mut().unwrap().text_segments.push(
            serde_json::from_value(
                serde_json::json!({"start":2.0,"end":4.0,"layout":"fullscreen"}),
            )
            .unwrap(),
        );
        synchronize_captions(&mut project, &[10.0]);
        assert!(project.captions.as_ref().unwrap().source_timed);
        assert_eq!(project.captions.as_ref().unwrap().segments[0].start, 8.0);
        let track = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(track[0].start, 9.0);
        assert_eq!(track[0].end, 10.0);
    }

    #[test]
    fn legacy_caption_migration_preserves_rounded_timeline_end() {
        let durations = [41.0 / 15.0, 82.0 / 15.0];
        for (timescale, hold_duration) in [
            (1.0, 0.0),
            (2.0, 0.0),
            (0.5, 0.0),
            (1.0, 0.1),
            (1.0, 10000.1),
        ] {
            let mut timeline: TimelineConfiguration = serde_json::from_value(serde_json::json!({
                "segments": [
                    {"recordingSegment": 0, "start": 0.0, "end": durations[0], "timescale": timescale},
                    {"recordingSegment": 1, "start": 0.0, "end": durations[1], "timescale": timescale}
                ],
                "transitions": [{"segmentIndex": 1, "type": "cross-fade", "duration": 0.2}],
                "zoomSegments": []
            }))
            .unwrap();
            if hold_duration > 0.0 {
                timeline.text_segments.push(
                    serde_json::from_value(serde_json::json!({
                        "start": 1.0, "end": 1.0 + hold_duration, "layout": "fullscreen"
                    }))
                    .unwrap(),
                );
            }
            let end = timeline.duration() as f32;
            let mut project = project(false, end - 0.5, end);
            project.timeline = Some(timeline);

            synchronize_captions(&mut project, &durations);

            let captions = project.captions.as_ref().unwrap();
            assert_eq!(captions.segments.len(), 1, "{timescale}, {hold_duration}");
            let source_end = durations.iter().sum::<f64>() as f32;
            assert_eq!(captions.segments[0].end, source_end);
            assert_eq!(captions.segments[0].words[0].end, source_end);
            let track = &project.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(track.len(), 1);
            assert!((track[0].end - f64::from(end)).abs() <= f64::from(end * f32::EPSILON));
            let saved = serde_json::to_string(&project).unwrap();
            synchronize_captions(&mut project, &durations);
            assert_eq!(serde_json::to_string(&project).unwrap(), saved);
        }
    }

    #[test]
    fn legacy_caption_migration_rejects_times_beyond_rounded_timeline_end() {
        let mut project = project(false, 8.0, 9.0_f32.next_up());
        synchronize_captions(&mut project, &[10.0]);
        assert!(project.captions.as_ref().unwrap().segments.is_empty());
        assert!(
            project
                .timeline
                .as_ref()
                .unwrap()
                .caption_segments
                .is_empty()
        );
    }

    #[test]
    fn stale_caption_tracks_are_replaced_and_styles_preserved() {
        let mut project = project(true, 8.0, 9.0);
        project.timeline.as_mut().unwrap().caption_segments.push(serde_json::from_value(serde_json::json!({"id":"spoken::edl0","start":100.0,"end":101.0,"text":"hello","colorOverride":"#123456"})).unwrap());
        synchronize_captions(&mut project, &[10.0]);
        let track = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(track.len(), 1);
        assert_eq!(track[0].start, 7.0);
        assert_eq!(track[0].color_override.as_deref(), Some("#123456"));
        project.captions.as_mut().unwrap().segments.clear();
        synchronize_captions(&mut project, &[10.0]);
        assert!(
            project
                .timeline
                .as_ref()
                .unwrap()
                .caption_segments
                .is_empty()
        );
    }

    #[test]
    fn source_captions_keep_display_offsets_across_silent_takes() {
        let mut project = project(true, 6.0, 7.0);
        project.timeline=Some(serde_json::from_value(serde_json::json!({"segments":[{"recordingSegment":1,"start":0.0,"end":5.0,"timescale":2.0}],"zoomSegments":[]})).unwrap());
        synchronize_captions(&mut project, &[5.0, 5.0]);
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[0].start,
            0.5
        );
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[0].end,
            1.0
        );
    }

    #[test]
    fn unsorted_words_outside_caption_bounds_keep_both_clip_projections() {
        let timeline = project(true, 0.0, 0.5).timeline.unwrap();
        let captions = [CaptionSegment {
            id: "unsorted".into(),
            start: 0.0,
            end: 0.5,
            text: "parent".into(),
            words: vec![
                CaptionWord {
                    text: "late-first".into(),
                    start: 4.0,
                    end: 4.5,
                },
                CaptionWord {
                    text: "second-clip".into(),
                    start: 7.0,
                    end: 7.5,
                },
                CaptionWord {
                    text: "early-last".into(),
                    start: 1.0,
                    end: 1.5,
                },
            ],
            recording_clip: None,
        }];

        let track = derive_caption_track_segments(&captions, &timeline, &[10.0]);
        assert_eq!(track.len(), 2);
        assert_eq!(track[0].id, "unsorted::edl0");
        assert_eq!(track[0].start, 4.0);
        assert_eq!(track[0].end, 1.5);
        assert_eq!(track[0].text, "late-first early-last");
        assert_eq!(
            track[0]
                .words
                .iter()
                .map(|word| (word.text.as_str(), word.start, word.end))
                .collect::<Vec<_>>(),
            vec![("late-first", 4.0, 4.5), ("early-last", 1.0, 1.5)]
        );
        assert_eq!(track[1].id, "unsorted::edl1");
        assert_eq!(track[1].start, 6.0);
        assert_eq!(track[1].end, 6.5);
        assert_eq!(track[1].text, "second-clip");
        assert_eq!(
            track[1]
                .words
                .iter()
                .map(|word| (word.text.as_str(), word.start, word.end))
                .collect::<Vec<_>>(),
            vec![("second-clip", 6.0, 6.5)]
        );
    }

    #[test]
    fn nan_word_timestamp_keeps_the_existing_mapping_path() {
        let timeline = project(true, 0.0, 0.5).timeline.unwrap();
        let captions = [CaptionSegment {
            id: "nan".into(),
            start: 0.0,
            end: 0.5,
            text: "parent".into(),
            words: vec![
                CaptionWord {
                    text: "nan-start".into(),
                    start: f32::NAN,
                    end: 1.0,
                },
                CaptionWord {
                    text: "second-clip".into(),
                    start: 7.0,
                    end: 7.5,
                },
            ],
            recording_clip: None,
        }];

        let track = derive_caption_track_segments(&captions, &timeline, &[10.0]);
        assert_eq!(track.len(), 2);
        assert_eq!(track[0].id, "nan::edl0");
        assert_eq!(track[0].start, 0.0);
        assert_eq!(track[0].end, 1.0);
        assert_eq!(track[0].text, "nan-start");
        assert_eq!(
            track[0]
                .words
                .iter()
                .map(|word| (word.text.as_str(), word.start, word.end))
                .collect::<Vec<_>>(),
            vec![("nan-start", 0.0, 1.0)]
        );
        assert_eq!(track[1].id, "nan::edl1");
        assert_eq!(track[1].start, 6.0);
        assert_eq!(track[1].end, 6.5);
        assert_eq!(track[1].text, "second-clip");
        assert_eq!(
            track[1]
                .words
                .iter()
                .map(|word| (word.text.as_str(), word.start, word.end))
                .collect::<Vec<_>>(),
            vec![("second-clip", 6.0, 6.5)]
        );
    }

    #[test]
    fn prefix_hold_projection_matches_baseline_bits() {
        let mut cases: Vec<Vec<(f64, f64)>> = vec![
            Vec::new(),
            vec![(1.0, 2.0)],
            vec![(0.0, 0.1), (30.0, 30.3), (59.5, 60.0)],
            vec![(1.0, 2.0), (4.0, 5.0), (5.0, 6.0)],
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        for _ in 0..40 {
            let mut holds = Vec::new();
            let mut time = next() * 5.0;
            for _ in 0..(1 + (next() * 30.0) as usize) {
                let duration = 0.05 + next() * 2.0;
                holds.push((time, time + duration));
                time += duration + next() * 3.0;
            }
            cases.push(holds);
        }
        for holds in cases {
            let prefix = HoldPrefix::new(&holds);
            let mut times = vec![-1.0, 0.0, 1.0, f64::INFINITY, f64::NEG_INFINITY, f64::NAN];
            for &(start, end) in &holds {
                times.extend([
                    start,
                    end,
                    start.next_down(),
                    start.next_up(),
                    end.next_down(),
                    end.next_up(),
                    (start + end) / 2.0,
                ]);
            }
            for _ in 0..200 {
                times.push(next() * 150.0 - 5.0);
            }
            for time in times {
                let expected = holds
                    .iter()
                    .map(|(start, end)| (time.min(*end) - start).max(0.0))
                    .sum::<f64>();
                let actual = prefix.held_time(time);
                assert_eq!(
                    actual.to_bits(),
                    expected.to_bits(),
                    "holds={holds:?} time={time:?} actual={actual:?} expected={expected:?}"
                );
            }
        }
    }

    fn fresh_caption_projection(project: &ProjectConfiguration, durations: &[f64]) -> String {
        let mut copy = project.clone();
        copy.timeline.as_mut().unwrap().caption_segments.clear();
        synchronize_captions(&mut copy, durations);
        serde_json::to_string(&copy).unwrap()
    }

    #[test]
    fn caption_projection_fast_path_reuses_unchanged_projects_and_rebuilds_on_edits() {
        let durations = [10.0, 10.0];
        let mut project = project(true, 1.0, 2.0);
        project.timeline.as_mut().unwrap().segments[1].recording_clip = 1;
        project
            .captions
            .as_mut()
            .unwrap()
            .segments
            .push(CaptionSegment {
                id: "second".into(),
                start: 11.0,
                end: 12.0,
                text: "second".into(),
                words: vec![CaptionWord {
                    text: "second".into(),
                    start: 11.0,
                    end: 12.0,
                }],
                recording_clip: None,
            });
        project.timeline.as_mut().unwrap().text_segments.push(
            serde_json::from_value(
                serde_json::json!({"start": 2.5, "end": 3.5, "layout": "fullscreen"}),
            )
            .unwrap(),
        );
        synchronize_captions(&mut project, &durations);
        assert!(captions_already_synchronized(&project, &durations));
        let saved = serde_json::to_string(&project).unwrap();
        synchronize_captions(&mut project, &durations);
        assert_eq!(serde_json::to_string(&project).unwrap(), saved);
        assert_eq!(
            serde_json::to_string(&project).unwrap(),
            fresh_caption_projection(&project, &durations)
        );

        project.captions.as_mut().unwrap().segments[0].words[0].text = "changed".into();
        assert!(!captions_already_synchronized(&project, &durations));
        synchronize_captions(&mut project, &durations);
        assert!(captions_already_synchronized(&project, &durations));
        assert_eq!(
            serde_json::to_string(&project).unwrap(),
            fresh_caption_projection(&project, &durations)
        );

        project.timeline.as_mut().unwrap().text_segments[0].end += 0.5;
        assert!(!captions_already_synchronized(&project, &durations));
        synchronize_captions(&mut project, &durations);
        assert!(captions_already_synchronized(&project, &durations));
        assert_eq!(
            serde_json::to_string(&project).unwrap(),
            fresh_caption_projection(&project, &durations)
        );

        project.timeline.as_mut().unwrap().caption_segments[0].text = "stale".into();
        assert!(!captions_already_synchronized(&project, &durations));
        synchronize_captions(&mut project, &durations);
        assert!(captions_already_synchronized(&project, &durations));
        assert_ne!(
            project.timeline.as_ref().unwrap().caption_segments[0].text,
            "stale"
        );
        assert_eq!(
            serde_json::to_string(&project).unwrap(),
            fresh_caption_projection(&project, &durations)
        );

        project.timeline.as_mut().unwrap().caption_segments[0].color_override =
            Some("#123456".into());
        assert!(!captions_already_synchronized(&project, &durations));
        synchronize_captions(&mut project, &durations);
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[0]
                .color_override
                .as_deref(),
            Some("#123456")
        );
        assert!(captions_already_synchronized(&project, &durations));

        let mut moved = project.clone();
        let kept = serde_json::to_string(&moved).unwrap();
        let changed_durations = [5.0, 10.0];
        assert!(!captions_already_synchronized(&moved, &changed_durations));
        synchronize_captions(&mut moved, &changed_durations);
        assert!(captions_already_synchronized(&moved, &changed_durations));
        assert_ne!(serde_json::to_string(&moved).unwrap(), kept);
        assert!(!captions_already_synchronized(&moved, &durations));
        synchronize_captions(&mut moved, &durations);
        assert_eq!(serde_json::to_string(&moved).unwrap(), kept);
    }

    #[test]
    fn legacy_caption_migration_populates_the_reuse_fast_path() {
        let durations = [10.0];
        let mut project = project(false, 8.0, 9.0);
        synchronize_captions(&mut project, &durations);
        assert!(project.captions.as_ref().unwrap().source_timed);
        assert!(captions_already_synchronized(&project, &durations));
        let saved = serde_json::to_string(&project).unwrap();
        synchronize_captions(&mut project, &durations);
        assert_eq!(serde_json::to_string(&project).unwrap(), saved);
        assert_eq!(
            serde_json::to_string(&project).unwrap(),
            fresh_caption_projection(&project, &durations)
        );
    }
}
