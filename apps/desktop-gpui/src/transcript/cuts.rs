use std::ops::Range;

use cap_project::TimelineConfiguration;

use super::energy::{EnergyEnvelope, HOP_SECONDS};
use super::model::{
    TranscriptDoc, TranscriptEdl, build_mappings, hole_around, merge_ranges, recording_offsets,
};
use crate::editor_edits::{self, RangeCut};

/// Speech decays after the recognizer's word end, so a cut keeps at least this
/// much of the silence after a kept word when the gap allows it...
pub const TAIL_GUARD: f64 = 0.04;
/// ...and this much before a kept word's onset.
pub const ONSET_GUARD: f64 = 0.02;
/// Where a word has no neighbour (the first or last word), the cut reaches
/// this far into the silence beyond it. A first word this close to the start
/// takes the lead-in with it, so cutting an opening "um" starts the video on
/// the next word instead of leaving a sliver of silence.
pub const EDGE_REACH: f64 = 0.6;
const TOUCHING_SEARCH: f64 = 0.04;
const EDGE_PENALTY_DB: f32 = 6.0;
const MAX_SEARCH_STEPS: usize = 4_000;
const MIN_PAUSE_CUT: f64 = 0.05;
pub const LONG_GAP: f64 = 0.8;

pub fn quietest_point(energy: Option<&EnergyEnvelope>, lo: f64, hi: f64) -> f64 {
    quietest_mapped(energy, lo, hi, Some)
}

