use crate::caption_words::{MAX_CAPTION_WORD_DURATION, caption_text_from_words};
use crate::{
    CaptionSegment, CaptionTrackSegment, CaptionWord, ProjectConfiguration, TimelineConfiguration,
};
use either::Either;
use std::{
    cmp::Ordering,
    collections::HashMap,
    sync::{Arc, Weak},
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

    let unchanged = segment.words.iter().all(|word| {
        let limit = word.start + MAX_CAPTION_WORD_DURATION;
        word.end.is_finite() && limit.is_finite() && word.end <= limit
    });
    if unchanged {
        let last_word_end = segment.words.last().map_or(segment.end, |word| word.end);
        return CaptionSegment {
            id: segment.id.clone(),
            start: segment.start,
            end: segment.end.min(last_word_end),
            text: segment.text.clone(),
            words: segment.words.clone(),
            recording_clip: segment.recording_clip,
        };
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
        words: clamped_words.into(),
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
    id: crate::Shared<String>,
    start: f64,
    end: f64,
    text: crate::Shared<String>,
    words: crate::Shared<Vec<CaptionWord>>,
}

struct ProjectionPlan {
    mappings: Vec<SourceToEditedMapping>,
    clip_mappings: Vec<(u32, SourceToEditedMapping)>,
    mappings_ordered: bool,
    source_index: Option<Vec<IndexedSourceMapping>>,
    holds: Vec<(f64, f64)>,
}

impl ProjectionPlan {
    fn new(
        raw_segments: &[CaptionSegment],
        timeline: &TimelineConfiguration,
        recording_durations: &[f64],
    ) -> Self {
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
                pair[0].source_start <= pair[1].source_start
                    && pair[0].source_end <= pair[1].source_end
            });
        let source_index = if !mappings_ordered && mappings.len() >= 32 && raw_segments.len() >= 16
        {
            index_source_mappings(&mappings)
        } else {
            None
        };
        Self {
            mappings,
            clip_mappings,
            mappings_ordered,
            source_index,
            holds: timeline.hold_windows(),
        }
    }

    fn map_caption(
        &self,
        caption: &CaptionSegment,
        candidates: &mut Vec<usize>,
    ) -> Vec<MappedCaption> {
        let mappings = &self.mappings;
        let holds = &self.holds;
        let hold_adjusted = |start: f64, end: f64| {
            if holds.is_empty() {
                (start, end)
            } else {
                (
                    effective_to_output(holds, start),
                    effective_to_output_end(holds, end),
                )
            }
        };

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
        let caption_mappings = match (caption.recording_clip, bounds, self.source_index.as_deref())
        {
            (Some(clip), _, _) => Either::Right(
                self.clip_mappings
                    .iter()
                    .filter(move |(recording_clip, _)| *recording_clip == clip)
                    .map(|(_, mapping)| mapping),
            ),
            (None, bounds, source_index) => Either::Left(match (bounds, source_index) {
                (Some((start, end)), _)
                    if self.mappings_ordered && start.is_finite() && end.is_finite() =>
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

        let mut result = Vec::new();
        for mapping in caption_mappings {
            if !caption.words.is_empty() {
                if let Some((word_start, word_end)) = word_bounds
                    && (word_end <= mapping.source_start || word_start >= mapping.source_end)
                {
                    continue;
                }

                let identity = holds.is_empty()
                    && mapping.timescale == 1.0
                    && mapping.source_start == 0.0
                    && mapping.edited_start == 0.0
                    && word_bounds.is_some_and(|(start, end)| {
                        start.is_finite()
                            && end.is_finite()
                            && start >= mapping.source_start
                            && end <= mapping.source_end
                    })
                    && caption.words.iter().all(|word| {
                        let clamped = word.end.min(word.start + MAX_CAPTION_WORD_DURATION);
                        word.start.is_finite()
                            && word.end.is_finite()
                            && clamped.to_bits() == word.end.to_bits()
                            && clamped > word.start
                    });
                if identity {
                    let text = caption_text_from_words(&caption.words);
                    let start = caption
                        .words
                        .first()
                        .map_or(f64::from(caption.start), |word| f64::from(word.start));
                    let end = caption
                        .words
                        .last()
                        .map_or(f64::from(caption.end), |word| f64::from(word.end));
                    result.push(MappedCaption {
                        id: crate::Shared::new(String::new()),
                        start,
                        end,
                        text: text.into(),
                        words: caption.words.clone(),
                    });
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
                    id: crate::Shared::new(String::new()),
                    start,
                    end,
                    text: caption_text_from_words(&mapped_words).into(),
                    words: mapped_words.into(),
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
                    id: crate::Shared::new(String::new()),
                    start,
                    end,
                    text: caption.text.clone(),
                    words: Vec::new().into(),
                });
            }
        }

        let total = result.len();
        if total == 1 {
            if let Some(segment) = result.first_mut() {
                segment.id = caption.id.clone();
            }
        } else {
            for (index, segment) in result.iter_mut().enumerate() {
                segment.id = mapped_caption_segment_id(&caption.id, index, total).into();
            }
        }
        result
    }
}

#[cfg(test)]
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
    let plan = ProjectionPlan::new(raw_segments, timeline, recording_durations);
    let mut candidates = Vec::new();
    let mut result = Vec::new();
    for caption in raw_segments {
        result.extend(plan.map_caption(caption, &mut candidates));
    }
    result
}

