use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::{LogLine, Source, Transcript, Utterance, Word, has_original_words};

const DRIFT_MS: u64 = 150;

fn term(word: &Word) -> &str {
    word.text
        .trim_matches(|c: char| matches!(c, '.' | ',' | '?' | '!' | ':' | ';' | '"'))
}

fn same(a: &Word, b: &Word) -> bool {
    !term(a).is_empty() && term(a).eq_ignore_ascii_case(term(b))
}

fn boundary(words: &[Word], i: usize) -> bool {
    i == 0
        || i == words.len()
        || words[i - 1].text.ends_with(['.', '?', '!'])
        || words[i].start_ms.saturating_sub(words[i - 1].end_ms) >= 350
}

fn variant(a: &Word, b: &Word) -> bool {
    let (a, b) = (term(a), term(b));
    a.len() >= 5
        && a.len() == b.len()
        && [a, b]
            .iter()
            .all(|s| s.bytes().all(|c| c.is_ascii_lowercase()))
        && matches!(
            (a.as_bytes().last(), b.as_bytes().last()),
            (Some(b'd'), Some(b't')) | (Some(b't'), Some(b'd'))
        )
        && a[..a.len() - 1] == b[..b.len() - 1]
}

fn filler(word: &Word) -> bool {
    matches!(
        term(word).to_ascii_lowercase().as_str(),
        "uh" | "er" | "um" | "ah" | "hmm"
    )
}

fn minor_difference(previous: &Word, copy: &[Word], original: &[Word]) -> bool {
    let auxiliary = |w: &Word| {
        matches!(
            term(w).to_ascii_lowercase().as_str(),
            "would" | "could" | "can" | "will" | "should" | "do" | "does"
        )
    };
    let function_word = |w: &Word| {
        matches!(
            term(w).to_ascii_lowercase().as_str(),
            "a" | "the"
                | "an"
                | "it"
                | "so"
                | "do"
                | "does"
                | "is"
                | "that"
                | "like"
                | "what"
                | "you"
                | "we"
                | "how"
                | "how's"
        )
    };
    match (copy, original) {
        ([a], [b]) => filler(a) || variant(a, b) || (function_word(a) && function_word(b)),
        ([a, b], [c]) => {
            (same(a, c) && same(b, c))
                || (same(b, c) && auxiliary(previous) && auxiliary(a))
                || [a, b, c].into_iter().all(function_word)
        }
        ([a], [b, c]) => [a, b, c].into_iter().all(function_word),
        ([], [a]) => filler(a) || function_word(a),
        ([a], []) => auxiliary(previous) && auxiliary(a),
        _ => false,
    }
}

fn rebuild(mut u: Utterance, words: &[Word]) -> LogLine {
    u.start_ms = words[0].start_ms;
    u.end_ms = words[words.len() - 1].end_ms;
    u.text = words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    u.words = words.to_vec();
    LogLine::Upsert { utterance: u }
}

struct CopySpan {
    range: Range<usize>,
    repair: Option<(usize, Vec<Word>)>,
}

struct Evidence<'a> {
    heard: &'a [(u64, u64)],
    protected: HashSet<String>,
    names: HashMap<String, Vec<u64>>,
}

