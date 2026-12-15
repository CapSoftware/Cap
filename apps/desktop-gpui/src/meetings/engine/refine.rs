use std::collections::{HashMap, HashSet};

use cap_meetings::transcript::{LogLine, Source, Transcript, Utterance, Word};

use super::timeline;

mod phrases;

const MAX_LISTENS: usize = 8;
// Nano subsamples 10 ms mel frames three times by two. Anchor a local
// reread to the same encoder frame despite small shifts in word timing.
const NANO_FRAME_MS: u64 = 80;

#[derive(Default)]
pub(super) struct Review {
    lines: HashMap<String, (Utterance, Vec<Word>)>,
    words: usize,
    submitted: Vec<(Source, u64, u64)>,
}

#[derive(Clone, Debug)]
pub struct Correction {
    before: Utterance,
    replacements: Vec<(usize, String)>,
    split: Option<Box<phrases::Split>>,
}

impl Correction {
    pub fn apply(self, transcript: &Transcript) -> Option<LogLine> {
        let mut line = transcript.get(&self.before.id)?.clone();
        if !line.is_final
            || transcript.is_left_out(line.source, line.speaker.as_deref(), line.speaker_id)
            || line.source != self.before.source
            || line.start_ms != self.before.start_ms
            || line.end_ms != self.before.end_ms
            || line.words != self.before.words
            || line.text != self.before.text
            || line.text != text(&line.words)
        {
            return None;
        }
        for (index, spelling) in self.replacements {
            let word = &mut line.words[index].text;
            if !still_supported(transcript, &line.id, &spelling)
                || transcript.names().is_some_and(|names| {
                    names
                        .renames()
                        .values()
                        .flat_map(|n| n.split_whitespace())
                        .any(|n| {
                            n.eq_ignore_ascii_case(core(word)) || n.eq_ignore_ascii_case(&spelling)
                        })
                })
            {
                return None;
            }
            *word = word.replacen(core(word), &spelling, 1);
        }
        if let Some(split) = self.split {
            split.apply(transcript, &mut line)?;
        }
        line.text = text(&line.words);
        Some(LogLine::Upsert { utterance: line })
    }
}

fn still_supported(transcript: &Transcript, target: &str, spelling: &str) -> bool {
    let mut first = u64::MAX;
    let mut last = 0;
    for u in transcript.utterances() {
        if u.id == target
            || !u.is_final
            || transcript.is_left_out(u.source, u.speaker.as_deref(), u.speaker_id)
        {
            continue;
        }
        for (i, word) in u.words.iter().enumerate() {
            if name(&u.words, i).is_some_and(|n| n.eq_ignore_ascii_case(spelling))
                && u.text == text(&u.words)
            {
                first = first.min(word.start_ms);
                last = last.max(word.start_ms);
                if last.saturating_sub(first) >= 5_000 {
                    return true;
                }
            }
        }
    }
    false
}

fn text(words: &[Word]) -> String {
    words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn core(word: &str) -> &str {
    word.trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '"' | '“' | '”'))
}

fn name(words: &[Word], i: usize) -> Option<&str> {
    let term = core(&words[i].text);
    (i > 0
        && !words[i - 1].text.ends_with(['.', '?', '!', ':'])
        && (3..=32).contains(&term.len())
        && term.as_bytes()[0].is_ascii_uppercase()
        && term.bytes().all(|b| b.is_ascii_alphabetic()))
    .then_some(term)
}

fn related(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len().abs_diff(b.len()) <= 2 && (a[..2] == b[..2] || (a[0] == b[0] && a.last() == b.last()))
}

fn similar_ending(a: &str, b: &str) -> bool {
    let ending = |name: &str| {
        name.bytes()
            .rev()
            .filter(|c| !b"aeiou".contains(c))
            .take(2)
            .collect::<Vec<_>>()
    };
    let left = ending(a);
    left.len() == 2 && left == ending(b)
}