fn has_any_override(segment: &CaptionTrackSegment) -> bool {
    segment.fade_duration_override.is_some()
        || segment.linger_duration_override.is_some()
        || segment.position_override.is_some()
        || segment.color_override.is_some()
        || segment.background_color_override.is_some()
        || segment.font_size_override.is_some()
}

struct OverrideIndex<'a> {
    by_source_id: Option<HashMap<&'a str, &'a CaptionTrackSegment>>,
}

impl<'a> OverrideIndex<'a> {
    fn new(track: &'a [CaptionTrackSegment]) -> Self {
        if !track.iter().any(has_any_override) {
            return Self { by_source_id: None };
        }
        let mut by_source_id = HashMap::new();
        for segment in track {
            by_source_id
                .entry(source_caption_id(&segment.id))
                .or_insert(segment);
        }
        Self {
            by_source_id: Some(by_source_id),
        }
    }

    fn get(&self, track_id: &str) -> Option<&'a CaptionTrackSegment> {
        self.by_source_id
            .as_ref()?
            .get(source_caption_id(track_id))
            .copied()
    }
}

fn track_segment(
    id: crate::Shared<String>,
    start: f64,
    end: f64,
    text: crate::Shared<String>,
    words: crate::Shared<Vec<CaptionWord>>,
    overrides: Option<&CaptionTrackSegment>,
) -> CaptionTrackSegment {
    CaptionTrackSegment {
        id,
        start,
        end,
        text,
        words,
        fade_duration_override: overrides.and_then(|o| o.fade_duration_override),
        linger_duration_override: overrides.and_then(|o| o.linger_duration_override),
        position_override: overrides.and_then(|o| o.position_override.clone()),
        color_override: overrides.and_then(|o| o.color_override.clone()),
        background_color_override: overrides.and_then(|o| o.background_color_override.clone()),
        font_size_override: overrides.and_then(|o| o.font_size_override),
    }
}

const PIECE_SOURCE_SHIFT: u32 = 32;
const PIECE_INDEX_MASK: u64 = u32::MAX as u64;

#[derive(Clone, Debug)]
struct CaptionProjectionState {
    source_weak: Weak<Vec<CaptionSegment>>,
    source_ptr: usize,
    source_revision: u64,
    source_len: usize,
    derived_weak: Weak<Vec<CaptionTrackSegment>>,
    derived_ptr: usize,
    derived_revision: u64,
    edit_key: u64,
    pieces: Box<[u64]>,
}

#[doc(hidden)]
#[derive(Clone, Default)]
pub struct CaptionProjectionCache {
    state: Option<Arc<CaptionProjectionState>>,
}

