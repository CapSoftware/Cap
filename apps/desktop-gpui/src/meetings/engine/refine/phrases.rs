use super::{
    Audio, Correction, HashMap, HashSet, Source, Transcript, Utterance, Word, core, text, timeline,
};

const CUE_BEFORE: u64 = 1_250;
const CUE_AFTER: u64 = 1_950;
const PAUSE: u64 = 220;
const PREFIX: u64 = CUE_BEFORE + CUE_AFTER + PAUSE;

#[derive(Clone, Debug)]
pub(super) struct Split {
    index: usize,
    words: [Word; 2],
    evidence: [(String, Vec<Word>); 2],
}

impl Split {
    pub(super) fn apply(self, transcript: &Transcript, line: &mut Utterance) -> Option<()> {
        for (id, words) in &self.evidence {
            let current = transcript.get(id)?;
            if !current.is_final
                || current.source != line.source
                || transcript.is_left_out(
                    current.source,
                    current.speaker.as_deref(),
                    current.speaker_id,
                )
                || current.text != text(&current.words)
                || !current.words.windows(words.len()).any(|w| w == words)
            {
                return None;
            }
        }
        if transcript.names().is_some_and(|names| {
            names
                .renames()
                .values()
                .flat_map(|n| n.split_whitespace())
                .any(|n| {
                    self.words
                        .iter()
                        .chain([&line.words[self.index]])
                        .any(|w| n.eq_ignore_ascii_case(core(&w.text)))
                })
        }) {
            return None;
        }
        line.words.splice(self.index..=self.index, self.words);
        Some(())
    }
}

pub(super) struct Check {
    before: Utterance,
    split: Split,
    cues: [Audio; 2],
    target: Audio,
}

fn consonants(word: &str) -> Vec<u8> {
    word.bytes()
        .enumerate()
        .filter_map(|(i, c)| match c {
            b'a' | b'e' | b'i' | b'o' | b'u' => None,
            b'c' if matches!(word.as_bytes().get(i + 1), Some(b'e' | b'i' | b'y')) => Some(b's'),
            b'd' => Some(b't'),
            _ => Some(c),
        })
        .collect()
}

fn lower(word: &str) -> bool {
    (3..=24).contains(&word.len()) && word.bytes().all(|c| c.is_ascii_lowercase())
}

pub(super) fn plan(lines: &[(Utterance, Vec<Word>)], protected: &HashSet<String>) -> Option<Check> {
    let mut plurals = HashMap::new();
    let mut repeated = HashSet::new();
    for (line, _) in lines {
        for word in &line.words {
            let term = core(&word.text);
            if lower(term)
                && term.ends_with('s')
                && !protected.contains(term)
                && plurals.insert((line.source, term), (line, word)).is_some()
            {
                repeated.insert((line.source, term));
            }
        }
    }
    let mut pairs = HashMap::new();
    for (line, _) in lines {
        for words in line.words.windows(2) {
            let first = words[0].text.as_str();
            let second = core(&words[1].text);
            if !lower(first)
                || !lower(second)
                || second.len() < 4
                || second.ends_with('s')
                || protected.contains(first)
                || protected.contains(second)
                || words[1].start_ms.saturating_sub(words[0].end_ms) > 250
            {
                continue;
            }
            let plural = format!("{second}s");
            let Some(&(other, cue)) = plurals.get(&(line.source, plural.as_str())) else {
                continue;
            };
            if other.id == line.id || cue.start_ms.abs_diff(words[0].start_ms) < 5_000 {
                continue;
            }
            let key = (line.source, first, consonants(&plural));
            pairs
                .entry(key)
                .and_modify(|item| *item = None)
                .or_insert(Some((line, words, other, cue)));
        }
    }
    for (line, _) in lines {
        for (index, word) in line.words.iter().enumerate() {
            let term = core(&word.text);
            if index == 0
                || index + 1 == line.words.len()
                || !lower(term)
                || !term.ends_with('s')
                || !word.text.starts_with(term)
                || repeated.contains(&(line.source, term))
                || protected.contains(term)
                || !(300..=1_500).contains(&word.end_ms.saturating_sub(word.start_ms))
            {
                continue;
            }
            for cut in 3..=term.len().saturating_sub(4) {
                let (head, tail) = term.split_at(cut);
                let Some(&Some((phrase, pair, other, cue))) =
                    pairs.get(&(line.source, head, consonants(tail)))
                else {
                    continue;
                };
                let plural = core(&cue.text);
                let at = word.start_ms;
                let anchors = [pair[0].start_ms, cue.start_ms];
                if phrase.id == line.id
                    || other.id == line.id
                    || tail == plural
                    || tail.len().abs_diff(plural.len()) > 1
                    || anchors
                        .iter()
                        .any(|&ms| ms < CUE_BEFORE || at.saturating_sub(ms) < 5_000)
                {
                    continue;
                }
                let mut words = [word.clone(), word.clone()];
                words[0].text = head.to_owned();
                words[1].text = word.text.replacen(term, plural, 1);
                return Some(Check {
                    before: line.clone(),
                    split: Split {
                        index,
                        words,
                        evidence: [
                            (phrase.id.clone(), pair.to_vec()),
                            (other.id.clone(), vec![cue.clone()]),
                        ],
                    },
                    cues: anchors.map(|ms| Audio::new(ms - CUE_BEFORE, ms + CUE_AFTER)),
                    target: Audio::new(at.checked_sub(2_800)?, at.saturating_add(3_900)),
                });
            }
        }
    }
    None
}