impl Evidence<'_> {
    fn protected(&self, word: &Word) -> bool {
        let key = term(word).to_ascii_lowercase();
        self.protected.contains(&key)
            || key.chars().any(char::is_numeric)
            || key.ends_with("n't")
            || key.ends_with("n’t")
            || matches!(
                key.as_str(),
                "no" | "not"
                    | "never"
                    | "none"
                    | "without"
                    | "cannot"
                    | "zero"
                    | "one"
                    | "two"
                    | "three"
                    | "four"
                    | "five"
                    | "six"
                    | "seven"
                    | "eight"
                    | "nine"
                    | "ten"
            )
    }

    fn confirmed(&self, call: &Word, copy: &[Word], reply: &[Word]) -> Option<Vec<Word>> {
        let first = copy.first()?;
        let last = copy.last()?;
        if first.start_ms.abs_diff(call.start_ms) > DRIFT_MS
            || last.end_ms.abs_diff(call.end_ms) > DRIFT_MS
            || self.protected(call)
            || copy.iter().any(|w| self.protected(w))
            || !reply.windows(copy.len()).any(|words| {
                (500..=15_000).contains(&words[0].start_ms.saturating_sub(call.end_ms))
                    && words.iter().zip(copy).all(|(a, b)| same(a, b))
            })
        {
            return None;
        }
        let old = term(call);
        let new = term(first);
        match copy {
            [one] => {
                let times = self.names.get(new)?;
                if times.len() < 3
                    || times.iter().max()?.saturating_sub(*times.iter().min()?) < 5_000
                    || self.names.get(old).is_some_and(|v| v.len() > 1)
                    || old.len() < 4
                    || !old.starts_with(char::is_uppercase)
                    || old.chars().next() != new.chars().next()
                {
                    return None;
                }
                Some(vec![Word {
                    text: call.text.replacen(old, term(one), 1),
                    ..call.clone()
                }])
            }
            [a, b]
                if old.len() >= 5
                    && new.len() >= 3
                    && term(b).len() >= 3
                    && [old, new, term(b)]
                        .iter()
                        .all(|w| w.bytes().all(|c| c.is_ascii_lowercase()))
                    && old[..2] == new[..2]
                    && call.start_ms < a.end_ms
                    && a.end_ms < call.end_ms =>
            {
                Some(vec![
                    Word {
                        text: new.to_owned(),
                        start_ms: call.start_ms,
                        end_ms: a.end_ms,
                    },
                    Word {
                        text: call.text.replacen(old, term(b), 1),
                        start_ms: a.end_ms,
                        end_ms: call.end_ms,
                    },
                ])
            }
            _ => None,
        }
    }

    fn find_copy(&self, mic: &[Word], call: &[Word], reply: Option<&[Word]>) -> Option<CopySpan> {
        let mut pairs = Vec::new();
        let mut next = 0;
        for (i, word) in mic.iter().enumerate() {
            let from = word.start_ms.saturating_sub(DRIFT_MS);
            next = next.max(call.partition_point(|w| w.start_ms < from));
            if let Some((j, _)) = call
                .iter()
                .enumerate()
                .skip(next)
                .take_while(|(_, w)| w.start_ms <= word.start_ms.saturating_add(DRIFT_MS))
                .filter(|(_, w)| same(word, w) && w.end_ms.abs_diff(word.end_ms) <= 250)
                .min_by_key(|(_, w)| w.start_ms.abs_diff(word.start_ms))
            {
                pairs.push((i, j));
                next = j + 1;
            }
        }
        let mut best = None;
        for run in pairs.chunk_by(|&(i, j), &(x, y)| {
            x - i <= 3
                && y - j <= 3
                && (x - i == 1 || y - j > 1 || minor_difference(&mic[i], &mic[i + 1..x], &[]))
        }) {
            let &(start, left) = run.first()?;
            let &(mut end, mut right) = run.last()?;
            if run.len() >= 12
                && let (Some(a), Some(b)) = (mic.get(end + 1), call.get(right + 1))
                && variant(a, b)
                && !self.protected(a)
                && !self.protected(b)
                && a.start_ms.abs_diff(b.start_ms) <= DRIFT_MS
                && a.end_ms.abs_diff(b.end_ms) <= DRIFT_MS
                && boundary(mic, end + 2)
                && boundary(call, right + 2)
            {
                end += 1;
                right += 1;
            }
            if run.len() < 6
                || run.len() * 5 < (end - start + 1).max(right - left + 1) * 4
                || !(boundary(mic, start) || boundary(call, left))
                || !(boundary(mic, end + 1) || boundary(call, right + 1))
                || mic[end].end_ms.saturating_sub(mic[start].start_ms) < 1_000
            {
                continue;
            }
            let exact = run.len() == end - start + 1 && run.len() == right - left + 1;
            if !exact
                && !self.heard.iter().any(|&(a, b)| {
                    a <= mic[start].start_ms.min(call[left].start_ms)
                        && mic[end].end_ms.max(call[right].end_ms) <= b
                })
            {
                continue;
            }
            let mut repair = None;
            let mut valid = true;
            for pair in run.windows(2) {
                let [(i, j), (x, y)] = [pair[0], pair[1]];
                let copy = &mic[i + 1..x];
                let original = &call[j + 1..y];
                if copy.is_empty() && original.is_empty() {
                    continue;
                }
                if let [old] = original
                    && repair.is_none()
                    && let Some(words) = self.confirmed(old, copy, reply.unwrap_or(&mic[end + 1..]))
                {
                    repair = Some((j + 1, words));
                    continue;
                }
                if run.len() < 10
                    || copy.iter().chain(original).any(|w| self.protected(w))
                    || mic[x].start_ms.saturating_sub(mic[i].end_ms) > 700
                    || !minor_difference(&mic[i], copy, original)
                {
                    valid = false;
                    break;
                }
            }
            if valid
                && best
                    .as_ref()
                    .is_none_or(|b: &CopySpan| b.range.len() < end - start + 1)
            {
                best = Some(CopySpan {
                    range: start..end + 1,
                    repair,
                });
            }
        }
        best
    }
}

