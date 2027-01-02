use crate::caption_words::{MAX_CAPTION_WORD_DURATION, caption_text_from_words};
use crate::{
    CaptionSegment, CaptionTrackSegment, CaptionWord, ProjectConfiguration, TimelineConfiguration,
};
use either::Either;
use std::collections::{HashMap, HashSet};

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
            end: capped_word_end(word.start, word.end),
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

#[derive(Clone)]
struct SourceToEditedMapping {
    clip_index: usize,
    recording_offset: f64,
    source_start: f64,
    source_end: f64,
    edited_start: f64,
    timescale: f64,
}

impl SourceToEditedMapping {
    fn edited_time(&self, source: f64) -> f64 {
        self.edited_start + (source - self.source_start) / self.timescale
    }

    fn edge_tolerance(&self, time: f64) -> f64 {
        let scale = (self.source_start.abs() / self.timescale)
            .max(self.edited_start.abs())
            .max(time.abs())
            .max(1.);
        if scale.is_finite() {
            4. * f64::EPSILON * scale
        } else {
            0.
        }
    }

    fn output_range(&self, holds: &[(f64, f64)], from: f64, to: f64) -> (f64, f64) {
        if holds.is_empty() {
            return (from, to);
        }
        let edge = |mut time: f64, is_start: bool| {
            for &(start, end) in holds {
                // Rounding at a paused frame can put an edge on the wrong side of the entire title.
                if (time - start).abs() <= self.edge_tolerance(time) {
                    if !is_start {
                        return start;
                    }
                    time = end;
                } else if time < start {
                    break;
                } else {
                    time += end - start;
                }
            }
            time
        };
        (edge(from, true), edge(to, false))
    }

    fn edited_end(&self) -> f64 {
        self.edited_time(self.source_end)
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
                recording_offset,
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
            let media_end = mapping.recording_offset + duration;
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
            let offset = mapping.recording_offset;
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
        mapping.edited_time(overlap_start),
        mapping.edited_time(overlap_end),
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

#[cfg(test)]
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

#[cfg(test)]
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

fn capped_word_end(start: f32, end: f32) -> f32 {
    end.min(start + MAX_CAPTION_WORD_DURATION)
}

fn capped_split_times(track: &CaptionTrackSegment) -> Option<&[[f32; 2]]> {
    track
        .split_word_times
        .iter()
        .any(|&[start, end]| capped_word_end(start, end) < end)
        .then_some(&track.split_word_times)
}

fn split_display_end(word: &CaptionWord, original: &[[f32; 2]]) -> Option<f32> {
    original.iter().find_map(|&[start, end]| {
        let limit = capped_word_end(start, end);
        (start < word.start && word.start < limit && limit < end && word.end == end)
            .then_some(limit)
    })
}

fn map_word_range(from: f32, to: f32, mapping: &SourceToEditedMapping) -> Option<(f64, f64)> {
    map_time_range_within_mapping(
        f64::from(from),
        f64::from(capped_word_end(from, to)),
        mapping,
    )
}

struct MappedCaption {
    clip_index: usize,
    projected_source: Option<[f64; 2]>,
    clip_window: Option<(f64, f64)>,
    id: String,
    start: f64,
    end: f64,
    text: String,
    words: Vec<CaptionWord>,
}

fn map_caption(
    caption: &CaptionSegment,
    mapping: &SourceToEditedMapping,
    holds: &[(f64, f64)],
    cleared_times: &[[f32; 2]],
    split_times: &[[f32; 2]],
    keep_empty_piece: bool,
) -> Option<MappedCaption> {
    let hold_adjusted = |a, b| mapping.output_range(holds, a, b);
    let mut word_edges = None;
    let mut map_word = |from: f32, to: f32, text: &str| {
        let (start, end) = map_word_range(from, to, mapping)?;
        let edges = word_edges.get_or_insert([f64::from(from).max(mapping.source_start), 0.]);
        edges[1] = f64::from(capped_word_end(from, to)).min(mapping.source_end);
        let (start, end) = hold_adjusted(start, end);
        Some(CaptionWord {
            text: text.to_owned(),
            start: start as f32,
            end: end as f32,
        })
    };
    let words = if cleared_times.is_empty() {
        caption.words.as_slice()
    } else {
        &[]
    };
    let mut mapped_words: Vec<_> = words
        .iter()
        .filter_map(|word| {
            map_word(
                word.start,
                split_display_end(word, split_times).unwrap_or(word.end),
                &word.text,
            )
        })
        .collect();

    let empty_draft = keep_empty_piece && mapped_words.is_empty();
    let (start, end, text) = if words.is_empty() || empty_draft {
        let (start, end) = map_time_range_within_mapping(
            f64::from(caption.start),
            f64::from(caption.end),
            mapping,
        )?;
        let (start, end) = hold_adjusted(start, end);
        if empty_draft {
            (start, end, String::new())
        } else {
            // A caption cut can land in silence. The old words limit the stretch, but the cut owns the edges.
            mapped_words.extend(
                caption
                    .cleared_word_ranges(cleared_times)
                    .filter_map(|[from, to]| map_word(from, to, "")),
            );
            // Switching precision at a word boundary can cross a trim or the minimum split duration.
            let edge = |time: f64, word: Option<f32>| {
                word.filter(|&value| value == time as f32)
                    .map_or(time, f64::from)
            };
            (
                edge(start, mapped_words.first().map(|word| word.start)),
                edge(end, mapped_words.last().map(|word| word.end)),
                caption.text.clone(),
            )
        }
    } else {
        (
            f64::from(mapped_words.first()?.start),
            f64::from(mapped_words.last()?.end),
            caption_text_from_words(&mapped_words),
        )
    };
    Some(MappedCaption {
        clip_index: mapping.clip_index,
        projected_source: if words.is_empty() || empty_draft {
            Some([
                f64::from(caption.start).max(mapping.source_start),
                f64::from(caption.end).min(mapping.source_end),
            ])
        } else {
            word_edges
        },
        clip_window: caption
            .recording_clip
            .map(|_| hold_adjusted(mapping.edited_start, mapping.edited_end())),
        id: String::new(),
        start,
        end,
        text,
        words: mapped_words,
    })
}

impl CaptionSegment {
    pub fn split_at_source(&self, split_source: f32, split_times: &[[f32; 2]]) -> (Self, Self) {
        let mut head = self.clone();
        let mut tail = self.clone();
        head.end = split_source;
        tail.start = split_source;
        if !self.words.is_empty() {
            let crosses_cut = |word: &CaptionWord| {
                split_source
                    < split_display_end(word, split_times)
                        .unwrap_or_else(|| capped_word_end(word.start, word.end))
            };
            head.words.retain_mut(|word| {
                if crosses_cut(word) {
                    word.end = split_source;
                }
                word.start < word.end
            });
            tail.words.retain_mut(|word| {
                // Transcript cuts need the full spoken interval, including time after the highlight stops.
                let visible = crosses_cut(word);
                word.start = word.start.max(split_source);
                visible && word.start < word.end
            });
            head.text = caption_text_from_words(&head.words);
            tail.text = caption_text_from_words(&tail.words);
        }
        (head, tail)
    }

    fn cleared_word_ranges<'a>(
        &'a self,
        times: &'a [[f32; 2]],
    ) -> impl DoubleEndedIterator<Item = [f32; 2]> + 'a {
        times.iter().map(|&[from, to]| {
            [
                from.max(self.start),
                capped_word_end(from, to).min(self.end),
            ]
        })
    }

    pub fn word_bounds(&self) -> Option<(f32, f32)> {
        if self.words.is_empty() {
            return None;
        }
        self.words
            .iter()
            .try_fold((f32::INFINITY, f32::NEG_INFINITY), |(start, end), word| {
                let word_end = capped_word_end(word.start, word.end);
                if word.start.is_nan() || word_end.is_nan() {
                    return None;
                }
                Some((start.min(word.start), end.max(word_end)))
            })
    }
}

fn caption_mappings(
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
    captions: &[CaptionSegment],
) -> (Vec<SourceToEditedMapping>, Vec<SourceToEditedMapping>) {
    let mut media = build_source_to_edited_mappings(timeline, recording_durations);
    // Only captions tied to a recording can occupy its held tail without duplicating the next take.
    let clips = if captions
        .iter()
        .any(|caption| caption.recording_clip.is_some())
    {
        media.clone()
    } else {
        Vec::new()
    };
    end_mappings_at_media(&mut media, timeline, recording_durations);
    (media, clips)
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
                clip_index: 0,
                projected_source: None,
                clip_window: None,
                id: segment.id,
                start: f64::from(segment.start),
                end: f64::from(segment.end),
                text: segment.text,
                words: segment.words,
            })
            .collect();
    }

    let (mappings, clip_mappings) = caption_mappings(timeline, recording_durations, raw_segments);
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
    let mut cleared_pieces = HashMap::new();
    let mut split_times = HashMap::new();
    for track in &timeline.caption_segments {
        if let Some(times) = capped_split_times(track) {
            split_times.insert(source_caption_id(&track.id), times);
        }
        if !track.cleared_word_times.is_empty()
            && let Some(offset) = track.display_offsets
        {
            let (_, clips) = cleared_pieces
                .entry(source_caption_id(&track.id))
                .or_insert_with(|| (track.cleared_word_times.len(), HashSet::new()));
            clips.insert(offset.clip_index);
        }
    }
    let mut result = Vec::new();

    for caption in raw_segments {
        let original = split_times
            .get(caption.id.as_str())
            .copied()
            .unwrap_or_default();
        let first_mapped = result.len();
        // The word duration cap can temporarily hide a later piece and its saved timing while typing.
        let draft = cleared_pieces
            .get(caption.id.as_str())
            .and_then(|(count, clips)| {
                (clips.len() > 1 && (1..*count).contains(&caption.words.len())).then_some(clips)
            });
        let word_bounds = caption
            .word_bounds()
            .map(|(start, end)| (f64::from(start), f64::from(end)));
        let bounds = if caption.words.is_empty() || draft.is_some() {
            Some((f64::from(caption.start), f64::from(caption.end)))
        } else {
            word_bounds
        };
        let caption_mappings = match (caption.recording_clip, bounds, source_index.as_deref()) {
            (Some(clip), _, _) => Either::Right(clip_mappings.iter().filter(move |mapping| {
                timeline.segments[mapping.clip_index].recording_clip == clip
            })),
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
            if draft.is_none()
                && let Some((word_start, word_end)) = word_bounds
                && (word_end <= mapping.source_start || word_start >= mapping.source_end)
            {
                continue;
            }

            let keep_empty_piece = draft.is_some_and(|clips| clips.contains(&mapping.clip_index));
            if let Some(mut piece) =
                map_caption(caption, mapping, &holds, &[], original, keep_empty_piece)
            {
                let clip = &timeline.segments[mapping.clip_index];
                let local = |time: f64, boundary: f64| {
                    if time == mapping.recording_offset + boundary {
                        boundary
                    } else {
                        time - mapping.recording_offset
                    }
                };
                piece.projected_source = piece
                    .projected_source
                    .map(|[start, end]| [local(start, clip.start), local(end, clip.end)]);
                result.push(piece);
            }
        }

        let total = result.len() - first_mapped;
        for (index, segment) in result[first_mapped..].iter_mut().enumerate() {
            segment.id = mapped_caption_segment_id(&caption.id, index, total);
        }
    }

    result
}

impl TimelineConfiguration {
    pub fn tied_caption_piece(
        &self,
        recording_durations: &[f64],
        source: &CaptionSegment,
        item_id: &str,
    ) -> Option<((f64, f64), usize)> {
        source.recording_clip?;
        let piece = map_captions_to_edited_timeline(
            std::slice::from_ref(source),
            self,
            recording_durations,
        )
        .into_iter()
        .find(|piece| piece.id == item_id)?;
        Some((piece.clip_window?, piece.clip_index))
    }