fn anchored(words: &[Word], i: usize, other: &[Word], j: usize) -> bool {
    let matches = |offset| {
        let Some(a) = i.checked_add_signed(offset).and_then(|k| words.get(k)) else {
            return false;
        };
        let Some(b) = j.checked_add_signed(offset).and_then(|k| other.get(k)) else {
            return false;
        };
        let key = core(&a.text);
        !key.is_empty()
            && key.eq_ignore_ascii_case(core(&b.text))
            && a.start_ms.abs_diff(b.start_ms) <= 400
    };
    (matches(-1) && (matches(-2) || matches(1) || (i + 1 == words.len() && matches(-3))))
        || (matches(1) && matches(2))
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Priority {
    keyword: bool,
    occurrences: usize,
}

fn candidates(key: &str) -> [(u8, u8); 2] {
    let bytes = key.as_bytes();
    [(bytes[0], bytes[1]), (bytes[0], bytes[bytes.len() - 1])]
}

fn priority(key: &str, term: &str, registered: bool, occurrences: usize) -> Option<Priority> {
    if !related(key, term) {
        return None;
    }
    let keyword = registered && key[..2] == term[..2];
    let similar = key.len().min(term.len()) <= 3
        || key.as_bytes()[2..]
            .iter()
            .any(|c| term.as_bytes()[2..].contains(c));
    (keyword || similar).then_some(Priority {
        keyword,
        occurrences,
    })
}

struct Occurrences<'a> {
    spelling: &'a str,
    first: u64,
    last: u64,
    count: usize,
}

impl Review {
    pub(super) fn submitted(&mut self, source: Source, start: u64, samples: u64) {
        if self.submitted.len() < 20_000 {
            self.submitted
                .push((source, start, start.saturating_add(samples)));
        }
    }

    pub(super) fn observe(&mut self, line: &Utterance, alternate: &[Word]) {
        if let Some((old, previous)) = self.lines.remove(&line.id) {
            self.words -= old.words.len() + previous.len();
        }
        let alternate = if (0..line.words.len()).any(|i| name(&line.words, i).is_some()) {
            alternate
        } else {
            &[]
        };
        if !line.is_final
            || line.words.is_empty()
            || self
                .words
                .saturating_add(line.words.len() + alternate.len())
                > 50_000
        {
            return;
        }
        self.words += line.words.len() + alternate.len();
        self.lines
            .insert(line.id.clone(), (line.clone(), alternate.to_vec()));
    }