fn quietest_mapped(
    energy: Option<&EnergyEnvelope>,
    lo: f64,
    hi: f64,
    to_source: impl Fn(f64) -> Option<f64>,
) -> f64 {
    let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    let centre = (lo + hi) / 2.0;
    let Some(energy) = energy else {
        return centre;
    };
    let half = (hi - lo) / 2.0;
    if half < HOP_SECONDS / 2.0 {
        return centre;
    }
    let step = (HOP_SECONDS).max((hi - lo) / MAX_SEARCH_STEPS as f64);
    let steps = ((hi - lo) / step).floor() as usize;
    let mut best: Option<(f32, f64)> = None;
    for index in 0..=steps {
        let time = (lo + index as f64 * step).min(hi);
        let Some(db) = to_source(time).and_then(|source| energy.smoothed_db(source)) else {
            continue;
        };
        let score = db + EDGE_PENALTY_DB * ((time - centre).abs() / half) as f32;
        if best.is_none_or(|(best_score, _)| score < best_score) {
            best = Some((score, time));
        }
    }
    best.map_or(centre, |(_, time)| time)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removing {
    Before,
    After,
}

/// The cut point between word `index - 1` and word `index` (`index` may be 0
/// or `words.len()` for the edges), measured between the words' voiced parts.
/// Up to `LONG_GAP` the point is the same whichever side is removed, so
/// cutting two neighbours one at a time lands where cutting them together
/// does. In a longer silence the removed word takes at most `LONG_GAP / 2` of
/// it, and the rest stays for the pause controls to judge.
pub fn gap_cut(
    doc: &TranscriptDoc,
    energy: Option<&EnergyEnvelope>,
    index: usize,
    removing: Removing,
) -> f64 {
    let previous = index.checked_sub(1).and_then(|at| doc.voiced.get(at));
    let next = doc.voiced.get(index);
    let (previous_end, next_start) = match (previous, next) {
        (Some(previous), Some(next)) => (previous.end, next.start),
        (None, Some(next)) if next.start <= EDGE_REACH * 2.0 => return 0.0,
        (None, Some(next)) => ((next.start - EDGE_REACH).max(0.0), next.start),
        (Some(previous), None) => (previous.end, previous.end + EDGE_REACH),
        (None, None) => return 0.0,
    };
    let gap = next_start - previous_end;
    let (lo, hi) = if gap > LONG_GAP && previous.is_some() && next.is_some() {
        match removing {
            Removing::After => (next_start - LONG_GAP / 2.0, next_start - ONSET_GUARD),
            Removing::Before => (previous_end + TAIL_GUARD, previous_end + LONG_GAP / 2.0),
        }
    } else if gap > 0.0 {
        (
            previous_end + TAIL_GUARD.min(gap * 0.3),
            next_start - ONSET_GUARD.min(gap * 0.2),
        )
    } else {
        let centre = (previous_end + next_start) / 2.0;
        let floor = previous.map_or(f64::NEG_INFINITY, |word| (word.start + word.end) / 2.0);
        let ceiling = next.map_or(f64::INFINITY, |word| (word.start + word.end) / 2.0);
        (
            (centre - TOUCHING_SEARCH).max(floor).min(centre),
            (centre + TOUCHING_SEARCH).min(ceiling).max(centre),
        )
    };
    quietest_point(energy, lo, hi)
}

pub fn plan_word_cuts(
    doc: &TranscriptDoc,
    energy: Option<&EnergyEnvelope>,
    kept: Option<&[bool]>,
    runs: &[Range<usize>],
) -> Vec<Range<f64>> {
    let is_kept = |word: usize| kept.is_none_or(|kept| kept.get(word).copied().unwrap_or(true));
    let mut runs: Vec<Range<usize>> = runs
        .iter()
        .filter(|run| run.start < run.end && run.end <= doc.words.len())
        .cloned()
        .collect();
    runs.sort_by_key(|run| run.start);
    let mut joined: Vec<Range<usize>> = Vec::with_capacity(runs.len());
    for run in runs {
        match joined.last_mut() {
            Some(last) if run.start <= last.end => last.end = last.end.max(run.end),
            _ => joined.push(run),
        }
    }
    merge_ranges(
        joined
            .iter()
            .map(|run| {
                let start = if run.start > 0 && !is_kept(run.start - 1) {
                    Removing::Before
                } else {
                    Removing::After
                };
                let end = if run.end < doc.words.len() && !is_kept(run.end) {
                    Removing::After
                } else {
                    Removing::Before
                };
                gap_cut(doc, energy, run.start, start)..gap_cut(doc, energy, run.end, end)
            })
            .collect(),
    )
}

#[derive(Clone, Debug, PartialEq)]
pub struct PauseCut {
    pub after_word: usize,
    pub next_word: usize,
    pub length: f64,
    pub saves: f64,
    pub output: Range<f64>,
    pub cuts: Vec<Range<f64>>,
}

pub fn plan_pause_cuts(
    doc: &TranscriptDoc,
    edl: &TranscriptEdl,
    energy: Option<&EnergyEnvelope>,
    longer_than: f64,
    keep: f64,
) -> Vec<PauseCut> {
    let keep = keep.max(0.0);
    let floor = longer_than.max(keep + MIN_PAUSE_CUT);
    let slowest = edl
        .mappings
        .iter()
        .map(|mapping| mapping.timescale)
        .fold(f64::INFINITY, f64::min);
    let to_source = |output: f64| edl.output_to_source(output);
    let mut pauses = Vec::new();
    let mut previous: Option<(usize, Range<f64>)> = None;
    for index in 0..doc.voiced.len() {
        if doc.voiced[index].is_empty() {
            continue;
        }
        let Some(heard) = edl.audible_part(&doc.voiced[index]) else {
            continue;
        };
        let Some((before, before_heard)) = previous.replace((index, heard.clone())) else {
            continue;
        };
        let source = before_heard.end..heard.start;
        if source.end <= source.start
            || (slowest > 0.0 && source.end - source.start <= floor * slowest)
        {
            continue;
        }
        let (Some(from), Some(until)) = (
            edl.output_end_of(&before_heard),
            edl.output_start_of(&heard),
        ) else {
            continue;
        };
        let length = until - from;
        if length <= floor {
            continue;
        }
        let Some(pieces) = edl.source_pieces(from..until) else {
            continue;
        };
        if pieces
            .iter()
            .any(|piece| piece.start < source.start - 1e-6 || piece.end > source.end + 1e-6)
        {
            continue;
        }
        let lead = keep * 0.45;
        let trail = keep - lead;
        let lo_limit = from + TAIL_GUARD.min(lead);
        let hi_limit = until - ONSET_GUARD.min(trail);
        let start_target = from + lead;
        let end_target = until - trail;
        let start = quietest_mapped(
            energy,
            (start_target - 0.06).max(lo_limit),
            (start_target + 0.06).min(end_target),
            to_source,
        );
        let end = quietest_mapped(
            energy,
            (end_target - 0.06).max(start),
            (end_target + 0.06).min(hi_limit),
            to_source,
        );
        let saves = end - start;
        if saves < MIN_PAUSE_CUT {
            continue;
        }
        let Some(cuts) = edl.source_pieces(start..end) else {
            continue;
        };
        pauses.push(PauseCut {
            after_word: before,
            next_word: index,
            length,
            saves,
            output: from..until,
            cuts,
        });
    }
    pauses
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CutReport {
    pub applied: usize,
    pub transition: usize,
    pub hold: usize,
    pub last_clip: usize,
}

impl CutReport {
    pub fn skipped(&self) -> usize {
        self.transition + self.hold + self.last_clip
    }
}

/// Removes every source range from the timeline, wherever and however many
/// times it plays. Pieces are cut from the end backwards so each cut's clip
/// index and local times stay valid while the ones after it are applied.
pub fn apply_source_cuts(
    timeline: &mut TimelineConfiguration,
    recording_durations: &[f64],
    cuts: &[Range<f64>],
) -> CutReport {
    let cuts = merge_ranges(cuts.to_vec());
    let mappings = build_mappings(timeline, recording_durations);
    let mut pieces: Vec<(usize, f64, f64)> = Vec::new();
    for mapping in &mappings {
        let first = cuts.partition_point(|cut| cut.end <= mapping.source_start);
        for cut in cuts[first..]
            .iter()
            .take_while(|cut| cut.start < mapping.source_end)
        {
            let start = cut.start.max(mapping.source_start);
            let end = cut.end.min(mapping.source_end);
            if end > start {
                pieces.push((
                    mapping.segment,
                    (start - mapping.source_start) / mapping.timescale,
                    (end - mapping.source_start) / mapping.timescale,
                ));
            }
        }
    }
    pieces.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));

    let mut report = CutReport::default();
    for (segment, start, end) in pieces {
        match editor_edits::cut_clip_range(timeline, segment, start, end) {
            RangeCut::Applied => report.applied += 1,
            RangeCut::Empty => {}
            RangeCut::Transition => report.transition += 1,
            RangeCut::Hold => report.hold += 1,
            RangeCut::LastClip => report.last_clip += 1,
        }
    }
    report
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreBlocker {
    NotAdjacent,
    Transition,
}

const TOUCH_EPSILON: f64 = 1e-6;

pub fn restore_hole(
    timeline: &mut TimelineConfiguration,
    recording_durations: &[f64],
    removed_takes: &[cap_project::TimelineSegment],
    hole: Range<f64>,
    must_cover: f64,
) -> Result<(), RestoreBlocker> {
    let mut next = timeline.clone();
    restore_hole_in_place(
        &mut next,
        recording_durations,
        removed_takes,
        hole,
        must_cover,
    )?;
    *timeline = next;
    Ok(())
}

fn restore_hole_in_place(
    next: &mut TimelineConfiguration,
    recording_durations: &[f64],
    removed_takes: &[cap_project::TimelineSegment],
    hole: Range<f64>,
    must_cover: f64,
) -> Result<(), RestoreBlocker> {
    let offsets = recording_offsets(recording_durations);
    let clip_bounds = |clip: u32| {
        let start = offsets.get(clip as usize).copied().unwrap_or(0.0);
        let duration = recording_durations
            .get(clip as usize)
            .copied()
            .unwrap_or(f64::INFINITY);
        (start, start + duration)
    };
    let mappings = build_mappings(next, recording_durations);
    let left = mappings
        .iter()
        .find(|mapping| (mapping.source_end - hole.start).abs() < TOUCH_EPSILON)
        .copied();
    let right = mappings
        .iter()
        .find(|mapping| (mapping.source_start - hole.end).abs() < TOUCH_EPSILON)
        .copied();
    match (left, right) {
        (Some(left), Some(right)) if right.segment != left.segment + 1 => {
            return Err(RestoreBlocker::NotAdjacent);
        }
        (None, None) => return Err(RestoreBlocker::NotAdjacent),
        _ => {}
    }
    if let Some(left) = left
        && next.effective_transition(left.segment + 1).is_some()
    {
        return Err(RestoreBlocker::Transition);
    }
    if let Some(right) = right
        && next.effective_transition(right.segment).is_some()
    {
        return Err(RestoreBlocker::Transition);
    }

    let first_missing = left.map_or(0, |left| left.recording_clip + 1);
    let last_missing = right.map_or(recording_durations.len() as u32, |right| {
        right.recording_clip
    });
    let fallback_template = if first_missing < last_missing {
        left.or(right)
            .and_then(|mapping| next.segments.get(mapping.segment))
            .cloned()
    } else {
        None
    };

    let mut restored_to = hole.start;
    if let Some(left) = left {
        let (clip_start, clip_end) = clip_bounds(left.recording_clip);
        let target = hole.end.min(clip_end);
        let grow = target - left.source_end;
        if grow > 0.0 {
            let holds = next.hold_windows();
            let boundary = editor_edits::effective_to_output(&holds, left.effective_end());
            next.segments[left.segment].end = target - clip_start;
            editor_edits::ripple_insert_output_tracks(next, boundary, grow / left.timescale);
            restored_to = target;
        }
    }
    if let Some(right) = right {
        let (clip_start, _) = clip_bounds(right.recording_clip);
        let target = restored_to.max(hole.start).max(clip_start);
        let grow = right.source_start - target;
        if grow > 0.0 {
            let effective_start = build_mappings(next, recording_durations)
                .get(right.segment)
                .map_or(right.effective_start, |mapping| mapping.effective_start);
            let holds = next.hold_windows();
            let boundary = editor_edits::effective_to_output(&holds, effective_start);
            next.segments[right.segment].start = target - clip_start;
            editor_edits::ripple_insert_output_tracks(next, boundary, grow / right.timescale);
        }
    }

    let mut index = match (left, right) {
        (Some(left), _) => left.segment + 1,
        (None, Some(right)) => right.segment,
        (None, None) => 0,
    };
    for clip in first_missing..last_missing {
        let (start, end) = clip_bounds(clip);
        let duration = end - start;
        if !(duration.is_finite() && duration > 0.0)
            || start < hole.start - TOUCH_EPSILON
            || end > hole.end + TOUCH_EPSILON
        {
            continue;
        }
        let effective = crate::editor_timeline::clip_timeline_offsets(next)
            .get(index)
            .copied()
            .unwrap_or_else(|| editor_edits::clip_timeline_duration(next));
        let holds = next.hold_windows();
        let boundary = editor_edits::effective_to_output(&holds, effective);
        let removed = removed_takes
            .iter()
            .find(|segment| segment.recording_clip == clip);
        let template = removed.or(fallback_template.as_ref()).cloned().unwrap_or(
            cap_project::TimelineSegment {
                timescale: 1.0,
                ..Default::default()
            },
        );
        next.segments.insert(
            index,
            cap_project::TimelineSegment {
                recording_clip: clip,
                start: 0.0,
                end: duration,
                name: removed.and(template.name.clone()),
                ..template
            },
        );
        for transition in next.transitions.iter_mut() {
            if transition.segment_index as usize >= index {
                transition.segment_index += 1;
            }
        }
        let played = next.segments[index].duration();
        editor_edits::ripple_insert_output_tracks(next, boundary, played);
        index += 1;
    }

    let covered = next.segments.iter().any(|segment| {
        let offset = offsets
            .get(segment.recording_clip as usize)
            .copied()
            .unwrap_or(0.0);
        offset + segment.start <= must_cover && must_cover < offset + segment.end
    });
    if !covered {
        return Err(RestoreBlocker::NotAdjacent);
    }

    if let (Some(left), Some(_)) = (left, right) {
        let mergeable = {
            let (a, b) = (
                &next.segments[left.segment],
                &next.segments[left.segment + 1],
            );
            a.recording_clip == b.recording_clip
                && (a.end - b.start).abs() < TOUCH_EPSILON
                && a.timescale == b.timescale
                && a.volume == b.volume
                && a.speed_audio_mode == b.speed_audio_mode
                && a.hide_cursor == b.hide_cursor
                && (b.name.is_none() || a.name == b.name)
        };
        if mergeable {
            editor_edits::merge_clip_segments(
                next,
                left.segment,
                editor_edits::ClipMergeDirection::Next,
            );
        }
    }
    Ok(())
}

fn kept_source_ranges(
    timeline: &TimelineConfiguration,
    recording_durations: &[f64],
) -> Vec<Range<f64>> {
    let offsets = recording_offsets(recording_durations);
    merge_ranges(
        timeline
            .segments
            .iter()
            .map(|segment| {
                let offset = offsets
                    .get(segment.recording_clip as usize)
                    .copied()
                    .unwrap_or(0.0);
                offset + segment.start..offset + segment.end
            })
            .collect(),
    )
}

fn word_is_kept(
    doc: &TranscriptDoc,
    kept_ranges: &[Range<f64>],
    prefix_max_start: &[f64],
    index: usize,
) -> bool {
    let Some(word) = doc.voiced.get(index) else {
        return false;
    };
    let Some(&max_start) = prefix_max_start.get(index) else {
        return false;
    };
    let cursor = kept_ranges.partition_point(|range| range.end <= max_start);
    let duration = word.end - word.start;
    if duration <= 1e-6 {
        kept_ranges
            .get(cursor)
            .is_some_and(|range| range.start <= word.start && word.start < range.end)
    } else {
        let covered: f64 = kept_ranges[cursor.min(kept_ranges.len())..]
            .iter()
            .take_while(|range| range.start < word.end)
            .map(|range| (range.end.min(word.end) - range.start.max(word.start)).max(0.0))
            .sum();
        covered >= duration * 0.5
    }
}

/// Brings back every cut word in `words`, one cut stretch at a time, and
/// returns how many stretches that took. All or nothing: if any stretch
/// cannot be restored, the timeline is left exactly as it was.
pub fn restore_words(
    timeline: &mut TimelineConfiguration,
    recording_durations: &[f64],
    removed_takes: &[cap_project::TimelineSegment],
    doc: &TranscriptDoc,
    words: Range<usize>,
) -> Result<usize, RestoreBlocker> {
    let mut next = timeline.clone();
    let mut restored = 0;
    let mut search = words.start;
    let mut prefix_max_start = Vec::with_capacity(doc.voiced.len());
    let mut max_start = f64::NEG_INFINITY;
    for word in &doc.voiced {
        max_start = max_start.max(word.start);
        prefix_max_start.push(max_start);
    }
    for _ in 0..=words.len() {
        let kept = kept_source_ranges(&next, recording_durations);
        let Some(index) =
            (search..words.end).find(|&word| !word_is_kept(doc, &kept, &prefix_max_start, word))
        else {
            break;
        };
        search = index;
        let word = &doc.voiced[index];
        let first = kept.partition_point(|range| range.end <= word.start);
        let uncovered = match kept.get(first) {
            Some(range) if range.start <= word.start => range.end,
            _ => word.start,
        };
        let point = if uncovered < word.end {
            uncovered
        } else {
            word.start
        };
        let hole = hole_around(&kept, point).ok_or(RestoreBlocker::NotAdjacent)?;
        restore_hole_in_place(&mut next, recording_durations, removed_takes, hole, point)?;
        restored += 1;
    }
    *timeline = next;
    Ok(restored)
}

/// Each word of `before` in `after`, the same transcript once its timings are
/// refined: the same words in the same order, with any the refinement
/// recovered in between. A word that could be either of two equal words in
/// `after`, because one was recovered beside it, follows neither.
fn follow_words(before: &TranscriptDoc, after: &TranscriptDoc) -> Vec<Option<usize>> {
    let mut next = 0;
    let earliest = before.words.iter().map(|word| {
        let found = next
            + after.words[next..]
                .iter()
                .position(|candidate| candidate.text == word.text)?;
        next = found + 1;
        Some(found)
    });
    let earliest: Vec<Option<usize>> = earliest.collect();
    let mut limit = after.words.len();
    let latest = before.words.iter().rev().map(|word| {
        let found = after.words[..limit]
            .iter()
            .rposition(|candidate| candidate.text == word.text)?;
        limit = found;
        Some(found)
    });
    let mut latest: Vec<Option<usize>> = latest.collect();
    latest.reverse();
    earliest
        .into_iter()
        .zip(latest)
        .map(|(earliest, latest)| earliest.filter(|_| earliest == latest))
        .collect()
}

/// A cut splits an audio segment that plays across it, and restoring the hole
/// only moves the second piece away, leaving silence where the first used to
/// carry on. Rejoins the pieces the restore pulled apart, so the cut that
/// replaces it splits a whole segment again. `false` when it pulled apart
/// pieces that cannot be rejoined as they were: different audio, or halves
/// whose fades at the split were edited since.
fn rejoin_split_audio(
    before: &[cap_project::AudioTrackSegment],
    restored: &mut Vec<cap_project::AudioTrackSegment>,
) -> bool {
    if before.len() != restored.len() {
        return false;
    }
    let mut index: Vec<(u32, f64, usize)> = Vec::with_capacity(restored.len());
    for (position, segment) in restored.iter().enumerate() {
        let origin = before[position].start;
        if origin.is_finite() {
            index.push((segment.track, origin, position));
        }
    }
    index.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut joins: Vec<(usize, usize)> = Vec::new();
    let mut candidates: Vec<usize> = Vec::new();
    for (first, head) in restored.iter().enumerate() {
        let target = before[first].end;
        if !target.is_finite() {
            continue;
        }
        let track = head.track;
        let lower = index.partition_point(|&(candidate_track, start, _)| {
            candidate_track < track || (candidate_track == track && target - start >= TOUCH_EPSILON)
        });
        let upper = index.partition_point(|&(candidate_track, start, _)| {
            candidate_track < track || (candidate_track == track && start - target < TOUCH_EPSILON)
        });
        candidates.clear();
        for &(_, _, second) in &index[lower..upper] {
            if second != first && restored[second].start > head.end + TOUCH_EPSILON {
                candidates.push(second);
            }
        }
        candidates.sort_unstable();
        for &second in &candidates {
            let tail = &restored[second];
            let one_segment = tail.path == head.path
                && tail.name == head.name
                && tail.enabled == head.enabled
                && tail.volume_db == head.volume_db
                && head.fade_out == 0.0
                && tail.fade_in == 0.0
                && ((tail.trim_start - head.trim_start) - (tail.start - head.start)).abs()
                    < TOUCH_EPSILON;
            if !one_segment {
                return false;
            }
            joins.push((first, second));
        }
    }
    for &(first, second) in &joins {
        restored[first].end = restored[second].end;
        restored[first].fade_out = restored[second].fade_out;
    }
    if joins.is_empty() {
        return true;
    }
    let mut joined: Vec<usize> = joins.iter().map(|&(_, second)| second).collect();
    joined.sort_unstable();
    joined.dedup();
    let mut removed = vec![false; restored.len()];
    for &second in &joined {
        removed[second] = true;
    }
    let mut write = 0;
    for read in 0..restored.len() {
        if !removed[read] {
            if write != read {
                restored.swap(write, read);
            }
            write += 1;
        }
    }
    restored.truncate(write);
    true
}

/// Moves word cuts made on the first pass's timings to where the refined
/// timings put the same words, and returns how many moved. The first pass can
/// place a word a third of a second off, so a cut planned on it removes the
/// silence beside a filler and leaves the filler playing.
///
/// Only a hole that is exactly what cutting its words would have produced
/// moves. Anything else, a trim made on the timeline or a word cut edited
/// since, stays where it is, as does a cut that cannot be redone.
pub fn follow_refined_words(
    timeline: &mut TimelineConfiguration,
    recording_durations: &[f64],
    removed_takes: &[cap_project::TimelineSegment],
    before: &TranscriptDoc,
    after: &TranscriptDoc,
    energy: Option<&EnergyEnvelope>,
) -> usize {
    let followed = follow_words(before, after);
    let mut moved = follow_planned_cuts(
        timeline,
        recording_durations,
        removed_takes,
        (before, energy),
        (after, energy),
        &followed,
    );
    if energy.is_some() {
        // A cut made while the loudness envelope was still loading was planned
        // without it, on the words' unrefined spans.
        let mut unheard = before.clone();
        unheard.refine_voiced(None);
        moved += follow_planned_cuts(
            timeline,
            recording_durations,
            removed_takes,
            (&unheard, None),
            (after, energy),
            &followed,
        );
    }
    moved
}

fn follow_planned_cuts(
    timeline: &mut TimelineConfiguration,
    recording_durations: &[f64],
    removed_takes: &[cap_project::TimelineSegment],
    (before, planned_with): (&TranscriptDoc, Option<&EnergyEnvelope>),
    (after, energy): (&TranscriptDoc, Option<&EnergyEnvelope>),
    followed: &[Option<usize>],
) -> usize {
    let total: f64 = recording_durations.iter().sum();
    let within = |range: &Range<f64>| range.start.clamp(0.0, total)..range.end.clamp(0.0, total);
    let same = |a: &Range<f64>, b: &Range<f64>| {
        (a.start - b.start).abs() < TOUCH_EPSILON && (a.end - b.end).abs() < TOUCH_EPSILON
    };
    let TranscriptEdl {
        cut_runs: runs,
        kept_ranges: mut kept,
        ..
    } = TranscriptEdl::build(before, timeline, recording_durations);
    let mut moved = 0;
    for run in runs {
        let (Some(first), Some(last)) = (followed[run.start], followed[run.end - 1]) else {
            continue;
        };
        let followed_run = first..last + 1;
        let (Some(planned), Some(refined)) = (
            plan_word_cuts(before, planned_with, None, std::slice::from_ref(&run)).pop(),
            plan_word_cuts(after, energy, None, std::slice::from_ref(&followed_run)).pop(),
        ) else {
            continue;
        };
        let (planned, refined) = (within(&planned), within(&refined));
        if same(&planned, &refined) || refined.end <= refined.start {
            continue;
        }
        let inside = (planned.start + planned.end) / 2.0;
        let Some(hole) = hole_around(&kept, inside).filter(|hole| same(&within(hole), &planned))
        else {
            continue;
        };
        let mut next = timeline.clone();
        if restore_hole_in_place(&mut next, recording_durations, removed_takes, hole, inside)
            .is_err()
        {
            continue;
        }
        if !rejoin_split_audio(&timeline.audio_segments, &mut next.audio_segments) {
            continue;
        }
        let report = apply_source_cuts(
            &mut next,
            recording_durations,
            std::slice::from_ref(&refined),
        );
        if report.applied == 0 || report.skipped() > 0 {
            continue;
        }
        *timeline = next;
        kept = kept_source_ranges(timeline, recording_durations);
        moved += 1;
    }
    moved
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    use cap_project::{
        AudioTrackSegment, CaptionSegment, CaptionWord, CaptionsData, ProjectConfiguration,
    };

    use super::*;
    use crate::editor_edits;
    use crate::transcript::model::kept_ranges;

    const WORD_COUNT: usize = 10_000;
    const CUT_RUNS: usize = 300;
    const CUT_STRIDE: usize = 30;
    const FIRST_CUT: usize = 100;
    const DURATION: f64 = 5_100.0;

    fn captions(shift: f64) -> CaptionsData {
        let words: Vec<CaptionWord> = (0..WORD_COUNT)
            .map(|index| {
                let start = 1.0 + index as f64 * 0.5 + shift;
                CaptionWord {
                    text: format!("w{index}"),
                    start: start as f32,
                    end: (start + 0.3) as f32,
                }
            })
            .collect();
        let segments = words
            .chunks(6)
            .enumerate()
            .map(|(index, chunk)| CaptionSegment {
                id: format!("segment-{index}"),
                start: chunk[0].start,
                end: chunk[chunk.len() - 1].end,
                text: chunk
                    .iter()
                    .map(|word| word.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                words: chunk.to_vec(),
                recording_clip: None,
            })
            .collect();
        CaptionsData {
            segments,
            settings: Default::default(),
            source_timed: true,
        }
    }

    fn audio() -> AudioTrackSegment {
        AudioTrackSegment {
            start: 0.0,
            end: DURATION,
            track: 0,
            path: "music.mp3".to_string(),
            name: None,
            enabled: true,
            trim_start: 0.0,
            volume_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            duration: Some(DURATION),
        }
    }

    fn project(shift: f64) -> (ProjectConfiguration, Vec<f64>, TranscriptDoc) {
        let durations = vec![DURATION];
        let mut project = ProjectConfiguration::default();
        assert!(editor_edits::ensure_timeline(&mut project, &durations));
        project.captions = Some(captions(shift));
        project
            .timeline
            .as_mut()
            .unwrap()
            .audio_segments
            .push(audio());
        let doc = TranscriptDoc::build(project.captions.as_ref().unwrap());
        (project, durations, doc)
    }

    fn cut_runs() -> Vec<Range<usize>> {
        (0..CUT_RUNS)
            .map(|index| {
                let word = FIRST_CUT + index * CUT_STRIDE;
                word..word + 1
            })
            .collect()
    }

    fn measure_bench(name: &str, mut measure: impl FnMut() -> Duration) {
        let mut samples: Vec<Duration> = (0..5).map(|_| measure()).collect();
        samples.sort();
        let min = samples[0].as_secs_f64() * 1000.0;
        let median = samples[samples.len() / 2].as_secs_f64() * 1000.0;
        println!("BENCH {name}: min={min:.3}ms median={median:.3}ms");
    }

    #[test]
    #[ignore]
    fn bench_restore_words() {
        let (mut project, durations, doc) = project(0.0);
        let cuts = plan_word_cuts(&doc, None, None, &cut_runs());
        let cut_report = apply_source_cuts(project.timeline.as_mut().unwrap(), &durations, &cuts);
        assert_eq!(cut_report.applied, CUT_RUNS);
        let baseline = project.timeline.as_ref().unwrap().clone();
        let range = FIRST_CUT..FIRST_CUT + (CUT_RUNS - 1) * CUT_STRIDE + 1;
        measure_bench("restore_words", || {
            let mut timeline = baseline.clone();
            let started = Instant::now();
            let restored =
                restore_words(&mut timeline, &durations, &[], &doc, range.clone()).unwrap();
            let elapsed = started.elapsed();
            assert_eq!(restored, CUT_RUNS);
            black_box(&timeline);
            elapsed
        });
    }

    #[test]
    #[ignore]
    fn bench_follow_refined_words() {
        let (mut project, durations, before) = project(0.0);
        let after = TranscriptDoc::build(&captions(0.05));
        let cuts = plan_word_cuts(&before, None, None, &cut_runs());
        let cut_report = apply_source_cuts(project.timeline.as_mut().unwrap(), &durations, &cuts);
        assert_eq!(cut_report.applied, CUT_RUNS);
        assert!(project.timeline.as_ref().unwrap().audio_segments.len() > CUT_RUNS);
        let baseline = project.timeline.as_ref().unwrap().clone();
        measure_bench("follow_refined_words", || {
            let mut timeline = baseline.clone();
            let started = Instant::now();
            let moved = follow_refined_words(&mut timeline, &durations, &[], &before, &after, None);
            let elapsed = started.elapsed();
            assert_eq!(moved, CUT_RUNS);
            black_box(&timeline);
            elapsed
        });
    }

    fn rejoin_case(pairs: usize) -> (Vec<AudioTrackSegment>, Vec<AudioTrackSegment>) {
        let mut before = Vec::with_capacity(pairs * 2);
        let mut restored = Vec::with_capacity(pairs * 2);
        for pair in 0..pairs {
            let base = pair as f64 * 2.0;
            let gap = 0.1;
            let head = AudioTrackSegment {
                start: base,
                end: base + 1.0,
                track: 0,
                path: "music.mp3".to_string(),
                name: None,
                enabled: true,
                trim_start: base,
                volume_db: 0.0,
                fade_in: 0.0,
                fade_out: 0.0,
                duration: Some(1e9),
            };
            let tail = AudioTrackSegment {
                start: base + 1.0,
                end: base + 2.0,
                track: 0,
                path: "music.mp3".to_string(),
                name: None,
                enabled: true,
                trim_start: base + 1.0 + gap,
                volume_db: 0.0,
                fade_in: 0.0,
                fade_out: 0.0,
                duration: Some(1e9),
            };
            before.push(head.clone());
            before.push(tail.clone());
            restored.push(head);
            restored.push(AudioTrackSegment {
                start: tail.start + gap,
                end: tail.end + gap,
                ..tail
            });
        }
        (before, restored)
    }

    #[test]
    #[ignore]
    fn bench_rejoin_split_audio() {
        let (before, restored) = rejoin_case(300);
        let rounds = 200;
        measure_bench("rejoin_split_audio", || {
            let mut cases: Vec<Vec<AudioTrackSegment>> =
                (0..rounds).map(|_| restored.clone()).collect();
            let started = Instant::now();
            for case in &mut cases {
                assert!(rejoin_split_audio(&before, case));
                black_box(case);
            }
            started.elapsed()
        });
    }

    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed)
        }

        fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 32) as u32
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next_u32() as usize) % bound.max(1)
        }

        fn unit(&mut self) -> f64 {
            f64::from(self.next_u32()) / (f64::from(u32::MAX) + 1.0)
        }

        fn range(&mut self, lo: f64, hi: f64) -> f64 {
            lo + (hi - lo) * self.unit()
        }
    }

    fn rejoin_split_audio_reference(
        before: &[AudioTrackSegment],
        restored: &mut Vec<AudioTrackSegment>,
    ) -> bool {
        if before.len() != restored.len() {
            return false;
        }
        let mut joins: Vec<(usize, usize)> = Vec::new();
        for (first, head) in restored.iter().enumerate() {
            for (second, tail) in restored.iter().enumerate() {
                let pulled_apart = second != first
                    && tail.track == head.track
                    && (before[first].end - before[second].start).abs() < TOUCH_EPSILON
                    && tail.start > head.end + TOUCH_EPSILON;
                if !pulled_apart {
                    continue;
                }
                let one_segment = tail.path == head.path
                    && tail.name == head.name
                    && tail.enabled == head.enabled
                    && tail.volume_db == head.volume_db
                    && head.fade_out == 0.0
                    && tail.fade_in == 0.0
                    && ((tail.trim_start - head.trim_start) - (tail.start - head.start)).abs()
                        < TOUCH_EPSILON;
                if !one_segment {
                    return false;
                }
                joins.push((first, second));
            }
        }
        for (first, second) in &joins {
            restored[*first].end = restored[*second].end;
            restored[*first].fade_out = restored[*second].fade_out;
        }
        let mut joined: Vec<usize> = joins.into_iter().map(|(_, second)| second).collect();
        joined.sort_unstable();
        joined.dedup();
        for second in joined.into_iter().rev() {
            restored.remove(second);
        }
        true
    }

    fn restore_words_reference(
        timeline: &mut TimelineConfiguration,
        recording_durations: &[f64],
        removed_takes: &[cap_project::TimelineSegment],
        doc: &TranscriptDoc,
        words: Range<usize>,
    ) -> Result<usize, RestoreBlocker> {
        let mut next = timeline.clone();
        let mut restored = 0;
        for _ in 0..=words.len() {
            let edl = TranscriptEdl::build(doc, &next, recording_durations);
            let Some(index) = words.clone().find(|word| !edl.is_kept(*word)) else {
                break;
            };
            let word = &doc.voiced[index];
            let first = edl
                .kept_ranges
                .partition_point(|range| range.end <= word.start);
            let uncovered = match edl.kept_ranges.get(first) {
                Some(range) if range.start <= word.start => range.end,
                _ => word.start,
            };
            let point = if uncovered < word.end {
                uncovered
            } else {
                word.start
            };
            let hole = edl.hole_around(point).ok_or(RestoreBlocker::NotAdjacent)?;
            restore_hole(&mut next, recording_durations, removed_takes, hole, point)?;
            restored += 1;
        }
        *timeline = next;
        Ok(restored)
    }

    fn follow_planned_cuts_reference(
        timeline: &mut TimelineConfiguration,
        recording_durations: &[f64],
        removed_takes: &[cap_project::TimelineSegment],
        (before, planned_with): (&TranscriptDoc, Option<&EnergyEnvelope>),
        (after, energy): (&TranscriptDoc, Option<&EnergyEnvelope>),
        followed: &[Option<usize>],
    ) -> usize {
        let total: f64 = recording_durations.iter().sum();
        let within =
            |range: &Range<f64>| range.start.clamp(0.0, total)..range.end.clamp(0.0, total);
        let same = |a: &Range<f64>, b: &Range<f64>| {
            (a.start - b.start).abs() < TOUCH_EPSILON && (a.end - b.end).abs() < TOUCH_EPSILON
        };
        let runs = TranscriptEdl::build(before, timeline, recording_durations).cut_runs;
        let mut moved = 0;
        for run in runs {
            let (Some(first), Some(last)) = (followed[run.start], followed[run.end - 1]) else {
                continue;
            };
            let followed_run = first..last + 1;
            let (Some(planned), Some(refined)) = (
                plan_word_cuts(before, planned_with, None, std::slice::from_ref(&run)).pop(),
                plan_word_cuts(after, energy, None, std::slice::from_ref(&followed_run)).pop(),
            ) else {
                continue;
            };
            let (planned, refined) = (within(&planned), within(&refined));
            if same(&planned, &refined) || refined.end <= refined.start {
                continue;
            }
            let inside = (planned.start + planned.end) / 2.0;
            let kept = kept_ranges(&build_mappings(timeline, recording_durations));
            let Some(hole) =
                hole_around(&kept, inside).filter(|hole| same(&within(hole), &planned))
            else {
                continue;
            };
            let mut next = timeline.clone();
            if restore_hole(&mut next, recording_durations, removed_takes, hole, inside).is_err() {
                continue;
            }
            if !rejoin_split_audio_reference(&timeline.audio_segments, &mut next.audio_segments) {
                continue;
            }
            let report = apply_source_cuts(
                &mut next,
                recording_durations,
                std::slice::from_ref(&refined),
            );
            if report.applied == 0 || report.skipped() > 0 {
                continue;
            }
            *timeline = next;
            moved += 1;
        }
        moved
    }

    fn follow_refined_words_reference(
        timeline: &mut TimelineConfiguration,
        recording_durations: &[f64],
        removed_takes: &[cap_project::TimelineSegment],
        before: &TranscriptDoc,
        after: &TranscriptDoc,
        energy: Option<&EnergyEnvelope>,
    ) -> usize {
        let followed = follow_words(before, after);
        let mut moved = follow_planned_cuts_reference(
            timeline,
            recording_durations,
            removed_takes,
            (before, energy),
            (after, energy),
            &followed,
        );
        if energy.is_some() {
            let mut unheard = before.clone();
            unheard.refine_voiced(None);
            moved += follow_planned_cuts_reference(
                timeline,
                recording_durations,
                removed_takes,
                (&unheard, None),
                (after, energy),
                &followed,
            );
        }
        moved
    }

    fn audio_segment(
        start: f64,
        end: f64,
        track: u32,
        path: &str,
        trim_start: f64,
    ) -> AudioTrackSegment {
        AudioTrackSegment {
            start,
            end,
            track,
            path: path.to_string(),
            name: None,
            enabled: true,
            trim_start,
            volume_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            duration: Some(1e9),
        }
    }

    fn assert_rejoin_matches(before: &[AudioTrackSegment], restored: &[AudioTrackSegment]) {
        let mut fast = restored.to_vec();
        let mut reference = restored.to_vec();
        let fast_result = rejoin_split_audio(before, &mut fast);
        let reference_result = rejoin_split_audio_reference(before, &mut reference);
        assert_eq!(
            fast_result, reference_result,
            "before={before:?} restored={restored:?}"
        );
        assert_eq!(
            format!("{fast:?}"),
            format!("{reference:?}"),
            "before={before:?} restored={restored:?}"
        );
    }

    #[test]
    fn rejoin_matches_quadratic_reference_on_tricky_inputs() {
        assert_rejoin_matches(&[], &[]);
        assert_rejoin_matches(&[audio_segment(0.0, 1.0, 0, "a", 0.0)], &[]);
        assert_rejoin_matches(&[], &[audio_segment(0.0, 1.0, 0, "a", 0.0)]);

        let before = vec![
            audio_segment(0.0, 1.0, 0, "a", 0.0),
            audio_segment(1.0, 2.0, 0, "a", 1.0),
            audio_segment(1.0, 3.0, 0, "a", 1.0),
        ];
        let restored = vec![
            audio_segment(0.0, 1.0, 0, "a", 0.0),
            audio_segment(1.5, 2.5, 0, "a", 1.5),
            audio_segment(2.5, 4.0, 0, "a", 2.5),
        ];
        assert_rejoin_matches(&before, &restored);

        let before = vec![
            audio_segment(0.0, 1.0, 0, "a", 0.0),
            audio_segment(1.0, 2.0, 0, "a", 1.0),
            audio_segment(2.0, 3.0, 0, "a", 2.0),
        ];
        let restored = vec![
            audio_segment(0.0, 1.0, 0, "a", 0.0),
            audio_segment(1.5, 2.5, 0, "a", 1.5),
            audio_segment(3.0, 4.0, 0, "a", 3.0),
        ];
        assert_rejoin_matches(&before, &restored);

        let before = vec![
            audio_segment(0.0, 1.0, 0, "a", 0.0),
            audio_segment(1.0, 2.0, 0, "a", 1.0),
        ];
        let mut failing = vec![
            audio_segment(0.0, 1.0, 0, "a", 0.0),
            audio_segment(1.5, 2.5, 0, "a", 1.5),
        ];
        failing[0].fade_out = 0.25;
        assert_rejoin_matches(&before, &failing);

        let mut at_epsilon = vec![
            audio_segment(0.0, 1.0, 0, "a", 0.0),
            audio_segment(1.0 + TOUCH_EPSILON, 2.0, 0, "a", 1.0 + TOUCH_EPSILON),
        ];
        assert_rejoin_matches(&before, &at_epsilon);
        at_epsilon[1].start = 1.0 + TOUCH_EPSILON * 0.5;
        at_epsilon[1].trim_start = 1.0 + TOUCH_EPSILON * 0.5;
        assert_rejoin_matches(&before, &at_epsilon);

        let nan_before = vec![
            audio_segment(f64::NAN, 1.0, 0, "a", 0.0),
            audio_segment(1.0, 2.0, 0, "a", 1.0),
        ];
        let nan_restored = vec![
            audio_segment(0.0, 1.0, 0, "a", 0.0),
            audio_segment(1.5, 2.5, 0, "a", 1.5),
        ];
        assert_rejoin_matches(&nan_before, &nan_restored);
        let inf_before = vec![
            audio_segment(0.0, f64::INFINITY, 0, "a", 0.0),
            audio_segment(1.0, 2.0, 0, "a", 1.0),
        ];
        assert_rejoin_matches(&inf_before, &nan_restored);
        let inf_restored = vec![
            audio_segment(0.0, 1.0, 0, "a", 0.0),
            audio_segment(f64::INFINITY, 2.0, 0, "a", 1.5),
        ];
        assert_rejoin_matches(&nan_before, &inf_restored);
    }

    fn random_rejoin_case(rng: &mut Rng) -> (Vec<AudioTrackSegment>, Vec<AudioTrackSegment>) {
        let count = rng.below(10);
        let mut before = Vec::with_capacity(count);
        let mut clocks = [0.0f64; 3];
        for _ in 0..count {
            let track = rng.below(3) as u32;
            let start = clocks[track as usize];
            let length = rng.range(0.2, 2.0);
            let end = start + length;
            clocks[track as usize] = end;
            let path = if rng.below(4) == 0 { "b" } else { "a" };
            let fade_in = if rng.below(10) == 0 { 0.2 } else { 0.0 };
            let fade_out = if rng.below(10) == 0 { 0.3 } else { 0.0 };
            let trim = start - rng.range(0.0, 0.2);
            let mut segment = audio_segment(start, end, track, path, trim);
            segment.name = (rng.below(10) == 0).then(|| "named".to_string());
            segment.enabled = rng.below(10) != 0;
            segment.volume_db = if rng.below(10) == 0 { -3.0 } else { 0.0 };
            segment.fade_in = fade_in;
            segment.fade_out = fade_out;
            before.push(segment);
        }
        let mut restored: Vec<AudioTrackSegment> = before
            .iter()
            .map(|segment| AudioTrackSegment {
                name: if rng.below(20) == 0 {
                    Some("changed".to_string())
                } else {
                    segment.name.clone()
                },
                path: if rng.below(20) == 0 {
                    "c".to_string()
                } else {
                    segment.path.clone()
                },
                enabled: if rng.below(20) == 0 {
                    !segment.enabled
                } else {
                    segment.enabled
                },
                volume_db: if rng.below(20) == 0 {
                    segment.volume_db + 1.0
                } else {
                    segment.volume_db
                },
                fade_in: if rng.below(20) == 0 {
                    segment.fade_in + 0.5
                } else {
                    segment.fade_in
                },
                fade_out: segment.fade_out,
                ..segment.clone()
            })
            .collect();
        for segment in &mut restored {
            if rng.below(3) != 0 {
                continue;
            }
            let gap = if rng.below(7) == 0 {
                TOUCH_EPSILON * 0.5
            } else {
                rng.range(0.0, 1.0)
            };
            segment.start += gap;
            segment.end += gap;
            if rng.below(10) != 0 {
                segment.trim_start += gap;
            } else {
                segment.trim_start += gap + 0.1;
            }
        }
        (before, restored)
    }

    #[test]
    fn rejoin_matches_quadratic_reference_on_random_cases() {
        let mut rng = Rng::new(0x5eed_1234);
        for _ in 0..400 {
            let (before, restored) = random_rejoin_case(&mut rng);
            assert_rejoin_matches(&before, &restored);
        }
    }

    fn captions_from(words: &[CaptionWord]) -> CaptionsData {
        let segments = words
            .chunks(5)
            .enumerate()
            .map(|(index, chunk)| CaptionSegment {
                id: format!("segment-{index}"),
                start: chunk[0].start,
                end: chunk[chunk.len() - 1].end,
                text: chunk
                    .iter()
                    .map(|word| word.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                words: chunk.to_vec(),
                recording_clip: None,
            })
            .collect();
        CaptionsData {
            segments,
            settings: Default::default(),
            source_timed: true,
        }
    }

    fn random_caption_words(rng: &mut Rng, total: f64) -> Vec<CaptionWord> {
        let count = 8 + rng.below(28);
        let mut words = Vec::with_capacity(count);
        let mut time = rng.range(0.05, 0.8);
        for index in 0..count {
            let duration = if rng.below(12) == 0 {
                rng.range(0.0001, 0.002)
            } else {
                rng.range(0.06, 0.55)
            };
            if time + duration >= total - 0.05 {
                break;
            }
            words.push(CaptionWord {
                text: if rng.below(9) == 0 {
                    "w0".to_string()
                } else {
                    format!("w{index}")
                },
                start: time as f32,
                end: (time + duration) as f32,
            });
            time += duration + rng.range(0.03, 0.7);
        }
        words
    }

    fn random_project(rng: &mut Rng) -> (TimelineConfiguration, Vec<f64>, TranscriptDoc) {
        let clip_count = 1 + rng.below(3);
        let durations: Vec<f64> = (0..clip_count).map(|_| rng.range(3.0, 8.0)).collect();
        let total: f64 = durations.iter().sum();
        let mut project = ProjectConfiguration::default();
        assert!(editor_edits::ensure_timeline(&mut project, &durations));
        let words = random_caption_words(rng, total);
        let captions = captions_from(&words);
        project.captions = Some(captions);
        if rng.below(2) == 0 {
            project
                .timeline
                .as_mut()
                .unwrap()
                .audio_segments
                .push(audio_segment(0.0, total, 0, "music.mp3", 0.0));
        }
        let doc = TranscriptDoc::build(project.captions.as_ref().unwrap());
        (project.timeline.take().unwrap(), durations, doc)
    }

    fn assert_timelines_match(
        label: &str,
        fast: &TimelineConfiguration,
        reference: &TimelineConfiguration,
    ) {
        assert_eq!(
            format!("{fast:?}"),
            format!("{reference:?}"),
            "timeline mismatch for {label}"
        );
    }

    #[test]
    fn restore_words_matches_full_edl_reference_on_random_cases() {
        let mut rng = Rng::new(0x1234_abcd);
        for case in 0..60 {
            let (mut timeline, durations, doc) = random_project(&mut rng);
            if doc.words.is_empty() {
                continue;
            }
            let run_count = 1 + rng.below(doc.words.len().min(7));
            let mut runs: Vec<Range<usize>> = Vec::new();
            for _ in 0..run_count {
                let start = rng.below(doc.words.len());
                let end = (start + 1 + rng.below(3)).min(doc.words.len());
                runs.push(start..end);
            }
            let cuts = plan_word_cuts(&doc, None, None, &runs);
            apply_source_cuts(&mut timeline, &durations, &cuts);
            let removed = if rng.below(2) == 0 {
                vec![cap_project::TimelineSegment {
                    recording_clip: 0,
                    timescale: 1.0,
                    start: 0.0,
                    end: 2.0,
                    name: Some("take".to_string()),
                    ..Default::default()
                }]
            } else {
                Vec::new()
            };
            let start = rng.below(doc.words.len() + 1);
            let end = (start + rng.below(doc.words.len() + 1 - start)).min(doc.words.len());
            let range = start..end;
            let mut fast_timeline = timeline.clone();
            let mut reference_timeline = timeline;
            let fast = restore_words(
                &mut fast_timeline,
                &durations,
                &removed,
                &doc,
                range.clone(),
            );
            let reference = restore_words_reference(
                &mut reference_timeline,
                &durations,
                &removed,
                &doc,
                range.clone(),
            );
            assert_eq!(
                fast, reference,
                "result mismatch in case {case} range {range:?}"
            );
            assert_timelines_match(
                &format!("restore_words case {case}"),
                &fast_timeline,
                &reference_timeline,
            );
        }
    }

    #[test]
    fn restore_words_matches_full_edl_reference_with_irregular_docs() {
        let (timeline, durations, mut doc) = {
            let durations = vec![4.0, 5.0];
            let total: f64 = durations.iter().sum();
            let mut project = ProjectConfiguration::default();
            assert!(editor_edits::ensure_timeline(&mut project, &durations));
            let words: Vec<CaptionWord> = (0..24)
                .map(|index| {
                    let start = 0.4 + f64::from(index as f32) * 0.35;
                    CaptionWord {
                        text: format!("word{index}"),
                        start: start as f32,
                        end: (start + 0.22) as f32,
                    }
                })
                .collect();
            project.captions = Some(captions_from(&words));
            project
                .timeline
                .as_mut()
                .unwrap()
                .audio_segments
                .push(audio_segment(0.0, total, 0, "music.mp3", 0.0));
            let doc = TranscriptDoc::build(project.captions.as_ref().unwrap());
            (project.timeline.take().unwrap(), durations, doc)
        };
        doc.voiced[3] = 1.7..1.7;
        doc.voiced[4] = 2.2..1.9;
        doc.voiced[7] = 1.1..1.8;
        let mut timeline = timeline;
        let runs: Vec<Range<usize>> = vec![0..6, 6..15, 15..24];
        let cuts = plan_word_cuts(&doc, None, None, &runs);
        apply_source_cuts(&mut timeline, &durations, &cuts);
        for range in [0..24, 4..8, 3..3, 10..23, 0..1, 22..24] {
            let mut fast_timeline = timeline.clone();
            let mut reference_timeline = timeline.clone();
            let fast = restore_words(&mut fast_timeline, &durations, &[], &doc, range.clone());
            let reference = restore_words_reference(
                &mut reference_timeline,
                &durations,
                &[],
                &doc,
                range.clone(),
            );
            assert_eq!(fast, reference, "range {range:?}");
            assert_timelines_match(
                &format!("irregular restore range {range:?}"),
                &fast_timeline,
                &reference_timeline,
            );
        }
        let mut no_cut = ProjectConfiguration::default();
        assert!(editor_edits::ensure_timeline(&mut no_cut, &durations));
        let empty_timeline = no_cut.timeline.take().unwrap();
        let mut fast_timeline = empty_timeline.clone();
        let mut reference_timeline = empty_timeline;
        let fast = restore_words(&mut fast_timeline, &durations, &[], &doc, 0..24);
        let reference =
            restore_words_reference(&mut reference_timeline, &durations, &[], &doc, 0..24);
        assert_eq!(fast, reference);
        assert_timelines_match(
            "irregular restore no cut",
            &fast_timeline,
            &reference_timeline,
        );
    }

    #[test]
    fn follow_refined_words_matches_reference_on_random_cases() {
        let mut rng = Rng::new(0xfeed_beef);
        for case in 0..40 {
            let (mut timeline, durations, before) = random_project(&mut rng);
            if before.words.is_empty() {
                continue;
            }
            let run_count = 1 + rng.below(before.words.len().min(6));
            let mut runs: Vec<Range<usize>> = Vec::new();
            for _ in 0..run_count {
                let start = rng.below(before.words.len());
                let end = (start + 1 + rng.below(2)).min(before.words.len());
                runs.push(start..end);
            }
            let cuts = plan_word_cuts(&before, None, None, &runs);
            apply_source_cuts(&mut timeline, &durations, &cuts);
            let mut after_words = before.words.clone();
            let shift = rng.range(-0.08, 0.12);
            for word in &mut after_words {
                word.start = (word.start + shift).max(0.0);
                word.end = (word.end + shift).max(word.start);
            }
            if rng.below(3) == 0 && after_words.len() > 2 {
                let recovered = after_words.len() / 2;
                after_words.insert(
                    recovered,
                    crate::transcript::model::Word {
                        text: "recovered".to_string(),
                        start: after_words[recovered].start,
                        end: after_words[recovered].start + 0.05,
                    },
                );
            }
            let captions_words: Vec<CaptionWord> = after_words
                .iter()
                .map(|word| CaptionWord {
                    text: word.text.clone(),
                    start: word.start as f32,
                    end: word.end as f32,
                })
                .collect();
            let after = TranscriptDoc::build(&captions_from(&captions_words));
            let mut fast_timeline = timeline.clone();
            let mut reference_timeline = timeline;
            let fast =
                follow_refined_words(&mut fast_timeline, &durations, &[], &before, &after, None);
            let reference = follow_refined_words_reference(
                &mut reference_timeline,
                &durations,
                &[],
                &before,
                &after,
                None,
            );
            assert_eq!(fast, reference, "moved mismatch in case {case}");
            assert_timelines_match(
                &format!("follow_refined_words case {case}"),
                &fast_timeline,
                &reference_timeline,
            );
        }
    }

    #[test]
    fn follow_planned_cuts_matches_reference_with_energy_and_removed_takes() {
        let durations = vec![12.0];
        let total = 12.0;
        let before_words: Vec<CaptionWord> = (0..20)
            .map(|index| {
                let start = 0.6 + index as f64 * 0.55;
                CaptionWord {
                    text: format!("word{index}"),
                    start: start as f32,
                    end: (start + 0.28) as f32,
                }
            })
            .collect();
        let mut project = ProjectConfiguration::default();
        assert!(editor_edits::ensure_timeline(&mut project, &durations));
        project.captions = Some(captions_from(&before_words));
        project
            .timeline
            .as_mut()
            .unwrap()
            .audio_segments
            .push(audio_segment(0.0, total, 0, "music.mp3", 0.0));
        project
            .timeline
            .as_mut()
            .unwrap()
            .audio_segments
            .push(AudioTrackSegment {
                start: 1.0,
                end: 5.0,
                track: 1,
                path: "voice.wav".to_string(),
                name: Some("voice".to_string()),
                enabled: true,
                trim_start: 1.0,
                volume_db: -2.0,
                fade_in: 0.1,
                fade_out: 0.1,
                duration: Some(total),
            });
        let before = TranscriptDoc::build(project.captions.as_ref().unwrap());
        let runs: Vec<Range<usize>> = vec![1..2, 4..5, 7..8, 11..12, 15..16];
        let cuts = plan_word_cuts(&before, None, None, &runs);
        let mut timeline = project.timeline.take().unwrap();
        let report = apply_source_cuts(&mut timeline, &durations, &cuts);
        assert!(report.applied >= runs.len());
        let after_words: Vec<CaptionWord> = before_words
            .iter()
            .map(|word| CaptionWord {
                text: word.text.clone(),
                start: word.start + 0.06,
                end: word.end + 0.06,
            })
            .collect();
        let after = TranscriptDoc::build(&captions_from(&after_words));
        let clips = vec![vec![0.0f32; 2400]];
        let energy = EnergyEnvelope::new(clips, &durations);
        let followed = follow_words(&before, &after);
        let removed = vec![cap_project::TimelineSegment {
            recording_clip: 0,
            timescale: 1.0,
            start: 0.5,
            end: 2.5,
            name: Some("removed".to_string()),
            ..Default::default()
        }];
        let mut fast_timeline = timeline.clone();
        let mut reference_timeline = timeline.clone();
        let fast = follow_planned_cuts(
            &mut fast_timeline,
            &durations,
            &removed,
            (&before, Some(&energy)),
            (&after, Some(&energy)),
            &followed,
        );
        let reference = follow_planned_cuts_reference(
            &mut reference_timeline,
            &durations,
            &removed,
            (&before, Some(&energy)),
            (&after, Some(&energy)),
            &followed,
        );
        assert_eq!(fast, reference);
        assert_timelines_match(
            "follow_planned_cuts with energy",
            &fast_timeline,
            &reference_timeline,
        );

        let mut fast_timeline = timeline.clone();
        let mut reference_timeline = timeline.clone();
        let fast = follow_refined_words(
            &mut fast_timeline,
            &durations,
            &removed,
            &before,
            &after,
            Some(&energy),
        );
        let reference = follow_refined_words_reference(
            &mut reference_timeline,
            &durations,
            &removed,
            &before,
            &after,
            Some(&energy),
        );
        assert_eq!(fast, reference);
        assert_timelines_match(
            "follow_refined_words with energy",
            &fast_timeline,
            &reference_timeline,
        );

        let mut followed_with_gaps = followed;
        followed_with_gaps[runs[0].start] = None;
        let mut fast_timeline = timeline.clone();
        let mut reference_timeline = timeline;
        let fast = follow_planned_cuts(
            &mut fast_timeline,
            &durations,
            &removed,
            (&before, None),
            (&after, None),
            &followed_with_gaps,
        );
        let reference = follow_planned_cuts_reference(
            &mut reference_timeline,
            &durations,
            &removed,
            (&before, None),
            (&after, None),
            &followed_with_gaps,
        );
        assert_eq!(fast, reference);
        assert_timelines_match(
            "follow_planned_cuts with missing",
            &fast_timeline,
            &reference_timeline,
        );
    }
}