    pub fn rebase_caption_text_timing(
        &mut self,
        source: &CaptionSegment,
        previous_words: &[CaptionWord],
        keep_word_times: bool,
        recording_durations: &[f64],
    ) {
        let pieces = map_captions_to_edited_timeline(
            std::slice::from_ref(source),
            self,
            recording_durations,
        );
        let holds = self.hold_windows();
        let (media, clips) =
            caption_mappings(self, recording_durations, std::slice::from_ref(source));
        let mappings = if source.recording_clip.is_some() {
            clips
        } else {
            media
        };
        let duration = self.duration();
        for track in &mut self.caption_segments {
            if source_caption_id(&track.id) != source.id {
                continue;
            }
            let retyping = !track.cleared_word_times.is_empty();
            if !keep_word_times {
                track.cleared_word_times.clear();
            }
            let clip = track
                .display_offsets
                .map(|o| o.clip_index)
                .or(track.projected_clip);
            let Some(base) = pieces.iter().find(|piece| match clip {
                Some(index) => piece.clip_index == index,
                None => piece.id == track.id,
            }) else {
                continue;
            };
            let left = track.start - base.start;
            let right = track.end - base.end;
            let clearing = base.words.is_empty() && !keep_word_times;
            if clearing {
                track
                    .cleared_word_times
                    .extend(previous_words.iter().map(|word| [word.start, word.end]));
            }
            // Draft word bounds are temporary. Natural pauses and source-anchored trims already project independently.
            if retyping && let Some(saved) = track.display_offsets {
                if saved.is_unadjusted() {
                    if !keep_word_times {
                        track.display_offsets = None;
                    }
                    continue;
                }
                if saved.trim_source.is_some() {
                    continue;
                }
            }
            if clearing
                && track
                    .display_offsets
                    .is_none_or(crate::CaptionDisplayOffsets::is_unadjusted)
            {
                track.display_offsets = display_offsets(base.clip_index, 0., 0., true);
                continue;
            }
            if track.display_offsets.is_none() {
                track.display_offsets = display_offsets(base.clip_index, left, right, false);
            }
            let Some(saved) = &mut track.display_offsets else {
                continue;
            };
            saved.projected_source = base.projected_source;
            if clearing && saved.trim_source.is_some() && !track.split_word_times.is_empty() {
                // A blank span may include leading or trailing silence. The split still
                // belongs to the original stretch, projected from the cached words.
                saved.applied = Some([left, right]);
                continue;
            }
            let previous = saved.visible();
            let start = track.start - previous.left;
            let end = track.end - previous.right;
            if start as f32 == base.start as f32 && end as f32 == base.end as f32 {
                continue;
            }
            if clearing {
                saved.split_padding = None;
                saved.stretch = None;
                let (lo, hi) = base.clip_window.unwrap_or((0., duration));
                // A move wholly outside the project falls back to the audio until the project grows.
                if saved.trim_source.is_none()
                    && (start + saved.left).max(lo) < (end + saved.right).min(hi)
                {
                    if track.start > lo {
                        saved.left = previous.left;
                    }
                    if track.end < hi {
                        saved.right = previous.right;
                    }
                }
            }
            if (saved.trim_source.is_some() || (clearing && pieces.len() == 1))
                && let Some(mapping) = mappings.get(base.clip_index)
                && let Some(bounds) = base.projected_source
            {
                // A temporary project boundary may hide part of the saved move.
                let [from, to] = saved.trim_shifts(
                    mapping,
                    &holds,
                    source,
                    previous_words.iter().map(|w| [w.start, w.end]),
                    &track.split_word_times,
                    duration,
                );
                saved.trim_source = Some(bounds);
                let rebase = |old: f64, new: f64, shift: f64| {
                    if old as f32 == new as f32 {
                        shift
                    } else {
                        old + shift - new
                    }
                };
                saved.trim_offsets =
                    Some([rebase(start, base.start, from), rebase(end, base.end, to)]);
            } else {
                saved.left += start - base.start;
                saved.right += end - base.end;
            }
            saved.applied = Some([left, right]);
        }
    }
}

impl TimelineConfiguration {
    fn caption_join(&self, right: usize) -> bool {
        let a = &self.segments[right - 1];
        let b = &self.segments[right];
        a.recording_clip == b.recording_clip
            && a.end <= b.start
            && a.timescale == b.timescale
            && self.effective_transition(right).is_none()
    }

    pub fn detach_caption_clip(&mut self, index: usize, merged: bool) {
        let first = if merged { index - 1 } else { index };
        self.detach_caption_stretches(first..=index, None);
        if merged || index == 0 || index >= self.segments.len() || !self.caption_join(index) {
            return;
        }
        let removed = &self.segments[index];
        let gap_start = self.segments[index - 1].end;
        if gap_start >= removed.start {
            return;
        }
        let mut first = index - 1;
        while first > 0 && self.caption_join(first) {
            first -= 1;
        }
        // Once the last fragment is gone, the surviving clips no longer reveal the preceding cut.
        for track in &mut self.caption_segments {
            if let Some(offset) = &mut track.display_offsets
                && (first..index).contains(&offset.clip_index)
                && let Some(stretch) = &mut offset.stretch
                && removed.start < stretch.source[1]
                && removed.end >= stretch.source[1]
            {
                stretch.trailing_cut = Some([gap_start, removed.start]);
            }
        }
    }

    fn detach_caption_stretches(
        &mut self,
        clips: std::ops::RangeInclusive<usize>,
        source: Option<&str>,
    ) {
        if !self.caption_segments.iter().any(|track| {
            track
                .display_offsets
                .is_some_and(|o| o.split_padding.is_some() && clips.contains(&o.clip_index))
        }) {
            return;
        }
        let joins: Vec<_> = (1..self.segments.len())
            .map(|right| self.caption_join(right))
            .collect();
        let mut pieces: Vec<_> = self
            .caption_segments
            .iter_mut()
            .filter_map(|track| {
                let offset = track.display_offsets.as_mut()?;
                offset.split_padding?;
                let id = source_caption_id(&track.id);
                source.is_none_or(|s| s == id).then_some((id, offset))
            })
            .collect();
        pieces.sort_unstable_by_key(|(id, offset)| (*id, offset.clip_index));
        for group in pieces.chunk_by_mut(|(a, left), (b, right)| {
            a == b
                && matches!(left.split_padding, Some([_, after]) if after > 0.)
                && matches!(right.split_padding, Some([before, _]) if before > 0.)
        }) {
            if !group
                .iter()
                .any(|(_, offset)| clips.contains(&offset.clip_index))
            {
                continue;
            }
            let head = *group[0].1;
            let tail = *group[group.len() - 1].1;
            let (Some(first), Some(last)) = (
                self.segments.get(head.clip_index),
                self.segments.get(tail.clip_index),
            ) else {
                continue;
            };
            let stretch = (head.clip_index < tail.clip_index
                && matches!(head.split_padding, Some([0., _]))
                && matches!(tail.split_padding, Some([_, 0.]))
                && joins[head.clip_index..tail.clip_index]
                    .iter()
                    .all(|joined| *joined))
            .then_some(crate::CaptionStretch {
                source: [first.start, last.end],
                offsets: [head.left, tail.right],
                trailing_cut: None,
            });
            for (_, offset) in group {
                offset.split_padding = None;
                offset.stretch = stretch;
            }
        }
    }
}

impl ProjectConfiguration {
    pub fn trim_clip_bounds(&mut self, index: usize, start: f64, end: f64) -> bool {
        let Some(timeline) = self.timeline.as_mut() else {
            return false;
        };
        let clip_count = timeline.segments.len();
        let Some(clip) = timeline.segments.get_mut(index) else {
            return false;
        };
        if (clip.start, clip.end) == (start, end) {
            return false;
        }
        for saved in &mut self.trimmed_captions {
            if saved.recording_clip != clip.recording_clip
                || saved
                    .track
                    .display_offsets
                    .is_none_or(|o| o.clip_index != index)
            {
                continue;
            }
            // A handle drag can make unrelated copies touch. Only a split leaves the parent bounds intact.
            if saved.clip_range[0] == clip.start || start < saved.clip_range[0] {
                saved.clip_range[0] = start;
            }
            if saved.clip_range[1] == clip.end || end > saved.clip_range[1] {
                saved.clip_range[1] = end;
            }
            saved.split_range = ([start, end] != saved.clip_range).then_some([start, end]);
        }
        if (start > clip.start || end < clip.end)
            && self.captions.as_ref().is_some_and(|data| data.source_timed)
        {
            for track in &mut timeline.caption_segments {
                let Some(offset) = track
                    .display_offsets
                    .as_mut()
                    .filter(|o| o.clip_index == index)
                else {
                    continue;
                };
                if offset.trim_source.is_none()
                    && offset.stretch.is_none()
                    && offset.split_padding.is_none()
                    && offset.left != offset.right
                {
                    offset.trim_source = offset.projected_source;
                }
                if offset
                    .projected_source
                    .is_some_and(|[from, to]| from < end && to > start)
                {
                    continue;
                }
                let mut saved = track.clone();
                saved.words.clear();
                saved.text.clear();
                self.trimmed_captions.push(crate::TrimmedCaption {
                    clip_count,
                    recording_clip: clip.recording_clip,
                    clip_range: [start, end],
                    split_range: None,
                    piece_range: saved.display_offsets.and_then(|o| o.projected_source),
                    track: saved,
                });
            }
        }
        (clip.start, clip.end) = (start, end);
        true
    }

    pub fn save_caption_display_timing(
        &mut self,
        index: usize,
        recording_durations: &[f64],
    ) -> bool {
        let (Some(captions), Some(timeline)) = (&self.captions, &mut self.timeline) else {
            return false;
        };
        let Some(track) = timeline.caption_segments.get(index) else {
            return false;
        };
        let Some(source) = captions
            .segments
            .iter()
            .find(|s| s.id == source_caption_id(&track.id))
        else {
            return false;
        };
        if !captions.source_timed || (source.words.is_empty() && track.display_offsets.is_none()) {
            return false;
        }
        let Some(mut base) = map_captions_to_edited_timeline(
            std::slice::from_ref(source),
            timeline,
            recording_durations,
        )
        .into_iter()
        .find(|p| p.id == track.id) else {
            return false;
        };
        let (start, end) = (base.start, base.end);
        let previous_right = track
            .display_offsets
            .map_or(0., |offset| offset.visible().right);
        let keep_end = track.end == end + previous_right;
        let (mut from, mut to) = (track.start, track.end);
        if base.words.is_empty() {
            let previous_span = track.display_offsets.map_or(end - start, |saved| {
                let visible = saved.visible();
                end + visible.right - (start + visible.left)
            });
            let limit = f64::from(MAX_CAPTION_WORD_DURATION).max(previous_span);
            if keep_end {
                from = from.max(to - limit);
            } else {
                to = to.min(from + limit);
            }
        }
        base.apply_display_offsets([from - start, to - end], timeline.duration(), keep_end);
        if track
            .display_offsets
            .is_some_and(|offset| offset.split_padding.is_some())
        {
            timeline.detach_caption_stretches(base.clip_index..=base.clip_index, Some(&source.id));
        }
        let track = &mut timeline.caption_segments[index];
        track.start = base.start;
        track.end = base.end;
        track.words = base.words;
        track.retain_split_word_limits(source);
        let editing_cleared_text = track.words.is_empty() || !track.cleared_word_times.is_empty();
        track.display_offsets = display_offsets(
            base.clip_index,
            base.start - start,
            base.end - end,
            editing_cleared_text || !track.split_word_times.is_empty(),
        );
        if let Some(offset) = &mut track.display_offsets {
            offset.blank_span_edited = editing_cleared_text;
            offset.projected_source = base.projected_source;
        }
        true
    }
}

