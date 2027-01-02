use crate::caption_words::{MAX_CAPTION_WORD_DURATION, caption_text_from_words};
use crate::{
    CaptionPieceEdit, CaptionSegment, CaptionTrackSegment, CaptionWord, ProjectConfiguration,
    TimelineConfiguration,
};
use either::Either;
use std::collections::HashMap;
use std::ops::Range;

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
    clip_index: usize,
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
        .enumerate()
        .map(|(clip_index, (segment, edited_start))| {
            let recording_offset = recording_offsets
                .get(segment.recording_clip as usize)
                .copied()
                .unwrap_or(0.0);
            SourceToEditedMapping {
                clip_index,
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

#[derive(Clone)]
struct ProjectedSourceWord {
    index: usize,
    span: [f64; 2],
}

#[derive(Clone)]
struct MappedCaption {
    source_words: Vec<ProjectedSourceWord>,
    clip_index: usize,
    id: String,
    start: f64,
    end: f64,
    text: String,
    words: Vec<CaptionWord>,
}

#[cfg(test)]
fn map_captions_to_edited_timeline(
    raw_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<MappedCaption> {
    map_caption_pieces(raw_segments, timeline, recording_durations, |_, _| false)
}

fn map_caption_pieces(
    raw_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
    needs_indices: impl Fn(&str, usize) -> bool,
) -> Vec<MappedCaption> {
    if timeline.segments.is_empty() || recording_durations.is_empty() {
        return raw_segments
            .iter()
            .map(clamp_caption_segment_words)
            .map(|segment| MappedCaption {
                clip_index: 0,
                source_words: segment
                    .words
                    .iter()
                    .enumerate()
                    .map(|(index, word)| ProjectedSourceWord {
                        index,
                        span: [f64::from(word.start), f64::from(word.end)],
                    })
                    .collect(),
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
                let mut source_words = Vec::new();
                let edited = needs_indices(&caption.id, mapping.clip_index);
                for (index, word) in caption.words.iter().enumerate() {
                    let Some((start, end)) = map_time_range_within_mapping(
                        f64::from(word.start),
                        f64::from(word.end.min(word.start + MAX_CAPTION_WORD_DURATION)),
                        mapping,
                    ) else {
                        continue;
                    };
                    let (start, end) = hold_adjusted(start, end);
                    if edited {
                        source_words.push(ProjectedSourceWord {
                            index,
                            span: [start, end],
                        });
                    }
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
                    clip_index: mapping.clip_index,
                    id: String::new(),
                    start,
                    end,
                    source_words,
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
                    clip_index: mapping.clip_index,
                    id: String::new(),
                    start,
                    end,
                    source_words: Vec::new(),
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

fn typed_tokens(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut rest = text;
    text.split_whitespace().map(move |token| {
        let end = rest.len() - rest.trim_start().len() + token.len();
        let (typed, remaining) = rest.split_at(end);
        rest = remaining;
        (typed, token)
    })
}

fn source_bounds(words: &[CaptionWord], indices: impl Iterator<Item = usize>) -> Option<[f64; 2]> {
    let mut start = f64::INFINITY;
    let mut end = f64::NEG_INFINITY;
    for index in indices {
        let word = words.get(index)?;
        start = start.min(f64::from(word.start));
        end = end.max(f64::from(
            word.end.min(word.start + MAX_CAPTION_WORD_DURATION),
        ));
    }
    (start < end).then_some([start, end])
}

impl CaptionPieceEdit {
    fn output_span(
        &self,
        mapping: Option<&SourceToEditedMapping>,
        holds: &[(f64, f64)],
    ) -> Option<[f64; 2]> {
        let [start, end] = self.source_span?;
        let mapping = mapping?;
        let time = |t| mapping.edited_start + (t - mapping.source_start) / mapping.timescale;
        Some([
            effective_to_output(holds, time(start)),
            effective_to_output_end(holds, time(end)),
        ])
    }

    fn refined_parts(&self, positions: &[Range<usize>], after: &[CaptionWord]) -> Vec<Self> {
        let mut parts: Vec<Self> = Vec::new();
        for (&source, (typed, token)) in self.source_words.iter().zip(typed_tokens(&self.text)) {
            let Some(range) = positions.get(source).filter(|range| !range.is_empty()) else {
                continue;
            };
            if let Some(last) = parts.last_mut()
                && let Some(&end) = last.source_words.last()
                && range.start <= end
            {
                last.source_words.extend(end + 1..range.end);
                last.text.push_str(typed);
            } else {
                let adjacent = parts
                    .last()
                    .and_then(|part| part.source_words.last())
                    .is_some_and(|&end| end + 1 == range.start);
                parts.push(Self {
                    projected_span: None,
                    source_span: None,
                    source_words: range.clone().collect(),
                    text: if adjacent { typed } else { token }.into(),
                });
            }
        }
        for part in &mut parts {
            if part.source_words.len() != part.text.split_whitespace().count() {
                part.source_span = source_bounds(after, part.source_words.iter().copied());
            }
        }
        parts
    }

    fn remapped(&self, positions: &[Range<usize>], partitioned: bool) -> Option<Self> {
        let indices = |i: &usize| positions.get(*i).cloned().unwrap_or_default();
        let mut source_words: Vec<_> = self.source_words.iter().flat_map(indices).collect();
        source_words.sort_unstable();
        source_words.dedup();
        if source_words.is_empty() {
            return None;
        }
        let complete = self.source_words.iter().all(|i| !indices(i).is_empty());
        let text = if complete
            || (!partitioned && self.text.split_whitespace().count() < self.source_words.len())
        {
            self.text.clone()
        } else {
            let mut text = String::new();
            for (i, (typed, token)) in typed_tokens(&self.text).enumerate() {
                let source = self.source_words[i.min(self.source_words.len() - 1)];
                if !indices(&source).is_empty() {
                    text.push_str(if text.is_empty() { token } else { typed });
                }
            }
            text
        };
        Some(Self {
            projected_span: None,
            source_words,
            text,
            source_span: if complete { self.source_span } else { None },
        })
    }
}

impl CaptionTrackSegment {
    pub fn corrected_word_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.piece_edits
            .iter()
            .flat_map(|edit| edit.source_words.iter().copied())
    }

    pub fn remap_clip(&mut self, clip: Option<usize>) {
        self.projected_clip = clip;
        if self.piece_clip.is_some() {
            self.piece_clip = clip;
        }
    }

    pub fn remap_caption_words(&mut self, positions: &[Range<usize>]) {
        self.piece_edits = self
            .piece_edits
            .iter()
            .filter_map(|edit| edit.remapped(positions, false))
            .collect();
        if self.piece_edits.is_empty() {
            self.piece_clip = None;
        }
    }

    pub fn remap_refined_words(
        &mut self,
        positions: &[Range<usize>],
        before: &[CaptionWord],
        after: &[CaptionWord],
    ) {
        for edit in &mut self.piece_edits {
            let Some([a, b]) = edit.source_span else {
                continue;
            };
            let Some([start, end]) = source_bounds(before, edit.source_words.iter().copied())
            else {
                continue;
            };
            let mapped = edit
                .source_words
                .iter()
                .flat_map(|&index| positions.get(index).cloned().unwrap_or_default());
            if let Some([from, to]) = source_bounds(after, mapped)
                && (start, end) != (from, to)
            {
                let retime =
                    |time: f64| from + ((time - start) / (end - start)).clamp(0., 1.) * (to - from);
                edit.source_span = Some([retime(a), retime(b)]);
            }
        }
        for edit in std::mem::take(&mut self.piece_edits) {
            // A split or contraction breaks the one-to-one correspondence. Only
            // redistribute text inside the affected run, never across its neighbours.
            let mut previous_end = 0;
            let changed = edit
                .source_words
                .iter()
                .filter_map(|&i| positions.get(i))
                .filter(|range| !range.is_empty())
                .any(|range| {
                    let changed = range.len() > 1 || range.start < previous_end;
                    previous_end = range.end;
                    changed
                });
            if changed
                && edit.source_span.is_none()
                && edit.source_words.len() == edit.text.split_whitespace().count()
            {
                self.piece_edits
                    .extend(edit.refined_parts(positions, after));
            } else if let Some(mapped) = edit.remapped(positions, true) {
                self.piece_edits.push(mapped);
            }
        }
        if self.piece_edits.is_empty() {
            self.piece_clip = None;
        }
    }

    fn filtered_text(&self, keep: impl Fn(&CaptionWord) -> bool) -> String {
        if self.text.split_whitespace().count() != self.words.len() {
            return caption_text_from_words(self.words.iter().filter(|word| keep(word)));
        }
        let mut text = String::new();
        for (word, (typed, token)) in self.words.iter().zip(typed_tokens(&self.text)) {
            if keep(word) {
                text.push_str(if text.is_empty() { token } else { typed });
            }
        }
        text
    }

    pub fn shift_projected_words(&mut self, boundary: f64, shift: f64) {
        for edit in &mut self.piece_edits {
            if let Some([start, end]) = &mut edit.projected_span {
                if *start >= boundary {
                    *start += shift;
                    *end += shift;
                } else if *end > boundary {
                    *end = (*end + shift).max(*start);
                }
            }
        }
        for word in &mut self.words {
            if word.start >= boundary as f32 {
                word.start += shift as f32;
                word.end += shift as f32;
            }
        }
    }

    pub fn split_display_words(&mut self, start: f64, end: f64) {
        if !self.piece_edits.is_empty() {
            self.piece_edits.retain(|edit| {
                edit.projected_span
                    .is_none_or(|[a, b]| b > start && a < end)
            });
            if self.piece_edits.is_empty() {
                self.piece_clip = None;
            }
        }
        self.retain_display_words(start, end);
    }

    pub fn retain_display_words(&mut self, start: f64, end: f64) {
        let keep = |word: &CaptionWord| f64::from(word.end) > start && f64::from(word.start) < end;
        if !self.words.iter().all(keep) {
            self.text = self.filtered_text(keep);
            self.words.retain(keep);
        }
    }
}

impl MappedCaption {
    fn word_position(&self, index: usize) -> Option<usize> {
        self.source_words
            .binary_search_by_key(&index, |word| word.index)
            .ok()
    }

    fn projected_span(&self, positions: impl Iterator<Item = usize>) -> Option<[f64; 2]> {
        positions
            .map(|i| self.source_words[i].span)
            .reduce(|[a, b], [c, d]| [a.min(c), b.max(d)])
    }

    fn correction(&self, text: &str) -> CaptionPieceEdit {
        CaptionPieceEdit {
            projected_span: self
                .projected_span(0..self.source_words.len())
                .or(Some([self.start, self.end])),
            source_span: None,
            source_words: self.source_words.iter().map(|word| word.index).collect(),
            text: text.into(),
        }
    }

    fn retain_hidden_corrections(
        &self,
        edits: &mut Vec<CaptionPieceEdit>,
        source: &CaptionSegment,
        mapping: Option<&SourceToEditedMapping>,
        holds: &[(f64, f64)],
    ) {
        let hidden = |i: &usize| self.word_position(*i).is_none();
        for mut edit in std::mem::take(edits) {
            if !edit.source_words.iter().any(hidden) {
                continue;
            }
            edit.projected_span = None;
            let positions = edit
                .source_words
                .iter()
                .filter_map(|&i| self.word_position(i));
            let Some([start, end]) = self.projected_span(positions) else {
                edits.push(edit);
                continue;
            };
            if edit.source_span.is_none()
                && edit.source_words.len() == edit.text.split_whitespace().count()
            {
                edit.text = edit
                    .source_words
                    .iter()
                    .zip(typed_tokens(&edit.text))
                    .filter_map(|(i, (typed, _))| hidden(i).then_some(typed))
                    .collect();
                edit.source_words.retain(hidden);
                edits.push(edit);
                continue;
            }

            // An expanded or contracted replacement has no one-to-one word mapping.
            // Use the same overlap rule as playback so visible tokens aren't saved twice.
            let span = edit.output_span(mapping, holds).unwrap_or([start, end]);
            let (before, after): (Vec<_>, Vec<_>) = edit
                .source_words
                .into_iter()
                .filter(hidden)
                .partition(|&i| {
                    source
                        .words
                        .get(i)
                        .zip(mapping)
                        .is_some_and(|(word, clip)| f64::from(word.start) < clip.source_start)
                });
            let mut prefix = String::new();
            let mut suffix = String::new();
            for (typed, _, [from, to]) in timed_tokens(&edit.text, span) {
                if !token_before(start, to) {
                    prefix.push_str(typed);
                } else if !token_before(from, end) {
                    suffix.push_str(typed);
                }
            }
            for (source_words, text) in [(before, prefix), (after, suffix)] {
                if !source_words.is_empty() {
                    edits.push(CaptionPieceEdit {
                        projected_span: None,
                        source_span: source_bounds(&source.words, source_words.iter().copied()),
                        source_words,
                        text,
                    });
                }
            }
        }
    }

    fn apply_edits(
        &mut self,
        edits: &[CaptionPieceEdit],
        mapping: Option<&SourceToEditedMapping>,
        holds: &[(f64, f64)],
    ) {
        if let [edit] = edits
            && self
                .source_words
                .iter()
                .map(|word| word.index)
                .eq(edit.source_words.iter().copied())
            && edit.source_span.is_none()
        {
            self.correct_text(&edit.text);
            return;
        }
        // Join by original word position. Adjacent clips can project the same word,
        // and the transcript's word order need not be chronological.
        let mut parts: Vec<_> = self
            .words
            .iter()
            .map(|word| (word.text.clone(), vec![word.clone()]))
            .collect();
        for edit in edits.iter().rev() {
            let positions: Vec<_> = edit
                .source_words
                .iter()
                .filter_map(|source| self.word_position(*source))
                .collect();
            let Some(&first) = positions.first() else {
                continue;
            };
            if edit.source_span.is_none()
                && edit.text.split_whitespace().count() == edit.source_words.len()
            {
                for (source, (typed, token)) in
                    edit.source_words.iter().zip(typed_tokens(&edit.text))
                {
                    if let Some(position) = self.word_position(*source) {
                        let mut word = self.words[position].clone();
                        word.text = token.into();
                        let text = if position == first && edit.source_words.first() != Some(source)
                        {
                            token
                        } else {
                            typed
                        };
                        parts[position] = (text.into(), vec![word]);
                    }
                }
            } else {
                let Some([start, end]) = self.projected_span(positions.iter().copied()) else {
                    continue;
                };
                for &position in &positions {
                    parts[position] = Default::default();
                }
                let span = edit.output_span(mapping, holds).unwrap_or([start, end]);
                let mut first_visible = true;
                for (index, (typed, token, [from, to])) in
                    timed_tokens(&edit.text, span).enumerate()
                {
                    if !token_before(start, to) || !token_before(from, end) {
                        continue;
                    }
                    let word = CaptionWord {
                        text: token.into(),
                        start: from.max(start) as f32,
                        end: to.min(end) as f32,
                    };
                    let position = positions[index.min(positions.len() - 1)];
                    let (text, words) = &mut parts[position];
                    text.push_str(if first_visible && index != 0 {
                        token
                    } else {
                        typed
                    });
                    first_visible = false;
                    words.push(word);
                }
            }
        }
        self.words.clear();
        self.text.clear();
        for (text, words) in parts {
            if text.is_empty() {
                continue;
            }
            if !self.text.is_empty()
                && !self.text.ends_with(char::is_whitespace)
                && !text.starts_with(char::is_whitespace)
                && !crate::caption_words::caption_token_attaches_to_previous(&text)
            {
                self.text.push(' ');
            }
            self.text.push_str(if self.text.is_empty() {
                text.trim_start()
            } else {
                &text
            });
            self.words.extend(words);
        }
        self.include_word_bounds();
    }

    fn include_word_bounds(&mut self) {
        for word in &self.words {
            self.start = self.start.min(f64::from(word.start));
            self.end = self.end.max(f64::from(word.end));
        }
    }

    fn correct_text(&mut self, text: &str) {
        self.include_word_bounds();
        self.words = sync_caption_words_with_text(text, &self.words, self.start, self.end);
        text.clone_into(&mut self.text);
    }
}

impl TimelineConfiguration {
    pub fn save_caption_piece_text(
        &mut self,
        index: usize,
        source: &CaptionSegment,
        durations: &[f64],
    ) {
        let Some(track) = self.caption_segments.get(index) else {
            return;
        };
        let Some(mut base) =
            map_caption_pieces(std::slice::from_ref(source), self, durations, |_, _| true)
                .into_iter()
                .find(|segment| segment.id == track.id)
        else {
            return;
        };
        let mut mappings = build_source_to_edited_mappings(self, durations);
        if source.recording_clip.is_none() {
            end_mappings_at_media(&mut mappings, self, durations);
        }
        let mapping = mappings.get(base.clip_index);
        if !track.piece_edits.is_empty() {
            let holds = self.hold_windows();
            let mut current = base.clone();
            current.apply_edits(&track.piece_edits, mapping, &holds);
            if current.text == track.text {
                let track = &mut self.caption_segments[index];
                track.words = current.words;
                track.start = current.start;
                track.end = current.end;
                return;
            }
            base.retain_hidden_corrections(
                &mut self.caption_segments[index].piece_edits,
                source,
                mapping,
                &holds,
            );
        }
        let track = &mut self.caption_segments[index];
        track.projected_clip = Some(base.clip_index);
        if base.text != track.text {
            let mut edit = base.correction(&track.text);
            if edit.source_words.len() != edit.text.split_whitespace().count()
                && let Some(mapping) = mapping
            {
                edit.source_span = source_bounds(&source.words, edit.source_words.iter().copied())
                    .map(|[start, end]| {
                        [start.max(mapping.source_start), end.min(mapping.source_end)]
                    });
            }
            track.piece_edits.push(edit);
            base.correct_text(&track.text);
        }
        track.piece_clip = (!track.piece_edits.is_empty()).then_some(base.clip_index);
        track.words = base.words;
        track.start = base.start;
        track.end = base.end;
    }
}

/// One piece of the timeline a caption is drawn through: the source range of
/// that timeline segment and the indexes of the caption's words it shows.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptionPiece {
    pub source_start: f64,
    pub source_end: f64,
    pub words: Vec<usize>,
}

/// The pieces [`derive_caption_track_segments`] draws `caption` through, in
/// the order it numbers them (`<id>::edl<n>`). A caption without words gets
/// one entry, with no word indexes, per piece it shows in.
pub fn caption_pieces(
    caption: &CaptionSegment,
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<CaptionPiece> {
    if timeline.segments.is_empty() || recording_durations.is_empty() {
        return Vec::new();
    }
    let mut mappings = build_source_to_edited_mappings(timeline, recording_durations);
    if caption.recording_clip.is_none() {
        end_mappings_at_media(&mut mappings, timeline, recording_durations);
    }
    mappings
        .iter()
        .zip(&timeline.segments)
        .filter(|(_, segment)| {
            caption
                .recording_clip
                .is_none_or(|clip| segment.recording_clip == clip)
        })
        .filter_map(|(mapping, _)| {
            let words = if caption.words.is_empty() {
                map_time_range_within_mapping(
                    f64::from(caption.start),
                    f64::from(caption.end),
                    mapping,
                )?;
                Vec::new()
            } else {
                let words: Vec<usize> = caption
                    .words
                    .iter()
                    .enumerate()
                    .filter(|(_, word)| {
                        map_time_range_within_mapping(
                            f64::from(word.start),
                            f64::from(word.end.min(word.start + MAX_CAPTION_WORD_DURATION)),
                            mapping,
                        )
                        .is_some()
                    })
                    .map(|(index, _)| index)
                    .collect();
                if words.is_empty() {
                    return None;
                }
                words
            };
            Some(CaptionPiece {
                source_start: mapping.source_start,
                source_end: mapping.source_end,
                words,
            })
        })
        .collect()
}

pub fn derive_caption_track_segments(
    source_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<CaptionTrackSegment> {
    project_caption_tracks(
        timeline,
        source_segments,
        recording_durations,
        None,
        None,
        None,
    )
}

impl TimelineConfiguration {
    pub fn caption_tracks_after_cut(
        &self,
        original: &CaptionSegment,
        pieces: &[CaptionSegment],
        durations: &[f64],
        split: Option<(usize, f64)>,
    ) -> Vec<CaptionTrackSegment> {
        project_caption_tracks(self, pieces, durations, Some(original), split, None)
    }

    pub fn caption_tracks_after_trim(
        &self,
        original: &CaptionSegment,
        kept: &CaptionSegment,
        durations: &[f64],
        cut: Option<(usize, f64)>,
        trim_start: bool,
    ) -> Vec<CaptionTrackSegment> {
        project_caption_tracks(
            self,
            std::slice::from_ref(kept),
            durations,
            Some(original),
            cut,
            Some(trim_start),
        )
    }
}

fn project_caption_tracks(
    timeline: &TimelineConfiguration,
    source_segments: &[CaptionSegment],
    recording_durations: &[f64],
    original: Option<&CaptionSegment>,
    split_output: Option<(usize, f64)>,
    trim_start: Option<bool>,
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

    let edits: HashMap<_, _> = timeline
        .caption_segments
        .iter()
        .filter_map(|track| Some(((source_caption_id(&track.id), track.piece_clip?), track)))
        .collect();
    let mappings = if edits.is_empty() {
        Vec::new()
    } else {
        build_source_to_edited_mappings(timeline, recording_durations)
    };
    let holds = if edits.is_empty() {
        Vec::new()
    } else {
        timeline.hold_windows()
    };
    let cut_source = original.map(|s| s.id.as_str());
    let split = cut_source.and_then(|_| {
        let [head, tail] = source_segments else {
            return None;
        };
        Some((head, tail))
    });
    let mut tracks: Vec<_> = map_caption_pieces(
        source_segments,
        timeline,
        recording_durations,
        |id, clip| !edits.is_empty() && edits.contains_key(&(cut_source.unwrap_or(id), clip)),
    )
    .into_iter()
    .map(|mut segment| {
        let id = std::mem::take(&mut segment.id);
        let source = cut_source.unwrap_or_else(|| source_caption_id(&id));
        let overrides = overrides_by_source_id
            .as_ref()
            .and_then(|by_id| by_id.get(source));
        let mut piece_edits = Vec::new();
        let piece_clip = edits.get(&(source, segment.clip_index)).and_then(|track| {
            let crossing = split.and_then(|(head, tail)| {
                let mapping = mappings.get(segment.clip_index)?;
                (f64::from(head.end) > mapping.source_start
                    && f64::from(head.end) < mapping.source_end)
                    .then_some((head, tail, mapping))
            });
            if crossing.is_none() && !track.piece_edits.is_empty() {
                if let Some(original) = original {
                    let piece = source_segments
                        .iter()
                        .find(|s| s.id == source_caption_id(&id))?;
                    let mut remaining: Vec<_> = piece.words.iter().enumerate().rev().collect();
                    let positions: Vec<_> = original
                        .words
                        .iter()
                        .map(|old| {
                            let Some(pos) = remaining.iter().rposition(|(_, word)| {
                                word.text == old.text
                                    && word.start >= old.start
                                    && word.end <= old.end
                            }) else {
                                return 0..0;
                            };
                            let (i, _) = remaining.remove(pos);
                            i..i + 1
                        })
                        .collect();
                    piece_edits = track
                        .piece_edits
                        .iter()
                        .filter_map(|edit| {
                            let mut kept = edit.remapped(&positions, split.is_some())?;
                            if let Some(trim_start) = trim_start
                                && let Some((clip, at)) = split_output
                                && clip == segment.clip_index
                                && let Some(span) = edit.output_span(mappings.get(clip), &holds)
                                && track.piece_edits.len() == 1
                                && track.text == edit.text
                            {
                                let mut text = String::new();
                                let remaining = segment.projected_span(
                                    kept.source_words
                                        .iter()
                                        .filter_map(|&index| segment.word_position(index)),
                                );
                                let mut fits = true;
                                for (typed, token, [start, end]) in timed_tokens(&edit.text, span) {
                                    let overlaps = if trim_start {
                                        token_before(at, end)
                                    } else {
                                        token_before(start, at)
                                    };
                                    fits &= remaining.is_some_and(|[a, b]| {
                                        token_before(a, end) && token_before(start, b)
                                    });
                                    if overlaps {
                                        text.push_str(if text.is_empty() { token } else { typed });
                                    }
                                }
                                kept.source_span = if text == edit.text && fits {
                                    edit.source_span
                                } else {
                                    None
                                };
                                kept.text = text;
                            }
                            Some(kept)
                        })
                        .collect();
                } else {
                    piece_edits.clone_from(&track.piece_edits);
                }
                if piece_edits.is_empty() {
                    return None;
                }
                for edit in &mut piece_edits {
                    edit.projected_span = segment.projected_span(
                        edit.source_words
                            .iter()
                            .filter_map(|&index| segment.word_position(index)),
                    );
                }
                if piece_edits.iter().any(|edit| edit.projected_span.is_some()) {
                    segment.apply_edits(&piece_edits, mappings.get(segment.clip_index), &holds);
                }
                return Some(segment.clip_index);
            }
            let mut text = track.text.clone();
            if let Some((head, tail, mapping)) = crossing {
                let cut = split_output
                    .filter(|(clip, _)| *clip == segment.clip_index)
                    .map(|(_, time)| time)
                    .unwrap_or_else(|| {
                        effective_to_output(
                            &holds,
                            mapping.edited_start
                                + (f64::from(head.end) - mapping.source_start) / mapping.timescale,
                        )
                    });
                let right = source_caption_id(&id) == tail.id;
                text = track.filtered_text(|word| {
                    (f64::from(word.start.midpoint(word.end)) >= cut) == right
                });
            }
            piece_edits.push(segment.correction(&text));
            segment.correct_text(&text);
            Some(segment.clip_index)
        });
        CaptionTrackSegment {
            id,
            projected_clip: Some(segment.clip_index),
            piece_clip,
            piece_edits,
            start: segment.start,
            end: segment.end,
            text: segment.text,
            words: segment.words,
            fade_duration_override: overrides.and_then(|o| o.fade_duration_override),
            linger_duration_override: overrides.and_then(|o| o.linger_duration_override),
            position_override: overrides.and_then(|o| o.position_override.clone()),
            color_override: overrides.and_then(|o| o.color_override.clone()),
            background_color_override: overrides.and_then(|o| o.background_color_override.clone()),
            font_size_override: overrides.and_then(|o| o.font_size_override),
        }
    })
    .collect();
    tracks.sort_by(|a, b| a.start.total_cmp(&b.start));
    tracks
}

// Projection and interpolation can round a shared boundary differently. Real sub-frame overlaps still count.
fn token_before(a: f64, b: f64) -> bool {
    b - a > 4. * f64::EPSILON * a.abs().max(b.abs())
}

fn timed_tokens(text: &str, span: [f64; 2]) -> impl Iterator<Item = (&str, &str, [f64; 2])> {
    let count = text.split_whitespace().count();
    typed_tokens(text)
        .enumerate()
        .map(move |(i, (typed, token))| (typed, token, token_span(span, i, count)))
}

fn token_span([start, end]: [f64; 2], index: usize, count: usize) -> [f64; 2] {
    let step = (end - start).max(0.) / count as f64;
    [
        start + step * index as f64,
        if index + 1 == count {
            end
        } else {
            start + step * (index + 1) as f64
        },
    ]
}

/// `syncCaptionWordsWithText` (`captions.ts:593-632`): keep word timings when
/// only spellings changed, otherwise spread the tokens evenly.
pub fn sync_caption_words_with_text(
    text: &str,
    existing: &[CaptionWord],
    start: f64,
    end: f64,
) -> Vec<CaptionWord> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    if existing.len() == tokens.len() {
        return existing
            .iter()
            .zip(&tokens)
            .map(|(word, token)| CaptionWord {
                text: (*token).to_string(),
                start: word.start,
                end: word.end,
            })
            .collect();
    }
    tokens
        .iter()
        .enumerate()
        .map(|(index, token)| {
            let [word_start, word_end] = token_span([start, end], index, tokens.len());
            CaptionWord {
                text: (*token).to_string(),
                start: word_start as f32,
                end: word_end as f32,
            }
        })
        .collect()
}

pub fn synchronize_captions(project: &mut ProjectConfiguration, recording_durations: &[f64]) {
    let (Some(captions), Some(timeline)) = (&mut project.captions, &mut project.timeline) else {
        return;
    };
    if recording_durations.is_empty() || timeline.segments.is_empty() {
        return;
    }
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
    fn editing_a_trimmed_piece_preserves_hidden_corrections_after_reopening() {
        for (initial, start, end, shown, replacement, expected) in [
            ("One Two", 0., 2., "One", "First", "First Two"),
            ("One Two", 0., 2., "One", "one", "one Two"),
            ("One Two", 3., 5., "Two", "Second", "One Second"),
            ("One Two", 0., 2., "One", "", "Two"),
            ("a b c d", 0., 2., "a b", "First", "First c d"),
            ("a b c d", 3., 5., "c d", "Second", "a b Second"),
            ("combined", 0., 2., "combined", "First", "First"),
        ] {
            let mut p = project(true, 1., 8.);
            let source = &mut p.captions.as_mut().unwrap().segments[0];
            source.words = [("one", 1.), ("two", 3.), ("three", 7.)]
                .into_iter()
                .map(|(text, start)| CaptionWord {
                    text: text.into(),
                    start,
                    end: start + 1.,
                })
                .collect();
            source.text = "one two three".into();
            synchronize_captions(&mut p, &[10.]);
            let save = |p: &mut ProjectConfiguration, text: &str| {
                let source = &p.captions.as_ref().unwrap().segments[0];
                let timeline = p.timeline.as_mut().unwrap();
                timeline.caption_segments[0].text = text.into();
                timeline.save_caption_piece_text(0, source, &[10.]);
            };
            save(&mut p, initial);
            let clip = &mut p.timeline.as_mut().unwrap().segments[0];
            clip.start = start;
            clip.end = end;
            synchronize_captions(&mut p, &[10.]);
            assert_eq!(p.timeline.as_ref().unwrap().caption_segments[0].text, shown);
            save(&mut p, replacement);

            let mut reopened: ProjectConfiguration =
                serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
            synchronize_captions(&mut reopened, &[10.]);
            let timeline = reopened.timeline.as_mut().unwrap();
            assert_eq!(timeline.caption_segments[0].text, replacement);
            timeline.segments[0].start = 0.;
            timeline.segments[0].end = 5.;
            synchronize_captions(&mut reopened, &[10.]);
            let tracks = &reopened.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks[0].text, expected);
            assert_eq!(tracks[1].text, "three");
            if initial == "One Two" {
                let last = tracks[0].words.last().unwrap();
                assert_eq!((last.start, last.end), (3., 4.));
            }
            assert_eq!(reopened.captions.unwrap().segments[0].text, "one two three");
        }
    }

    #[test]
    fn a_trim_partitions_replacement_tokens_by_display_time() {
        let mut project = project(true, 1., 8.);
        let original = &mut project.captions.as_mut().unwrap().segments[0];
        original.words = [("one", 1.), ("two", 4.), ("three", 7.)]
            .into_iter()
            .map(|(text, start)| CaptionWord {
                text: text.into(),
                start,
                end: start + 1.,
            })
            .collect();
        original.text = "one two three".into();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.caption_segments =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[10.]);
        timeline.caption_segments[0].text = "a b c d".into();
        timeline.save_caption_piece_text(0, original, &[10.]);
        let mut tail = original.clone();
        tail.words.remove(0);
        tail.text = "two three".into();
        tail.start = 3.;
        let tracks =
            timeline.caption_tracks_after_trim(original, &tail, &[10.], Some((0, 3.)), true);
        assert_eq!(tracks[0].text, "c d");
        assert_eq!(tracks[1].text, "three");
    }

    #[test]
    fn a_gap_after_a_fractional_clip_edge_does_not_extend_a_correction() {
        let mut p = project(true, 2.5, 7.);
        let original = &mut p.captions.as_mut().unwrap().segments[0];
        original.words[0].end = 4.8;
        original.words.push(CaptionWord {
            start: 6.,
            end: 7.,
            text: "right".into(),
        });
        original.text = "hello right".into();
        let timeline = p.timeline.as_mut().unwrap();
        timeline.segments[0].end = 3.2;
        timeline.segments[1].start = 5.;
        timeline.caption_segments =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[10.]);
        timeline.caption_segments[0].text = "Corrected".into();
        timeline.save_caption_piece_text(0, original, &[10.]);
        for mut track in [
            timeline.caption_segments[0].clone(),
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[10.])
                .remove(0),
        ] {
            assert_eq!(track.piece_edits[0].projected_span, Some([2.5, 3.2]));
            track.shift_projected_words(3.2, 1.8);
            track.split_display_words(4.5, f64::INFINITY);
            assert!(track.piece_edits.is_empty());
        }
    }

    #[test]
    fn a_speed_adjusted_cut_cannot_leave_an_empty_replacement_word() {
        let mut p = project(true, 1., 2.875);
        let original = &p.captions.as_ref().unwrap().segments[0];
        let timeline = p.timeline.as_mut().unwrap();
        timeline.segments[0].timescale = 1.25;
        timeline.caption_segments =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[10.]);
        timeline.caption_segments[0].text = "hello world".into();
        timeline.save_caption_piece_text(0, original, &[10.]);
        let mut head = original.clone();
        head.end = 1.9375;
        head.words[0].end = head.end;
        timeline.segments[0].end = head.end.into();
        let clipped =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[10.]);
        assert_eq!(clipped[0].text, "hello");
        timeline.segments[0].end = 5.;
        let trimmed =
            timeline.caption_tracks_after_trim(original, &head, &[10.], Some((0, 1.55)), false);
        assert_eq!(trimmed[0].text, "hello");
        assert_eq!(trimmed[0].words.len(), 1);
    }

    #[test]
    fn removing_a_source_word_does_not_redistribute_surviving_highlights() {
        let mut p = project(true, 1., 3.);
        let original = &mut p.captions.as_mut().unwrap().segments[0];
        original.words[0].end = 1.2;
        original.words.push(CaptionWord {
            text: "world".into(),
            start: 1.25,
            end: 3.,
        });
        original.text = "hello world".into();
        let timeline = p.timeline.as_mut().unwrap();
        timeline.caption_segments =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[10.]);
        timeline.caption_segments[0].text = "a b c d".into();
        timeline.save_caption_piece_text(0, original, &[10.]);
        let mut tail = original.clone();
        tail.words.remove(0);
        tail.start = 1.25;
        tail.text = "world".into();
        timeline.caption_segments =
            timeline.caption_tracks_after_trim(original, &tail, &[10.], Some((0, 1.25)), true);
        let reloaded = serde_json::from_slice(&serde_json::to_vec(timeline).unwrap()).unwrap();
        let tracks = derive_caption_track_segments(&[tail], &reloaded, &[10.]);
        for track in [&timeline.caption_segments[0], &tracks[0]] {
            assert_eq!(track.text, "a b c d");
            assert_eq!(
                track.words.iter().map(|w| w.start).collect::<Vec<_>>(),
                [1.25, 1.5, 2., 2.5]
            );
        }
    }

    #[test]
    fn trim_end_distinguishes_a_token_boundary_from_a_subframe_overlap() {
        let mut p = project(true, 1., 3.5);
        let original = &p.captions.as_ref().unwrap().segments[0];
        let timeline = p.timeline.as_mut().unwrap();
        timeline.segments[0].recording_clip = 1;
        timeline.segments[0].end = 10.;
        timeline.segments[1].start = 0.;
        let durations = [10., 10.];
        timeline.caption_segments =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &durations);
        timeline.caption_segments[0].text = "a b c d".into();
        timeline.save_caption_piece_text(0, original, &durations);
        for (cut, expected) in [(12.875, "a b c"), (12.87500025, "a b c d")] {
            let mut head = original.clone();
            head.end = (cut - 10.) as f32;
            head.words[0].end = head.end;
            let tracks = timeline.caption_tracks_after_trim(
                original,
                &head,
                &durations,
                Some((1, cut)),
                false,
            );
            assert_eq!(tracks[0].text, expected);
            let mut trimmed = timeline.clone();
            trimmed.caption_segments = tracks;
            let reloaded = derive_caption_track_segments(&[head], &trimmed, &durations);
            assert_eq!(reloaded[0].text, expected);
        }
    }

    #[test]
    fn trim_start_keeps_the_full_replacement_when_only_original_words_disappear() {
        let mut p = project(true, 1., 11.);
        let original = &mut p.captions.as_mut().unwrap().segments[0];
        original.words[0].end = 1.2;
        original.words.push(CaptionWord {
            start: 10.,
            end: 11.,
            text: "world".into(),
        });
        original.text = "hello world".into();
        let timeline = p.timeline.as_mut().unwrap();
        timeline.segments.truncate(1);
        timeline.segments[0].end = 12.;
        timeline.caption_segments =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[12.]);
        timeline.caption_segments[0].text = "a b c d".into();
        timeline.save_caption_piece_text(0, original, &[12.]);
        let mut tail = original.clone();
        tail.words.remove(0);
        tail.start = 1.5;
        tail.text = "world".into();
        timeline.caption_segments =
            timeline.caption_tracks_after_trim(original, &tail, &[12.], Some((0, 1.5)), true);
        assert_eq!(timeline.caption_segments[0].text, "a b c d");
        let tracks = derive_caption_track_segments(&[tail], timeline, &[12.]);
        assert_eq!(tracks[0].text, "a b c d");
    }

    #[test]
    fn trimming_into_a_replacement_keeps_later_highlights() {
        let mut project = project(true, 1., 3.);
        let original = &project.captions.as_ref().unwrap().segments[0];
        let timeline = project.timeline.as_mut().unwrap();
        timeline.caption_segments =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[10.]);
        timeline.caption_segments[0].text = "a b c d".into();
        timeline.save_caption_piece_text(0, original, &[10.]);
        let mut tail = original.clone();
        tail.start = 1.25;
        tail.words[0].start = 1.25;
        let tracks =
            timeline.caption_tracks_after_trim(original, &tail, &[10.], Some((0, 1.25)), true);
        assert_eq!(tracks[0].words[0].start, 1.25);
        assert_eq!(tracks[0].words[1].start, 1.5);
    }

    #[test]
    fn a_split_does_not_copy_corrections_to_an_unedited_half() {
        let mut project = project(true, 1., 8.);
        let original = &mut project.captions.as_mut().unwrap().segments[0];
        original.words = [("one", 1.), ("two", 7.)]
            .into_iter()
            .map(|(text, start)| CaptionWord {
                text: text.into(),
                start,
                end: start + 1.,
            })
            .collect();
        original.text = "one two".into();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.caption_segments =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[10.]);
        timeline.caption_segments[0].text = "One".into();
        timeline.save_caption_piece_text(0, original, &[10.]);
        timeline.segments.truncate(1);
        timeline.segments[0].end = 10.;
        let mut tracks =
            derive_caption_track_segments(std::slice::from_ref(original), timeline, &[10.]);
        let mut tail = tracks[0].clone();
        assert_eq!(tail.text, "One two");
        tail.split_display_words(5., f64::INFINITY);
        assert!(tail.piece_edits.is_empty());
        assert!(tail.piece_clip.is_none());
        tracks[0].split_display_words(0., 5.);
        assert_eq!(tracks[0].text, "One");
        assert_eq!(tracks[0].piece_edits.len(), 1);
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
    fn caption_pieces_match_the_track_projection() {
        let word = |text: &str, start: f32, end: f32| CaptionWord {
            text: text.into(),
            start,
            end,
        };
        let caption =
            |id: &str, start: f32, end: f32, words: Vec<CaptionWord>, clip| CaptionSegment {
                id: id.into(),
                start,
                end,
                text: caption_text_from_words(&words),
                words,
                recording_clip: clip,
            };
        let timeline = |segments: serde_json::Value| -> TimelineConfiguration {
            serde_json::from_value(serde_json::json!({
                "segments": segments,
                "zoomSegments": []
            }))
            .unwrap()
        };
        let cases = [
            (
                timeline(serde_json::json!([
                    {"start":0.0,"end":5.0,"timescale":1.0},
                    {"start":6.0,"end":10.0,"timescale":2.0}
                ])),
                vec![10.0],
                caption(
                    "cut",
                    4.0,
                    7.5,
                    vec![
                        word("one", 4.0, 4.5),
                        word("two", 4.8, 6.4),
                        word("three", 7.0, 7.5),
                    ],
                    None,
                ),
            ),
            (
                timeline(serde_json::json!([
                    {"start":6.0,"end":10.0,"timescale":1.0},
                    {"start":0.0,"end":5.0,"timescale":0.5}
                ])),
                vec![10.0],
                caption(
                    "reordered",
                    4.0,
                    7.5,
                    vec![word("late", 7.0, 7.5), word("early", 4.0, 4.5)],
                    None,
                ),
            ),
            (
                timeline(serde_json::json!([
                    {"recordingSegment":0,"start":0.0,"end":3.2,"timescale":1.0},
                    {"recordingSegment":0,"start":4.8,"end":6.0,"timescale":1.0},
                    {"recordingSegment":1,"start":0.0,"end":4.0,"timescale":1.0}
                ])),
                vec![4.0, 4.0],
                caption(
                    "tail",
                    3.0,
                    5.5,
                    vec![word("held", 3.0, 3.1), word("tail", 5.0, 5.5)],
                    Some(0),
                ),
            ),
            (
                timeline(serde_json::json!([
                    {"start":0.0,"end":5.0,"timescale":1.0},
                    {"start":6.0,"end":10.0,"timescale":1.0}
                ])),
                vec![10.0],
                caption("plain", 4.0, 7.0, Vec::new(), None),
            ),
        ];

        for (timeline, durations, caption) in cases {
            let track = derive_caption_track_segments(
                std::slice::from_ref(&caption),
                &timeline,
                &durations,
            );
            let pieces = caption_pieces(&caption, &timeline, &durations);
            assert_eq!(pieces.len(), track.len(), "{}", caption.id);
            assert!(pieces.len() > 1, "{}", caption.id);
            for (nth, piece) in pieces.iter().enumerate() {
                let item = track
                    .iter()
                    .find(|item| item.id == format!("{}::edl{nth}", caption.id))
                    .unwrap();
                if caption.words.is_empty() {
                    assert!(piece.words.is_empty());
                    assert_eq!(item.text, caption.text);
                } else {
                    assert_eq!(
                        caption_text_from_words(
                            piece.words.iter().map(|index| &caption.words[*index])
                        ),
                        item.text,
                        "{} piece {nth}",
                        caption.id
                    );
                }
            }
        }
    }
}
