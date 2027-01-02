use crate::caption_words::{MAX_CAPTION_WORD_DURATION, caption_text_from_words};
use crate::{
    CaptionSegment, CaptionTrackSegment, CaptionWord, ProjectConfiguration, TimelineConfiguration,
};
use either::Either;
use std::collections::HashMap;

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

impl CaptionSegment {
    fn exact_start(&self, start: f32, end: f64) -> f64 {
        self.migrated_ends
            .as_ref()
            .and_then(|ends| {
                ends.start_boundaries
                    .iter()
                    .copied()
                    .find(|&join| join as f32 == start && join <= end)
            })
            .unwrap_or_else(|| f64::from(start))
    }

    pub fn source_start(&self) -> f64 {
        self.exact_start(self.start, self.source_end())
    }

    pub fn source_word_start(&self, index: usize) -> f64 {
        self.exact_start(self.words[index].start, self.source_word_end(index))
    }

    pub fn source_end(&self) -> f64 {
        self.migrated_ends
            .as_ref()
            .map(|ends| ends.end)
            .filter(|&end| end as f32 == self.end)
            .unwrap_or_else(|| f64::from(self.end))
    }

    pub fn source_word_end(&self, index: usize) -> f64 {
        let word = &self.words[index];
        self.migrated_ends
            .as_ref()
            .and_then(|ends| ends.words.get(index).copied())
            .filter(|&end| end as f32 == word.end)
            .unwrap_or_else(|| f64::from(word.end))
    }

    pub fn displayed_word_end(&self, index: usize) -> f64 {
        let word = &self.words[index];
        self.source_word_end(index)
            .min(f64::from(word.start + MAX_CAPTION_WORD_DURATION))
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
        migrated_ends: None,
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
    edited_end: f64,
    timescale: f64,
}

fn migrated_time(mapping: &SourceToEditedMapping, effective: f64) -> f64 {
    if effective == mapping.edited_end {
        mapping.source_end
    } else {
        mapping.source_start + (effective - mapping.edited_start) * mapping.timescale
    }
}

fn source_time_at(mappings: &[SourceToEditedMapping], effective: f64, is_end: bool) -> Option<f64> {
    let end = mappings.partition_point(|mapping| {
        if is_end && effective != 0.0 {
            mapping.edited_start < effective
        } else {
            mapping.edited_start <= effective
        }
    });
    let mapping = mappings
        .get(end.checked_sub(1)?)
        .filter(|mapping| effective <= mapping.edited_end)?;
    Some(migrated_time(mapping, effective))
}

struct RoundedCut {
    clip: u32,
    start: f64,
    end: f64,
}

fn rounded_cuts(
    mappings: &[SourceToEditedMapping],
    timeline: &TimelineConfiguration,
    durations: &[f64],
) -> HashMap<u64, RoundedCut> {
    let mut offsets = vec![0.0];
    for duration in durations {
        offsets.push(offsets.last().unwrap() + duration);
    }
    let mut cuts = HashMap::new();
    for (mapping, segment) in mappings.iter().zip(&timeline.segments) {
        let exact = mapping.source_end;
        let rounded = f64::from(exact as f32);
        let clip = segment.recording_clip as usize;
        if rounded != exact && mapping.source_start < exact && clip < durations.len() {
            cuts.insert(
                exact.to_bits(),
                RoundedCut {
                    clip: segment.recording_clip,
                    start: offsets[clip],
                    end: offsets[clip + 1],
                },
            );
        }
    }
    cuts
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
                edited_end: edited_start + segment.duration(),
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
            caption.words.iter().enumerate().try_fold(
                (f64::INFINITY, f64::NEG_INFINITY),
                |(start, end), (index, _)| {
                    let word_start = caption.source_word_start(index);
                    let word_end = caption.displayed_word_end(index);
                    if word_start.is_nan() || word_end.is_nan() {
                        None
                    } else {
                        Some((start.min(word_start), end.max(word_end)))
                    }
                },
            )
        };

