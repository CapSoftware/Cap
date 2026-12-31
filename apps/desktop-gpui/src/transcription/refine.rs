//! The second, background pass of transcription. The first pass shows its
//! transcript as soon as the engine is done; this pass re-decodes speech the
//! engine missed, aligns every word against the audio and snaps word edges
//! to pauses, then hands back refined captions for the editor to swap in.
//!
//! A pending request is kept beside the project, so a refinement interrupted
//! by closing the editor resumes when the project opens again, and a finished
//! one never runs twice.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use cap_project::{CaptionSegment, CaptionWord, ProjectConfiguration};
use serde::{Deserialize, Serialize};

use super::{
    REFINEMENT_THREADS, TUNING, TranscriptionAudioOffset, Tuning, VerbatimOptions, align,
    align_word_groups, aligns_words_in, caption_segments_from_groups,
    invalidate_whisper_cache_for_path, is_parakeet_model, load_word_aligner,
    lock_transcription_worker_slot, model_files_present, model_path, read_wav_16k_mono,
    with_transcription_audio,
};

const REQUEST_FILE: &str = "caption-refinement.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefinementRequest {
    pub model: String,
    pub language: String,
    /// The source ranges the first pass transcribed, so refinement hears the
    /// same audio even after the timeline has been cut.
    pub ranges: Vec<[f64; 2]>,
}

impl RefinementRequest {
    pub fn new(model: &str, language: &str, ranges: &[Range<f64>]) -> Self {
        Self {
            model: model.to_string(),
            language: language.to_string(),
            ranges: ranges
                .iter()
                .map(|range| [range.start, range.end])
                .collect(),
        }
    }
}

fn request_path(project_path: &Path) -> PathBuf {
    project_path.join(REQUEST_FILE)
}

pub fn save_refinement_request(
    project_path: &Path,
    request: &RefinementRequest,
) -> Result<(), String> {
    let path = request_path(project_path);
    let staging = path.with_extension("json.partial");
    let json = serde_json::to_vec(request).map_err(|error| error.to_string())?;
    std::fs::write(&staging, json)
        .and_then(|()| std::fs::rename(&staging, &path))
        .map_err(|error| format!("Failed to save the caption refinement request: {error}"))
}

pub fn refinement_request(project_path: &Path) -> Option<RefinementRequest> {
    let bytes = std::fs::read(request_path(project_path)).ok()?;
    serde_json::from_slice(&bytes)
        .inspect_err(|error| {
            tracing::warn!("Ignoring a broken caption refinement request: {error}")
        })
        .ok()
}

pub fn clear_refinement_request(project_path: &Path) {
    let path = request_path(project_path);
    if let Err(error) = std::fs::remove_file(&path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("Failed to remove {}: {error}", path.display());
    }
}

/// Lowers the calling thread below the editor's: utility QoS on macOS, nice
/// 10 on Linux, below normal on Windows. Threads it starts afterwards inherit
/// the lower priority.
pub fn lower_thread_priority() {
    #[cfg(target_os = "macos")]
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    #[cfg(target_os = "linux")]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS as _, libc::gettid() as _, 10);
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

type WordKey = (String, u32, u32);

fn word_key(word: &CaptionWord) -> WordKey {
    (word.text.clone(), word.start.to_bits(), word.end.to_bits())
}

fn same_word(a: &CaptionWord, b: &CaptionWord) -> bool {
    a.text == b.text && a.start.to_bits() == b.start.to_bits() && a.end.to_bits() == b.end.to_bits()
}

fn words_signature(segments: &[CaptionSegment]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    segments.len().hash(&mut hasher);
    for segment in segments {
        segment.words.len().hash(&mut hasher);
        for word in &segment.words {
            word_key(word).hash(&mut hasher);
        }
    }
    hasher.finish()
}

// Each output word covers a range of input words in its original caption.
// An empty range is recovered speech. A split repeats its source range.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WordOrigin {
    source: Range<usize>,
    includes_recovery: bool,
}

impl WordOrigin {
    fn original(index: usize) -> Self {
        Self {
            source: index..index + 1,
            includes_recovery: false,
        }
    }

    fn recovered() -> Self {
        Self {
            source: 0..0,
            includes_recovery: true,
        }
    }
}

type WordOrigins = Vec<Vec<WordOrigin>>;

#[derive(Debug, Clone)]
pub struct RefinedCaptions {
    input_signature: u64,
    origins: WordOrigins,
    segments: Vec<CaptionSegment>,
    /// Each input word's refined times, for captions edited while the
    /// refinement ran.
    retimed: HashMap<WordKey, (f32, f32)>,
    /// Refined starts and ends keyed by the input word boundary they replace,
    /// so a word corrected while the refinement ran, or several caption words
    /// corrected into one, still moves when it starts and ends on input word
    /// boundaries. A boundary two input words share is left out.
    refined_starts: HashMap<u32, f32>,
    refined_ends: HashMap<u32, f32>,
}

impl RefinedCaptions {
    #[cfg(test)]
    pub fn new(input: &[CaptionSegment], segments: Vec<CaptionSegment>) -> Self {
        let origins = infer_origins(input, &segments);
        Self::with_origins(input, segments, origins)
    }

    fn with_origins(
        input: &[CaptionSegment],
        segments: Vec<CaptionSegment>,
        origins: WordOrigins,
    ) -> Self {
        let retimed = match_retimes(input, &segments, &origins);
        let (refined_starts, refined_ends) = refined_boundaries(input, &retimed);
        Self {
            input_signature: words_signature(input),
            origins,
            retimed,
            refined_starts,
            refined_ends,
            segments,
        }
    }

    fn retime_of(&self, word: &CaptionWord) -> Option<(f32, f32)> {
        if let Some(times) = self.retimed.get(&word_key(word)) {
            return Some(*times);
        }
        let start = *self.refined_starts.get(&word.start.to_bits())?;
        let end = *self.refined_ends.get(&word.end.to_bits())?;
        (start <= end).then_some((start, end))
    }
}