impl ProjectConfiguration {
    pub fn caption_cut_offsets(
        &self,
        index: usize,
        recording_durations: &[f64],
        retained: Option<&CaptionSegment>,
    ) -> Option<crate::CaptionDisplayOffsets> {
        let timeline = self.timeline.as_ref()?;
        let track = timeline.caption_segments.get(index)?;
        let offset = track.display_offsets?;
        let source = self
            .captions
            .as_ref()?
            .segments
            .iter()
            .find(|segment| segment.id == source_caption_id(&track.id))?;
        let project = |caption: &CaptionSegment| {
            map_captions_to_edited_timeline(
                std::slice::from_ref(caption),
                timeline,
                recording_durations,
            )
            .into_iter()
            .find(|piece| piece.clip_index == offset.clip_index)
        };
        let base = project(source)?;
        let mut edges = crate::CaptionDisplayOffsets {
            clip_index: offset.clip_index,
            blank_span_edited: offset.blank_span_edited,
            left: track.start - base.start,
            right: track.end - base.end,
            split_padding: None,
            stretch: None,
            trim_source: None,
            split_word: None,
            split_visible_word: None,
            trim_offsets: None,
            applied: None,
            projected_source: base.projected_source,
        };
        if let Some(part) = retained
            && base.end > base.start
        {
            // A cut in silence has two inner edges, one for each neighboring word.
            let piece = project(part)?;
            let shift =
                |time: f64| edges.at(((time - base.start) / (base.end - base.start)).clamp(0., 1.));
            (edges.left, edges.right) = (shift(piece.start), shift(piece.end));
            edges.projected_source = piece.projected_source;
        }
        Some(edges)
    }
}

fn display_offsets(
    clip_index: usize,
    left: f64,
    right: f64,
    retain_zero: bool,
) -> Option<crate::CaptionDisplayOffsets> {
    (retain_zero || left != 0. || right != 0.).then_some(crate::CaptionDisplayOffsets {
        clip_index,
        blank_span_edited: false,
        left,
        right,
        split_padding: None,
        stretch: None,
        trim_source: None,
        split_word: None,
        split_visible_word: None,
        trim_offsets: None,
        applied: None,
        projected_source: None,
    })
}

fn limited_display_range(
    [from, to]: [f64; 2],
    [left, right]: [f64; 2],
    (lo, hi): (f64, f64),
    longest: impl FnOnce() -> f32,
    keep_end: bool,
) -> Option<[f64; 2]> {
    let mut start = (from + left).max(lo);
    let mut end = (to + right).min(hi);
    // Blank spans use f64, but an edge coinciding at word precision must still trigger the same fallback.
    if start as f32 >= end as f32 || to <= from {
        return None;
    }
    let span = to - from;
    let longest = if end - start > span { longest() } else { 0. };
    if longest > 0. {
        let limit = span * f64::from(MAX_CAPTION_WORD_DURATION.max(longest)) / f64::from(longest);
        if keep_end {
            start = start.max(end - limit);
        } else {
            end = end.min(start + limit);
        }
    }
    Some([start, end])
}

impl MappedCaption {
    fn apply_display_offsets(&mut self, [left, right]: [f64; 2], duration: f64, keep_end: bool) {
        let (lo, hi) = self.clip_window.unwrap_or((0., duration));
        let longest = || {
            self.words
                .iter()
                .map(|word| word.end - word.start)
                .fold(0.0, f32::max)
        };
        let Some([start, end]) = limited_display_range(
            [self.start, self.end],
            [left, right],
            (lo, hi),
            longest,
            keep_end,
        ) else {
            return;
        };
        let span = self.end - self.start;
        let scale = (end - start) / span;
        let remap = |t: f32| (start + (f64::from(t) - self.start) * scale) as f32;
        for word in &mut self.words {
            word.start = remap(word.start);
            word.end = remap(word.end);
        }
        self.start = start;
        self.end = end;
    }
}

struct SavedCaptionTiming<'a> {
    offset: crate::CaptionDisplayOffsets,
    cleared_word_times: &'a [[f32; 2]],
    split_word_times: &'a [[f32; 2]],
}

impl SavedCaptionTiming<'_> {
    fn keep_end(
        &self,
        piece: &MappedCaption,
        source: &CaptionSegment,
        mapping: &SourceToEditedMapping,
    ) -> bool {
        // The cut may be outside the original trim after the clip is extended.
        // A word spanning that cut identifies the shared edge directly.
        let bisects_word = |edge: f32| {
            mapping.source_start < f64::from(edge)
                && f64::from(edge) < mapping.source_end
                && self
                    .split_word_times
                    .iter()
                    .any(|&[start, end]| start < edge && edge < capped_word_end(start, end))
        };
        let split_start = bisects_word(source.start);
        let split_end = bisects_word(source.end);
        if split_start != split_end {
            return split_end;
        }
        // An extension can make just one half hit the word limit. Shorten
        // its newly revealed edge so the shared split stays in place.
        if (!self.split_word_times.is_empty() || self.offset.split_word.is_some())
            && let Some([from, to]) = self.offset.trim_source
            && let Some([start, end]) = piece.projected_source
        {
            if start < from && end > from && end < to {
                return true;
            }
            if end > to && start > from && start < to {
                return false;
            }
        }
        self.offset.right == 0.
    }
}

fn caption_offsets(
    tracks: &[CaptionTrackSegment],
) -> HashMap<(&str, usize), SavedCaptionTiming<'_>> {
    let mut edges = HashMap::new();
    // A recut can reunite two independently moved pieces. Their display order need not be their audio order.
    for track in tracks {
        let Some(offset) = track.display_offsets else {
            continue;
        };
        let visible = offset.visible();
        let start = track.start - visible.left;
        let end = track.end - visible.right;
        let (first, last, saved) = edges
            .entry((source_caption_id(&track.id), offset.clip_index))
            .or_insert((
                start,
                end,
                SavedCaptionTiming {
                    offset,
                    cleared_word_times: &track.cleared_word_times,
                    split_word_times: &track.split_word_times,
                },
            ));
        let combined = &mut saved.offset;
        if combined.trim_source.is_none() && offset.trim_source.is_some() {
            combined.trim_source = offset.trim_source;
            saved.split_word_times = &track.split_word_times;
            combined.split_word = offset.split_word;
            combined.split_visible_word = offset.split_visible_word;
            combined.trim_offsets = offset.trim_offsets;
        }
        if start < *first {
            *first = start;
            combined.left = offset.left;
        }
        if end > *last {
            *last = end;
            combined.right = offset.right;
        }
    }
    if edges.is_empty() {
        return HashMap::new();
    }
    for track in tracks {
        if track.display_offsets.is_none()
            && let Some(clip) = track.projected_clip
            && let Some((first, last, saved)) = edges.get_mut(&(source_caption_id(&track.id), clip))
        {
            let combined = &mut saved.offset;
            if track.start < *first {
                combined.left = 0.;
            }
            if track.end > *last {
                combined.right = 0.;
            }
        }
    }
    edges
        .into_iter()
        .map(|(key, (_, _, offset))| (key, offset))
        .collect()
}

impl CaptionTrackSegment {
    pub fn retain_split_word_limits(&mut self, source: &CaptionSegment) {
        self.split_word_times.retain(|&times| {
            source
                .words
                .iter()
                .any(|word| split_display_end(word, &[times]).is_some())
        });
    }

    pub fn preserve_split_word_limit(&mut self, source: &CaptionSegment, cut: f32) {
        if self
            .display_offsets
            .is_some_and(|offset| offset.trim_source.is_some())
        {
            return;
        }
        for word in &source.words {
            let limit = capped_word_end(word.start, word.end);
            if word.start < cut
                && cut < limit
                && limit < word.end
                && split_display_end(word, &self.split_word_times).is_none()
            {
                self.split_word_times.push([word.start, word.end]);
            }
        }
        if !self.split_word_times.is_empty()
            && self.display_offsets.is_none()
            && let Some(clip) = self.projected_clip
        {
            // A trim can hide the entire tail. Keep its limit with the other archived timing edits.
            self.display_offsets = display_offsets(clip, 0., 0., true);
        }
    }

    pub fn anchor_caption_split(&mut self, source: &CaptionSegment) -> bool {
        let Some(offset) = &mut self.display_offsets else {
            return false;
        };
        if offset.left == offset.right || source.words.is_empty() {
            return false;
        }
        let Some(bounds) = offset.trim_source.or(offset.projected_source) else {
            return false;
        };
        offset.trim_source = Some(bounds);
        if self.split_word_times.is_empty() && offset.split_word.is_none() {
            self.split_word_times
                .extend(source.words.iter().map(|word| [word.start, word.end]));
        }
        true
    }
}

impl crate::CaptionDisplayOffsets {
    pub fn rebase_trim_anchors(&mut self, old_origin: f64, new_origin: f64) {
        if old_origin == new_origin {
            return;
        }
        for bounds in self
            .trim_source
            .iter_mut()
            .chain(&mut self.split_word)
            .chain(&mut self.split_visible_word)
        {
            for edge in bounds {
                let absolute = old_origin + *edge;
                // Only anchors on the old word clock should follow its f32 rounding after take removal.
                if f64::from(absolute as f32) == absolute {
                    *edge = f64::from((absolute - (old_origin - new_origin)) as f32) - new_origin;
                }
            }
        }
    }

    fn split_projection(
        &self,
        mapping: &SourceToEditedMapping,
        holds: &[(f64, f64)],
        split_word_times: &[[f32; 2]],
    ) -> Option<(f64, f64, f32)> {
        let [from, to] = self.trim_source?;
        let origin = mapping.recording_offset;
        // Extending the clip can reveal words that were never part of the saved stretch.
        let project = |a: f64, b: f64| {
            map_time_range_within_mapping(a.max(origin + from), b.min(origin + to), mapping)
                .map(|(a, b)| mapping.output_range(holds, a, b))
        };
        let mut projected = split_word_times
            .iter()
            .filter_map(|&[a, b]| project(f64::from(a), f64::from(capped_word_end(a, b))));
        if let Some((first, last)) = projected.next() {
            let mut longest = last as f32 - first as f32;
            let mut hi = last;
            for (a, b) in projected {
                longest = longest.max(b as f32 - a as f32);
                hi = b;
            }
            Some((first, hi, longest))
        } else {
            let word = self.split_word?;
            // Older projects only saved the longest source word and its trimmed counterpart.
            let visible_range = |[a, b]: [f64; 2]| project(origin + a, origin + b);
            visible_range([from, to]).map(|(lo, hi)| {
                let longest = std::iter::once(word)
                    .chain(self.split_visible_word)
                    .filter_map(visible_range)
                    .map(|(a, b)| b as f32 - a as f32)
                    .fold(0., f32::max);
                (lo, hi, longest)
            })
        }
    }