    pub(super) fn plan(self, vocabulary: &[String], nano: bool, cloud: bool) -> Plan {
        let mut submitted = self.submitted;
        submitted.sort_unstable();
        let mut lines: Vec<_> = self.lines.into_values().collect();
        lines.sort_by(|(a, _), (b, _)| (a.start_ms, &a.id).cmp(&(b.start_ms, &b.id)));
        let mut terms: HashMap<String, Occurrences<'_>> = HashMap::new();
        let protected: HashSet<_> = vocabulary
            .iter()
            .flat_map(|s| s.split_whitespace())
            .map(str::to_ascii_lowercase)
            .collect();
        for (line, _) in &lines {
            for (i, word) in line.words.iter().enumerate() {
                if let Some(term) = name(&line.words, i) {
                    let found = terms
                        .entry(term.to_ascii_lowercase())
                        .or_insert(Occurrences {
                            spelling: term,
                            first: word.start_ms,
                            last: word.start_ms,
                            count: 0,
                        });
                    found.first = found.first.min(word.start_ms);
                    found.last = found.last.max(word.start_ms);
                    found.count += 1;
                }
            }
        }
        let mut known: HashMap<_, _> = terms
            .iter()
            .filter(|(_, v)| v.last.saturating_sub(v.first) >= 5000)
            .map(|(k, v)| (k.as_str(), v.spelling))
            .collect();
        for term in vocabulary {
            if let Some(v) = known.get_mut(term.to_ascii_lowercase().as_str()) {
                *v = term;
            }
        }
        let mut by_letters = HashMap::new();
        for &term in known.keys() {
            let entry = (term, protected.contains(term), terms[term].count);
            for letters in candidates(term) {
                by_letters
                    .entry(letters)
                    .or_insert_with(Vec::new)
                    .push(entry);
            }
        }
        let phrase = if nano {
            phrases::plan(&lines, &protected)
        } else {
            None
        };
        let limit = MAX_LISTENS - if phrase.is_some() { 2 } else { 0 };
        let mut plan = Plan {
            phrase,
            ..Plan::default()
        };
        for (line, alt) in &lines {
            let mut replacements = Vec::new();
            let mut queued = false;
            for (i, word) in line.words.iter().enumerate() {
                let Some(original) = name(&line.words, i) else {
                    continue;
                };
                let key = original.to_ascii_lowercase();
                if protected.contains(&key) || terms[&key].count != 1 {
                    continue;
                }
                let candidate = |other: &Word| {
                    let term = core(&other.text).to_ascii_lowercase();
                    let spelling = *known.get(term.as_str())?;
                    (related(&key, &term)
                        || (terms[&term].count >= 4 && similar_ending(&key, &term)))
                    .then_some(spelling)
                };
                if let Some(w) = aligned(&line.words, i, alt)
                    && let Some(spelling) = candidate(w)
                {
                    replacements.push((i, spelling.to_owned()));
                } else if nano || cloud {
                    let Some(priority) = candidates(&key)
                        .into_iter()
                        .filter_map(|letters| by_letters.get(&letters))
                        .flatten()
                        .filter_map(|&(term, keyword, count)| priority(&key, term, keyword, count))
                        .max()
                    else {
                        continue;
                    };
                    let position = plan.windows.partition_point(|w| w.priority >= priority);
                    if position >= limit {
                        continue;
                    }
                    let start_ms = word.start_ms.saturating_sub(7_000);
                    let end_ms = word.start_ms.saturating_add(3_000);
                    let hosted = cloud
                        && priority.keyword
                        && covered(&submitted, line.source, start_ms, end_ms);
                    let audio = if hosted {
                        Audio::new(start_ms, end_ms)
                    } else if nano {
                        let at = word.start_ms / NANO_FRAME_MS * NANO_FRAME_MS;
                        Audio::new(at.saturating_sub(7_000), at.saturating_add(3_000))
                    } else {
                        continue;
                    };
                    plan.windows.insert(
                        position,
                        Window {
                            priority,
                            cloud: hosted,
                            line: plan.lines.len(),
                            index: i,
                            audio,
                        },
                    );
                    plan.windows.truncate(limit);
                    queued = true;
                }
            }
            if !replacements.is_empty() || queued {
                plan.lines.push(Correction {
                    before: line.clone(),
                    replacements,
                    split: None,
                });
            }
        }
        if !plan.windows.is_empty() {
            plan.known = known
                .into_iter()
                .map(|(key, term)| (key.to_owned(), term.to_owned()))
                .collect();
        }
        plan
    }
}

fn aligned<'a>(words: &[Word], i: usize, other: &'a [Word]) -> Option<&'a Word> {
    let mut hits = other.iter().enumerate().filter(|(j, w)| {
        words[i].start_ms.abs_diff(w.start_ms) <= 300
            && name(other, *j).is_some()
            && anchored(words, i, other, *j)
    });
    let (_, word) = hits.next()?;
    hits.next().is_none().then_some(word)
}

fn covered(ranges: &[(Source, u64, u64)], source: Source, start_ms: u64, end_ms: u64) -> bool {
    let mut next = timeline::ms_to_samples(start_ms);
    let end = timeline::ms_to_samples(end_ms);
    for &(track, a, b) in ranges {
        if track == source && a <= next {
            next = next.max(b);
            if next >= end {
                return true;
            }
        }
    }
    false
}

struct Window {
    priority: Priority,
    cloud: bool,
    line: usize,
    index: usize,
    audio: Audio,
}

struct Audio {
    start_ms: u64,
    end_ms: u64,
    samples: Vec<f32>,
}