fn refined_boundaries(
    input: &[CaptionSegment],
    retimed: &HashMap<WordKey, (f32, f32)>,
) -> (HashMap<u32, f32>, HashMap<u32, f32>) {
    let mut starts: HashMap<u32, usize> = HashMap::new();
    let mut ends: HashMap<u32, usize> = HashMap::new();
    for word in input.iter().flat_map(|segment| &segment.words) {
        *starts.entry(word.start.to_bits()).or_default() += 1;
        *ends.entry(word.end.to_bits()).or_default() += 1;
    }
    let mut refined_starts = HashMap::new();
    let mut refined_ends = HashMap::new();
    for ((_, start, end), (refined_start, refined_end)) in retimed {
        if starts.get(start) == Some(&1) {
            refined_starts.insert(*start, *refined_start);
        }
        if ends.get(end) == Some(&1) {
            refined_ends.insert(*end, *refined_end);
        }
    }
    (refined_starts, refined_ends)
}

#[cfg(test)]
fn indexed_words(
    segments: &[CaptionSegment],
) -> impl Iterator<Item = (usize, usize, &CaptionWord)> {
    segments.iter().enumerate().flat_map(|(chunk, segment)| {
        segment
            .words
            .iter()
            .enumerate()
            .map(move |(index, word)| (chunk, index, word))
    })
}

fn match_retimes(
    input: &[CaptionSegment],
    refined: &[CaptionSegment],
    origins: &[Vec<WordOrigin>],
) -> HashMap<WordKey, (f32, f32)> {
    let mut retimed = HashMap::new();
    let mut ambiguous = Vec::new();
    let originals: HashMap<_, _> = input.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut original = None;
    for (chunk, segment) in refined.iter().enumerate() {
        if let Some(source) = originals.get(segment.id.as_str()) {
            original = Some(*source);
        }
        let Some(source) = original else { continue };
        for (word, origin) in segment.words.iter().zip(&origins[chunk]) {
            // If even one fragment was merged, the other fragments no longer
            // describe the full interval of this input word.
            if origin.includes_recovery || origin.source.len() != 1 {
                ambiguous.extend(source.words.get(origin.source.clone()).unwrap_or_default());
            } else if let Some(old) = source.words.get(origin.source.start) {
                retimed
                    .entry(word_key(old))
                    .and_modify(|times: &mut (f32, f32)| times.1 = word.end)
                    .or_insert((word.start, word.end));
            }
        }
    }
    for word in ambiguous {
        retimed.remove(&word_key(word));
    }
    retimed
}

#[cfg(test)]
fn refinement_distance(
    word: &CaptionWord,
    candidate: &CaptionWord,
    previous: Option<(&CaptionWord, &CaptionWord)>,
    following: Option<(&CaptionWord, &CaptionWord)>,
) -> (u32, u32) {
    let start = candidate.start - word.start;
    let end = candidate.end - word.end;
    let movement = start.abs() + end.abs();
    let Some((other, refined)) = previous.or(following) else {
        return (movement.to_bits(), movement.to_bits());
    };
    // When recovery positions are unavailable, a shared shift preserves both
    // word boundaries and the pause between them even if a new repeat is closer.
    let other_start = refined.start - other.start;
    let other_end = refined.end - other.end;
    if previous.is_some()
        && word.start + other_start == candidate.start
        && word.end + other_end == candidate.end
    {
        return (movement.to_bits(), 0);
    }
    let cost = |x: f32, y: f32| {
        let shift = if previous.is_some() {
            x.abs()
        } else {
            x.abs().max(y.abs())
        };
        shift + (x - y).abs()
    };
    let distance = cost(start, other_start) + cost(end, other_end);
    (distance.to_bits(), movement.to_bits())
}

#[cfg(test)]
fn infer_origins(before: &[CaptionSegment], after: &[CaptionSegment]) -> WordOrigins {
    let originals: HashMap<_, _> = before.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut origins: WordOrigins = after
        .iter()
        .map(|s| vec![WordOrigin::recovered(); s.words.len()])
        .collect();
    for (start, segment) in after.iter().enumerate() {
        let Some(original) = originals.get(segment.id.as_str()) else {
            continue;
        };
        let count = 1 + after[start + 1..]
            .iter()
            .take_while(|s| !originals.contains_key(s.id.as_str()))
            .count();
        let words: Vec<_> = indexed_words(&after[start..start + count]).collect();
        if words.len() < original.words.len() {
            continue;
        }
        // Recovered speech can repeat a nearby word and push the last word into a new chunk.
        let mut next = 0usize;
        for (old, word) in original.words.iter().enumerate() {
            let last = words.len() - (original.words.len() - old);
            let key = cap_project::disfluency::normalize_word(&word.text);
            let matches = |candidate: &CaptionWord| {
                candidate.text == word.text
                    || (!key.is_empty()
                        && cap_project::disfluency::normalize_word(&candidate.text) == key)
            };
            let previous = old
                .checked_sub(1)
                .zip(next.checked_sub(1))
                .map(|(a, b)| (&original.words[a], words[b].2))
                .filter(|(a, b)| matches(a) && matches(b));
            let following = original.words.get(old + 1).filter(|w| matches(w));
            let rank = |i: usize| {
                let candidate = words[i].2;
                let neighbor = following.and_then(|other| {
                    let refined = words.get(i + 1)?.2;
                    matches(refined).then_some((other, refined))
                });
                let moved = (candidate.start, candidate.end) != (word.start, word.end);
                let distance = refinement_distance(word, candidate, previous, neighbor);
                (!matches(candidate), moved, distance)
            };
            let chosen = (next..=last).min_by_key(|&i| rank(i)).unwrap_or(next);
            let (chunk, index, _) = words[chosen];
            origins[start + chunk][index] = WordOrigin::original(old);
            next = chosen + 1;
        }
    }
    origins
}

fn follow_caption_corrections(
    timeline: &mut cap_project::TimelineConfiguration,
    before: &[CaptionSegment],
    after: &[CaptionSegment],
    origins: &[Vec<WordOrigin>],
) {
    let originals: HashMap<_, _> = before.iter().map(|s| (s.id.as_str(), s)).collect();
    let starts: HashMap<_, _> = after
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();
    let mut continuations = Vec::new();
    for track in &mut timeline.caption_segments {
        if track.piece_edits.is_empty() || track.piece_clip.is_none() {
            continue;
        }
        let id = cap_project::source_caption_id(&track.id);
        let (Some(original), Some(&start)) = (originals.get(id), starts.get(id)) else {
            continue;
        };
        let count = 1 + after[start + 1..]
            .iter()
            .take_while(|s| !originals.contains_key(s.id.as_str()))
            .count();
        let chunks = &after[start..start + count];
        let mut positions = vec![vec![0..0; original.words.len()]; count];
        for (map, sources) in positions.iter_mut().zip(&origins[start..start + count]) {
            for (index, origin) in sources.iter().enumerate() {
                let range = &origin.source;
                for position in map.iter_mut().take(range.end).skip(range.start) {
                    if position.end == 0 {
                        position.start = index;
                    }
                    position.end = index + 1;
                }
            }
        }
        for (chunk, map) in chunks.iter().zip(&positions).skip(1) {
            let mut continuation = track.clone();
            continuation.remap_refined_words(map, &original.words, &chunk.words);
            if continuation.piece_clip.is_some() {
                continuation.id.clone_from(&chunk.id);
                continuations.push(continuation);
            }
        }
        track.remap_refined_words(&positions[0], &original.words, &chunks[0].words);
    }
    timeline.caption_segments.extend(continuations);
}