impl std::fmt::Debug for CaptionProjectionCache {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CaptionProjectionCache")
            .field("cached", &self.state.is_some())
            .finish()
    }
}

impl PartialEq for CaptionProjectionCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[derive(Clone, Copy)]
struct SortKey {
    start: f64,
    source_index: u32,
    piece_index: u32,
}

impl SortKey {
    fn compare(self, other: Self) -> Ordering {
        self.start
            .total_cmp(&other.start)
            .then_with(|| self.source_index.cmp(&other.source_index))
            .then_with(|| self.piece_index.cmp(&other.piece_index))
    }

    fn packed(self) -> u64 {
        ((self.source_index as u64) << PIECE_SOURCE_SHIFT) | u64::from(self.piece_index)
    }
}

fn derive_caption_track_segments_with_pieces(
    source_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> (Vec<CaptionTrackSegment>, Vec<u64>) {
    let override_index = OverrideIndex::new(&timeline.caption_segments);
    let mut entries: Vec<(MappedCaption, SortKey)> = Vec::new();
    if timeline.segments.is_empty() || recording_durations.is_empty() {
        for (source_index, caption) in source_segments.iter().enumerate() {
            let segment = clamp_caption_segment_words(caption);
            let key = SortKey {
                start: f64::from(segment.start),
                source_index: source_index as u32,
                piece_index: 0,
            };
            entries.push((
                MappedCaption {
                    id: segment.id,
                    start: f64::from(segment.start),
                    end: f64::from(segment.end),
                    text: segment.text,
                    words: segment.words,
                },
                key,
            ));
        }
    } else {
        let plan = ProjectionPlan::new(source_segments, timeline, recording_durations);
        let mut candidates = Vec::new();
        for (source_index, caption) in source_segments.iter().enumerate() {
            for (piece_index, mapped) in plan
                .map_caption(caption, &mut candidates)
                .into_iter()
                .enumerate()
            {
                let key = SortKey {
                    start: mapped.start,
                    source_index: source_index as u32,
                    piece_index: piece_index as u32,
                };
                entries.push((mapped, key));
            }
        }
    }
    entries.sort_by(|left, right| left.1.compare(right.1));

    let mut track = Vec::with_capacity(entries.len());
    let mut pieces = Vec::with_capacity(entries.len());
    for (segment, key) in entries {
        let overrides = override_index.get(&segment.id);
        track.push(track_segment(
            segment.id,
            segment.start,
            segment.end,
            segment.text,
            segment.words,
            overrides,
        ));
        pieces.push(key.packed());
    }
    (track, pieces)
}

pub fn derive_caption_track_segments(
    source_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<CaptionTrackSegment> {
    derive_caption_track_segments_with_pieces(source_segments, timeline, recording_durations).0
}

fn caption_projection_edit_key(
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::hash::DefaultHasher::new();
    recording_durations.len().hash(&mut hasher);
    for duration in recording_durations {
        duration.to_bits().hash(&mut hasher);
    }
    timeline.segments.len().hash(&mut hasher);
    for segment in &timeline.segments {
        segment.recording_clip.hash(&mut hasher);
        segment.start.to_bits().hash(&mut hasher);
        segment.end.to_bits().hash(&mut hasher);
        segment.timescale.to_bits().hash(&mut hasher);
    }
    timeline.transitions.len().hash(&mut hasher);
    for transition in &timeline.transitions {
        transition.segment_index.hash(&mut hasher);
        std::mem::discriminant(&transition.kind).hash(&mut hasher);
        transition.duration.to_bits().hash(&mut hasher);
    }
    let holds = timeline.hold_windows();
    holds.len().hash(&mut hasher);
    for (start, end) in holds {
        start.to_bits().hash(&mut hasher);
        end.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn same_source_caption(left: &CaptionSegment, right: &CaptionSegment) -> bool {
    left.id == right.id
        && left.start.to_bits() == right.start.to_bits()
        && left.end.to_bits() == right.end.to_bits()
        && left.text == right.text
        && left.recording_clip == right.recording_clip
        && (left.words.ptr_eq(&right.words) || *left.words == *right.words)
}

#[allow(clippy::too_many_arguments)]
fn incremental_caption_track(
    source_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
    state: &CaptionProjectionState,
    source_ptr: usize,
    source_revision: u64,
    derived_ptr: usize,
    derived_revision: u64,
) -> Option<(Vec<CaptionTrackSegment>, Vec<u64>)> {
    if source_ptr == state.source_ptr && source_revision != state.source_revision {
        return None;
    }
    if derived_ptr == state.derived_ptr && derived_revision != state.derived_revision {
        return None;
    }
    let old_source_arc = state.source_weak.upgrade()?;
    let old_derived_arc = state.derived_weak.upgrade()?;
    if old_source_arc.len() != state.source_len || old_derived_arc.len() != state.pieces.len() {
        return None;
    }
    let old_source = old_source_arc.as_slice();
    let old_derived = old_derived_arc.as_slice();
    let new_len = source_segments.len();
    let old_len = old_source.len();

    let mut prefix = 0;
    let min_len = old_len.min(new_len);
    while prefix < min_len && same_source_caption(&old_source[prefix], &source_segments[prefix]) {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < min_len - prefix
        && same_source_caption(
            &old_source[old_len - 1 - suffix],
            &source_segments[new_len - 1 - suffix],
        )
    {
        suffix += 1;
    }
    let old_mid_start = prefix;
    let old_mid_end = old_len - suffix;
    let new_mid_start = prefix;
    let new_mid_end = new_len - suffix;

    let plan = ProjectionPlan::new(source_segments, timeline, recording_durations);
    let override_index = OverrideIndex::new(&timeline.caption_segments);

    let removed = state
        .pieces
        .iter()
        .filter(|packed| {
            let source_index = (*packed >> PIECE_SOURCE_SHIFT) as usize;
            source_index >= old_mid_start && source_index < old_mid_end
        })
        .count();

    let mut fresh: Vec<(SortKey, CaptionTrackSegment)> = Vec::new();
    let mut candidates = Vec::new();
    for (offset, caption) in source_segments[new_mid_start..new_mid_end]
        .iter()
        .enumerate()
    {
        let source_index = new_mid_start + offset;
        for (piece_index, mapped) in plan
            .map_caption(caption, &mut candidates)
            .into_iter()
            .enumerate()
        {
            let key = SortKey {
                start: mapped.start,
                source_index: source_index as u32,
                piece_index: piece_index as u32,
            };
            let overrides = override_index.get(&mapped.id);
            fresh.push((
                key,
                track_segment(
                    mapped.id,
                    mapped.start,
                    mapped.end,
                    mapped.text,
                    mapped.words,
                    overrides,
                ),
            ));
        }
    }
    fresh.sort_unstable_by(|left, right| left.0.compare(right.0));

    let mut old_entries = old_derived
        .iter()
        .zip(state.pieces.iter())
        .filter_map(|(old_segment, packed)| {
            let old_source_index = (*packed >> PIECE_SOURCE_SHIFT) as usize;
            if old_source_index >= old_mid_start && old_source_index < old_mid_end {
                return None;
            }
            let piece_index = (*packed & PIECE_INDEX_MASK) as u32;
            let new_source_index = if old_source_index >= old_mid_end {
                old_source_index - old_mid_end + new_mid_end
            } else {
                old_source_index
            };
            Some((
                SortKey {
                    start: old_segment.start,
                    source_index: new_source_index as u32,
                    piece_index,
                },
                old_segment,
            ))
        })
        .peekable();
    let mut fresh_entries = fresh.into_iter().peekable();

    let total = old_derived.len() - removed + fresh_entries.len();
    let mut track = Vec::with_capacity(total);
    let mut pieces = Vec::with_capacity(total);
    while old_entries.peek().is_some() || fresh_entries.peek().is_some() {
        let take_old = match (old_entries.peek(), fresh_entries.peek()) {
            (Some(left), Some(right)) => left.0.compare(right.0) != Ordering::Greater,
            (Some(_), None) => true,
            _ => false,
        };
        if take_old {
            let (key, old_segment) = old_entries.next().expect("peeked existing entry");
            let segment = track_segment(
                old_segment.id.clone(),
                old_segment.start,
                old_segment.end,
                old_segment.text.clone(),
                old_segment.words.clone(),
                override_index.get(&old_segment.id),
            );
            pieces.push(key.packed());
            track.push(segment);
        } else {
            let (key, segment) = fresh_entries.next().expect("peeked fresh entry");
            pieces.push(key.packed());
            track.push(segment);
        }
    }
    Some((track, pieces))
}

pub fn synchronize_captions(project: &mut ProjectConfiguration, recording_durations: &[f64]) {
    let ProjectConfiguration {
        captions,
        timeline,
        caption_projection_cache: cache,
        ..
    } = project;
    let (Some(captions), Some(timeline)) = (captions.as_mut(), timeline.as_mut()) else {
        return;
    };
    if recording_durations.is_empty() || timeline.segments.is_empty() {
        return;
    }

    let mut migrated = false;
    if !captions.source_timed {
        let holds = timeline.hold_windows();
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
            let effective = output
                - holds
                    .iter()
                    .map(|(start, end)| (output.min(*end) - start).max(0.0))
                    .sum::<f64>();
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
                    .collect::<Vec<_>>()
                    .into();
                Some(CaptionSegment {
                    id: caption.id.clone(),
                    start,
                    end,
                    text: caption.text.clone(),
                    words,
                    recording_clip: None,
                })
            })
            .collect::<Vec<_>>()
            .into();
        captions
            .segments
            .sort_by(|a, b| a.start.total_cmp(&b.start));
        captions.source_timed = true;
        migrated = true;
    }

    let edit_key = caption_projection_edit_key(timeline, recording_durations);
    let source_revision = captions.segments.revision();
    let source_ptr = captions.segments.value_ptr();
    let derived_revision = timeline.caption_segments.revision();
    let derived_ptr = timeline.caption_segments.value_ptr();

    if !migrated && let Some(state) = cache.state.as_ref() {
        if state.edit_key == edit_key
            && state.source_revision == source_revision
            && state.derived_revision == derived_revision
        {
            return;
        }
        if state.edit_key == edit_key
            && let Some((track, pieces)) = incremental_caption_track(
                &captions.segments,
                timeline,
                recording_durations,
                state,
                source_ptr,
                source_revision,
                derived_ptr,
                derived_revision,
            )
        {
            let new_track: crate::Shared<Vec<CaptionTrackSegment>> = track.into();
            timeline.caption_segments = new_track.clone();
            cache.state = Some(Arc::new(CaptionProjectionState {
                source_weak: captions.segments.downgrade(),
                source_ptr,
                source_revision,
                source_len: captions.segments.len(),
                derived_weak: new_track.downgrade(),
                derived_ptr: new_track.value_ptr(),
                derived_revision: new_track.revision(),
                edit_key,
                pieces: pieces.into_boxed_slice(),
            }));
            return;
        }
    }

    let (track, pieces) = derive_caption_track_segments_with_pieces(
        &captions.segments,
        timeline,
        recording_durations,
    );
    let new_track: crate::Shared<Vec<CaptionTrackSegment>> = track.into();
    timeline.caption_segments = new_track.clone();
    cache.state = Some(Arc::new(CaptionProjectionState {
        source_weak: captions.segments.downgrade(),
        source_ptr,
        source_revision,
        source_len: captions.segments.len(),
        derived_weak: new_track.downgrade(),
        derived_ptr: new_track.value_ptr(),
        derived_revision: new_track.revision(),
        edit_key,
        pieces: pieces.into_boxed_slice(),
    }));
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
            captions: Some(CaptionsData { source_timed, segments:vec![CaptionSegment { id:"spoken".into(),start,end,text:"hello".into(),words: vec![CaptionWord { text:"hello".into(),start,end }].into(), recording_clip: None }].into(), ..Default::default() }.into()),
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
            project.timeline = Some(timeline.into());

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
            ]
            .into(),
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
            ]
            .into(),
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
}