impl Audio {
    fn new(start_ms: u64, end_ms: u64) -> Self {
        Self {
            start_ms,
            end_ms,
            samples: Vec::new(),
        }
    }

    fn capture(&mut self, start: u64, audio: &[f32]) {
        let next = timeline::ms_to_samples(self.start_ms) + self.samples.len() as u64;
        let end = timeline::ms_to_samples(self.end_ms).min(start + audio.len() as u64);
        if start <= next && next < end {
            self.samples
                .extend_from_slice(&audio[(next - start) as usize..(end - start) as usize]);
        }
    }

    fn ready(&self) -> bool {
        self.samples.len() as u64 == timeline::ms_to_samples(self.end_ms - self.start_ms)
    }
}

#[derive(Default)]
pub(super) struct Plan {
    lines: Vec<Correction>,
    windows: Vec<Window>,
    known: HashMap<String, String>,
    phrase: Option<phrases::Check>,
}

impl Plan {
    pub(super) fn audio_ranges(&self) -> Vec<(Source, u64, u64)> {
        let mut ranges = Vec::new();
        for window in &self.windows {
            ranges.push((
                self.lines[window.line].before.source,
                timeline::ms_to_samples(window.audio.start_ms),
                timeline::ms_to_samples(window.audio.end_ms),
            ));
        }
        if let Some(check) = &self.phrase {
            check.ranges(&mut ranges);
        }
        ranges.sort_unstable();
        ranges.dedup();
        ranges
    }

    pub(super) fn wants_audio(&self) -> bool {
        !self.windows.is_empty() || self.phrase.is_some()
    }

    // TrackReader only reads forward. Save the few short windows during the
    // coverage sweep so a late correction never decodes the whole file again.
    pub(super) fn capture(&mut self, source: Source, start: u64, audio: &[f32]) {
        for window in &mut self.windows {
            if self.lines[window.line].before.source != source {
                continue;
            }
            window.audio.capture(start, audio);
        }
        if let Some(check) = &mut self.phrase {
            check.capture(source, start, audio);
        }
    }

    pub(super) fn finish(
        mut self,
        mut listen: impl FnMut(u64, &[f32], bool) -> Option<Vec<Word>>,
    ) -> Vec<Correction> {
        for window in self.windows {
            let change = &mut self.lines[window.line];
            let words = &change.before.words;
            if !window.audio.ready() {
                continue;
            }
            let Some(other) = listen(window.audio.start_ms, &window.audio.samples, window.cloud)
            else {
                continue;
            };
            let Some(word) = aligned(words, window.index, &other) else {
                continue;
            };
            let original = core(&words[window.index].text).to_ascii_lowercase();
            let term = core(&word.text).to_ascii_lowercase();
            if let Some(spelling) = self.known.get(&term)
                && related(&original, &term)
            {
                change.replacements.push((window.index, spelling.clone()));
            }
        }
        self.lines.retain(|line| !line.replacements.is_empty());
        if let Some(check) = self.phrase
            && let Some(change) = check.confirm(|start, audio| listen(start, audio, false))
            && !self
                .lines
                .iter()
                .any(|line| line.before.id == change.before.id)
        {
            self.lines.push(change);
        }
        self.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start_ms: u64, text: &str) -> Utterance {
        let words: Vec<_> = text
            .split_whitespace()
            .enumerate()
            .map(|(i, token)| {
                let start_ms = start_ms + i as u64 * 350;
                Word {
                    text: token.into(),
                    start_ms,
                    end_ms: start_ms + 300,
                }
            })
            .collect();
        Utterance {
            id: start_ms.to_string(),
            start_ms,
            end_ms: words.last().map_or(start_ms, |w| w.end_ms),
            words,
            text: text.into(),
            is_final: true,
            ..Default::default()
        }
    }

    fn example(original: &str, alternate: &str) -> (Review, Utterance) {
        let mut review = Review::default();
        for at in [0, 10_000, 20_000, 30_000] {
            review.observe(&line(at, "we discussed Acme last week"), &[]);
        }
        let before = line(40_000, original);
        review.observe(&before, &line(40_000, alternate).words);
        (review, before)
    }