/// Swaps refined word times into the project. Captions untouched since the
/// refinement started are replaced whole, recovered words included; edited
/// captions keep their edits and only the words still as transcribed move.
/// Clips are never touched, so cuts stay where they are.
pub fn apply_refined_captions(
    project: &mut ProjectConfiguration,
    refined: &RefinedCaptions,
    recording_durations: &[f64],
) -> bool {
    let Some(captions) = project
        .captions
        .as_mut()
        .filter(|captions| captions.source_timed)
    else {
        return false;
    };
    let edited = project.timeline.as_mut().filter(|timeline| {
        timeline
            .caption_segments
            .iter()
            .any(|track| track.piece_clip.is_some())
    });
    if words_signature(&captions.segments) == refined.input_signature {
        captions.segments = if let Some(timeline) = edited {
            let (segments, origins) = chunks_for_corrections(timeline, &captions.segments, refined);
            follow_caption_corrections(timeline, &captions.segments, &segments, &origins);
            segments
        } else {
            refined.segments.clone()
        };
    } else {
        let mut corrections = HashMap::new();
        if let Some(timeline) = edited {
            for track in &mut timeline.caption_segments {
                if track.piece_clip.is_some() && !track.piece_edits.is_empty() {
                    corrections
                        .entry(cap_project::source_caption_id(&track.id).to_owned())
                        .or_insert_with(Vec::new)
                        .push(track);
                }
            }
        }
        let mut changed = false;
        for segment in &mut captions.segments {
            let edits = corrections
                .remove(&segment.id)
                .map(|tracks| (tracks, segment.words.clone()));
            let mut moved = false;
            for word in &mut segment.words {
                if let Some((start, end)) = refined.retime_of(word)
                    && (word.start, word.end) != (start, end)
                {
                    (word.start, word.end) = (start, end);
                    moved = true;
                }
            }
            if moved {
                align::keep_order(&mut segment.words);
                if let Some((tracks, before)) = edits {
                    let positions: Vec<_> = (0..before.len()).map(|i| i..i + 1).collect();
                    for track in tracks {
                        track.remap_refined_words(&positions, &before, &segment.words);
                    }
                }
                if let (Some(first), Some(last)) = (segment.words.first(), segment.words.last()) {
                    (segment.start, segment.end) = (first.start, last.end);
                }
                changed = true;
            }
        }
        if !changed {
            return false;
        }
    }
    cap_project::synchronize_captions(project, recording_durations);
    true
}

pub(super) struct RefinedGroups {
    pub(super) words: Vec<Vec<CaptionWord>>,
    origins: WordOrigins,
}

fn combined_origin(origins: &[WordOrigin]) -> WordOrigin {
    let mut sources = origins
        .iter()
        .map(|origin| &origin.source)
        .filter(|range| !range.is_empty());
    let Some(first) = sources.next() else {
        return WordOrigin::recovered();
    };
    WordOrigin {
        source: first.start..sources.next_back().unwrap_or(first).end,
        includes_recovery: origins.iter().any(|origin| origin.includes_recovery),
    }
}

fn normalize_origins(group: &[CaptionWord], origins: &mut Vec<WordOrigin>) {
    let mut kept = 0;
    for (index, word) in group.iter().enumerate() {
        if word.text.trim().is_empty() {
            continue;
        }
        if kept != 0 && cap_project::caption_words::caption_token_attaches_to_previous(&word.text) {
            origins[kept - 1] =
                combined_origin(&[origins[kept - 1].clone(), origins[index].clone()]);
        } else {
            origins[kept] = origins[index].clone();
            kept += 1;
        }
    }
    origins.truncate(kept);
}

impl RefinedGroups {
    pub(super) fn new(words: Vec<Vec<CaptionWord>>) -> Self {
        let origins = words
            .iter()
            .map(|group| (0..group.len()).map(WordOrigin::original).collect())
            .collect();
        Self { words, origins }
    }

    pub(super) fn prepare(&mut self, split_stutters: bool) {
        for (group, origins) in self.words.iter_mut().zip(&mut self.origins) {
            normalize_origins(group, origins);
            let words = cap_project::normalize_caption_words(std::mem::take(group));
            *group = if split_stutters {
                super::verbatim::split_stutters_with(words, |start, count| {
                    let origin = origins[start].clone();
                    origins.splice(start..=start, std::iter::repeat_n(origin, count));
                })
            } else {
                words
            };
        }
    }

    fn spell(&mut self, corrector: &cap_meetings::dictionary::Corrector) {
        super::spell_caption_groups_with(corrector, &mut self.words, |group, fix| {
            if fix.len != fix.words.len() {
                let origins = &mut self.origins[group];
                let run = fix.start..fix.start + fix.len;
                let origin = combined_origin(&origins[run.clone()]);
                origins.splice(run, std::iter::repeat_n(origin, fix.words.len()));
            }
        });
    }
}

/// Puts words back into the groups they came from; a recovered word joins
/// the group of the word before it.
fn regroup(groups: &[Vec<CaptionWord>], words: Vec<CaptionWord>) -> RefinedGroups {
    let mut originals = groups
        .iter()
        .enumerate()
        .flat_map(|(group, words)| {
            words
                .iter()
                .enumerate()
                .map(move |(index, word)| (group, index, word))
        })
        .peekable();
    let mut regrouped = RefinedGroups::new(vec![Vec::new(); groups.len().max(1)]);
    let mut group = 0;
    for word in words {
        let origin = if let Some((original_group, index, _)) =
            originals.next_if(|(_, _, original)| same_word(original, &word))
        {
            group = original_group;
            WordOrigin::original(index)
        } else {
            WordOrigin::recovered()
        };
        regrouped.origins[group].push(origin);
        regrouped.words[group].push(word);
    }
    regrouped
}