impl Transcript {
    pub fn include_split_replies(&self, assign: &mut Vec<(String, u32)>) {
        let moved: HashMap<_, _> = assign
            .iter()
            .map(|(id, speaker)| (id.as_str(), *speaker))
            .collect();
        let replies: Vec<_> = self
            .utterances()
            .iter()
            .filter_map(|u| {
                let (id, start) = u.id.rsplit_once(":reply@")?;
                let speaker = *moved.get(id)?;
                (start.parse::<u64>() == Ok(u.start_ms)
                    && u.source == Source::Mic
                    && u.speaker.is_none()
                    && self.get(id)?.speaker_id == u.speaker_id)
                    .then(|| (u.id.clone(), speaker))
            })
            .collect();
        assign.extend(replies);
    }

    // Once both recognizers and the speaker pass have finished, the same
    // question can sit inside a longer mic line, between two genuine replies.
    pub fn mixed_echo_edits(
        &self,
        vocabulary: &[String],
        prefixes: &HashMap<String, Vec<Word>>,
        heard: &[(u64, u64)],
    ) -> Vec<LogLine> {
        let mut evidence = Evidence {
            heard,
            protected: vocabulary
                .iter()
                .flat_map(|s| s.split_whitespace())
                .map(str::to_ascii_lowercase)
                .collect(),
            names: HashMap::new(),
        };
        if let Some(names) = self.names() {
            evidence.protected.extend(
                names
                    .renames()
                    .values()
                    .flat_map(|s| s.split_whitespace())
                    .map(str::to_ascii_lowercase),
            );
        }
        let mut calls = Vec::new();
        let mut mics = Vec::new();
        for line in self.utterances() {
            if !line.is_final
                || line.speaker.is_some()
                || line.words.len() > 600
                || self.is_left_out(line.source, line.speaker.as_deref(), line.speaker_id)
                || !has_original_words(line)
            {
                continue;
            }
            for w in &line.words {
                let key = term(w);
                if key.starts_with(char::is_uppercase) {
                    evidence
                        .names
                        .entry(key.to_owned())
                        .or_default()
                        .push(w.start_ms);
                }
            }
            match line.source {
                Source::Mic => mics.push(line),
                Source::System => calls.push(line),
            }
        }
        let mut edits = Vec::new();
        let mut first = 0;
        let mut corrected = HashSet::new();
        for mic in mics {
            if let Some(prefix) = prefixes.get(&mic.id)
                && let (Some(begin), Some(end)) = (prefix.first(), prefix.last())
                && end.end_ms <= mic.start_ms
                && mic.start_ms.saturating_sub(end.end_ms) <= 3_000
                && prefix.iter().all(|w| w.start_ms < w.end_ms)
                && prefix.windows(2).all(|w| w[0].end_ms <= w[1].start_ms)
            {
                for &call in calls[..calls.partition_point(|u| u.start_ms < end.end_ms)]
                    .iter()
                    .rev()
                    .take_while(|u| u.start_ms.saturating_add(60_000) >= begin.start_ms)
                    .filter(|u| u.end_ms > begin.start_ms)
                {
                    if let Some(CopySpan {
                        repair: Some((index, words)),
                        ..
                    }) = evidence.find_copy(prefix, &call.words, Some(&mic.words))
                        && corrected.insert(&call.id)
                    {
                        let mut fixed = call.words.clone();
                        fixed.splice(index..=index, words);
                        edits.push(rebuild(call.clone(), &fixed));
                    }
                }
            }
            while first < calls.len() && calls[first].end_ms <= mic.start_ms {
                first += 1;
            }
            let mut from = 0;
            let mut keep = Vec::new();
            let mut repairs = Vec::new();
            for &call in calls[first..]
                .iter()
                .take_while(|u| u.start_ms < mic.end_ms)
            {
                let Some(span) = evidence.find_copy(&mic.words, &call.words, None) else {
                    continue;
                };
                if span.range.start < from || span.range.len() == mic.words.len() {
                    continue;
                }
                if let Some((index, words)) = span.repair {
                    if corrected.contains(&call.id) {
                        continue;
                    }
                    let mut fixed = call.words.clone();
                    fixed.splice(index..=index, words);
                    repairs.push((call, fixed));
                }
                if from < span.range.start {
                    keep.push(&mic.words[from..span.range.start]);
                }
                from = span.range.end;
            }
            if from == 0 {
                continue;
            }
            if from < mic.words.len() {
                keep.push(&mic.words[from..]);
            }
            let Some((original, rest)) = keep.split_first() else {
                continue;
            };
            let mut replies = Vec::new();
            for &part in rest {
                let id = format!("{}:reply@{}", mic.id, part[0].start_ms);
                if self.get(&id).is_some() {
                    break;
                }
                replies.push(rebuild(Utterance { id, ..mic.clone() }, part));
            }
            if replies.len() != rest.len() {
                continue;
            }
            for (call, fixed) in repairs {
                corrected.insert(&call.id);
                edits.push(rebuild(call.clone(), &fixed));
            }
            edits.extend(replies);
            edits.push(rebuild(mic.clone(), original));
        }
        edits
    }
}
