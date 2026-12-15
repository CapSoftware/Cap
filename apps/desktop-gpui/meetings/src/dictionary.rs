//! One dictionary for all of Cap: how names and terms are spelled, and what
//! they can sound like in a transcript. The corrector fixes whole words in
//! finished transcription output and never touches ordinary words: a
//! capitalised name only replaces a capitalised word. A whole phrase can
//! recover its casing when all its words match. Sound-alike matches only
//! swap hard c, k and q, and anything already spelled right is left.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

pub const MAX_ENTRIES: usize = 200;
pub const MAX_SPELLING_CHARS: usize = 64;
pub const MAX_SOUNDS_LIKE: usize = 8;
/// Longest run of transcript words one form can cover.
const MAX_RUN: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Entry {
    pub spelling: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sounds_like: Vec<String>,
}

impl Entry {
    pub fn new(spelling: impl Into<String>) -> Self {
        Self {
            spelling: spelling.into(),
            sounds_like: Vec::new(),
        }
    }

    pub fn with_sounds_like(mut self, forms: &[&str]) -> Self {
        self.sounds_like = forms.iter().map(|f| (*f).to_string()).collect();
        self
    }
}

/// Entries Cap adds once by itself. Removing one sticks: the settings keep
/// the names already offered.
pub fn builtins() -> Vec<Entry> {
    vec![Entry::new("Cap").with_sounds_like(&["Kap", "Capp", "Kapp"])]
}