        let bounds = if caption.words.is_empty() {
            Some((caption.source_start(), caption.source_end()))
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
                for (index, word) in caption.words.iter().enumerate() {
                    let Some((start, end)) = map_time_range_within_mapping(
                        caption.source_word_start(index),
                        caption.displayed_word_end(index),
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
                    caption.source_start(),
                    caption.source_end(),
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
        let cuts = rounded_cuts(&mappings, timeline, recording_durations);
        let mappings_ordered = mappings.len() >= 128
            && mappings.iter().all(|mapping| {
                mapping.edited_start.is_finite()
                    && mapping.edited_end.is_finite()
                    && mapping.edited_end >= mapping.edited_start
            })
            && mappings.windows(2).all(|pair| {
                pair[0].edited_start <= pair[1].edited_start
                    && pair[0].edited_end <= pair[1].edited_end
            });
        let output_starts: Vec<_> = mappings
            .iter()
            .map(|mapping| effective_to_output(&holds, mapping.edited_start) as f32)
            .collect();
        let output_end = timeline.duration() as f32;
        let to_source = |output: f32, is_end: bool| -> Option<f64> {
            if output == output_end {
                return mappings.last().map(|mapping| mapping.source_end);
            }
            let output_time = f64::from(output);
            let effective = output_time
                - holds
                    .iter()
                    .map(|(start, end)| (output_time.min(*end) - start).max(0.0))
                    .sum::<f64>();
            let effective = if is_end {
                let boundary = if mappings_ordered {
                    let end = output_starts.partition_point(|start| *start <= output);
                    end.checked_sub(1)
                        .filter(|&index| output_starts[index] == output)
                } else {
                    output_starts.iter().rposition(|start| *start == output)
                };
                boundary.map_or(effective, |index| mappings[index].edited_start)
            } else {
                effective
            };
            if mappings_ordered {
                return source_time_at(&mappings, effective, is_end);
            }
            mappings.iter().rev().find_map(|mapping| {
                let end = mapping.edited_end;
                let after_start = if is_end && effective != 0.0 {
                    effective > mapping.edited_start
                } else {
                    effective >= mapping.edited_start
                };
                (after_start && effective <= end).then(|| migrated_time(mapping, effective))
            })
        };
        let source_range = |start: f32, end: f32| {
            let source_start = to_source(start, false)?;
            let source_end = if start == end {
                source_start
            } else {
                to_source(end, true)?
            };
            Some((source_start, source_end))
        };
        captions.segments = captions
            .segments
            .iter()
            .filter_map(|caption| {
                let (start, end) = source_range(caption.start, caption.end)?;
                let mut words = Vec::with_capacity(caption.words.len());
                let mut cut = cuts.get(&end.to_bits()).filter(|_| start < end);
                let mut first = start.min(end);
                let mut last = start.max(end);
                for word in &caption.words {
                    let Some((word_start, word_end)) = source_range(word.start, word.end) else {
                        continue;
                    };
                    first = first.min(word_start).min(word_end);
                    last = last.max(word_start).max(word_end);
                    if word_start < word_end && cut.is_none() {
                        cut = cuts.get(&word_end.to_bits());
                    }
                    words.push((word, word_start, word_end));
                }
                let recording_clip = cut
                    .filter(|cut| {
                        first >= cut.start
                            && last <= cut.end
                            && (f64::from(first as f32) < cut.start
                                || f64::from(last as f32) > cut.end)
                    })
                    .map(|cut| cut.clip);
                let precise_end = |start: f64, end: f64| {
                    if start < end && cuts.contains_key(&end.to_bits()) {
                        end
                    } else {
                        f64::from(end as f32)
                    }
                };
                let migrated_ends = cut.map(|_| {
                    Box::new(crate::MigratedCaptionEnds {
                        start_boundaries: Vec::new(),
                        end: precise_end(start, end),
                        words: words
                            .iter()
                            .map(|&(_, start, end)| precise_end(start, end))
                            .collect(),
                    })
                });
                Some(CaptionSegment {
                    migrated_ends,
                    id: caption.id.clone(),
                    start: start as f32,
                    end: end as f32,
                    text: caption.text.clone(),
                    words: words
                        .into_iter()
                        .map(|(word, start, end)| CaptionWord {
                            text: word.text.clone(),
                            start: start as f32,
                            end: end as f32,
                        })
                        .collect(),
                    recording_clip,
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
            captions: Some(CaptionsData { source_timed, segments:vec![CaptionSegment { migrated_ends: None, id:"spoken".into(),start,end,text:"hello".into(),words:vec![CaptionWord { text:"hello".into(),start,end }], recording_clip: None }], ..Default::default() }),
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
    fn source_timed_word_keeps_subpixel_overlap_at_a_trim() {
        let mut project = project(true, 1023.0, 1024.0);
        let clip = &mut project.timeline.as_mut().unwrap().segments[0];
        clip.start = 1023.99998;
        clip.end = 1025.0;
        synchronize_captions(&mut project, &[1025.0]);
        let track = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(track.len(), 1);
        assert!(track[0].end > 0.0);
    }

    #[test]
    fn rounded_join_does_not_repeat_a_legacy_caption_in_a_later_take() {
        let durations = [5.0, 7.0 / 3.0, 5.0];
        let mut project = project(false, 1.0, durations[1] as f32);
        project.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [
                    {"recordingSegment": 1, "start": 0.0, "end": durations[1], "timescale": 1.0},
                    {"recordingSegment": 0, "start": 0.0, "end": 5.0, "timescale": 1.0},
                    {"recordingSegment": 2, "start": 0.0, "end": 5.0, "timescale": 1.0}
                ],
                "zoomSegments": []
            }))
            .unwrap(),
        );
        synchronize_captions(&mut project, &durations);
        assert_eq!(project.timeline.unwrap().caption_segments.len(), 1);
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
            migrated_ends: None,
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
            migrated_ends: None,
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