pub(super) struct Pass<'a> {
    pub samples: &'a [f32],
    pub language: &'a str,
    pub options: &'a VerbatimOptions,
    pub tuning: &'a Tuning,
    pub stop: &'a AtomicBool,
}

/// Refines first-pass word groups. `recover` re-decodes unheard speech and
/// must release its engine before returning, because the aligner loads only
/// afterwards. `None` once `stop` is set.
pub(super) fn refine_groups<A: align::Emissions>(
    pass: &Pass<'_>,
    groups: Vec<Vec<CaptionWord>>,
    recover: impl FnOnce(&mut Vec<CaptionWord>),
    aligner: impl FnOnce() -> Option<A>,
) -> Option<RefinedGroups> {
    let mut result = if pass.options.recover_speech {
        let mut words: Vec<CaptionWord> = groups.iter().flatten().cloned().collect();
        recover(&mut words);
        regroup(&groups, words)
    } else {
        RefinedGroups::new(groups)
    };
    if pass.stop.load(Ordering::Relaxed) {
        return None;
    }
    let mut aligner = (pass.options.align_words && aligns_words_in(pass.language, &result.words))
        .then(aligner)
        .flatten();
    result.prepare(pass.options.split_stutters);
    result.words = align_word_groups(
        result.words,
        pass.samples,
        pass.options,
        aligner
            .as_mut()
            .map(|aligner| aligner as &mut dyn align::Emissions),
        pass.tuning,
        pass.stop,
    );
    (!pass.stop.load(Ordering::Relaxed)).then_some(result)
}

const MAX_RANGES: usize = 4096;

/// The request's ranges, read from a file beside the project, clamped to the
/// recording and merged so no audio is extracted twice.
fn sanitized_ranges(
    request: &RefinementRequest,
    recording_durations: &[f64],
) -> Result<Vec<Range<f64>>, String> {
    let total: f64 = recording_durations.iter().sum();
    let mut ranges: Vec<Range<f64>> = request
        .ranges
        .iter()
        .filter(|range| range.iter().all(|time| time.is_finite()))
        .map(|&[start, end]| start.max(0.0)..end.min(total))
        .filter(|range| range.end > range.start)
        .collect();
    ranges.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut merged: Vec<Range<f64>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    if merged.is_empty() || merged.len() > MAX_RANGES {
        return Err("The caption refinement request does not match the recording".to_string());
    }
    Ok(merged)
}

fn to_concatenated_time(time: f32, offsets: &[TranscriptionAudioOffset]) -> Option<f32> {
    let time = f64::from(time);
    offsets
        .iter()
        .find(|offset| {
            time >= offset.source_start - 1e-3 && time <= offset.source_start + offset.length + 1e-3
        })
        .map(|offset| (offset.concatenated_start + (time - offset.source_start).max(0.0)) as f32)
}

/// Refines `input`, the project's source-timed captions, by hearing the same
/// audio the first pass heard. Runs on the calling thread with each model on
/// [`REFINEMENT_THREADS`] threads, one model loaded at a time. `Ok(None)`
/// once `stop` is set.
pub fn refine_blocking(
    project_path: &Path,
    request: &RefinementRequest,
    input: &[CaptionSegment],
    recording_durations: &[f64],
    runtime: Option<tokio::runtime::Handle>,
    stop: &AtomicBool,
) -> Result<Option<RefinedCaptions>, String> {
    let model = request.model.as_str();
    if !model_files_present(model) {
        return Err(format!("The {model} model is no longer downloaded"));
    }
    let model_file = model_path(model);
    let ranges = sanitized_ranges(request, recording_durations)?;
    let _guard = lock_transcription_worker_slot();
    if stop.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let options = VerbatimOptions {
        align_words: model != super::NANO_MODEL,
        recover_speech: is_parakeet_model(model),
        ..VerbatimOptions::default()
    };
    let segments = with_transcription_audio(
        project_path,
        &ranges,
        recording_durations,
        stop,
        |audio_path, offsets| {
            let samples = read_wav_16k_mono(audio_path)?;
            let groups = input
                .iter()
                .filter(|segment| !segment.words.is_empty())
                .map(|segment| {
                    segment
                        .words
                        .iter()
                        .map(|word| {
                            Some(CaptionWord {
                                text: word.text.clone(),
                                start: to_concatenated_time(word.start, offsets)?,
                                end: to_concatenated_time(word.end, offsets)?,
                            })
                        })
                        .collect::<Option<Vec<_>>>()
                })
                .collect::<Option<Vec<_>>>()
                .ok_or("The captions no longer match the transcribed audio")?;
            let recover = |words: &mut Vec<CaptionWord>| {
                #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
                if is_parakeet_model(model) {
                    super::invalidate_parakeet_cache_for_dir(&model_file);
                    match super::load_parakeet(
                        &model_file.to_string_lossy(),
                        Some(REFINEMENT_THREADS),
                    ) {
                        Ok(mut parakeet) => super::recover_unheard_speech(
                            &samples,
                            words,
                            &mut parakeet,
                            options.parakeet_subword_words,
                            stop,
                        ),
                        Err(error) => tracing::warn!("Skipping speech recovery: {error}"),
                    }
                }
                #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
                let _ = (words, is_parakeet_model(model));
            };
            let aligner = || {
                invalidate_whisper_cache_for_path(&model_file);
                load_word_aligner(runtime.as_ref())
            };
            let pass = Pass {
                samples: &samples,
                language: &request.language,
                options: &options,
                tuning: &TUNING,
                stop,
            };
            let corrector = super::caption_corrector();
            Ok(
                refine_groups(&pass, groups, recover, aligner).map(|mut groups| {
                    groups.spell(&corrector);
                    keep_caption_identities(input, groups, &request.language, offsets)
                }),
            )
        },
    )?;
    Ok(segments
        .filter(|(segments, _)| !segments.is_empty())
        .map(|(segments, origins)| RefinedCaptions::with_origins(input, segments, origins)))
}