impl Check {
    pub(super) fn ranges(&self, out: &mut Vec<(Source, u64, u64)>) {
        let range = |audio: &Audio| {
            (
                self.before.source,
                timeline::ms_to_samples(audio.start_ms),
                timeline::ms_to_samples(audio.end_ms),
            )
        };
        out.push(range(&self.target));
        for cue in &self.cues {
            out.push(range(cue));
        }
    }

    pub(super) fn capture(&mut self, source: Source, start: u64, audio: &[f32]) {
        if source == self.before.source {
            self.target.capture(start, audio);
            for clip in &mut self.cues {
                clip.capture(start, audio);
            }
        }
    }

    fn boundary(&self, other: &[Word]) -> Option<u64> {
        let original = &self.before.words;
        let i = self.split.index;
        let expected = [
            &original[i - 1],
            &self.split.words[0],
            &self.split.words[1],
            &original[i + 1],
        ];
        let mut hits = other.windows(4).filter(|ws| {
            expected
                .iter()
                .zip(*ws)
                .all(|(a, b)| core(&a.text).eq_ignore_ascii_case(core(&b.text)))
                && ws[0].start_ms.abs_diff(original[i - 1].start_ms) <= 100
                && ws[1].start_ms.abs_diff(original[i].start_ms) <= 100
                && ws[2].end_ms.abs_diff(original[i].end_ms) <= 100
                && ws[3].start_ms.abs_diff(original[i + 1].start_ms) <= 100
                && ws[1].end_ms.abs_diff(ws[2].start_ms) <= 100
                && ws[1].end_ms.saturating_sub(original[i].start_ms) >= 80
                && original[i].end_ms.saturating_sub(ws[1].end_ms) >= 80
        });
        let split = hits.next()?[1].end_ms;
        hits.next().is_none().then_some(split)
    }

    pub(super) fn confirm(
        mut self,
        mut listen: impl FnMut(u64, &[f32]) -> Option<Vec<Word>>,
    ) -> Option<Correction> {
        if !self.target.ready() || !self.cues.iter().all(Audio::ready) {
            return None;
        }
        let mut boundary = None;
        for cue in &self.cues {
            let mut audio = cue.samples.clone();
            audio.resize(timeline::ms_to_samples(PREFIX) as usize, 0.);
            audio.extend_from_slice(&self.target.samples);
            let other = listen(self.target.start_ms.checked_sub(PREFIX)?, &audio)?;
            let split = self.boundary(&other)?;
            if boundary.is_some_and(|old| split.abs_diff(old) > 100) {
                return None;
            }
            boundary = Some(split);
        }
        let at = boundary?;
        self.split.words[0].end_ms = at;
        self.split.words[1].start_ms = at;
        Some(Correction {
            before: self.before,
            replacements: Vec::new(),
            split: Some(Box::new(self.split)),
        })
    }
}