fn clean_text(text: &str, max: usize) -> String {
    text.replace('\0', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

/// Trim, drop empties and duplicates (case-insensitive spellings; a later
/// duplicate's sounds-like forms join the first), cap sizes.
pub fn normalize(entries: Vec<Entry>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for entry in entries {
        let spelling = clean_text(&entry.spelling, MAX_SPELLING_CHARS);
        if spelling.is_empty() {
            continue;
        }
        let index = match out
            .iter()
            .position(|e| e.spelling.eq_ignore_ascii_case(&spelling))
        {
            Some(index) => index,
            None => {
                if out.len() >= MAX_ENTRIES {
                    continue;
                }
                out.push(Entry::new(spelling.clone()));
                out.len() - 1
            }
        };
        for form in entry.sounds_like {
            let form = clean_text(&form, MAX_SPELLING_CHARS);
            let target = &mut out[index];
            if form.is_empty()
                || form == target.spelling
                || target
                    .sounds_like
                    .iter()
                    .any(|f| f.eq_ignore_ascii_case(&form))
                || target.sounds_like.len() >= MAX_SOUNDS_LIKE
            {
                continue;
            }
            target.sounds_like.push(form);
        }
    }
    out
}

/// Add `wrong` as a sounds-like form of `spelling`, creating the entry when
/// there is none. Returns false when nothing changed.
pub fn learn(entries: &mut Vec<Entry>, spelling: &str, wrong: &str) -> bool {
    let before = entries.clone();
    let mut next = std::mem::take(entries);
    let wrong = clean_text(wrong, MAX_SPELLING_CHARS);
    let spelling = clean_text(spelling, MAX_SPELLING_CHARS);
    if wrong != spelling
        && wrong.eq_ignore_ascii_case(&spelling)
        && let Some(existing) = next
            .iter_mut()
            .find(|entry| entry.spelling.eq_ignore_ascii_case(&spelling))
    {
        existing.spelling.clone_from(&spelling);
        if !wrong.starts_with(char::is_uppercase)
            && let Some(alias) = existing
                .sounds_like
                .iter_mut()
                .find(|alias| alias.eq_ignore_ascii_case(&wrong))
        {
            alias.clone_from(&wrong);
        }
    }
    let mut entry = Entry::new(&spelling);
    if !wrong.is_empty() && wrong != spelling {
        entry.sounds_like.push(wrong.clone());
    }
    next.push(entry);
    *entries = normalize(next);
    let key = form_key(&wrong);
    if !key.is_empty()
        && entries.iter().any(|e| {
            e.spelling.eq_ignore_ascii_case(&spelling)
                && e.sounds_like.iter().any(|f| form_key(f) == key)
        })
    {
        for entry in entries
            .iter_mut()
            .filter(|e| !e.spelling.eq_ignore_ascii_case(&spelling))
        {
            entry.sounds_like.retain(|f| form_key(f) != key);
        }
    }
    *entries != before
}

pub fn learn_word(entries: &mut Vec<Entry>, spelling: &str, word: &str) -> bool {
    if word.is_empty() || spelling.is_empty() || word == spelling {
        return false;
    }
    let mut next = entries.clone();
    learn(&mut next, spelling, word);
    let mut result = vec![word.to_string()];
    Corrector::new(&next).apply_strings(&mut result);
    if !result
        .iter()
        .map(String::as_str)
        .eq(spelling.split_whitespace())
    {
        return false;
    }
    *entries = next;
    true
}

pub fn spellings(entries: &[Entry]) -> Vec<String> {
    entries.iter().map(|e| e.spelling.clone()).collect()
}

/// Replace `len` transcript words from `start` with `words`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub start: usize,
    pub len: usize,
    pub words: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Form,
    Sound,
}

#[derive(Clone, Debug, Default)]
pub struct Corrector {
    entries: Vec<(String, Vec<String>)>,
    /// Spoken form -> (entry, whether the form is capitalised).
    forms: HashMap<String, Option<(usize, bool)>>,
    sounds: HashMap<String, Option<usize>>,
    spelled: HashMap<String, ()>,
    lowercase_starts: Option<HashSet<String>>,
    longest: usize,
}

#[derive(Clone, Debug)]
pub struct SpellQuery {
    exact: HashSet<String>,
    sound_prefixes: HashSet<String>,
    exact_first: [bool; 128],
    sound_first: [bool; 128],
}

impl SpellQuery {
    pub fn new(corrector: &Corrector) -> Self {
        let exact: HashSet<String> = corrector
            .forms
            .keys()
            .filter_map(|key| key.split(' ').next().map(str::to_string))
            .collect();
        let mut sound_prefixes = HashSet::new();
        for key in corrector.sounds.keys() {
            for (end, _) in key.char_indices().skip(1) {
                sound_prefixes.insert(key[..end].to_string());
            }
            if !key.is_empty() {
                sound_prefixes.insert(key.clone());
            }
        }
        let mut exact_first = [false; 128];
        for key in &exact {
            if let Some(byte) = key.bytes().next().filter(u8::is_ascii) {
                exact_first[byte.to_ascii_lowercase() as usize] = true;
            }
        }
        let mut sound_first = [false; 128];
        for key in &sound_prefixes {
            if let Some(byte) = key.bytes().next().filter(u8::is_ascii) {
                sound_first[byte.to_ascii_lowercase() as usize] = true;
            }
        }
        Self {
            exact,
            sound_prefixes,
            exact_first,
            sound_first,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.sound_prefixes.is_empty()
    }

    pub fn may_match_text(&self, text: &str) -> bool {
        !self.is_empty() && text.split(' ').any(|word| self.matches_word(word))
    }

    pub(crate) fn matches_word(&self, word: &str) -> bool {
        if word.is_ascii() {
            let bytes = word.as_bytes();
            let Some(start) = bytes.iter().position(|byte| byte.is_ascii_alphanumeric()) else {
                return false;
            };
            let first = bytes[start].to_ascii_lowercase();
            let exact_possible = self.exact_first[first as usize];
            let sound_possible = if first == b'c' {
                self.sound_first[b'c' as usize] || self.sound_first[b'k' as usize]
            } else if first == b'k' || first == b'q' {
                self.sound_first[b'k' as usize]
            } else {
                self.sound_first[first as usize]
            };
            if !exact_possible && !sound_possible {
                return false;
            }
        }
        let mut exact_match = false;
        let mut sound_match = false;
        visit_word_index_keys(
            word,
            |key| {
                if !exact_match {
                    exact_match = self.exact.contains(key);
                }
            },
            |key| {
                if !sound_match {
                    sound_match = self.sound_prefixes.contains(key);
                }
            },
        );
        exact_match || sound_match
    }
}

pub(crate) fn visit_word_index_keys(
    word: &str,
    mut exact: impl FnMut(&str),
    mut sound: impl FnMut(&str),
) {
    let mut core = if word.is_ascii() {
        let bytes = word.as_bytes();
        let Some(start) = bytes.iter().position(|byte| byte.is_ascii_alphanumeric()) else {
            return;
        };
        let Some(end) = bytes
            .iter()
            .rposition(|byte| byte.is_ascii_alphanumeric())
            .map(|at| at + 1)
        else {
            return;
        };
        &word[start..end]
    } else {
        let trimmed = word.trim_start_matches(|c: char| !c.is_alphanumeric());
        let Some(last) = trimmed
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_alphanumeric())
        else {
            return;
        };
        &trimmed[..last.0 + last.1.len_utf8()]
    };
    for suffix in ["'s", "\u{2019}s", "'S"] {
        if core.len() > suffix.len() + 1 && core.ends_with(suffix) {
            core = &core[..core.len() - suffix.len()];
            break;
        }
    }
    if core.is_empty() {
        return;
    }
    let simple = core
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    if simple {
        exact(core);
    } else {
        let key = form_key(core);
        for part in key.split(' ').filter(|part| !part.is_empty()) {
            exact(part);
        }
    }
    if simple && !core.bytes().any(|byte| matches!(byte, b'c' | b'k' | b'q')) {
        sound(core);
        return;
    }
    let key = sound_key(core);
    if !key.is_empty() {
        sound(&key);
    }
    if core
        .chars()
        .last()
        .is_some_and(|c| c.eq_ignore_ascii_case(&'c'))
    {
        let mut extended = core.to_string();
        extended.push('e');
        let extended = sound_key(&extended);
        if !extended.is_empty() && extended != key {
            sound(&extended);
        }
    }
}

impl Corrector {
    pub fn new(entries: &[Entry]) -> Self {
        let mut corrector = Corrector {
            lowercase_starts: Some(HashSet::new()),
            ..Default::default()
        };
        for entry in normalize(entries.to_vec()) {
            let index = corrector.entries.len();
            let parts: Vec<String> = entry.spelling.split(' ').map(str::to_string).collect();
            corrector.longest = corrector.longest.max(parts.len());
            if !entry.spelling.starts_with(char::is_uppercase) {
                corrector.lowercase_starts = None;
            } else if parts.len() > 1
                && let Some(starts) = &mut corrector.lowercase_starts
            {
                starts.insert(parts[0].to_lowercase());
            }
            corrector.spelled.insert(entry.spelling.clone(), ());
            for form in &entry.sounds_like {
                let key = form_key(form);
                if key.is_empty() {
                    continue;
                }
                corrector.longest = corrector.longest.max(key.split(' ').count());
                let cased = form.chars().next().is_some_and(char::is_uppercase);
                if !cased
                    && let Some(starts) = &mut corrector.lowercase_starts
                    && let Some(first) = key.split(' ').next()
                {
                    starts.insert(first.to_owned());
                }
                let slot = corrector.forms.entry(key).or_insert(Some((index, cased)));
                if slot.is_some_and(|(owner, _)| owner != index) {
                    *slot = None;
                }
            }
            let letters: usize = entry
                .spelling
                .chars()
                .filter(|c| c.is_alphanumeric())
                .count();
            if letters >= 3 {
                let key = sound_key(&entry.spelling);
                if !key.is_empty() {
                    let slot = corrector.sounds.entry(key).or_insert(Some(index));
                    if *slot != Some(index) {
                        *slot = None;
                    }
                }
            }
            corrector.entries.push((entry.spelling, parts));
        }
        corrector.longest = corrector.longest.clamp(1, MAX_RUN);
        corrector
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The fixes for one line's words, in order, never overlapping.
    pub fn fixes<S: AsRef<str>>(&self, words: &[S]) -> Vec<Fix> {
        if self.is_empty() || words.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < words.len() {
            match self.best_at(words, i) {
                Some(fix) => {
                    i += fix.len;
                    out.push(fix);
                }
                None => i += 1,
            }
        }
        out
    }

    fn best_at<S: AsRef<str>>(&self, words: &[S], i: usize) -> Option<Fix> {
        // With only capitalised spellings, a lowercase word can start an
        // exact phrase or a taught form, but never a sound-alike match.
        let first = words[i].as_ref();
        if let Some(starts) = &self.lowercase_starts
            && first.bytes().all(|b| b.is_ascii_lowercase())
            && !starts.contains(first)
        {
            return None;
        }
        let most = self.longest.min(words.len() - i);
        let mut sound: Option<Fix> = None;
        for n in (1..=most).rev() {
            let Some(run) = Run::read(&words[i..i + n]) else {
                continue;
            };
            if let Some(form) = self.forms.get(&form_key(&run.core)) {
                let &(index, cased) = form.as_ref()?;
                // A capitalised form ("Kap") is a name: it only matches a
                // capitalised word, so a lowercase word stays.
                let capitalised = run.words[0].chars().next().is_some_and(char::is_uppercase);
                if !cased || capitalised {
                    if self.already_expanded(words, i, n, index) {
                        return sound;
                    }
                    return self.fix(i, n, index, &run, Kind::Form);
                }
            }
            if sound.is_none()
                && let Some(Some(index)) = self.sounds.get(&sound_key(&run.core))
            {
                sound = self.fix(i, n, *index, &run, Kind::Sound);
            }
        }
        sound
    }

    fn already_expanded<S: AsRef<str>>(
        &self,
        words: &[S],
        start: usize,
        len: usize,
        index: usize,
    ) -> bool {
        let (spelling, parts) = &self.entries[index];
        if parts.len() <= len {
            return false;
        }
        // The worker can acknowledge an edit after the UI has applied it. The
        // alias can be anywhere inside the spelling, including its last word.
        let from = start.saturating_sub(parts.len() - len);
        let to = (start + parts.len()).min(words.len());
        words[from..to].windows(parts.len()).any(|span| {
            let text = span.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(" ");
            let punctuation = |c: char| !c.is_alphanumeric();
            let core = text.trim_matches(punctuation);
            let spelling = spelling.trim_matches(punctuation);
            core.eq_ignore_ascii_case(spelling)
                || ["'s", "’s", "'S"].iter().any(|suffix| {
                    core.strip_suffix(suffix).is_some_and(|name| {
                        name.trim_end_matches(punctuation)
                            .eq_ignore_ascii_case(spelling)
                    })
                })
        })
    }

    fn fix(&self, start: usize, len: usize, index: usize, run: &Run, kind: Kind) -> Option<Fix> {
        let (spelling, parts) = &self.entries[index];
        if run.core == *spelling || self.spelled.contains_key(&run.core) {
            return None;
        }
        let exact_phrase = len > 1
            && parts.len() == len
            && parts.iter().zip(&run.words).all(|(part, word)| {
                part.eq_ignore_ascii_case(word)
                    && (part == word || !word.chars().skip(1).any(char::is_uppercase))
            });
        if kind == Kind::Sound && !exact_phrase && !case_allows(spelling, &run.words) {
            return None;
        }
        let mut words: Vec<String> = parts.clone();
        if let Some(first) = words.first_mut() {
            first.insert_str(0, &run.lead);
        }
        if let Some(last) = words.last_mut() {
            last.push_str(&run.suffix);
            last.push_str(&run.trail);
        }
        Some(Fix { start, len, words })
    }

    /// Correct plain word strings in place (one string per word).
    pub fn apply_strings(&self, words: &mut Vec<String>) -> usize {
        let fixes = self.fixes(words);
        let count = fixes.len();
        for fix in fixes.into_iter().rev() {
            words.splice(fix.start..fix.start + fix.len, fix.words);
        }
        count
    }

    /// Correct timed words in place. A fix that changes the number of words
    /// spreads the run's time evenly over the new words.
    pub fn apply_timed<W>(
        &self,
        words: &mut Vec<W>,
        text: impl Fn(&W) -> &str,
        make: impl Fn(&W, String, u64, u64) -> W,
        span: impl Fn(&W) -> (u64, u64),
    ) -> usize {
        let fixes = {
            let texts: Vec<&str> = words.iter().map(&text).collect();
            self.fixes(&texts)
        };
        let count = fixes.len();
        for fix in fixes.into_iter().rev() {
            let run = &words[fix.start..fix.start + fix.len];
            let (start, _) = span(&run[0]);
            let (_, end) = span(&run[run.len() - 1]);
            let replaced: Vec<W> = if fix.words.len() == fix.len {
                run.iter()
                    .zip(fix.words)
                    .map(|(w, t)| {
                        let (s, e) = span(w);
                        make(w, t, s, e)
                    })
                    .collect()
            } else {
                let k = fix.words.len() as u64;
                let total = end.saturating_sub(start);
                fix.words
                    .into_iter()
                    .enumerate()
                    .map(|(j, t)| {
                        let j = j as u64;
                        make(
                            &run[0],
                            t,
                            start + total * j / k,
                            start + total * (j + 1) / k,
                        )
                    })
                    .collect()
            };
            words.splice(fix.start..fix.start + fix.len, replaced);
        }
        count
    }
}

/// A run of transcript words as one phrase: outer punctuation kept apart,
/// a possessive kept apart, inner punctuation not allowed.
struct Run {
    lead: String,
    core: String,
    suffix: String,
    trail: String,
    words: Vec<String>,
}

impl Run {
    fn read<S: AsRef<str>>(words: &[S]) -> Option<Run> {
        let last = words.len() - 1;
        let mut lead = String::new();
        let mut trail = String::new();
        let mut cores = Vec::with_capacity(words.len());
        for (j, word) in words.iter().enumerate() {
            let word = word.as_ref();
            let start = word.find(|c: char| c.is_alphanumeric())?;
            let end = word
                .char_indices()
                .rev()
                .find(|(_, c)| c.is_alphanumeric())
                .map(|(at, c)| at + c.len_utf8())?;
            if (j > 0 && start > 0) || (j < last && end < word.len()) {
                return None;
            }
            if j == 0 {
                lead = word[..start].to_string();
            }
            if j == last {
                trail = word[end..].to_string();
            }
            cores.push(word[start..end].to_string());
        }
        let mut suffix = String::new();
        if let Some(core) = cores.last_mut() {
            for possessive in ["'s", "\u{2019}s", "'S"] {
                if core.len() > possessive.len() + 1 && core.ends_with(possessive) {
                    suffix = core[core.len() - possessive.len()..].to_string();
                    core.truncate(core.len() - possessive.len());
                    break;
                }
            }
        }
        Some(Run {
            lead,
            core: cores.join(" "),
            suffix,
            trail,
            words: cores,
        })
    }
}

/// Explicit sounds-like forms match whatever the case and spacing.
fn form_key(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c == '-')
        .map(|part| {
            part.chars()
                .filter(|c| c.is_alphanumeric() || *c == '\'' || *c == '\u{2019}')
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// How a word sounds, coarsely: only the hard c, k and q spellings fold
/// together, so Kap and Cap meet but Cape, Cup, Call and Sell never move.
fn sound_key(text: &str) -> String {
    let lower: Vec<char> = text
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let mut out = String::with_capacity(lower.len());
    let mut i = 0;
    while i < lower.len() {
        let c = lower[i];
        let next = lower.get(i + 1).copied();
        match c {
            'c' if next == Some('k') => {
                out.push('k');
                i += 2;
                continue;
            }
            'c' if matches!(next, Some('e' | 'i' | 'y')) => out.push('c'),
            'c' | 'q' => out.push('k'),
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// A sound-alike match keeps the casing contract of the spelling: a
/// capitalised name only replaces a capitalised word, and an all-caps word
/// (an acronym) is left alone unless the spelling is one too.
fn case_allows(spelling: &str, words: &[String]) -> bool {
    let Some(first) = spelling.chars().next() else {
        return false;
    };
    let spelling_caps = spelling
        .chars()
        .filter(|c| c.is_alphabetic())
        .all(char::is_uppercase);
    let single = words.len() == 1;
    words.iter().all(|word| {
        let Some(head) = word.chars().next() else {
            return false;
        };
        let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
        let shouting = letters.len() > 1 && letters.iter().all(|c| c.is_uppercase());
        if single && shouting && !spelling_caps {
            return false;
        }
        !first.is_uppercase() || head.is_uppercase()
    })
}
