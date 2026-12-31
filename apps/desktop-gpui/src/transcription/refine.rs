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
    restore_source_timestamps, with_transcription_audio,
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

type RecoveredWords = HashSet<(usize, usize)>;

#[derive(Debug, Clone)]
pub struct RefinedCaptions {
    input_signature: u64,
    recovered: RecoveredWords,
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
        Self::with_recovery(input, segments, RecoveredWords::new())
    }

    fn with_recovery(
        input: &[CaptionSegment],
        segments: Vec<CaptionSegment>,
        recovered: RecoveredWords,
    ) -> Self {
        let retimed = match_retimes(input, &segments, &recovered);
        let (refined_starts, refined_ends) = refined_boundaries(input, &retimed);
        Self {
            input_signature: words_signature(input),
            recovered,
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

/// Pairs each input word with the refined word that has its text, in order.
/// Refinement only inserts words, so an input word missing from the output
/// is skipped without moving on.
fn match_retimes(
    input: &[CaptionSegment],
    refined: &[CaptionSegment],
    recovered: &RecoveredWords,
) -> HashMap<WordKey, (f32, f32)> {
    let refined: Vec<_> = indexed_words(refined)
        .filter_map(|(chunk, index, word)| (!recovered.contains(&(chunk, index))).then_some(word))
        .collect();
    let mut retimed = HashMap::new();
    let mut next = 0;
    for word in input.iter().flat_map(|segment| &segment.words) {
        let Some(offset) = refined[next..]
            .iter()
            .position(|candidate| candidate.text == word.text)
        else {
            continue;
        };
        let found = refined[next + offset];
        retimed.insert(word_key(word), (found.start, found.end));
        next += offset + 1;
    }
    retimed
}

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

fn follow_caption_corrections(
    timeline: &mut cap_project::TimelineConfiguration,
    before: &[CaptionSegment],
    after: &[CaptionSegment],
    recovered: &RecoveredWords,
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
        let words: Vec<_> = indexed_words(chunks)
            .filter(|(chunk, index, _)| !recovered.contains(&(start + chunk, *index)))
            .collect();
        if words.len() < original.words.len() {
            continue;
        }
        // Recovered speech can repeat a nearby word and push the last word into a new chunk.
        let mut next = 0usize;
        let mut positions = vec![vec![0..0; original.words.len()]; count];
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
            positions[chunk][old] = index..index + 1;
            next = chosen + 1;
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
        if let Some(timeline) = edited {
            follow_caption_corrections(
                timeline,
                &captions.segments,
                &refined.segments,
                &refined.recovered,
            );
        }
        captions.segments = refined.segments.clone();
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

#[derive(Default)]
pub(super) struct RefinedGroups {
    pub(super) words: Vec<Vec<CaptionWord>>,
    inserted: HashMap<usize, Vec<bool>>,
}

impl RefinedGroups {
    pub(super) fn new(words: Vec<Vec<CaptionWord>>) -> Self {
        Self {
            words,
            ..Default::default()
        }
    }

    pub(super) fn prepare(&mut self, split_stutters: bool) {
        for (index, group) in self.words.iter_mut().enumerate() {
            if let Some(flags) = self.inserted.get_mut(&index) {
                *flags = group
                    .iter()
                    .zip(flags.iter())
                    .filter(|(word, _)| !word.text.trim().is_empty())
                    .enumerate()
                    .filter(|(i, (word, _))| {
                        *i == 0
                            || !cap_project::caption_words::caption_token_attaches_to_previous(
                                &word.text,
                            )
                    })
                    .map(|(_, (_, &added))| added)
                    .collect();
            }
            let words = cap_project::normalize_caption_words(std::mem::take(group));
            *group = if !split_stutters {
                words
            } else if let Some(flags) = self.inserted.get_mut(&index) {
                super::verbatim::split_stutters_with(words, |start, count| {
                    let recovered = flags[start];
                    flags.splice(start..=start, std::iter::repeat_n(recovered, count));
                })
            } else {
                super::verbatim::split_stutters(words)
            };
        }
    }

    fn spell(&mut self, corrector: &cap_meetings::dictionary::Corrector) {
        if corrector.is_empty() {
            return;
        }
        for (&index, flags) in &mut self.inserted {
            let texts: Vec<_> = self.words[index].iter().map(|w| w.text.as_str()).collect();
            for fix in corrector.fixes(&texts).into_iter().rev() {
                if fix.len != fix.words.len() {
                    let run = fix.start..fix.start + fix.len;
                    let recovered = flags[run.clone()].iter().all(|&flag| flag);
                    flags.splice(run, std::iter::repeat_n(recovered, fix.words.len()));
                }
            }
        }
        super::spell_caption_groups(corrector, &mut self.words);
    }
}

/// Puts words back into the groups they came from; a recovered word joins
/// the group of the word before it.
fn regroup(groups: &[Vec<CaptionWord>], words: Vec<CaptionWord>) -> RefinedGroups {
    let originals: Vec<(usize, &CaptionWord)> = groups
        .iter()
        .enumerate()
        .flat_map(|(group, words)| words.iter().map(move |word| (group, word)))
        .collect();
    let mut regrouped = RefinedGroups::new(vec![Vec::new(); groups.len().max(1)]);
    let mut next = 0;
    let mut group = 0;
    for word in words {
        if let Some(&(original_group, original)) = originals.get(next)
            && same_word(original, &word)
        {
            group = original_group;
            next += 1;
            if let Some(flags) = regrouped.inserted.get_mut(&group) {
                flags.push(false);
            }
        } else {
            regrouped
                .inserted
                .entry(group)
                .or_insert_with(|| vec![false; regrouped.words[group].len()])
                .push(true);
        }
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
        .map(|(segments, recovered)| RefinedCaptions::with_recovery(input, segments, recovered)))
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
) -> (Vec<CaptionSegment>, RecoveredWords) {
    let mut used: HashSet<String> = input.iter().map(|segment| segment.id.clone()).collect();
    let mut recovered = RecoveredWords::new();
    let mut words = groups.words.into_iter().enumerate();
    let mut refined = Vec::with_capacity(input.len());
    for segment in input {
        if segment.words.is_empty() {
            refined.push(segment.clone());
            continue;
        }
        let Some((index, group)) = words.next() else {
            break;
        };
        let first = refined.len();
        for (chunk, part) in caption_segments_from_groups(vec![group], language)
            .into_iter()
            .enumerate()
        {
            if let Some(mut restored) = restore_source_timestamps(vec![part], offsets).pop() {
                restored.id = if chunk == 0 {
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
            }
        }
        if let Some(inserted) = groups.inserted.get(&index) {
            let chunks = &refined[first..];
            // Restoring source times can drop words that fall outside the extracted audio.
            if chunks.iter().map(|chunk| chunk.words.len()).sum::<usize>() == inserted.len() {
                recovered.extend(indexed_words(chunks).zip(inserted).filter_map(
                    |((chunk, index, _), &added)| added.then_some((first + chunk, index)),
                ));
            }
        }
    }
    (refined, recovered)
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

    fn corrected_echoes(before: Vec<CaptionWord>, after: Vec<CaptionWord>) -> String {
        corrected_echoes_with_recovery(before, after, RecoveredWords::new())
    }

    fn corrected_echoes_with_recovery(
        before: Vec<CaptionWord>,
        after: Vec<CaptionWord>,
        recovered: RecoveredWords,
    ) -> String {
        let mut timeline: cap_project::TimelineConfiguration =
            serde_json::from_value(serde_json::json!({
                "segments": [{"start":0., "end":5., "timescale":1.}],
                "zoomSegments": []
            }))
            .unwrap();
        let original = CaptionSegment {
            id: "spoken".into(),
            start: before[0].start,
            end: before.last().unwrap().end,
            text: "echo echo".into(),
            words: before,
            recording_clip: None,
        };
        let before = [original.clone()];
        timeline.caption_segments =
            cap_project::derive_caption_track_segments(&before, &timeline, &[5.]);
        timeline.caption_segments[0].text = "First Second".into();
        timeline.save_caption_piece_text(0, &original, &[5.]);
        let after = [CaptionSegment {
            start: after[0].start,
            end: after.last().unwrap().end,
            text: "echo echo echo".into(),
            words: after,
            ..original
        }];
        follow_caption_corrections(&mut timeline, &before, &after, &recovered);
        let tracks = cap_project::derive_caption_track_segments(&after, &timeline, &[5.]);
        tracks[0].text.clone()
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
        let (after, recovered) = keep_caption_identities(&input, groups, "en", &offsets);
        assert_eq!(recovered, RecoveredWords::from([(0, 1)]));
        let refined = RefinedCaptions::with_recovery(&input, after, recovered);
        assert_eq!(refined.retime_of(&before[1]), Some((2.3, 2.4)));
        assert_eq!(
            corrected_echoes_with_recovery(
                before,
                refined.segments[0].words.clone(),
                refined.recovered
            ),
            "First echo Second"
        );
    }

    fn refined_echoes(before: &[CaptionWord], groups: RefinedGroups) -> RefinedCaptions {
        let input = [CaptionSegment {
            id: "spoken".into(),
            start: 1.,
            end: 3.125,
            text: "echo echo".into(),
            words: before.to_vec(),
            recording_clip: None,
        }];
        let offsets = [TranscriptionAudioOffset {
            concatenated_start: 0.,
            source_start: 0.,
            length: 5.,
        }];
        let (after, recovered) = keep_caption_identities(&input, groups, "en", &offsets);
        RefinedCaptions::with_recovery(&input, after, recovered)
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
        let refined = refined_echoes(&before, groups);
        assert_eq!(refined.segments[0].text, "echo echo echo echo don’t");
        assert_eq!(
            refined.recovered,
            RecoveredWords::from([(0, 0), (0, 1), (0, 4)])
        );
        for original in &before {
            assert_eq!(
                refined.retime_of(original),
                Some((original.start, original.end))
            );
        }
        assert_eq!(
            corrected_echoes_with_recovery(
                before,
                refined.segments[0].words.clone(),
                refined.recovered
            ),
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
        let refined = refined_echoes(&before, groups);
        assert_eq!(
            corrected_echoes_with_recovery(
                before,
                refined.segments[0].words.clone(),
                refined.recovered
            ),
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
        assert_eq!(groups.inserted[&0], [true, true, false]);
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
        let (refined, recovered) =
            keep_caption_identities(&input, regroup(&groups, grown), "en", &offsets);
        assert_eq!(recovered.len(), 13);
        for (chunk, index, word) in indexed_words(&refined) {
            assert_eq!(recovered.contains(&(chunk, index)), word.text == "word");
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
            RefinedGroups {
                words: vec![grown, vec![word("then", 6.0, 6.2)]],
                ..Default::default()
            },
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
        let retimed = match_retimes(&input, &refined, &RecoveredWords::new());
        assert_eq!(retimed[&word_key(&input[0].words[0])], (1.02, 1.2));
        assert_eq!(retimed[&word_key(&input[0].words[1])], (1.45, 1.6));
    }
}