    fn trim_shifts(
        &self,
        mapping: &SourceToEditedMapping,
        holds: &[(f64, f64)],
        source: &CaptionSegment,
        words: impl DoubleEndedIterator<Item = [f32; 2]>,
        split_word_times: &[[f32; 2]],
        duration: f64,
    ) -> [f64; 2] {
        let outer = [self.left, self.right];
        let Some([from, to]) = self.trim_source else {
            return outer;
        };
        // Anchors and words must use the same source clock or rounding at a join can select the outer offset.
        let effective = |t: f64| mapping.edited_time(mapping.recording_offset + t);
        let (start, end) = mapping.output_range(holds, effective(from), effective(to));
        if end <= start {
            return outer;
        }
        let [left, right] = self.trim_offsets.unwrap_or(outer);
        let mut bounds = [start, end];
        let mut offsets = [left, right];
        let shifts = |[lo, hi]: [f64; 2], [left, right]: [f64; 2], time: f64| {
            // Converting a saved clip-local edge back to timeline time can miss by a few f64 ulps.
            let tolerance = mapping.edge_tolerance(lo.abs().max(hi.abs()));
            if (time - lo).abs() <= tolerance {
                left
            } else if (time - hi).abs() <= tolerance {
                right
            } else if time < lo {
                self.left
            } else if time > hi {
                self.right
            } else {
                left + (right - left) * ((time - lo) / (hi - lo)).clamp(0., 1.)
            }
        };
        let shared = self.split_projection(mapping, holds, split_word_times);
        if let Some((lo, hi, longest)) = shared {
            let visible_offsets = [lo, hi].map(|time| shifts(bounds, offsets, time));
            let window = if source.recording_clip.is_some() {
                mapping.output_range(holds, mapping.edited_start, mapping.edited_end())
            } else {
                (0., duration)
            };
            // A hidden word or a pause at the trim edge must not change the scale at the split.
            bounds = [lo, hi];
            let Some([from, to]) = limited_display_range(
                bounds,
                visible_offsets,
                window,
                || longest,
                self.right == 0.,
            ) else {
                return [0., 0.];
            };
            offsets = [from - lo, to - hi];
        }
        // After a long lead-in, distinct source edges can round to the same f32 word timestamp.
        let mut ranges = words.filter_map(|[a, b]| map_word_range(a, b, mapping));
        let (first, last) = if let Some((a, b)) = ranges.next() {
            (a, ranges.next_back().map_or(b, |(_, end)| end))
        } else if let Some(bounds) =
            map_time_range_within_mapping(f64::from(source.start), f64::from(source.end), mapping)
        {
            bounds
        } else {
            return outer;
        };
        let (first, last) = mapping.output_range(holds, first, last);
        [first, last].map(|time| shifts(bounds, offsets, time))
    }
}