    #[test]
    fn cloud_review_needs_a_known_dictionary_term_and_no_gap_in_prior_uploads() {
        for (gap, spelling, allowed) in [(0, "Acme", true), (1, "Acme", false), (0, "Alfa", false)]
        {
            let (mut review, _) = example("we chose Acma today", "");
            let start = timeline::ms_to_samples(33_700);
            review.submitted(Source::System, start, 160_000);
            review.submitted(Source::Mic, start + 64_000 + gap, 96_000);
            review.submitted(Source::Mic, start, 64_000);
            let plan = review.plan(&[spelling.into()], false, true);
            assert_eq!(plan.windows.len(), usize::from(allowed));
            assert!(plan.windows.iter().all(|window| window.cloud));
        }
    }

    #[test]
    fn unreviewable_names_do_not_displace_a_later_dictionary_correction() {
        for nano in [false, true] {
            let mut review = Review::default();
            for at in [0, 10_000] {
                review.observe(&line(at, "we chose Atlas and Cedar today"), &[]);
            }
            for (i, word) in [
                "Atles", "Atlaz", "Atla", "Atlass", "Atlax", "Atlaso", "Atlis", "Atlos", "Atlus",
            ]
            .iter()
            .enumerate()
            {
                review.observe(
                    &line(20_000 + i as u64 * 5_000, &format!("we chose {word} today")),
                    &[],
                );
            }
            let late = line(80_000, "we chose Ceder today");
            review.observe(&late, &[]);
            review.submitted(Source::Mic, timeline::ms_to_samples(73_700), 160_000);
            let plan = review.plan(&["Cedar".into()], nano, true);
            assert_eq!(plan.windows.len(), if nano { MAX_LISTENS } else { 1 });
            let first = &plan.windows[0];
            assert!(first.cloud);
            assert_eq!(plan.lines[first.line].before.id, late.id);
            assert_eq!(plan.windows.iter().filter(|w| w.cloud).count(), 1);
        }
    }

    #[test]
    fn frequent_names_outrank_weak_prefix_matches_and_keep_the_same_audio() {
        for shift in [0, 5, 15] {
            let mut review = Review::default();
            for at in [0, 10_000] {
                review.observe(&line(at, "we chose Atlas and Cedar today"), &[]);
            }
            review.observe(&line(20_000, "we chose Cedar today"), &[]);
            review.observe(&line(30_000, "we chose Atles today"), &[]);
            review.observe(&line(35_000, "we chose Atone today"), &[]);
            let late = line(40_000 + shift, "we chose Ceder today");
            review.observe(&late, &[]);
            let plan = review.plan(&[], true, false);
            assert_eq!(plan.windows.len(), 2);
            let first = &plan.windows[0];
            assert_eq!(plan.lines[first.line].before.id, late.id);
            assert_eq!(first.audio.start_ms, 33_640);
        }
    }

    #[test]
    fn matching_cloud_and_local_context_preserves_punctuation_times_and_voice_edits() {
        let (review, mut before) = example("we chose Acma, today", "we chose Acme today");
        let mut changes = review.plan(&[], false, false).finish(|_, _, _| panic!());
        assert_eq!(changes.len(), 1);
        let mut current = Transcript::default();
        current.upsert(line(0, "we chose Acme today"));
        current.upsert(line(10_000, "we chose Acme today"));
        before.speaker_id = Some(17);
        current.upsert(before.clone());
        current.apply(changes.pop().unwrap().apply(&current).unwrap());
        before.words[2].text = "Acme,".into();
        before.text = "we chose Acme, today".into();
        assert_eq!(current.get(&before.id), Some(&before));
    }