fn chunks_for_corrections(
    timeline: &cap_project::TimelineConfiguration,
    before: &[CaptionSegment],
    refined: &RefinedCaptions,
) -> (Vec<CaptionSegment>, WordOrigins) {
    let mut corrected: HashMap<_, HashSet<usize>> = before
        .iter()
        .map(|s| (s.id.as_str(), HashSet::new()))
        .collect();
    for track in &timeline.caption_segments {
        if track.piece_clip.is_some()
            && let Some(indices) = corrected.get_mut(cap_project::source_caption_id(&track.id))
        {
            indices.extend(track.corrected_word_indices());
        }
    }
    let mut segments = Vec::with_capacity(refined.segments.len());
    let mut origins = WordOrigins::with_capacity(refined.origins.len());
    let mut active = None;
    for (mut segment, mut sources) in refined
        .segments
        .iter()
        .cloned()
        .zip(refined.origins.iter().cloned())
    {
        if let Some(indices) = corrected.get(segment.id.as_str()) {
            active = Some(indices);
        } else if let Some(indices) = active
            && !indices.is_empty()
            && let (Some(previous), Some(previous_origins)) =
                (segments.last_mut(), origins.last_mut())
        {
            join_split_word(
                previous,
                previous_origins,
                &mut segment,
                &mut sources,
                indices,
            );
            if segment.words.is_empty() {
                continue;
            }
        }
        segments.push(segment);
        origins.push(sources);
    }
    (segments, origins)
}

// Keep a split word on one side of the chunk boundary so a saved correction
// does not get replayed in every chunk carrying part of that word.
fn join_split_word(
    previous: &mut CaptionSegment,
    previous_origins: &mut Vec<WordOrigin>,
    current: &mut CaptionSegment,
    current_origins: &mut Vec<WordOrigin>,
    corrected: &HashSet<usize>,
) {
    let Some(last) = previous_origins.last() else {
        return;
    };
    let mut prior_range = &last.source;
    let mut count = 0;
    for origin in current_origins.iter() {
        let mut overlap =
            prior_range.start.max(origin.source.start)..prior_range.end.min(origin.source.end);
        if !overlap.any(|index| corrected.contains(&index)) {
            break;
        }
        prior_range = &origin.source;
        count += 1;
    }
    if count == 0 {
        return;
    }
    previous_origins.extend(current_origins.drain(..count));
    previous.words.extend(current.words.drain(..count));
    previous.end = previous.words.last().unwrap().end;
    previous.text = cap_project::caption_text_from_words(&previous.words);
    if let Some(first) = current.words.first() {
        current.start = first.start;
        current.text = cap_project::caption_text_from_words(&current.words);
    }
}