fn project_caption_edges(
    offsets: &HashMap<(&str, usize), SavedCaptionTiming<'_>>,
    mapped: &[MappedCaption],
    source_segments: &[CaptionSegment],
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
    duration: f64,
) -> HashMap<usize, (crate::CaptionDisplayOffsets, bool)> {
    let mut applied = HashMap::new();
    let sources: HashMap<_, _> = source_segments.iter().map(|s| (s.id.as_str(), s)).collect();
    let (media, clips) = caption_mappings(timeline, recording_durations, source_segments);
    let holds = timeline.hold_windows();
    for (i, first) in mapped.iter().enumerate() {
        let id = source_caption_id(&first.id);
        let Some(saved) = offsets.get(&(id, first.clip_index)) else {
            continue;
        };
        let Some(&source) = sources.get(id) else {
            continue;
        };
        let mappings = if source.recording_clip.is_some() {
            &clips
        } else {
            &media
        };
        let mut head = saved.offset;
        let times = saved.cleared_word_times;
        if head.trim_source.is_some()
            && let Some(mapping) = mappings.get(first.clip_index)
        {
            let keep_end = saved.keep_end(first, source, mapping);
            // A partial replacement can be capped earlier than the words that defined the stretch.
            let edges = if !times.is_empty()
                && let Some(mut reference) = map_caption(
                    source,
                    mapping,
                    &holds,
                    times,
                    saved.split_word_times,
                    false,
                ) {
                let cached = if !saved.split_word_times.is_empty()
                    && let (Some(start), Some(end)) =
                        (reference.words.first(), reference.words.last())
                {
                    reference.start = f64::from(start.start);
                    reference.end = f64::from(end.end);
                    times
                } else {
                    &[]
                };
                let shifts = head.trim_shifts(
                    mapping,
                    &holds,
                    source,
                    source.cleared_word_ranges(cached),
                    saved.split_word_times,
                    duration,
                );
                reference.apply_display_offsets(shifts, duration, keep_end);
                [reference.start - first.start, reference.end - first.end]
            } else {
                head.trim_shifts(
                    mapping,
                    &holds,
                    source,
                    source.words.iter().map(|w| {
                        [
                            w.start,
                            split_display_end(w, saved.split_word_times).unwrap_or(w.end),
                        ]
                    }),
                    saved.split_word_times,
                    duration,
                )
            };
            head.applied = Some(edges);
            // Only pin the split if the replacement still reaches it after the word cap.
            let keep_end = if !times.is_empty()
                && keep_end
                && source
                    .word_bounds()
                    .is_some_and(|(_, end)| end < source.end)
            {
                head.right == 0.
            } else {
                keep_end
            };
            applied.insert(i, (head, keep_end));
            continue;
        }
        let linked = matches!(head.split_padding, Some([0., after]) if after > 0.);
        if !linked && head.stretch.is_none() && (times.is_empty() || applied.contains_key(&i)) {
            continue;
        }
        let mut last = i;
        let mut tail = head;
        while linked && let Some(next) = mapped.get(last + 1) {
            let prev = &mapped[last];
            if source_caption_id(&next.id) != id || next.clip_index <= prev.clip_index {
                break;
            }
            // A second split in silence can leave clips with no mapped words between the pieces.
            if !(prev.clip_index + 1..=next.clip_index).all(|index| timeline.caption_join(index)) {
                break;
            }
            let Some(next_saved) = offsets.get(&(id, next.clip_index)) else {
                break;
            };
            if !matches!(next_saved.offset.split_padding, Some([before, _]) if before > 0.) {
                break;
            }
            last += 1;
            tail = next_saved.offset;
            if matches!(tail.split_padding, Some([_, 0.])) {
                break;
            }
        }
        if last == i && times.is_empty() && head.stretch.is_none() {
            continue;
        }
        if last != i && !matches!(tail.split_padding, Some([_, 0.])) {
            continue;
        }
        let mut whole = SourceToEditedMapping {
            source_end: mappings[tail.clip_index].source_end,
            ..mappings[head.clip_index]
        };
        let mut first_clip = head.clip_index;
        let mut last_clip = tail.clip_index;
        if let Some(stretch) = head.stretch {
            let [from, to] = stretch.source;
            while first_clip > 0
                && timeline.segments[first_clip - 1].end > from
                && timeline.caption_join(first_clip)
            {
                first_clip -= 1;
            }
            while last_clip + 1 < mappings.len()
                && timeline.segments[last_clip + 1].start < to
                && timeline.caption_join(last_clip + 1)
            {
                last_clip += 1;
            }
            whole.source_start = whole.recording_offset + from;
            whole.source_end = whole.recording_offset + to;
            whole.edited_start = mappings[first_clip].edited_time(whole.source_start);
        }
        let removed_before = |index: usize| {
            let mapping = &mappings[index];
            (whole.edited_start + (mapping.source_start - whole.source_start) / whole.timescale
                - mapping.edited_start)
                .max(0.)
        };
        let trailing_cut = head
            .stretch
            .and_then(|s| s.trailing_cut)
            .map_or(0., |[start, end]| {
                (end - start.max(timeline.segments[last_clip].end)).max(0.) / whole.timescale
            });
        let removed_total = removed_before(last_clip) + trailing_cut;
        let mut restored_holds = std::borrow::Cow::Borrowed(holds.as_slice());
        if removed_total > 0. && !holds.is_empty() {
            let mut clip = first_clip;
            let mut held = 0.;
            for (start, end) in restored_holds.to_mut() {
                while clip < last_clip && mappings[clip + 1].edited_start <= *start - held {
                    clip += 1;
                }
                let removed = if *start - held >= mappings[last_clip].edited_end() {
                    removed_total
                } else {
                    removed_before(clip)
                };
                held += *end - *start;
                *start += removed;
                *end += removed;
            }
        }
        let reference_times = if source.words.is_empty() || head.is_unadjusted() {
            times
        } else {
            &[]
        };
        let Some(mut caption) = map_caption(
            source,
            &whole,
            &restored_holds,
            reference_times,
            saved.split_word_times,
            false,
        ) else {
            continue;
        };
        if head.is_unadjusted()
            && let (Some(start), Some(end)) = (caption.words.first(), caption.words.last())
        {
            head.applied = Some([
                if f64::from(source.start) < whole.source_start {
                    f64::from(start.start) - first.start
                } else {
                    caption.start - first.start
                },
                if f64::from(source.end) > whole.source_end {
                    f64::from(end.end) - first.end
                } else {
                    caption.end - first.end
                },
            ]);
            applied.insert(i, (head, head.right == 0.));
            continue;
        }
        if last == i && head.stretch.is_none() && source.words.is_empty() {
            // Blank edits are saved against the timeline edges. Cached words only constrain the stretch.
            caption.start = first.start;
            caption.end = first.end;
            caption.apply_display_offsets([head.left, head.right], duration, head.right == 0.);
            head.applied = Some([caption.start - first.start, caption.end - first.end]);
            applied.insert(i, (head, head.right == 0.));
            continue;
        }
        let (start, end) = (caption.start, caption.end);
        if end <= start {
            continue;
        }
        let edges = head
            .stretch
            .map_or([head.left, tail.right], |stretch| stretch.offsets);
        if head.stretch.is_some() && whole.edited_start < 0. && caption.clip_window.is_none() {
            // A deleted prefix can put the original caption before zero. Only the surviving piece is visible.
            caption.clip_window = Some((whole.edited_start, duration + removed_total));
        }
        caption.apply_display_offsets(edges, duration + removed_total, edges[1] == 0.);
        let scale = (caption.end - caption.start) / (end - start);
        let shift = |t: f64| {
            let edge = t.clamp(start, end);
            caption.start + (edge - start) * scale - edge
        };
        for (index, piece) in mapped[i..=last].iter().enumerate() {
            let removed = removed_before(piece.clip_index);
            let from = piece.start + removed;
            let to = piece.end + removed;
            // Editing a neighbour breaks the link, so save the exact interior edges as well.
            if let Some(saved_piece) = offsets.get(&(id, piece.clip_index)) {
                let mut offset = saved_piece.offset;
                let saved = |time: f64| {
                    head.left
                        + (tail.right - head.left) * ((time - start) / (end - start)).clamp(0., 1.)
                };
                if index != 0 {
                    offset.left = saved(from);
                }
                if i + index != last {
                    offset.right = saved(to);
                }
                offset.applied = Some([shift(from), shift(to)]);
                applied.insert(i + index, (offset, offset.right == 0.));
            }
        }
    }
    applied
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
    let split_times = timeline
        .caption_segments
        .iter()
        .rev()
        .filter(|track| source_caption_id(&track.id) == caption.id)
        .find_map(capped_split_times)
        .unwrap_or_default();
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
                        map_word_range(
                            word.start,
                            split_display_end(word, split_times).unwrap_or(word.end),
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

    let mapped = map_captions_to_edited_timeline(source_segments, timeline, recording_durations);
    let offsets = caption_offsets(&timeline.caption_segments);
    let duration = (!offsets.is_empty()).then(|| timeline.duration());
    let applied = if let Some(duration) = duration
        && !timeline.segments.is_empty()
        && !recording_durations.is_empty()
        && offsets.values().any(|saved| {
            !saved.cleared_word_times.is_empty()
                || saved.offset.split_padding.is_some()
                || saved.offset.stretch.is_some()
                || saved.offset.trim_source.is_some()
        }) {
        project_caption_edges(
            &offsets,
            &mapped,
            source_segments,
            timeline,
            recording_durations,
            duration,
        )
    } else {
        HashMap::new()
    };
    let mut tracks: Vec<_> = mapped
        .into_iter()
        .enumerate()
        .map(|(index, mut segment)| {
            let source = source_caption_id(&segment.id);
            let overrides = overrides_by_source_id
                .as_ref()
                .and_then(|by_id| by_id.get(source));
            let saved = offsets.get(&(source, segment.clip_index));
            let cleared_word_times = saved.map_or_else(Vec::new, |s| s.cleared_word_times.to_vec());
            let split_word_times = saved.map_or_else(Vec::new, |s| s.split_word_times.to_vec());
            let projected = applied.get(&index);
            let mut display_offsets = projected
                .map(|(o, _)| *o)
                .or_else(|| saved.map(|s| s.offset));
            if let (Some(offset), Some(duration)) = (&mut display_offsets, duration) {
                let (start, end) = (segment.start, segment.end);
                segment.apply_display_offsets(
                    projected
                        .and_then(|(o, _)| o.applied)
                        .unwrap_or([offset.left, offset.right]),
                    duration,
                    projected.map_or(offset.right == 0., |(_, keep_end)| *keep_end),
                );
                offset.applied = Some([segment.start - start, segment.end - end]);
                offset.projected_source = segment.projected_source;
            }
            CaptionTrackSegment {
                projected_clip: Some(segment.clip_index),
                display_offsets,
                cleared_word_times,
                split_word_times,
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
        .collect();
    tracks.sort_by(|a, b| a.start.total_cmp(&b.start));
    tracks
}

impl crate::TrimmedCaption {
    fn owner_clip(&self, clips: &[crate::TimelineSegment]) -> Option<usize> {
        let previous = self.track.display_offsets?.clip_index;
        let [start, end] = self.clip_range;
        let matches = |clip: &crate::TimelineSegment| {
            clip.recording_clip == self.recording_clip && clip.start < end && clip.end > start
        };
        let inside = |clip: &crate::TimelineSegment| clip.start >= start && clip.end <= end;
        let [lo, hi] = self.split_range.unwrap_or(self.clip_range);
        if self.clip_count == clips.len()
            && clips
                .get(previous)
                .is_some_and(|clip| matches(clip) && clip.start >= lo && clip.end <= hi)
        {
            return Some(previous);
        }
        let exact = |clip: &crate::TimelineSegment| clip.start == lo && clip.end == hi;
        let index = if clips.get(previous).is_some_and(|clip| {
            matches(clip)
                && (exact(clip)
                    || (clip.start == lo
                        && clip.end < hi
                        && clips.get(previous + 1).is_some_and(|next| {
                            matches(next) && next.start == clip.end && next.end <= hi
                        })))
        }) {
            previous
        } else {
            clips
                .iter()
                .enumerate()
                .filter(|(_, clip)| matches(clip))
                .min_by_key(|&(i, clip)| {
                    let merged = (i == previous && clip.start == lo && clip.end > hi)
                        || (i + 1 == previous && clip.start < lo && clip.end == hi);
                    (!exact(clip), !merged, !inside(clip), i.abs_diff(previous))
                })?
                .0
        };
        let Some([from, to]) = self.piece_range else {
            return Some(index);
        };
        let mut edge = index;
        if from >= end {
            while clips[edge].end < end
                && let Some(next) = clips.get(edge + 1)
                && next.start == clips[edge].end
                && next.end <= end
                && matches(next)
            {
                edge += 1;
            }
        } else if to <= start {
            while edge > 0 && clips[edge].start > start {
                let prev = &clips[edge - 1];
                if prev.end != clips[edge].start || prev.start < start || !matches(prev) {
                    break;
                }
                edge -= 1;
            }
        }
        Some(edge)
    }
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
    if !project.trimmed_captions.is_empty() {
        let sources: HashSet<_> = captions.segments.iter().map(|s| s.id.as_str()).collect();
        let active: HashSet<_> = timeline
            .caption_segments
            .iter()
            .filter_map(|t| Some((source_caption_id(&t.id), t.display_offsets?.clip_index)))
            .collect();
        let mut restored = Vec::new();
        project.trimmed_captions.retain_mut(|saved| {
            let id = source_caption_id(&saved.track.id);
            if !sources.contains(id) {
                return false;
            }
            let Some(index) = saved.owner_clip(&timeline.segments) else {
                return false;
            };
            let Some(offset) = saved.track.display_offsets.as_mut() else {
                return false;
            };
            saved.clip_count = timeline.segments.len();
            let owner = &timeline.segments[index];
            let range = [owner.start, owner.end];
            saved.clip_range[0] = saved.clip_range[0].min(owner.start);
            saved.clip_range[1] = saved.clip_range[1].max(owner.end);
            saved.split_range = (range != saved.clip_range).then_some(range);
            offset.clip_index = index;
            saved.track.projected_clip = Some(index);
            if !active.contains(&(id, offset.clip_index)) {
                restored.push(saved.track.clone());
            }
            true
        });
        timeline.caption_segments.extend(restored);
    }
    timeline.caption_segments =
        derive_caption_track_segments(&captions.segments, timeline, recording_durations);
    if !project.trimmed_captions.is_empty() {
        let visible: HashSet<_> = timeline
            .caption_segments
            .iter()
            .map(|t| (source_caption_id(&t.id), t.projected_clip))
            .collect();
        project.trimmed_captions.retain(|saved| {
            !visible.contains(&(
                source_caption_id(&saved.track.id),
                saved.track.display_offsets.map(|o| o.clip_index),
            ))
        });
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
    fn a_trim_preserves_a_hidden_move_after_reload() {
        let mut p = project(true, 3., 4.);
        synchronize_captions(&mut p, &[10.]);
        let t = &mut p.timeline.as_mut().unwrap().caption_segments[0];
        (t.start, t.end) = (5., 6.);
        assert!(p.save_caption_display_timing(0, &[10.]));
        assert!(p.trim_clip_bounds(0, 0., 2.5));
        synchronize_captions(&mut p, &[10.]);
        assert!(p.timeline.as_ref().unwrap().caption_segments.is_empty());
        let mut p: ProjectConfiguration =
            serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert!(p.trim_clip_bounds(0, 0., 5.));
        synchronize_captions(&mut p, &[10.]);
        let t = &p.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((t.start, t.end), (5., 6.));
        assert!(p.trimmed_captions.is_empty());
    }

    #[test]
    fn a_hidden_move_follows_the_trimmed_edge_after_a_split_and_preset() {
        let mut p = project(true, 3., 4.);
        synchronize_captions(&mut p, &[10.]);
        let t = &mut p.timeline.as_mut().unwrap().caption_segments[0];
        (t.start, t.end) = (5., 6.);
        assert!(p.save_caption_display_timing(0, &[10.]));
        assert!(p.trim_clip_bounds(0, 0., 2.5));
        synchronize_captions(&mut p, &[10.]);
        let mut p = p.with_preset(ProjectConfiguration::default());
        assert_eq!(p.trimmed_captions.len(), 1);
        let clips = &mut p.timeline.as_mut().unwrap().segments;
        let mut right = clips[0].clone();
        right.start = 1.5;
        clips[0].end = 1.5;
        clips.insert(1, right);
        synchronize_captions(&mut p, &[10.]);
        assert!(p.trim_clip_bounds(1, 1.5, 5.));
        synchronize_captions(&mut p, &[10.]);
        let t = &p.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((t.start, t.end), (5., 6.));
    }

    #[test]
    fn merging_a_trimmed_clip_restores_its_hidden_edit_before_a_shorter_copy() {
        let mut p = project(true, 5., 6.);
        let clips = &mut p.timeline.as_mut().unwrap().segments;
        clips[0].end = 10.;
        clips[1].start = 4.;
        clips.push(crate::TimelineSegment {
            end: 2.,
            ..clips[0].clone()
        });
        synchronize_captions(&mut p, &[10.]);
        let t = &mut p.timeline.as_mut().unwrap().caption_segments[0];
        (t.start, t.end) = (6., 7.);
        assert!(p.save_caption_display_timing(0, &[10.]));
        assert!(p.trim_clip_bounds(0, 0., 4.));
        synchronize_captions(&mut p, &[10.]);
        let clips = &mut p.timeline.as_mut().unwrap().segments;
        clips[0].end = clips.remove(1).end;
        synchronize_captions(&mut p, &[10.]);
        let t = &p.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((t.start, t.end), (6., 7.));
        assert!(p.trimmed_captions.is_empty());
    }

    #[test]
    fn deleting_a_lead_in_keeps_the_hidden_edit_on_the_split_edge() {
        let mut p = project(true, 8., 9.);
        let clips = &mut p.timeline.as_mut().unwrap().segments;
        clips[0].end = 2.;
        clips[1].start = 0.;
        clips.push(clips[0].clone());
        synchronize_captions(&mut p, &[10.]);
        let track = &mut p.timeline.as_mut().unwrap().caption_segments[0];
        track.start += 1.;
        track.end += 1.;
        assert!(p.save_caption_display_timing(0, &[10.]));
        assert!(p.trim_clip_bounds(1, 0., 6.));
        synchronize_captions(&mut p, &[10.]);
        for split in [false, true] {
            let mut p = p.clone();
            if split {
                let clips = &mut p.timeline.as_mut().unwrap().segments;
                let mut tail = clips[1].clone();
                tail.start = 3.;
                clips[1].end = 3.;
                clips.insert(2, tail);
                synchronize_captions(&mut p, &[10.]);
            }
            let mut p: ProjectConfiguration =
                serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
            p.timeline.as_mut().unwrap().segments.remove(0);
            synchronize_captions(&mut p, &[10.]);
            let (index, start) = if split { (1, 3.) } else { (0, 0.) };
            assert!(p.trim_clip_bounds(index, start, 10.));
            synchronize_captions(&mut p, &[10.]);
            let t = &p.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((t.start, t.end), (9., 10.));
            assert!(p.trimmed_captions.is_empty());
        }
    }

    #[test]
    fn a_playhead_trim_keeps_the_hidden_edit_on_its_copy() {
        let mut p = project(true, 8., 9.);
        let clips = &mut p.timeline.as_mut().unwrap().segments;
        clips[0].end = 10.;
        clips[1].start = 0.;
        clips[1].end = 6.;
        synchronize_captions(&mut p, &[10.]);
        let track = &mut p.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (9., 10.);
        assert!(p.save_caption_display_timing(0, &[10.]));
        assert!(p.trim_clip_bounds(0, 0., 6.));
        synchronize_captions(&mut p, &[10.]);
        p.timeline.as_mut().unwrap().segments[0].end = 4.;
        synchronize_captions(&mut p, &[10.]);
        assert!(p.trim_clip_bounds(0, 0., 10.));
        synchronize_captions(&mut p, &[10.]);
        let tracks = &p.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (9., 10.));
    }

    #[test]
    fn a_retrim_cannot_give_a_hidden_edit_to_an_adjacent_copy() {
        let mut p = project(true, 8., 9.);
        let clips = &mut p.timeline.as_mut().unwrap().segments;
        clips[0].end = 10.;
        clips[1].start = 4.;
        synchronize_captions(&mut p, &[10.]);
        let t = &mut p.timeline.as_mut().unwrap().caption_segments[0];
        (t.start, t.end) = (9., 10.);
        assert!(p.save_caption_display_timing(0, &[10.]));
        for end in [6., 4., 10.] {
            assert!(p.trim_clip_bounds(0, 0., end));
            synchronize_captions(&mut p, &[10.]);
            let tracks = &p.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(tracks.last().unwrap().start, end + 4.);
        }
        assert_eq!(p.timeline.unwrap().caption_segments[0].start, 9.);
    }

    #[test]
    fn deleting_either_split_fragment_keeps_the_hidden_edit_on_the_survivor() {
        for (start, end, trim_start, trim_end) in [(3., 4., 0., 2.5), (1., 2., 2.5, 5.)] {
            for deleted in [0, 1] {
                let mut p = project(true, start, end);
                p.timeline.as_mut().unwrap().segments[1].start = 0.;
                synchronize_captions(&mut p, &[10.]);
                let track = &mut p.timeline.as_mut().unwrap().caption_segments[0];
                track.start += 1.;
                track.end += 1.;
                assert!(p.save_caption_display_timing(0, &[10.]));
                assert!(p.trim_clip_bounds(0, trim_start, trim_end));
                synchronize_captions(&mut p, &[10.]);
                let clips = &mut p.timeline.as_mut().unwrap().segments;
                let mut tail = clips[0].clone();
                tail.start = (trim_start + trim_end) / 2.;
                clips[0].end = tail.start;
                clips.insert(1, tail);
                synchronize_captions(&mut p, &[10.]);
                let mut p: ProjectConfiguration =
                    serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
                p.timeline.as_mut().unwrap().segments.remove(deleted);
                synchronize_captions(&mut p, &[10.]);
                assert!(p.trim_clip_bounds(0, 0., 5.));
                synchronize_captions(&mut p, &[10.]);
                let tracks = p.timeline.unwrap().caption_segments;
                assert_eq!(tracks[0].start, f64::from(start) + 1.);
                assert_eq!(tracks[1].start, f64::from(start) + 5.);
            }
        }
    }

    #[test]
    fn a_trim_between_words_preserves_the_stretched_pause() {
        let mut p = project(true, 1., 4.);
        let c = &mut p.captions.as_mut().unwrap().segments[0];
        c.words[0].end = 2.;
        c.words.push(CaptionWord {
            text: "world".into(),
            start: 3.,
            end: 4.,
        });
        c.text = "hello world".into();
        synchronize_captions(&mut p, &[10.]);
        let t = &mut p.timeline.as_mut().unwrap().caption_segments[0];
        (t.start, t.end) = (2., 8.);
        assert!(p.save_caption_display_timing(0, &[10.]));
        assert!(p.trim_clip_bounds(0, 0., 2.5));
        synchronize_captions(&mut p, &[10.]);
        let t = &p.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((t.start, t.end), (2., 4.));
    }

    #[test]
    fn removing_a_take_rebases_only_trim_anchors_on_word_edges() {
        let mut edit = display_offsets(0, 0., 0.5, false).unwrap();
        edit.trim_source = Some([0.12500001, 12.5 - 10.3]);
        edit.rebase_trim_anchors(10.3, 0.);
        assert_eq!(edit.trim_source, Some([0.12500001, f64::from(2.2_f32)]));
    }

    fn clear_and_reload(project: &mut ProjectConfiguration, durations: &[f64]) {
        clear_piece_and_reload(project, 0, durations);
    }

    fn clear_piece_and_reload(project: &mut ProjectConfiguration, index: usize, durations: &[f64]) {
        let source = &mut project.captions.as_mut().unwrap().segments[index];
        let words = std::mem::take(&mut source.words);
        source.text.clear();
        project
            .timeline
            .as_mut()
            .unwrap()
            .rebase_caption_text_timing(source, &words, false, durations);
        *project = serde_json::from_str(&serde_json::to_string(project).unwrap()).unwrap();
        synchronize_captions(project, durations);
    }

    #[test]
    fn clearing_a_trimmed_caption_keeps_the_held_tail_of_its_recording() {
        let durations = &[10., 10.];
        let mut project = project(true, 9., 11.);
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.recording_clip = Some(0);
        source.text = "hello world".into();
        source.words[0].end = 9.75;
        source.words.push(CaptionWord {
            text: "world".into(),
            start: 10.75,
            end: 11.,
        });
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[0].end = 10.5;
        timeline.segments[1].recording_clip = 1;
        timeline.segments[1].start = 0.;
        synchronize_captions(&mut project, durations);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (9.75, 10.5);
        assert!(project.save_caption_display_timing(0, durations));
        clear_and_reload(&mut project, durations);
        let tracks = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(tracks.len(), 1);
        assert_eq!((tracks[0].start, tracks[0].end), (9.75, 10.5));
    }

    #[test]
    fn clearing_a_merged_caption_keeps_the_word_on_the_same_side_of_the_trim() {
        let mut project = project(true, 0.5, 4.);
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.text = "hello world".into();
        source.words[0].end = 2.;
        source.words.push(CaptionWord {
            text: "world".into(),
            start: 3.,
            end: 4.,
        });
        for (speed, end, lead) in [(1., 2., 0.), (1.5, 2., 0.), (1., 2.22, 10.33)] {
            let mut trimmed = project.clone();
            let timeline = trimmed.timeline.as_mut().unwrap();
            timeline.segments[0].timescale = speed;
            timeline.segments[0].end = end;
            if lead > 0. {
                let mut intro = timeline.segments[1].clone();
                intro.end = intro.start + lead;
                timeline.segments.insert(0, intro);
            }
            synchronize_captions(&mut trimmed, &[20.]);
            let track = &mut trimmed.timeline.as_mut().unwrap().caption_segments[0];
            let mut merged = display_offsets(track.projected_clip.unwrap(), 0., 0., true).unwrap();
            merged.trim_source = Some([0.5, 2.]);
            merged.trim_offsets = Some([0., 0.5]);
            track.display_offsets = Some(merged);
            synchronize_captions(&mut trimmed, &[20.]);
            let track = &trimmed.timeline.as_ref().unwrap().caption_segments[0];
            let before = (track.start, track.end);
            clear_and_reload(&mut trimmed, &[20.]);
            let track = &trimmed.timeline.as_ref().unwrap().caption_segments[0];
            assert!((track.start - before.0).abs() < 1e-9);
            assert!((track.end - before.1).abs() < 1e-9);
            if lead == 0. {
                for timescale in [1.5, 1., 1.25] {
                    trimmed.timeline.as_mut().unwrap().segments[0].timescale = timescale;
                    synchronize_captions(&mut trimmed, &[20.]);
                    let track = &trimmed.timeline.as_ref().unwrap().caption_segments[0];
                    assert!(
                        (track.end - (2. / timescale + 0.5)).abs() < 1e-6,
                        "{}",
                        track.end
                    );
                }
            }
        }
    }

    #[test]
    fn retrimming_at_a_join_in_a_later_recording_keeps_the_inner_offset() {
        let durations = &[100., 10.];
        let mut project = project(true, 100.25, 101.5);
        let timeline = project.timeline.as_mut().unwrap();
        let clip = &mut timeline.segments[0];
        clip.recording_clip = 1;
        clip.start = 0.1;
        clip.end = 1.1;
        synchronize_captions(&mut project, durations);
        project.timeline.as_mut().unwrap().caption_segments[0].end += 0.5;
        assert!(project.save_caption_display_timing(0, durations));
        let timeline = project.timeline.as_mut().unwrap();
        let saved = timeline.caption_segments[0]
            .display_offsets
            .as_mut()
            .unwrap();
        assert_eq!(saved.projected_source, Some([0.25, 1.1]));
        saved.trim_source = saved.projected_source;
        saved.trim_offsets = Some([saved.left, saved.right]);
        saved.right = 0.;
        timeline.segments[0].end = 2.;
        synchronize_captions(&mut project, durations);
        assert_eq!(
            project.timeline.as_ref().unwrap().caption_segments[0].end as f32,
            1.4
        );

        for anchor in [1.1, 101.1 - durations[0]] {
            project.timeline.as_mut().unwrap().caption_segments[0]
                .display_offsets
                .as_mut()
                .unwrap()
                .trim_source = Some([0.25, anchor]);
            let mut reopened: ProjectConfiguration =
                serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
            reopened.timeline.as_mut().unwrap().segments[0].end = 1.1;
            synchronize_captions(&mut reopened, durations);
            assert_eq!(
                reopened.timeline.as_ref().unwrap().caption_segments[0].end,
                1.5
            );
        }
    }

    fn split_stretched_word(p: &mut ProjectConfiguration, cut: f32) {
        let captions = &mut p.captions.as_mut().unwrap().segments;
        let tracks = &mut p.timeline.as_mut().unwrap().caption_segments;
        assert!(tracks[0].anchor_caption_split(&captions[0]));
        let (head, mut tail) = captions[0].split_at_source(cut, &tracks[0].split_word_times);
        tail.id = "tail".into();
        captions[0] = head;
        tracks.push(CaptionTrackSegment {
            id: tail.id.clone(),
            ..tracks[0].clone()
        });
        captions.push(tail);
        synchronize_captions(p, &[10.]);
    }

    #[test]
    fn splitting_a_capped_word_preserves_its_transcript_end_and_display_limit() {
        let mut p = project(true, 1., 6.);
        let timeline = p.timeline.as_mut().unwrap();
        timeline.segments.truncate(1);
        timeline.segments[0].end = 10.;
        synchronize_captions(&mut p, &[10.]);
        assert_eq!(p.timeline.as_ref().unwrap().caption_segments[0].end, 3.5);
        let source = &mut p.captions.as_mut().unwrap().segments;
        let (head, mut tail) = source[0].split_at_source(2.25, &[]);
        tail.id = "tail".into();
        let tracks = &mut p.timeline.as_mut().unwrap().caption_segments;
        let mut right = tracks[0].clone();
        right.id.clone_from(&tail.id);
        right.preserve_split_word_limit(&source[0], tail.start);
        tracks.push(right);
        source[0] = head;
        source.push(tail);
        synchronize_captions(&mut p, &[10.]);
        assert!(p.trim_clip_bounds(0, 0., 2.));
        synchronize_captions(&mut p, &[10.]);
        assert!(p.trim_clip_bounds(0, 0., 10.));
        p = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        synchronize_captions(&mut p, &[10.]);
        let word = &p.captions.as_ref().unwrap().segments[1].words[0];
        assert_eq!((word.start, word.end), (2.25, 6.));
        let tracks = &p.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(
            (tracks[0].end, tracks[1].start, tracks[1].end),
            (2.25, 2.25, 3.5)
        );
        let original = &tracks[1].split_word_times;
        let (_, tail) = p.captions.as_ref().unwrap().segments[1].split_at_source(3., original);
        assert_eq!(tail.words[0].end, 6.);
        assert_eq!(split_display_end(&tail.words[0], original), Some(3.5));
    }

    #[test]
    fn text_edits_skip_clips_beyond_a_split_words_display_limit() {
        let mut p = project(true, 1., 6.);
        let timeline = p.timeline.as_mut().unwrap();
        timeline.segments[0].start = 4.;
        timeline.segments[1].start = 2.;
        timeline.segments[1].end = 3.;
        synchronize_captions(&mut p, &[10.]);
        let source = &mut p.captions.as_mut().unwrap().segments[0];
        let (_, tail) = source.split_at_source(2.25, &[]);
        let timeline = p.timeline.as_mut().unwrap();
        timeline.caption_segments[0].preserve_split_word_limit(source, tail.start);
        let pieces = caption_pieces(&tail, timeline, &[10.]);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].source_start, 2.);
    }

    #[test]
    fn retyping_the_tail_of_a_left_stretch_keeps_the_shared_start() {
        let mut p = project(true, 1., 8.);
        let timeline = p.timeline.as_mut().unwrap();
        timeline.segments.truncate(1);
        timeline.segments[0].end = 10.;
        let source = &mut p.captions.as_mut().unwrap().segments[0];
        source.words = [("one", 1.), ("two", 4.), ("three", 7.)]
            .into_iter()
            .map(|(text, start)| CaptionWord {
                text: text.into(),
                start,
                end: start + 1.,
            })
            .collect();
        source.text = "one two three".into();
        synchronize_captions(&mut p, &[10.]);
        p.timeline.as_mut().unwrap().caption_segments[0].start = 0.;
        assert!(p.save_caption_display_timing(0, &[10.]));
        split_stretched_word(&mut p, 4.5);
        clear_piece_and_reload(&mut p, 1, &[10.]);
        let tail = &mut p.captions.as_mut().unwrap().segments[1];
        tail.text = "hi".into();
        tail.words.push(CaptionWord {
            text: tail.text.clone(),
            start: tail.start,
            end: tail.end,
        });
        p.timeline
            .as_mut()
            .unwrap()
            .rebase_caption_text_timing(tail, &[], true, &[10.]);
        p = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        synchronize_captions(&mut p, &[10.]);
        let pieces = &p.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(
            (pieces[0].end, pieces[1].start, pieces[1].end),
            (4., 4., 6.5)
        );
    }

    #[test]
    fn a_silence_split_after_a_capped_word_keeps_its_start() {
        let mut p = project(true, 1., 7.);
        let source = &mut p.captions.as_mut().unwrap().segments[0];
        source.words[0].end = 6.;
        source.words.push(CaptionWord {
            text: "world".into(),
            start: 6.,
            end: 7.,
        });
        p.timeline.as_mut().unwrap().segments[1].start = 7.;
        assert!(p.trim_clip_bounds(0, 0., 2.));
        synchronize_captions(&mut p, &[10.]);
        let track = &mut p.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (0.5, 2.5);
        assert!(p.save_caption_display_timing(0, &[10.]));
        assert!(p.trim_clip_bounds(0, 0., 1.5));
        assert!(p.trim_clip_bounds(0, 0., 7.));
        synchronize_captions(&mut p, &[10.]);
        let track = &p.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.words[0].start, track.words[0].end), (0.5, 3.));
        split_stretched_word(&mut p, 4.5);
        let tracks = &p.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (0.5, 3.));
        assert_eq!(tracks[1].text, "world");
    }

    #[test]
    fn retyping_a_split_caption_limits_the_draft_from_its_start() {
        let mut p = project(true, 1., 5.);
        let source = &mut p.captions.as_mut().unwrap().segments[0];
        source.words[0].end = 2.;
        source.words.push(CaptionWord {
            text: "world".into(),
            start: 4.,
            end: 5.,
        });
        synchronize_captions(&mut p, &[10.]);
        p.timeline.as_mut().unwrap().caption_segments[0].end = 7.;
        assert!(p.save_caption_display_timing(0, &[10.]));
        split_stretched_word(&mut p, 4.5);
        clear_and_reload(&mut p, &[10.]);
        let source = &mut p.captions.as_mut().unwrap().segments[0];
        source.text = "hi".into();
        source.words.push(CaptionWord {
            text: source.text.clone(),
            start: source.start,
            end: source.end,
        });
        p.timeline
            .as_mut()
            .unwrap()
            .rebase_caption_text_timing(source, &[], true, &[10.]);
        synchronize_captions(&mut p, &[10.]);
        let tracks = &p.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (1., 3.5));
        assert_eq!(tracks[1].start, 6.25);
    }

    #[test]
    fn a_split_in_a_restored_word_keeps_the_inner_edge() {
        let mut p = project(true, 1., 3.5);
        assert!(p.trim_clip_bounds(0, 0., 2.));
        synchronize_captions(&mut p, &[10.]);
        let track = &mut p.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (0.75, 2.5);
        assert!(p.save_caption_display_timing(0, &[10.]));
        assert!(p.trim_clip_bounds(0, 0., 1.5));
        synchronize_captions(&mut p, &[10.]);
        assert!(p.trim_clip_bounds(0, 0., 5.));
        synchronize_captions(&mut p, &[10.]);
        split_stretched_word(&mut p, 3.);
        let pieces = &p.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((pieces[0].end, pieces[1].start), (3.5, 3.5));
        assert_eq!(pieces[0].start, 1.);
    }

    #[test]
    fn clearing_a_split_after_a_trim_in_silence_keeps_the_join() {
        let mut p = project(true, 1.5, 4.);
        let source = &mut p.captions.as_mut().unwrap().segments[0];
        source.start = 0.;
        source.words.insert(
            0,
            CaptionWord {
                text: "before".into(),
                start: 0.,
                end: 0.5,
            },
        );
        assert!(p.trim_clip_bounds(0, 3., 5.));
        synchronize_captions(&mut p, &[10.]);
        p.timeline.as_mut().unwrap().caption_segments[0].end = 2.5;
        assert!(p.save_caption_display_timing(0, &[10.]));
        split_stretched_word(&mut p, 3.5);
        assert!(p.trim_clip_bounds(0, 1., 5.));
        synchronize_captions(&mut p, &[10.]);
        let pieces = &p.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((pieces[0].end, pieces[1].start), (3.25, 3.25));
        clear_and_reload(&mut p, &[10.]);
        let pieces = &p.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((pieces[0].end, pieces[1].start), (3.25, 3.25));
        assert_eq!(pieces[0].start, 0.75);
    }

    #[test]
    fn extending_either_edge_keeps_both_halves_of_a_stretched_word_together() {
        for (start, end, clip, display, join) in [
            (2., 4.5, [0., 3.], [0.5, 3.], 1.75),
            (0.5, 3., [2., 5.], [0., 2.5], 3.25),
        ] {
            let mut p = project(true, start, end);
            assert!(p.trim_clip_bounds(0, clip[0], clip[1]));
            synchronize_captions(&mut p, &[10.]);
            let track = &mut p.timeline.as_mut().unwrap().caption_segments[0];
            [track.start, track.end] = display;
            assert!(p.save_caption_display_timing(0, &[10.]));

            split_stretched_word(&mut p, 2.5);
            assert!(p.trim_clip_bounds(0, 0., 5.));
            for reload in [false, true] {
                if reload {
                    p = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
                }
                synchronize_captions(&mut p, &[10.]);
                let pieces = &p.timeline.as_ref().unwrap().caption_segments;
                assert_eq!(pieces.len(), 2);
                assert_eq!((pieces[0].end, pieces[1].start), (join, join));
                assert_eq!(pieces[0].words[0].end, pieces[1].words[0].start);
                assert!(
                    pieces.iter().all(
                        |piece| piece.end - piece.start <= f64::from(MAX_CAPTION_WORD_DURATION)
                    )
                );
            }
        }
    }

    #[test]
    fn extending_a_clip_keeps_the_split_on_the_original_stretch() {
        let p = project(true, 1., 1.5);
        let head = &p.captions.as_ref().unwrap().segments[0];
        let mut edit = display_offsets(0, 0., 1., false).unwrap();
        edit.trim_source = Some([1., 2.]);
        for end in [2., 6.] {
            let mapping = SourceToEditedMapping {
                clip_index: 0,
                recording_offset: 0.,
                source_start: 0.,
                source_end: end,
                edited_start: 0.,
                timescale: 1.,
            };
            for cached in [[[1., 2.], [3., 5.5]], [[1., 3.5], [4., 5.]]] {
                let shifts = edit.trim_shifts(
                    &mapping,
                    &[],
                    head,
                    head.words.iter().map(|w| [w.start, w.end]),
                    &cached,
                    6.,
                );
                assert_eq!(1.5 + shifts[1], 2., "clip end {end}, words {cached:?}");
            }
        }
    }

    #[test]
    fn restored_words_outside_a_trim_do_not_inherit_its_offsets() {
        for (start, end, left, right) in [
            (1., 2., -0.25, 0.5),
            (1., 2.000004, -0.25, 0.),
            (0.999996, 2., 0., 0.5),
        ] {
            let mut project = project(true, start, end);
            let timeline = project.timeline.as_mut().unwrap();
            timeline.segments.swap(0, 1);
            timeline.segments[0].end = 106.;
            let clip = &mut timeline.segments[1];
            clip.start = 1.;
            clip.end = 2.;
            clip.timescale = 1.5;
            synchronize_captions(&mut project, &[106.]);
            let mut saved = display_offsets(1, 0., 0., true).unwrap();
            saved.trim_source = Some([1., 2.]);
            saved.trim_offsets = Some([-0.25, 0.5]);
            project.timeline.as_mut().unwrap().caption_segments[0].display_offsets = Some(saved);
            synchronize_captions(&mut project, &[106.]);
            for clear in [false, true] {
                let mut restored = project.clone();
                if clear {
                    clear_and_reload(&mut restored, &[106.]);
                }
                let clip = &mut restored.timeline.as_mut().unwrap().segments[1];
                clip.start = 0.;
                clip.end = 5.;
                synchronize_captions(&mut restored, &[106.]);
                let track = &restored.timeline.as_ref().unwrap().caption_segments[0];
                let projected = |time: f32| f64::from((100. + f64::from(time) / 1.5) as f32);
                assert_eq!(
                    (track.start, track.end),
                    (projected(start) + left, projected(end) + right),
                    "source {start}..{end}, cleared {clear}"
                );
            }
        }
    }

    #[test]
    fn resizing_a_cleared_caption_keeps_the_projected_end() {
        let mut project = project(true, 1., 4.);
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.text = "hello world".into();
        source.words[0].end = 2.;
        source.words.push(CaptionWord {
            text: "world".into(),
            start: 3.,
            end: 4.,
        });
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments.truncate(1);
        timeline.segments[0].end = 10.;
        timeline.segments[0].timescale = 1.5;
        synchronize_captions(&mut project, &[10.]);
        clear_and_reload(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        let end = track.end;
        track.start = 0.;
        assert!(project.save_caption_display_timing(0, &[10.]));
        project = serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
        synchronize_captions(&mut project, &[10.]);
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (end - 2.5, end));
    }

    #[test]
    fn clearing_a_compressed_caption_keeps_fractional_trim_edges() {
        let mut project = project(true, 1., 6.);
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.text = "hello world again".into();
        source.words[0].end = 2.;
        for (text, start) in [("world", 3.), ("again", 5.)] {
            source.words.push(CaptionWord {
                text: text.into(),
                start,
                end: start + 1.,
            });
        }
        project.timeline.as_mut().unwrap().segments[0].end = 6.;
        synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (5., 7.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        let timeline = project.timeline.as_mut().unwrap();
        timeline.caption_segments[0]
            .display_offsets
            .as_mut()
            .unwrap()
            .trim_source = Some([1., 6.]);
        for end in [4.8, 4.7] {
            let mut trimmed = project.clone();
            trimmed.timeline.as_mut().unwrap().segments[0].end = end;
            synchronize_captions(&mut trimmed, &[10.]);
            let track = &trimmed.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (5., 6.2));
            clear_and_reload(&mut trimmed, &[10.]);
            let track = &trimmed.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), (5., 6.2));
        }
    }

    #[test]
    fn cleared_caption_keeps_its_new_display_times_after_retyping() {
        let mut project = project(true, 1., 2.);
        synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        (track.start, track.end) = (2., 3.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        let original = source.clone();
        source.text.clear();
        source.words.clear();
        synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (2., 3.));
        (track.start, track.end) = (3., 4.);
        assert!(project.save_caption_display_timing(0, &[10.]));
        project.captions.as_mut().unwrap().segments[0] = original;
        synchronize_captions(&mut project, &[10.]);
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((track.start, track.end), (3., 4.));
        assert_eq!((track.words[0].start, track.words[0].end), (3., 4.));
    }

    #[test]
    fn moving_a_piece_keeps_its_neighbors_stretch_after_the_project_grows() {
        for blank in [false, true] {
            let mut project = project(true, 1., 3.);
            let source = &mut project.captions.as_mut().unwrap().segments[0];
            source.words[0].end = 2.;
            source.words.push(CaptionWord {
                text: "world".into(),
                start: 2.,
                end: 3.,
            });
            source.text = "hello world".into();
            let timeline = project.timeline.as_mut().unwrap();
            timeline.segments[0].end = 2.;
            timeline.segments[1].start = 2.;
            timeline.segments[1].end = 8.;
            synchronize_captions(&mut project, &[10.]);
            let timeline = project.timeline.as_mut().unwrap();
            let original = display_offsets(0, 4., 6., false).unwrap();
            for (index, track) in timeline.caption_segments.iter_mut().enumerate() {
                let from = index as f64 * 0.5;
                let mut piece = original.piece(2., from, from + 0.5);
                piece.clip_index = index;
                track.display_offsets = Some(piece);
            }
            synchronize_captions(&mut project, &[10.]);
            if blank {
                let source = &mut project.captions.as_mut().unwrap().segments[0];
                let words = std::mem::take(&mut source.words);
                source.text.clear();
                project
                    .timeline
                    .as_mut()
                    .unwrap()
                    .rebase_caption_text_timing(source, &words, false, &[10.]);
                synchronize_captions(&mut project, &[10.]);
            }
            for (index, moved) in [(0, (4., 5.5)), (1, (6., 7.5)), (0, (1., 2.))] {
                let mut edited = project.clone();
                let track = &mut edited.timeline.as_mut().unwrap().caption_segments[index];
                (track.start, track.end) = moved;
                assert!(edited.save_caption_display_timing(index, &[10.]));
                for duration in [8., 10., 8.] {
                    edited =
                        serde_json::from_str(&serde_json::to_string(&edited).unwrap()).unwrap();
                    edited.timeline.as_mut().unwrap().segments[1].end = duration;
                    synchronize_captions(&mut edited, &[10.]);
                    let mut original = project.clone();
                    original.timeline.as_mut().unwrap().segments[1].end = duration;
                    synchronize_captions(&mut original, &[10.]);
                    let before = &original.timeline.as_ref().unwrap().caption_segments[1 - index];
                    let tracks = &edited.timeline.as_ref().unwrap().caption_segments;
                    let other = &tracks[1 - index];
                    assert_eq!((tracks[index].start, tracks[index].end), moved);
                    assert_eq!((other.start, other.end), (before.start, before.end));
                    assert_eq!(
                        serde_json::to_value(&other.words).unwrap(),
                        serde_json::to_value(&before.words).unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn blank_caption_edits_respect_clip_edges_and_the_next_words_duration_limit() {
        for (tied, requested, expected) in [
            (true, (6., 8.), (1., 2.)),
            (true, (4., 6.), (4., 5.)),
            (false, (3., 7.), (3., 5.5)),
        ] {
            let mut project = project(true, 1., 2.);
            project.captions.as_mut().unwrap().segments[0].recording_clip = tied.then_some(0);
            synchronize_captions(&mut project, &[10.]);
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (2., 3.);
            assert!(project.save_caption_display_timing(0, &[10.]));
            let source = &mut project.captions.as_mut().unwrap().segments[0];
            let original = source.clone();
            source.words.clear();
            source.text.clear();
            synchronize_captions(&mut project, &[10.]);
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = requested;
            assert!(project.save_caption_display_timing(0, &[10.]));
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), expected);
            project.captions.as_mut().unwrap().segments[0] = original;
            synchronize_captions(&mut project, &[10.]);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), expected);
        }
    }

    #[test]
    fn caption_edges_skip_adjacent_titles_but_keep_a_real_gap() {
        let mut project = project(true, 100.25, 102.);
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words[0].end = 101.5;
        source.words.push(CaptionWord {
            text: "world".into(),
            start: 101.5,
            end: 102.,
        });
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[0].recording_clip = 1;
        timeline.segments[0].start = 0.1;
        for (next, expected) in [(3.4_f64.next_up(), 5.4), (3.400001, 3.4)] {
            project.timeline.as_mut().unwrap().text_segments =
                serde_json::from_value(serde_json::json!([
                    {"start": 1.4, "end": 3.4, "layout": "fullscreen"},
                    {"start": next, "end": 5.4, "layout": "fullscreen"}
                ]))
                .unwrap();
            synchronize_captions(&mut project, &[100., 10.]);
            let words = &project.timeline.as_ref().unwrap().caption_segments[0].words;
            assert_eq!(words[0].end, 1.4);
            assert_eq!(words[1].start, expected);
        }
    }

    #[test]
    fn a_title_at_the_surviving_word_keeps_the_detached_stretch() {
        let mut project = project(true, 0.25, 2.5);
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.words[0].end = 0.5;
        source.words.push(CaptionWord {
            text: "world".into(),
            start: 1.5,
            end: 2.5,
        });
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[0].start = 0.1;
        timeline.segments[0].end = 0.6;
        timeline.segments[1].start = 0.6;
        synchronize_captions(&mut project, &[10.]);
        let timeline = project.timeline.as_mut().unwrap();
        for (index, padding) in [[0., 1.], [1., 0.]].into_iter().enumerate() {
            let mut saved = display_offsets(index, 1., 2., false).unwrap();
            saved.split_padding = Some(padding);
            timeline.caption_segments[index].display_offsets = Some(saved);
        }
        timeline.detach_caption_clip(0, false);
        timeline.segments.remove(0);
        timeline.caption_segments.remove(0);
        timeline.caption_segments[0]
            .display_offsets
            .as_mut()
            .unwrap()
            .clip_index = 0;
        for (title, expected) in [(0.9, 5.9), (0.900001, 4.9)] {
            project.timeline.as_mut().unwrap().text_segments =
                serde_json::from_value(serde_json::json!([
                    {"start": title, "end": title + 2., "layout": "fullscreen"}
                ]))
                .unwrap();
            synchronize_captions(&mut project, &[10.]);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!(track.end as f32, expected);
        }
    }

    #[test]
    fn retrimming_before_a_title_keeps_the_anchor_before_the_hold() {
        let durations = &[100., 10.];
        let mut project = project(true, 100.25, 101.5);
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[0].recording_clip = 1;
        timeline.segments[0].start = 0.1;
        timeline.segments[0].end = 1.3;
        timeline.text_segments = serde_json::from_value(serde_json::json!([
            {"start": 1.2, "end": 3.2, "layout": "fullscreen"}
        ]))
        .unwrap();
        synchronize_captions(&mut project, durations);
        let timeline = project.timeline.as_mut().unwrap();
        assert_eq!(timeline.caption_segments[0].end as f32, 1.2);
        timeline.caption_segments[0].end += 0.25;
        assert!(project.save_caption_display_timing(0, durations));
        let saved = project.timeline.as_mut().unwrap().caption_segments[0]
            .display_offsets
            .as_mut()
            .unwrap();
        saved.trim_source = saved.projected_source;
        saved.trim_offsets = Some([saved.left, saved.right]);
        saved.right = 0.;
        project = serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
        project.timeline.as_mut().unwrap().segments[0].end = 1.;
        synchronize_captions(&mut project, durations);
        let track = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!(track.end as f32, 0.9 + 0.25 * (0.75 / 1.05));
    }

    #[test]
    fn a_title_after_a_silence_cut_stays_outside_the_stretched_words() {
        let mut project = project(true, 1., 4.);
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[0].end = 2.25;
        timeline.segments[1].start = 2.75;
        timeline.text_segments = serde_json::from_value(serde_json::json!([
            {"start": 3.75, "end": 5.75, "layout": "fullscreen"}
        ]))
        .unwrap();
        let source = &mut project.captions.as_mut().unwrap().segments[0];
        source.text = "hello world".into();
        source.words[0].end = 2.;
        source.words.push(CaptionWord {
            text: "world".into(),
            start: 3.,
            end: 4.,
        });
        synchronize_captions(&mut project, &[10.]);
        for (index, start, end, padding) in [(0, 2., 4., [0., 2.]), (1, 5.5, 7.5, [2., 0.])] {
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[index];
            (track.start, track.end) = (start, end);
            assert!(project.save_caption_display_timing(index, &[10.]));
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[index];
            track.display_offsets.as_mut().unwrap().split_padding = Some(padding);
        }
        synchronize_captions(&mut project, &[10.]);
        let tracks = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (2., 4.));
        assert_eq!((tracks[1].start, tracks[1].end), (5.5, 7.5));
        let right = &mut project.timeline.as_mut().unwrap().caption_segments[1];
        right.start += 0.25;
        right.end += 0.25;
        assert!(project.save_caption_display_timing(1, &[10.]));
        synchronize_captions(&mut project, &[10.]);
        let tracks = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((tracks[0].start, tracks[0].end), (2., 4.));
        assert_eq!((tracks[1].start, tracks[1].end), (5.75, 7.75));
    }

    #[test]
    fn resizing_a_moved_caption_keeps_the_opposite_edge_and_clamps_repeat_edits() {
        let mut project = project(true, 1., 2.);
        synchronize_captions(&mut project, &[10.]);
        for (start, end, expected) in [(2., 3., (2., 3.)), (0., 3., (0.5, 3.)), (0., 3., (0.5, 3.))]
        {
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (start, end);
            assert!(project.save_caption_display_timing(0, &[10.]));
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), expected);
            synchronize_captions(&mut project, &[10.]);
            let track = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((track.start, track.end), expected);
        }
    }

    #[test]
    fn moves_and_resizes_change_only_display_times_after_reload() {
        let mut project = project(true, 8., 9.);
        let original = serde_json::to_value(&project.captions).unwrap();
        synchronize_captions(&mut project, &[10.]);
        for (start, end) in [(6., 7.), (6., 7.5), (7., 8.)] {
            let track = &mut project.timeline.as_mut().unwrap().caption_segments[0];
            (track.start, track.end) = (start, end);
            assert!(project.save_caption_display_timing(0, &[10.]));
            project = serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
            synchronize_captions(&mut project, &[10.]);
            synchronize_captions(&mut project, &[10.]);
            let shown = &project.timeline.as_ref().unwrap().caption_segments[0];
            assert_eq!((shown.start, shown.end), (start, end));
            assert_eq!(
                (shown.words[0].start, shown.words[0].end),
                (start as f32, end as f32)
            );
            assert_eq!(serde_json::to_value(&project.captions).unwrap(), original);
        }
    }

    #[test]
    fn stretching_a_caption_stops_at_the_renderer_limit_without_changing_the_audio_range() {
        let mut project = project(true, 1., 2.);
        synchronize_captions(&mut project, &[10.]);
        project.timeline.as_mut().unwrap().caption_segments[0].end = 5.;
        assert!(project.save_caption_display_timing(0, &[10.]));
        synchronize_captions(&mut project, &[10.]);
        let shown = &project.timeline.as_ref().unwrap().caption_segments[0];
        assert_eq!((shown.start, shown.end), (1., 3.5));
        assert_eq!(shown.words[0].end, 3.5);
        assert_eq!(
            project.captions.as_ref().unwrap().segments[0].words[0].end,
            2.
        );
    }

    #[test]
    fn only_the_edited_caption_piece_moves() {
        let mut project = project(true, 4.5, 6.5);
        synchronize_captions(&mut project, &[10.]);
        let track = &mut project.timeline.as_mut().unwrap().caption_segments[1];
        (track.start, track.end) = (6., 6.5);
        assert!(project.save_caption_display_timing(1, &[10.]));
        synchronize_captions(&mut project, &[10.]);
        let shown = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!((shown[0].start, shown[0].end), (4.5, 5.));
        assert_eq!((shown[1].start, shown[1].end), (6., 6.5));
        let word = &project.captions.as_ref().unwrap().segments[0].words[0];
        assert_eq!((word.start, word.end), (4.5, 6.5));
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