    #[test]
    fn removed_echoes_and_excluded_speakers_cannot_support_a_correction() {
        use cap_meetings::transcript::Voice;
        let (review, before) = example("we chose Acma today", "we chose Acme today");
        let change = review
            .plan(&[], false, false)
            .finish(|_, _, _| panic!())
            .pop()
            .unwrap();
        let mut current = Transcript::default();
        current.upsert(before.clone());
        current.upsert(line(0, "we use Acme now"));
        let mut second = line(10_000, "we use Acme now");
        second.source = Source::System;
        current.upsert(second.clone());
        assert!(change.clone().apply(&current).is_some());
        current.choose_voice(Voice::Source(Source::System), Some(true));
        assert!(change.clone().apply(&current).is_none());
        current.choose_voice(Voice::Source(Source::System), None);
        current.remove(std::slice::from_ref(&second.id));
        assert!(change.clone().apply(&current).is_none());
        current.upsert(second);
        current.apply(LogLine::Delete {
            ids: vec![before.id],
        });
        assert!(change.apply(&current).is_none());
    }

    #[test]
    fn an_uncertain_final_name_needs_two_anchors_even_when_the_neighbour_also_changed() {
        let original = line(0, "move from Atlas to Acma.");
        let alternate = line(0, "move from Atla to Acme.");
        assert!(aligned(&original.words, 4, &alternate.words).is_some());
        let alternate = line(0, "move the task to Acme.");
        assert!(aligned(&original.words, 4, &alternate.words).is_none());
    }

    #[test]
    fn a_local_recheck_requires_continuous_audio_on_the_right_track() {
        for missing in [false, true] {
            let (review, before) = example("we chose Acma today", "");
            let mut plan = review.plan(&[], true, false);
            let start = timeline::ms_to_samples(33_640);
            plan.capture(Source::System, start, &vec![1.; 160_000]);
            plan.capture(Source::Mic, start, &vec![0.2; 64_000]);
            plan.capture(
                Source::Mic,
                start + 64_000 + u64::from(missing),
                &vec![0.3; 96_000],
            );
            let changes = plan.finish(|base, samples, cloud| {
                assert!(!cloud);
                assert_eq!(base, 33_640);
                assert_eq!(samples[0], 0.2);
                assert_eq!(samples[64_000], 0.3);
                assert_eq!(samples.len(), 160_000);
                Some(line(before.start_ms, "we chose Acme today").words)
            });
            assert_eq!(changes.len(), usize::from(!missing));
        }
    }

    #[test]
    fn corrections_do_not_overwrite_edits_or_revive_removed_words() {
        let (review, mut before) = example("we chose Acma today", "we chose Acme today");
        let change = review
            .plan(&[], false, false)
            .finish(|_, _, _| panic!())
            .pop()
            .unwrap();
        let mut current = Transcript::default();
        assert!(change.clone().apply(&current).is_none());
        before.text = "we chose someone else".into();
        current.upsert(before.clone());
        assert!(change.clone().apply(&current).is_none());
        before.text = text(&before.words);
        before.words[2].start_ms += 1;
        current.upsert(before);
        assert!(change.apply(&current).is_none());
    }

    #[test]
    fn a_repeated_name_does_not_override_weak_evidence_or_an_explicit_spelling() {
        for (original, alt) in [
            ("we chose Acma today", "we chose Acma today"),
            ("we chose Acma today", "they saw Acme yesterday"),
            ("we chose acma today", "we chose Acme today"),
            ("we chose 300 today", "we chose Acme today"),
            ("Acma was chosen", "Acme was chosen"),
            ("we chose Eve today", "we chose Acme today"),
        ] {
            let (review, _) = example(original, alt);
            assert!(
                review
                    .plan(&[], false, false)
                    .finish(|_, _, _| panic!())
                    .is_empty()
            );
        }
        let (review, _) = example("we chose Acma today", "we chose Acme today");
        let plan = review.plan(&["Acma Corp".into()], true, false);
        assert!(plan.windows.is_empty());
        assert!(plan.finish(|_, _, _| panic!()).is_empty());
    }