/// Re-chunks each input caption's refined words on its own. The first chunk
/// keeps the caption's id and any later one gets the first free `<id>-<n>`,
/// so per-caption overrides, which follow ids, stay on the caption they were
/// set on and a refinement run again over split captions mints no duplicate.
fn keep_caption_identities(
    input: &[CaptionSegment],
    groups: RefinedGroups,
    language: &str,
    offsets: &[TranscriptionAudioOffset],
) -> (Vec<CaptionSegment>, WordOrigins) {
    let mut used: HashSet<String> = input.iter().map(|segment| segment.id.clone()).collect();
    let mut origins = WordOrigins::new();
    let mut words = groups.words.into_iter().zip(groups.origins);
    let mut refined = Vec::with_capacity(input.len());
    for segment in input {
        if segment.words.is_empty() {
            refined.push(segment.clone());
            origins.push(Vec::new());
            continue;
        }
        let Some((group, mut sources)) = words.next() else {
            break;
        };
        let first = refined.len();
        normalize_origins(&group, &mut sources);
        let mut sources = sources.into_iter();
        for (chunk, part) in caption_segments_from_groups(vec![group], language)
            .into_iter()
            .enumerate()
        {
            let mut chunk_origins = Vec::with_capacity(part.words.len());
            let restored = super::restore_source_timestamps_with(vec![part], offsets, |kept| {
                if let Some(source) = sources.next()
                    && kept
                {
                    chunk_origins.push(source);
                }
            });
            if let Some(mut restored) = restored.into_iter().next() {
                restored.id = if refined.len() == first {
                    segment.id.clone()
                } else {
                    let id = (chunk..)
                        .map(|suffix| format!("{}-{suffix}", segment.id))
                        .find(|id| !used.contains(id))
                        .unwrap_or_default();
                    used.insert(id.clone());
                    id
                };
                refined.push(restored);
                origins.push(chunk_origins);
            }
        }
    }
    (refined, origins)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, start: f32, end: f32) -> CaptionWord {
        CaptionWord {
            text: text.to_string(),
            start,
            end,
        }
    }

    fn spoken(words: &[CaptionWord]) -> CaptionSegment {
        CaptionSegment {
            id: "spoken".into(),
            start: words[0].start,
            end: words.last().unwrap().end,
            text: cap_project::caption_text_from_words(words),
            words: words.to_vec(),
            recording_clip: None,
        }
    }

    fn corrected_echoes(before: Vec<CaptionWord>, after: Vec<CaptionWord>) -> String {
        let refined = RefinedCaptions::new(&[spoken(&before)], vec![spoken(&after)]);
        corrected_piece(&before, &refined, 0., 5., "First Second")
    }

    #[test]
    fn shifted_echoes_keep_their_corrections_after_an_earlier_echo_is_recovered() {
        let text = corrected_echoes(
            vec![word("echo", 2., 2.2), word("echo", 2.3, 2.5)],
            vec![
                word("echo", 1., 1.2),
                word("echo", 2.01, 2.21),
                word("echo", 2.31, 2.51),
            ],
        );
        assert_eq!(text, "echo First Second");
    }

    #[test]
    fn a_recovered_echo_between_shifted_words_stays_uncorrected() {
        let text = corrected_echoes(
            vec![word("echo", 1., 1.06), word("echo", 3., 3.06)],
            vec![
                word("echo", 0.85, 0.91),
                word("echo", 2.89, 2.95),
                word("echo", 2.96, 3.02),
            ],
        );
        assert_eq!(text, "First echo Second");
    }

    #[test]
    fn a_trailing_echo_stays_uncorrected_when_both_originals_shift_together() {
        let text = corrected_echoes(
            vec![word("echo", 1., 1.125), word("echo", 3., 3.125)],
            vec![
                word("echo", 0.75, 0.875),
                word("echo", 2.75, 2.875),
                word("echo", 2.9375, 3.0625),
            ],
        );
        assert_eq!(text, "First Second echo");
    }

    #[test]
    fn recovered_echo_at_the_original_time_cannot_take_a_correction() {
        let before = vec![word("echo", 1., 1.1), word("echo", 2., 2.1)];
        let mut expanded = before.clone();
        expanded.insert(1, word("echo", 1.6, 1.7));
        let mut groups = regroup(std::slice::from_ref(&before), expanded);
        groups.words[0][1] = word("echo", 2., 2.1);
        groups.words[0][2] = word("echo", 2.3, 2.4);
        let original = CaptionSegment {
            id: "spoken".into(),
            start: 1.,
            end: 2.1,
            text: "echo echo".into(),
            words: before.clone(),
            recording_clip: None,
        };
        let input = [original];
        let offsets = [TranscriptionAudioOffset {
            concatenated_start: 0.,
            source_start: 0.,
            length: 5.,
        }];
        let (after, origins) = keep_caption_identities(&input, groups, "en", &offsets);
        assert_eq!(
            origins[0],
            [
                WordOrigin::original(0),
                WordOrigin::recovered(),
                WordOrigin::original(1)
            ]
        );
        let refined = RefinedCaptions::with_origins(&input, after, origins);
        assert_eq!(refined.retime_of(&before[1]), Some((2.3, 2.4)));
        assert_eq!(
            corrected_piece(&before, &refined, 0., 5., "First Second"),
            "First echo Second"
        );
    }

    fn refined_words(before: &[CaptionWord], groups: RefinedGroups) -> RefinedCaptions {
        let input = [spoken(before)];
        let offsets = [TranscriptionAudioOffset {
            concatenated_start: 0.,
            source_start: 0.,
            length: 5.,
        }];
        let (after, origins) = keep_caption_identities(&input, groups, "en", &offsets);
        RefinedCaptions::with_origins(&input, after, origins)
    }

    #[test]
    fn recovered_stutters_and_dictionary_contractions_preserve_word_identity() {
        use cap_meetings::dictionary::{Corrector, Entry};

        let before = vec![word("echo", 1., 1.125), word("echo", 3., 3.125)];
        let mut groups = regroup(
            std::slice::from_ref(&before),
            vec![
                word("echo-echo", 0.25, 0.5),
                before[0].clone(),
                before[1].clone(),
                word("do", 3.5, 3.75),
                word("not", 3.75, 4.),
            ],
        );
        groups.prepare(true);
        let corrector = Corrector::new(&[Entry::new("don’t").with_sounds_like(&["do not"])]);
        groups.spell(&corrector);
        let refined = refined_words(&before, groups);
        assert_eq!(refined.segments[0].text, "echo echo echo echo don’t");
        assert_eq!(
            refined.origins,
            vec![vec![
                WordOrigin::recovered(),
                WordOrigin::recovered(),
                WordOrigin::original(0),
                WordOrigin::original(1),
                WordOrigin::recovered()
            ]]
        );
        for original in &before {
            assert_eq!(
                refined.retime_of(original),
                Some((original.start, original.end))
            );
        }
        assert_eq!(
            corrected_piece(&before, &refined, 0., 5., "First Second"),
            "echo echo First Second don’t"
        );
    }

    #[test]
    fn a_recovered_stutter_cannot_win_a_tie_with_the_original() {
        let before = vec![word("echo", 1., 1.125), word("echo", 3., 3.125)];
        let mut groups = regroup(
            std::slice::from_ref(&before),
            vec![
                before[0].clone(),
                word("echo-echo", 2.625, 2.875),
                before[1].clone(),
            ],
        );
        groups.prepare(true);
        groups.words[0][0] = word("echo", 0.75, 0.875);
        groups.words[0][3] = word("echo", 2.9375, 3.0625);
        let refined = refined_words(&before, groups);
        assert_eq!(
            corrected_piece(&before, &refined, 0., 5., "First Second"),
            "First echo echo Second"
        );
    }

    #[test]
    fn recovered_stutter_keeps_its_identity_when_punctuation_joins_it() {
        let before = vec![word("echo", 1., 1.125)];
        let mut groups = regroup(
            std::slice::from_ref(&before),
            vec![
                word(" ", 0., 0.1),
                word("echo-echo", 0.25, 0.5),
                word(",", 0.5, 0.55),
                before[0].clone(),
            ],
        );
        groups.prepare(true);
        assert_eq!(groups.words[0][1].text, "echo,");
        assert_eq!(
            groups.origins[0],
            [
                WordOrigin::recovered(),
                WordOrigin::recovered(),
                WordOrigin::original(0)
            ]
        );
    }

    fn corrected_piece(
        before: &[CaptionWord],
        refined: &RefinedCaptions,
        start: f64,
        end: f64,
        correction: &str,
    ) -> String {
        corrected_tracks(before, refined, start, end, correction)
            .into_iter()
            .map(|track| track.text)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn corrected_tracks(
        before: &[CaptionWord],
        refined: &RefinedCaptions,
        start: f64,
        end: f64,
        correction: &str,
    ) -> Vec<cap_project::CaptionTrackSegment> {
        let mut timeline: cap_project::TimelineConfiguration =
            serde_json::from_value(serde_json::json!({
                "segments": [{"start":start, "end":end, "timescale":1.}],
                "zoomSegments": []
            }))
            .unwrap();
        let original = [spoken(before)];
        timeline.caption_segments =
            cap_project::derive_caption_track_segments(&original, &timeline, &[5.]);
        timeline.caption_segments[0].text = correction.into();
        timeline.save_caption_piece_text(0, &original[0], &[5.]);
        timeline.segments[0].start = 0.;
        timeline.segments[0].end = 5.;
        let mut project = ProjectConfiguration {
            timeline: Some(timeline),
            captions: Some(cap_project::CaptionsData {
                segments: original.into(),
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(apply_refined_captions(&mut project, refined, &[5.]));
        project.timeline.unwrap().caption_segments
    }

    #[test]
    fn a_split_correction_stays_before_recovered_speech() {
        let before = [word("go-go", 1., 1.5), word("world", 2., 2.25)];
        let mut groups = regroup(
            &[before.to_vec()],
            vec![
                before[0].clone(),
                word("there", 1.5, 1.75),
                before[1].clone(),
            ],
        );
        groups.prepare(true);
        let refined = refined_words(&before, groups);
        let tracks = corrected_tracks(&before, &refined, 0., 5., "Go-go World");
        assert_eq!(tracks[0].text, "Go-go there World");
        let words = &tracks[0].words;
        assert_eq!((words[0].start, words[0].end), (1., 1.5));
        assert_eq!((words[2].start, words[2].end), (2., 2.25));
    }

    #[test]
    fn a_partial_stutter_retime_does_not_shorten_an_edited_caption() {
        use cap_meetings::dictionary::{Corrector, Entry};
        let before = [word("go-go", 1., 2.), word("end", 3., 3.25)];
        let mut groups = regroup(
            &[before.to_vec()],
            vec![before[0].clone(), word("now", 2., 2.25), before[1].clone()],
        );
        groups.prepare(true);
        groups.spell(&Corrector::new(&[
            Entry::new("Gonow").with_sounds_like(&["go now"])
        ]));
        groups.words[0].last_mut().unwrap().end = 3.5;
        let refined = refined_words(&before, groups);
        assert_eq!(refined.segments[0].text, "go Gonow end");
        let mut edited = spoken(&before);
        edited.words[1].text = "finish".into();
        edited.text = "go-go finish".into();
        let mut project = ProjectConfiguration {
            captions: Some(cap_project::CaptionsData {
                segments: vec![edited],
                source_timed: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(apply_refined_captions(&mut project, &refined, &[5.]));
        let captions = project.captions.unwrap();
        let words = &captions.segments[0].words;
        assert_eq!((words[0].start, words[0].end), (1., 2.));
        assert_eq!(words[1].text, "finish");
        assert_eq!(words[1].end, 3.5);
    }

    #[test]
    fn dictionary_expansions_keep_chunk_boundaries_without_a_matching_edit() {
        use cap_meetings::dictionary::{Corrector, Entry};
        let mut before: Vec<_> = (0..5)
            .map(|i| {
                let start = i as f32 * 0.5;
                word("first", start, start + 0.25)
            })
            .collect();
        before.push(word("alias", 2.5, 4.5));
        let mut groups = RefinedGroups::new(vec![before.clone()]);
        groups.prepare(true);
        groups.spell(&Corrector::new(&[Entry::new(
            "one two three four five six seven eight nine ten",
        )
        .with_sounds_like(&["alias"])]));
        let refined = refined_words(&before, groups);
        assert_eq!(
            refined
                .segments
                .iter()
                .map(|s| s.words.len())
                .collect::<Vec<_>>(),
            [6, 6, 3]
        );
        let tracks = corrected_tracks(&before, &refined, 0., 0.3, "First");
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].text, "First first first first first one");
        assert_eq!(
            corrected_piece(&before, &refined, 2.5, 4.5, "Alias"),
            "first first first first first Alias"
        );
    }

    #[test]
    fn an_expanded_word_at_a_chunk_boundary_gets_one_correction() {
        let mut before: Vec<_> = (0..5)
            .map(|i| {
                let start = i as f32 * 0.5;
                word("first", start, start + 0.25)
            })
            .collect();
        before.extend([word("go-go", 2.5, 3.), word("last", 3.5, 4.)]);
        let mut groups = RefinedGroups::new(vec![before.clone()]);
        groups.prepare(true);
        let refined = refined_words(&before, groups);
        assert_eq!(refined.segments.len(), 2);
        assert_eq!(
            corrected_piece(&before, &refined, 2.5, 3., "Go"),
            "first first first first first Go last"
        );
    }

    #[test]
    fn an_attached_original_keeps_the_following_correction_in_place() {
        let before = [word("'cause", 1., 1.25), word("hello", 2., 2.25)];
        let mut words = vec![word("well", 0.25, 0.5), word("look", 0.5, 1.)];
        words.extend_from_slice(&before);
        let mut groups = regroup(&[before.to_vec()], words);
        groups.prepare(true);
        let refined = refined_words(&before, groups);
        assert_eq!(refined.retime_of(&before[0]), None);
        assert_eq!(
            corrected_piece(&before, &refined, 1.5, 3., "Hello"),
            "well look'cause Hello"
        );
    }

    #[test]
    fn a_mixed_contraction_keeps_the_later_occurrences_timing() {
        use cap_meetings::dictionary::{Corrector, Entry};
        let before = [word("not", 1., 1.25), word("don’t", 2., 2.25)];
        let mut words = vec![word("do", 0.75, 1.)];
        words.extend_from_slice(&before);
        let mut groups = regroup(&[before.to_vec()], words);
        groups.prepare(true);
        groups.words[0][2] = word("don’t", 2.125, 2.375);
        groups.spell(&Corrector::new(&[
            Entry::new("don’t").with_sounds_like(&["do not"])
        ]));
        let refined = refined_words(&before, groups);
        assert_eq!(refined.retime_of(&before[0]), None);
        assert_eq!(refined.retime_of(&before[1]), Some((2.125, 2.375)));
        assert_eq!(
            corrected_piece(&before, &refined, 1.5, 3., "Don’t"),
            "don’t Don’t"
        );
    }

    #[test]
    fn a_contracted_correction_leaves_the_following_word_intact() {
        use cap_meetings::dictionary::{Corrector, Entry};
        let before = vec![
            word("hello", 0., 0.5),
            word("do", 1., 1.25),
            word("not", 1.25, 1.5),
            word("world", 2., 2.5),
        ];
        let mut groups = RefinedGroups::new(vec![before.clone()]);
        groups.prepare(true);
        groups.spell(&Corrector::new(&[
            Entry::new("don’t").with_sounds_like(&["do not"])
        ]));
        let refined = refined_words(&before, groups);
        let tracks = corrected_tracks(&before, &refined, 0., 5., "Hello Do Not World");
        let words = &tracks[0].words;
        assert_eq!(tracks[0].text, "Hello Do Not World");
        assert_eq!((words[0].start, words[0].end), (0., 0.5));
        assert_eq!((words[1].start, words[2].end), (1., 1.5));
        assert_eq!((words[3].start, words[3].end), (2., 2.5));
        let spaced = "Hello  Do  Not   World";
        assert_eq!(corrected_piece(&before, &refined, 0., 5., spaced), spaced);
        assert_eq!(
            corrected_piece(&before, &refined, 0.75, 1.75, "never"),
            "hello never world"
        );
        assert_eq!(
            corrected_piece(&before, &refined, 0.75, 1.75, "Do Not"),
            "hello Do Not world"
        );
    }

    #[test]
    fn a_dropped_word_does_not_shift_corrections_onto_a_recovered_repeat() {
        let before = [word("echo", 1., 1.25), word("echo", 2., 2.25)];
        let mut words = vec![word("well", 0., 0.25), word("echo", 0.5, 0.75)];
        words.extend_from_slice(&before);
        let mut groups = regroup(&[before.to_vec()], words);
        groups.prepare(true);
        groups.words[0][0].start = -0.25;
        groups.words[0][2] = word("echo", 1.125, 1.375);
        let refined = refined_words(&before, groups);
        assert_eq!(refined.retime_of(&before[0]), Some((1.125, 1.375)));
        assert_eq!(
            corrected_piece(&before, &refined, 0.875, 1.5, "First"),
            "echo First echo"
        );
    }

    #[test]
    fn an_original_stutter_can_expand_without_taking_the_next_correction() {
        let before = [word("go-go", 1., 1.5), word("go", 2., 2.25)];
        let mut groups = RefinedGroups::new(vec![before.to_vec()]);
        groups.prepare(true);
        let refined = refined_words(&before, groups);
        assert_eq!(refined.retime_of(&before[0]), Some((1., 1.5)));
        assert_eq!(
            corrected_piece(&before, &refined, 1.75, 2.5, "Go"),
            "go go Go"
        );
    }

    #[test]
    fn request_ranges_are_clamped_and_merged() {
        let request = RefinementRequest {
            model: "best".to_string(),
            language: "en".to_string(),
            ranges: vec![
                [5.0, 8.0],
                [0.0, 6.0],
                [0.0, 6.0],
                [f64::NAN, 3.0],
                [-4.0, 1.0],
                [9.0, 400.0],
                [500.0, 600.0],
            ],
        };
        assert_eq!(
            sanitized_ranges(&request, &[10.0]).unwrap(),
            vec![0.0..8.0, 9.0..10.0]
        );
        let outside = RefinementRequest {
            ranges: vec![[20.0, 30.0]],
            ..request
        };
        assert!(sanitized_ranges(&outside, &[10.0]).is_err());
    }

    #[test]
    fn captions_keep_their_ids_when_recovered_words_split_them() {
        let caption = |id: &str, words: Vec<CaptionWord>| CaptionSegment {
            id: id.to_string(),
            start: words[0].start,
            end: words[words.len() - 1].end,
            text: String::new(),
            words,
            recording_clip: None,
        };
        let input = vec![
            caption("segment-0", vec![word("so", 0.0, 0.2)]),
            caption("segment-1", vec![word("done", 9.0, 9.4)]),
        ];
        let groups: Vec<_> = input.iter().map(|segment| segment.words.clone()).collect();
        let mut grown = groups[0].clone();
        grown.extend(
            (1..14).map(|index| word("word", index as f32 * 0.4, index as f32 * 0.4 + 0.3)),
        );
        grown.extend_from_slice(&groups[1]);
        let offsets = [TranscriptionAudioOffset {
            concatenated_start: 0.0,
            source_start: 0.0,
            length: 60.0,
        }];
        let (refined, origins) =
            keep_caption_identities(&input, regroup(&groups, grown), "en", &offsets);
        assert_eq!(
            origins
                .iter()
                .flatten()
                .filter(|r| r.source.is_empty())
                .count(),
            13
        );
        for (chunk, index, word) in indexed_words(&refined) {
            assert_eq!(origins[chunk][index].source.is_empty(), word.text == "word");
        }
        let ids: Vec<&str> = refined.iter().map(|segment| segment.id.as_str()).collect();
        assert!(ids.len() > 2, "{ids:?}");
        assert_eq!(ids[0], "segment-0");
        assert_eq!(ids[1], "segment-0-1");
        assert_eq!(*ids.last().unwrap(), "segment-1");
    }

    #[test]
    fn refining_split_captions_again_mints_no_duplicate_ids() {
        let caption = |id: &str, words: Vec<CaptionWord>| CaptionSegment {
            id: id.to_string(),
            start: words[0].start,
            end: words[words.len() - 1].end,
            text: String::new(),
            words,
            recording_clip: None,
        };
        let input = vec![
            caption("segment-0", vec![word("so", 0.0, 0.2)]),
            caption("segment-0-1", vec![word("then", 6.0, 6.2)]),
        ];
        let grown: Vec<CaptionWord> = (0..14)
            .map(|index| word("word", index as f32 * 0.4, index as f32 * 0.4 + 0.3))
            .collect();
        let offsets = [TranscriptionAudioOffset {
            concatenated_start: 0.0,
            source_start: 0.0,
            length: 60.0,
        }];
        let (refined, _) = keep_caption_identities(
            &input,
            RefinedGroups::new(vec![grown, vec![word("then", 6.0, 6.2)]]),
            "en",
            &offsets,
        );
        let mut ids: Vec<&str> = refined.iter().map(|segment| segment.id.as_str()).collect();
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count, "{ids:?}");
    }

    #[test]
    fn recovered_words_join_the_group_before_them() {
        let groups = vec![
            vec![word("so", 0.0, 0.2), word("I", 0.3, 0.4)],
            vec![word("think", 2.0, 2.4)],
        ];
        let words = vec![
            word("so", 0.0, 0.2),
            word("um", 0.2, 0.3),
            word("I", 0.3, 0.4),
            word("uh", 1.0, 1.3),
            word("think", 2.0, 2.4),
        ];
        let regrouped = regroup(&groups, words).words;
        let texts: Vec<Vec<&str>> = regrouped
            .iter()
            .map(|group| group.iter().map(|word| word.text.as_str()).collect())
            .collect();
        assert_eq!(texts, vec![vec!["so", "um", "I", "uh"], vec!["think"]]);
    }

    #[test]
    fn retimes_follow_input_words_past_recovered_ones() {
        let segment = |words: Vec<CaptionWord>| CaptionSegment {
            id: "segment-0".to_string(),
            start: words.first().map_or(0.0, |word| word.start),
            end: words.last().map_or(0.0, |word| word.end),
            text: String::new(),
            words,
            recording_clip: None,
        };
        let input = vec![segment(vec![word("the", 1.0, 1.4), word("the", 1.4, 1.9)])];
        let refined = vec![segment(vec![
            word("uh", 0.5, 0.8),
            word("the", 1.02, 1.2),
            word("the", 1.45, 1.6),
        ])];
        let retimed = match_retimes(&input, &refined, &infer_origins(&input, &refined));
        assert_eq!(retimed[&word_key(&input[0].words[0])], (1.02, 1.2));
        assert_eq!(retimed[&word_key(&input[0].words[1])], (1.45, 1.6));
    }
}