    #[test]
    fn time_disagreement_and_simultaneous_echoes_do_not_count_as_evidence() {
        let (mut review, before) = example("we chose Acma today", "");
        review.observe(&before, &line(41_000, "we chose Acme today").words);
        assert!(
            review
                .plan(&[], false, false)
                .finish(|_, _, _| panic!())
                .is_empty()
        );
        let mut review = Review::default();
        for at in [1000, 1100] {
            review.observe(&line(at, "we chose Acme today"), &[]);
        }
        review.observe(&before, &line(40_000, "we chose Acme today").words);
        assert!(
            review
                .plan(&[], false, false)
                .finish(|_, _, _| panic!())
                .is_empty()
        );
    }

    fn phrase_example() -> (Review, Transcript, Vec<Word>) {
        let mut review = Review::default();
        let mut transcript = Transcript::default();
        let original = line(40_000, "we need proceeds, today");
        let mut heard = original.words.clone();
        let mut first = heard[2].clone();
        first.text = "pro".into();
        first.end_ms = 40_850;
        heard[2].text = "seats".into();
        heard[2].start_ms = first.end_ms;
        heard.insert(2, first);
        for u in [
            line(10_000, "one pro seat remains"),
            line(20_000, "three seats remain"),
            original,
        ] {
            review.observe(&u, &[]);
            transcript.upsert(u);
        }
        (review, transcript, heard)
    }

    #[test]
    fn split_requires_two_distinct_local_checks_and_current_evidence() {
        let (review, mut transcript, heard) = phrase_example();
        let mut plan = review.plan(&[], true, true);
        let mut calls = 0;
        let mut audio = vec![0.3; 16 * 45_000];
        audio[..16 * 15_000].fill(0.1);
        audio[16 * 15_000..16 * 25_000].fill(0.2);
        plan.capture(Source::Mic, 0, &audio);
        let mut changes = plan.finish(|start, samples, cloud| {
            assert!(!cloud);
            assert_eq!(start, 34_480);
            assert_eq!(samples[0], [0.1, 0.2][calls]);
            assert_eq!(samples[16 * 3_200], 0.);
            assert_eq!(samples[16 * 3_420], 0.3);
            calls += 1;
            Some(heard.clone())
        });
        assert_eq!(calls, 2);
        let change = changes.pop().unwrap();
        let Some(LogLine::Upsert { utterance }) = change.clone().apply(&transcript) else {
            panic!()
        };
        assert_eq!(utterance.text, "we need pro seats, today");
        assert_eq!(utterance.words[2].start_ms, 40_700);
        assert_eq!(utterance.words[2].end_ms, 40_850);
        assert_eq!(utterance.words[3].start_ms, 40_850);
        assert_eq!(utterance.words[3].end_ms, 41_000);
        let mut other = transcript.get("20000").unwrap().clone();
        other.words[1].start_ms += 1;
        transcript.upsert(other);
        assert!(change.apply(&transcript).is_none());
    }

    #[test]
    fn preserve_one_word_when_the_audio_or_dictionary_disagrees() {
        for protected in ["proceeds", "pro seat", "seats"] {
            let (review, _, _) = phrase_example();
            assert!(
                review
                    .plan(&[protected.into()], true, true)
                    .phrase
                    .is_none()
            );
        }
        let (review, _, _) = phrase_example();
        assert!(review.plan(&[], false, true).phrase.is_none());
        for kind in ["missing", "same word", "neighbour", "timing"] {
            let (review, transcript, mut heard) = phrase_example();
            let mut plan = review.plan(&[], true, false);
            plan.capture(Source::Mic, 0, &vec![0.2; 16 * 45_000]);
            let mut first = true;
            let changes = plan.finish(|_, _, _| {
                if first {
                    first = false;
                } else {
                    match kind {
                        "missing" => return None,
                        "same word" => return Some(transcript.get("40000").unwrap().words.clone()),
                        "neighbour" => heard[4].text = "tomorrow".into(),
                        _ => heard[3].end_ms += 101,
                    }
                }
                Some(heard.clone())
            });
            assert!(changes.is_empty());
        }
    }
}
