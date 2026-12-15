use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cap_diarize::{Label, SpeakerId};
use serde::{Deserialize, Serialize};

pub use cap_diarize::SpeakerNames;

use crate::serde_util::{lenient, lenient_option};
use crate::text::{char_count, find_ci, fold_query, normalised_words, snippet};

mod echo;
#[cfg(test)]
mod tests;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    #[default]
    Mic,
    System,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Word {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Utterance {
    pub id: String,
    #[serde(deserialize_with = "lenient")]
    pub source: Source,
    pub speaker: Option<String>,
    /// The voice that said it, when the meeting's voices were told apart.
    #[serde(
        deserialize_with = "lenient_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub speaker_id: Option<u32>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub is_final: bool,
    pub words: Vec<Word>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Header {
    pub title: String,
    pub date: Option<String>,
    pub participants: Vec<String>,
    pub self_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub source: Source,
    pub speaker: Option<String>,
    pub speaker_id: Option<u32>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub utterance_ids: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct TurnRef<'a> {
    pub source: Source,
    pub speaker: Option<&'a str>,
    pub speaker_id: Option<u32>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: &'a str,
    pub utterance_ids: &'a [&'a str],
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinuteGroup {
    pub minute: u64,
    pub turns: Vec<Turn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptTranscript {
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub utterance_id: String,
    pub source: Source,
    pub start_ms: u64,
    pub byte_range: (usize, usize),
    pub snippet: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TranscriptStats {
    pub utterances: usize,
    pub total_chars: usize,
    pub mic_speech_ms: u64,
    pub system_speech_ms: u64,
    pub last_speech_end_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EchoConfig {
    pub slack_ms: u64,
    pub min_containment: f64,
    pub max_mic_ratio: f64,
    pub max_words: usize,
    /// Also judge 1-3 word microphone lines. Only once this meeting's
    /// microphone is known to hear the call (`EchoReport::heard`): on a
    /// headset nothing comes back from the call, and someone answering
    /// "Yes." just as the other side says "Yes" is them.
    pub short_echoes: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EchoReport {
    pub removed: Vec<String>,
    pub trimmed: Vec<LogLine>,
    /// A sentence of the call was removed: the speakers are playing into
    /// the microphone.
    pub heard: bool,
    /// Where each removed sentence of the call began on the microphone.
    pub heard_at_ms: Vec<u64>,
}

impl Default for EchoConfig {
    fn default() -> Self {
        Self {
            slack_ms: 1_500,
            min_containment: 0.7,
            max_mic_ratio: 1.3,
            max_words: 600,
            short_echoes: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum LogLine {
    Upsert {
        #[serde(default)]
        utterance: Utterance,
    },
    Delete {
        #[serde(default)]
        ids: Vec<String>,
    },
    // A provisional cloud line can be replaced before its echo edit is
    // written. Recheck the pair on replay instead of restoring stale text.
    TrimEcho {
        mic: String,
        call: String,
    },
    RenameSpeaker {
        #[serde(default)]
        from: String,
        #[serde(default)]
        to: String,
    },
    SourceLabel {
        #[serde(default, deserialize_with = "lenient")]
        source: Source,
        #[serde(default)]
        label: Option<String>,
    },
    /// The end-of-meeting pass moved these utterances to another voice.
    Speakers {
        #[serde(default)]
        assign: Vec<(String, u32)>,
    },
    /// The meeting's names for its voices, replacing any earlier line.
    SpeakerNames {
        #[serde(default)]
        names: SpeakerNames,
    },
    /// Saved audio whose words have not landed yet; repair reads it back.
    Gap {
        #[serde(default)]
        gap: Gap,
    },
    /// Gaps whose audio was transcribed again (or held no speech).
    GapClosed {
        #[serde(default)]
        ids: Vec<String>,
    },
    /// A voice with no told-apart id left out of the notes (`out`), or put
    /// back in. `forget` takes the choice away instead (an undo back to no
    /// choice); `out` is then false, so versions before it put the voice
    /// back in, as they did. Told-apart voices keep this choice in
    /// `SpeakerNames`.
    LeaveOut {
        voice: Voice,
        #[serde(default)]
        out: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        forget: bool,
    },
}

/// A voice the transcript knows only by its track or a name on its lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum Voice {
    Source(Source),
    Named(String),
}

/// A stretch of one track's saved audio whose words did not land: a
/// segment dropped under load, a clip the cloud did not answer, the tail a
/// crash cut off. The audio is on disk, so it can be transcribed again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Gap {
    pub id: String,
    #[serde(deserialize_with = "lenient")]
    pub source: Source,
    /// The meeting timeline, in 16 kHz samples.
    pub start_sample: u64,
    pub end_sample: u64,
    /// The exact speech segments (start, length) when they are known, so
    /// repaired lines keep their ids and replace any shown in their place.
    /// Empty: find the speech in the span again.
    pub segments: Vec<(u64, u64)>,
    pub reason: String,
}

impl Gap {
    pub fn id_for(source: Source, start_sample: u64) -> String {
        let tag = match source {
            Source::Mic => 'm',
            Source::System => 's',
        };
        format!("g{tag}{start_sample}")
    }
}

/// Who a line of the transcript belongs to, before the app words it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SpeakerLabel {
    /// A name: typed by the user or taken from the calendar.
    Named(String),
    /// The person using this computer.
    User,
    /// Someone else, numbered in order of first speech.
    Person(u32),
    /// Everyone on the computer's audio, when their voices were not told apart.
    Others,
}

impl SpeakerLabel {
    /// The label in English, as written into exports and prompts.
    pub fn english(&self, user_name: Option<&str>) -> String {
        match self {
            SpeakerLabel::Named(name) => name.clone(),
            SpeakerLabel::User => user_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("You")
                .to_string(),
            SpeakerLabel::Person(n) => format!("Person {n}"),
            SpeakerLabel::Others => "Others".to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadReport {
    pub lines: usize,
    pub skipped: usize,
}

pub const TURN_GAP_MS: u64 = 2_000;

const CHANGE_LOG_LIMIT: usize = 512;

static NEXT_TRANSCRIPT_IDENTITY: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UtteranceState {
    pub start_ms: u64,
    pub end_ms: u64,
    pub source: Source,
    pub speaker: Option<String>,
    pub speaker_id: Option<u32>,
}

impl UtteranceState {
    fn of(u: &Utterance) -> Self {
        Self {
            start_ms: u.start_ms,
            end_ms: u.end_ms,
            source: u.source,
            speaker: u.speaker.clone(),
            speaker_id: u.speaker_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Utterance {
        id: String,
        old: Option<UtteranceState>,
        new: Option<UtteranceState>,
    },
    Reset,
}

#[derive(Debug)]
pub struct Transcript {
    utterances: Vec<Utterance>,
    id_index: HashMap<String, usize>,
    mic_label: Option<String>,
    system_label: Option<String>,
    names: Option<SpeakerNames>,
    gaps: Vec<Gap>,
    /// The person's choices on voices without a told-apart id: left out of
    /// the notes (true) or put back in (false). No entry: no choice.
    left_out: Vec<(Voice, bool)>,
    echo_cache: Option<EchoCache>,
    identity: u64,
    revision: u64,
    log_base: u64,
    log: Vec<Change>,
    partials: [HashSet<String>; 2],
    speaking: std::sync::Mutex<SpeakingCache>,
}

#[derive(Debug, Default)]
struct SpeakingCache {
    dirty: bool,
    order: Vec<u32>,
    counts: HashMap<u32, usize>,
    first: HashMap<u32, (u64, Source, String)>,
}

impl SpeakingCache {
    fn rebuild(&mut self, utterances: &[Utterance]) {
        self.order.clear();
        self.counts.clear();
        self.first.clear();
        for u in utterances {
            let Some(id) = speaking_contribution(u) else {
                continue;
            };
            *self.counts.entry(id).or_default() += 1;
            let key = (u.start_ms, u.source, u.id.clone());
            self.first
                .entry(id)
                .and_modify(|first| {
                    if key < *first {
                        *first = key.clone();
                    }
                })
                .or_insert(key);
        }
        self.order = self.counts.keys().copied().collect();
        self.order.sort_by(|a, b| self.first[a].cmp(&self.first[b]));
        self.dirty = false;
    }

    fn add(&mut self, id: u32, key: (u64, Source, String)) {
        let count = self.counts.entry(id).or_default();
        *count += 1;
        if *count == 1 {
            self.first.insert(id, key.clone());
            let out_of_order = self
                .order
                .last()
                .and_then(|last| self.first.get(last))
                .is_some_and(|last_key| key < *last_key);
            if out_of_order {
                self.dirty = true;
            } else {
                self.order.push(id);
            }
        } else if self.first.get(&id).is_some_and(|first| key < *first) {
            self.first.insert(id, key);
            self.dirty = true;
        }
    }

    fn remove(&mut self, id: u32, key: &(u64, Source, String)) {
        let Some(count) = self.counts.get_mut(&id) else {
            return;
        };
        *count = count.saturating_sub(1);
        if *count == 0 {
            self.counts.remove(&id);
            self.first.remove(&id);
            self.order.retain(|seen| *seen != id);
        } else if self.first.get(&id) == Some(key) {
            self.dirty = true;
        }
    }
}

impl Default for Transcript {
    fn default() -> Self {
        Self {
            utterances: Vec::new(),
            id_index: HashMap::new(),
            mic_label: None,
            system_label: None,
            names: None,
            gaps: Vec::new(),
            left_out: Vec::new(),
            echo_cache: None,
            identity: NEXT_TRANSCRIPT_IDENTITY.fetch_add(1, Ordering::Relaxed),
            revision: 0,
            log_base: 0,
            log: Vec::new(),
            partials: [HashSet::new(), HashSet::new()],
            speaking: std::sync::Mutex::new(SpeakingCache::default()),
        }
    }
}

impl Clone for Transcript {
    fn clone(&self) -> Self {
        Self {
            utterances: self.utterances.clone(),
            id_index: self.id_index.clone(),
            mic_label: self.mic_label.clone(),
            system_label: self.system_label.clone(),
            names: self.names.clone(),
            gaps: self.gaps.clone(),
            left_out: self.left_out.clone(),
            echo_cache: self.echo_cache.clone(),
            identity: NEXT_TRANSCRIPT_IDENTITY.fetch_add(1, Ordering::Relaxed),
            revision: self.revision,
            log_base: self.log_base,
            log: self.log.clone(),
            partials: self.partials.clone(),
            speaking: std::sync::Mutex::new(SpeakingCache {
                dirty: true,
                ..SpeakingCache::default()
            }),
        }
    }
}

impl PartialEq for Transcript {
    fn eq(&self, other: &Self) -> bool {
        self.utterances == other.utterances
            && self.mic_label == other.mic_label
            && self.system_label == other.system_label
            && self.names == other.names
            && self.gaps == other.gaps
            && self.left_out == other.left_out
    }
}

impl Eq for Transcript {}

impl LogLine {
    /// The line that records `choice` on a voice without a told-apart id:
    /// left out, put back in, or (`None`) no choice.
    pub fn leave_out(voice: Voice, choice: Option<bool>) -> Self {
        LogLine::LeaveOut {
            voice,
            out: choice == Some(true),
            forget: choice.is_none(),
        }
    }
}

fn order_key(u: &Utterance) -> (u64, Source, &str) {
    (u.start_ms, u.source, u.id.as_str())
}

fn source_slot(source: Source) -> usize {
    match source {
        Source::Mic => 0,
        Source::System => 1,
    }
}

fn speaking_contribution(u: &Utterance) -> Option<u32> {
    if u.text.trim().is_empty() {
        None
    } else {
        u.speaker_id
    }
}

fn words_match_text(line: &Utterance) -> bool {
    let mut words = line.words.iter().map(|w| w.text.as_str());
    let Some(first) = words.next() else {
        return line.text.is_empty();
    };
    if !line.text.starts_with(first) {
        return false;
    }
    let mut offset = first.len();
    for word in words {
        let Some(rest) = line.text[offset..].strip_prefix(' ') else {
            return false;
        };
        if !rest.starts_with(word) {
            return false;
        }
        offset += 1 + word.len();
    }
    offset == line.text.len()
}

fn has_original_words(line: &Utterance) -> bool {
    line.words
        .first()
        .is_some_and(|w| w.start_ms == line.start_ms)
        && line.words.last().is_some_and(|w| w.end_ms == line.end_ms)
        && line.words.iter().all(|w| w.start_ms < w.end_ms)
        && line.words.windows(2).all(|w| w[0].end_ms <= w[1].start_ms)
        && words_match_text(line)
}

// A repair can land between two words of an already saved line. Keep each
// original id on one turn so deleting or moving that turn remains reversible.
pub fn filled_pauses_at(
    lines: &[Utterance],
    index: usize,
    mut skip: impl FnMut(&Utterance) -> bool,
) -> Option<(String, Vec<usize>)> {
    let line = &lines[index];
    if !line.is_final || line.words.len() < 2 {
        return None;
    }
    let mut inserts = Vec::new();
    for (offset, other) in lines[index + 1..].iter().enumerate() {
        if skip(other) {
            continue;
        }
        if other.start_ms >= line.end_ms {
            break;
        }
        if other.source != line.source || other.text.trim().is_empty() {
            continue;
        }
        if !other.is_final
            || other.speaker != line.speaker
            || other.speaker_id != line.speaker_id
            || other.start_ms <= line.start_ms
            || other.end_ms >= line.end_ms
        {
            return None;
        }
        inserts.push(index + 1 + offset);
    }
    if inserts.is_empty() {
        return None;
    }
    let mut words: Vec<&Word> = Vec::new();
    for part in std::iter::once(line).chain(inserts.iter().map(|&i| &lines[i])) {
        if !has_original_words(part) {
            return None;
        }
        words.extend(&part.words);
    }
    words.sort_by_key(|word| word.start_ms);
    if words.windows(2).any(|w| w[0].end_ms > w[1].start_ms) {
        return None;
    }
    let text = words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    Some((text, inserts))
}

fn filled_pauses(lines: &[Utterance], index: usize) -> Option<(String, Vec<usize>)> {
    filled_pauses_at(lines, index, |_| false)
}

impl Transcript {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn utterances(&self) -> &[Utterance] {
        &self.utterances
    }

    pub fn len(&self) -> usize {
        self.utterances.len()
    }

    pub fn is_empty(&self) -> bool {
        self.utterances.is_empty()
    }

    pub fn identity(&self) -> u64 {
        self.identity
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn changes_since(&self, revision: u64) -> Option<&[Change]> {
        if revision > self.revision || revision < self.log_base {
            return None;
        }
        let start = (revision - self.log_base) as usize;
        self.log.get(start..)
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.id_index.get(id).copied()
    }

    pub fn get(&self, id: &str) -> Option<&Utterance> {
        self.id_index
            .get(id)
            .and_then(|&index| self.utterances.get(index))
    }

    pub fn utterance_at(&self, ms: u64) -> Option<&Utterance> {
        let upto = self.utterances.partition_point(|u| u.start_ms <= ms);
        let preceding = &self.utterances[..upto];
        preceding
            .iter()
            .rev()
            .find(|u| u.end_ms >= ms)
            .or_else(|| preceding.last())
    }

    pub fn range(&self, start_ms: u64, end_ms: u64) -> impl Iterator<Item = &Utterance> {
        self.utterances
            .iter()
            .filter(move |u| u.start_ms < end_ms && u.end_ms >= start_ms)
    }

    fn push_change(&mut self, change: Change) {
        if self.log.len() >= CHANGE_LOG_LIMIT {
            self.log.clear();
            self.log_base = self.revision;
        }
        self.log.push(change);
        self.revision = self.revision.wrapping_add(1);
    }

    fn remove_positions(&mut self, positions: &[usize]) -> usize {
        if positions.is_empty() {
            return 0;
        }
        let before = self.utterances.len();
        for &pos in positions {
            let u = &self.utterances[pos];
            let key = (u.start_ms, u.source, u.id.clone());
            if let Some(id) = speaking_contribution(u) {
                self.speaking
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(id, &key);
            }
            self.partials[source_slot(u.source)].remove(u.id.as_str());
            self.id_index.remove(u.id.as_str());
        }
        let removed = positions.len();
        if positions.first().copied() == Some(before - removed) {
            self.utterances.truncate(before - removed);
            return removed;
        }
        let mut next = 0usize;
        let mut index = 0usize;
        self.utterances.retain(|_| {
            let drop = next < positions.len() && positions[next] == index;
            if drop {
                next += 1;
            }
            index += 1;
            !drop
        });
        for slot in self.id_index.values_mut() {
            let shift = positions.partition_point(|&pos| pos < *slot);
            *slot -= shift;
        }
        removed
    }

    pub fn upsert(&mut self, mut utterance: Utterance) -> bool {
        if utterance.id.is_empty() {
            return false;
        }
        utterance.end_ms = utterance.end_ms.max(utterance.start_ms);
        let id = utterance.id.clone();
        let existing = self.id_index.get(id.as_str()).copied();
        let old_state = existing.map(|pos| UtteranceState::of(&self.utterances[pos]));
        let old_partial = existing.map(|pos| {
            let u = &self.utterances[pos];
            (u.source, u.is_final)
        });
        let old_speaking = existing.and_then(|pos| {
            let u = &self.utterances[pos];
            speaking_contribution(u).map(|sid| (sid, (u.start_ms, u.source, id.clone())))
        });
        let (old_echo, new_echo) = if let Some(pos) = existing {
            let same_order = {
                let current = &self.utterances[pos];
                if (current.is_final && !utterance.is_final) || *current == utterance {
                    return false;
                }
                order_key(current) == order_key(&utterance)
            };
            let old_echo = self.echo_side(&self.utterances[pos]);
            let new_echo = self.echo_side_for(&utterance);
            if same_order {
                self.utterances[pos] = utterance;
            } else {
                self.utterances.remove(pos);
                let at = self
                    .utterances
                    .partition_point(|u| order_key(u) < order_key(&utterance));
                self.utterances.insert(at, utterance);
                if pos < at {
                    for slot in self.id_index.values_mut() {
                        if *slot > pos && *slot <= at {
                            *slot -= 1;
                        }
                    }
                } else if at < pos {
                    for slot in self.id_index.values_mut() {
                        if *slot >= at && *slot < pos {
                            *slot += 1;
                        }
                    }
                }
                if let Some(slot) = self.id_index.get_mut(id.as_str()) {
                    *slot = at;
                }
            }
            (old_echo, new_echo)
        } else {
            let new_echo = self.echo_side_for(&utterance);
            let at = if self
                .utterances
                .last()
                .is_none_or(|last| order_key(last) < order_key(&utterance))
            {
                self.utterances.len()
            } else {
                self.utterances
                    .partition_point(|u| order_key(u) < order_key(&utterance))
            };
            if at == self.utterances.len() {
                self.utterances.push(utterance);
                self.id_index.insert(id.clone(), at);
            } else {
                self.utterances.insert(at, utterance);
                for slot in self.id_index.values_mut() {
                    if *slot >= at {
                        *slot += 1;
                    }
                }
                self.id_index.insert(id.clone(), at);
            }
            (None, new_echo)
        };
        let current = self.get(&id).expect("upserted utterance is indexed");
        let new_state = UtteranceState::of(current);
        let new_partial = (current.source, current.is_final);
        let new_speaking = speaking_contribution(current)
            .map(|sid| (sid, (current.start_ms, current.source, id.clone())));
        if let Some((source, false)) = old_partial
            && old_partial != Some(new_partial)
        {
            self.partials[source_slot(source)].remove(id.as_str());
        }
        if !new_partial.1 && old_partial != Some(new_partial) {
            self.partials[source_slot(new_partial.0)].insert(id.clone());
        }
        if old_speaking != new_speaking {
            let speaking = self
                .speaking
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((sid, key)) = old_speaking {
                speaking.remove(sid, &key);
            }
            if let Some((sid, key)) = new_speaking {
                speaking.add(sid, key);
            }
        }
        if let (Some(cache), Some(new)) = (self.echo_cache.as_mut(), new_echo) {
            match old_echo {
                Some(old) => update_echo_cache_upsert(cache, &id, Some(old), new),
                None => update_echo_cache_upsert(cache, &id, None, new),
            }
        }
        self.push_change(Change::Utterance {
            id,
            old: old_state,
            new: Some(new_state),
        });
        true
    }

    pub fn stale_partials(&self, source: Source, before_ms: u64, except: &str) -> Vec<String> {
        let mut found: Vec<(usize, &str)> = Vec::new();
        for id in &self.partials[source_slot(source)] {
            if id == except {
                continue;
            }
            let Some(&index) = self.id_index.get(id.as_str()) else {
                continue;
            };
            let Some(u) = self.utterances.get(index) else {
                continue;
            };
            if !u.is_final && u.source == source && u.start_ms < before_ms {
                found.push((index, id.as_str()));
            }
        }
        found.sort_unstable_by_key(|(index, _)| *index);
        found.into_iter().map(|(_, id)| id.to_string()).collect()
    }

    pub fn retract_partials(&mut self, source: Source) -> usize {
        let positions: Vec<usize> = self
            .utterances
            .iter()
            .enumerate()
            .filter(|(_, u)| !u.is_final && u.source == source)
            .map(|(index, _)| index)
            .collect();
        if positions.is_empty() {
            return 0;
        }
        let changes: Vec<Change> = positions
            .iter()
            .map(|&pos| {
                let u = &self.utterances[pos];
                Change::Utterance {
                    id: u.id.clone(),
                    old: Some(UtteranceState::of(u)),
                    new: None,
                }
            })
            .collect();
        let removed = self.remove_positions(&positions);
        self.echo_cache = None;
        for change in changes {
            self.push_change(change);
        }
        removed
    }

    pub fn remove<S: AsRef<str>>(&mut self, ids: &[S]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let mut positions = Vec::new();
        if ids.len() <= 8 {
            for id in ids {
                if let Some(&pos) = self.id_index.get(id.as_ref()) {
                    positions.push(pos);
                }
            }
            positions.sort_unstable();
            positions.dedup();
        } else {
            let set: HashSet<&str> = ids.iter().map(AsRef::as_ref).collect();
            for (index, u) in self.utterances.iter().enumerate() {
                if set.contains(u.id.as_str()) {
                    positions.push(index);
                }
            }
        }
        if positions.is_empty() {
            return 0;
        }
        let removed_ids: Vec<String> = positions
            .iter()
            .map(|&pos| self.utterances[pos].id.clone())
            .collect();
        let changes: Vec<Change> = positions
            .iter()
            .map(|&pos| {
                let u = &self.utterances[pos];
                Change::Utterance {
                    id: u.id.clone(),
                    old: Some(UtteranceState::of(u)),
                    new: None,
                }
            })
            .collect();
        let removed = self.remove_positions(&positions);
        if let Some(cache) = self.echo_cache.as_mut() {
            let mut call_starts = Vec::new();
            let mut word_starts = Vec::new();
            let mut calls_removed = false;
            for id in &removed_ids {
                forget_mic(cache, id.as_str());
                if let Some(key) = cache.call_keys.remove(id.as_str())
                    && let Some(call) = cache.calls.remove(&key)
                {
                    call_starts.push(key.0);
                    word_starts.extend(call.words.iter().map(|word| word.start_ms));
                    calls_removed = true;
                }
            }
            if calls_removed {
                rebuild_echo_far(cache);
            }
            mark_echo_cache_dirty(cache, &call_starts, &word_starts);
        }
        for change in changes {
            self.push_change(change);
        }
        removed
    }

    pub fn rename_speaker(&mut self, from: &str, to: &str) -> usize {
        let to = to.trim();
        let mut touched = false;
        if let Some(choice) = self.voice_choice(&Voice::Named(from.to_string())) {
            touched |= self.choose_voice_inner(Voice::Named(from.to_string()), None);
            if !to.is_empty() {
                let target = Voice::Named(to.to_string());
                let merged = choice || self.voice_choice(&target).unwrap_or(false);
                touched |= self.choose_voice_inner(target, Some(merged));
            }
        }
        let mut changed = 0;
        for u in &mut self.utterances {
            if u.speaker.as_deref() == Some(from) {
                u.speaker = (!to.is_empty()).then(|| to.to_string());
                changed += 1;
            }
        }
        if changed > 0 || touched {
            self.push_change(Change::Reset);
        }
        changed
    }

    pub fn set_speaker_label_for_source(&mut self, source: Source, label: Option<String>) {
        let label = label
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty());
        let slot = match source {
            Source::Mic => &mut self.mic_label,
            Source::System => &mut self.system_label,
        };
        if *slot != label {
            *slot = label;
            self.push_change(Change::Reset);
        }
    }

    pub fn speaker_label_for_source(&self, source: Source) -> Option<&str> {
        match source {
            Source::Mic => self.mic_label.as_deref(),
            Source::System => self.system_label.as_deref(),
        }
    }

    pub fn names(&self) -> Option<&SpeakerNames> {
        self.names.as_ref()
    }

    fn choose_voice_inner(&mut self, voice: Voice, choice: Option<bool>) -> bool {
        match (self.left_out.iter_mut().find(|(v, _)| *v == voice), choice) {
            (Some(entry), Some(out)) => {
                if entry.1 == out {
                    false
                } else {
                    entry.1 = out;
                    true
                }
            }
            (None, Some(out)) => {
                self.left_out.push((voice, out));
                true
            }
            (Some(_), None) => {
                self.left_out.retain(|(v, _)| *v != voice);
                true
            }
            (None, None) => false,
        }
    }

    pub fn left_out_choices(&self) -> &[(Voice, bool)] {
        &self.left_out
    }

    /// Records the person's choice on a voice without a told-apart id: left
    /// out (`Some(true)`), put back in (`Some(false)`), or none.
    pub fn choose_voice(&mut self, voice: Voice, choice: Option<bool>) {
        if self.choose_voice_inner(voice, choice) {
            self.push_change(Change::Reset);
        }
    }

    /// The person's choice on a voice without a told-apart id, if any.
    pub fn voice_choice(&self, voice: &Voice) -> Option<bool> {
        self.left_out
            .iter()
            .find(|(v, _)| v == voice)
            .map(|(_, out)| *out)
    }

    /// Whether lines by this speaker are left out of the notes. The most
    /// specific choice decides: the line's own name, then its told-apart
    /// voice, then its track. So a line moved to a name keeps its voice's
    /// choice until the name has one, and a voice put back in stays in when
    /// its track is left out.
    pub fn is_left_out(
        &self,
        source: Source,
        speaker: Option<&str>,
        speaker_id: Option<u32>,
    ) -> bool {
        let named = speaker
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|name| {
                self.left_out.iter().find_map(|(v, out)| match v {
                    Voice::Named(n) if n == name => Some(*out),
                    _ => None,
                })
            });
        named
            .or_else(|| {
                let names = self.names.as_ref()?;
                names.left_out(SpeakerId(speaker_id?))
            })
            .or_else(|| self.voice_choice(&Voice::Source(source)))
            .unwrap_or(false)
    }

    /// Which lines are left out of the notes, as a short stamp: empty when
    /// none are. A summary or Ask answer made under another stamp may hold
    /// words the person has since left out.
    pub fn left_out_basis(&self) -> String {
        let mut ids: Vec<&str> = self
            .utterances
            .iter()
            .filter(|u| !u.text.trim().is_empty())
            .filter(|u| self.is_left_out(u.source, u.speaker.as_deref(), u.speaker_id))
            .map(|u| u.id.as_str())
            .collect();
        if ids.is_empty() {
            return String::new();
        }
        ids.sort_unstable();
        // FNV-1a: stable across builds, unlike the standard hasher.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for id in ids {
            for byte in id.bytes().chain([0]) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
        format!("{hash:016x}")
    }

    pub fn turn_left_out(&self, turn: &Turn) -> bool {
        self.is_left_out(turn.source, turn.speaker.as_deref(), turn.speaker_id)
    }

    pub fn set_names(&mut self, names: SpeakerNames) {
        if self.names.as_ref() != Some(&names) {
            self.names = Some(names);
            self.push_change(Change::Reset);
        }
    }

    /// Moves utterances to the voices the end-of-meeting pass chose.
    pub fn assign_speakers(&mut self, assign: &[(String, u32)]) -> usize {
        let mut changed = 0;
        for (id, speaker) in assign {
            if let Some(&index) = self.id_index.get(id.as_str())
                && let Some(u) = self.utterances.get_mut(index)
                && u.speaker_id != Some(*speaker)
            {
                u.speaker_id = Some(*speaker);
                changed += 1;
            }
        }
        if changed > 0 {
            self.speaking
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .dirty = true;
            self.push_change(Change::Reset);
        }
        changed
    }

    /// Voices with at least one line of words, in order of their first line.
    pub fn speaking_ids(&self) -> Vec<u32> {
        let mut speaking = self
            .speaking
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if speaking.dirty {
            speaking.rebuild(&self.utterances);
        }
        speaking.order.clone()
    }

    /// The largest voice id in the transcript, so a resumed meeting numbers
    /// its new voices after the ones already there.
    pub fn max_speaker_id(&self) -> u32 {
        let in_names = self
            .names
            .as_ref()
            .and_then(|n| n.user())
            .map_or(0, |id| id.0);
        self.utterances
            .iter()
            .filter_map(|u| u.speaker_id)
            .max()
            .unwrap_or(0)
            .max(in_names)
    }

    /// Resolves who said a line: a name typed for that exact text first, then
    /// the voice's name or number, then a name typed for the whole track,
    /// then the user for the microphone and everyone else for the computer.
    pub fn speaker(
        &self,
        source: Source,
        speaker: Option<&str>,
        speaker_id: Option<u32>,
    ) -> SpeakerLabel {
        if let Some(speaker) = speaker.map(str::trim).filter(|s| !s.is_empty()) {
            return SpeakerLabel::Named(speaker.to_string());
        }
        if let (Some(id), Some(names)) = (speaker_id, self.names.as_ref())
            && let Some(label) = names.label(SpeakerId(id))
        {
            return match label {
                Label::User => match self.speaker_label_for_source(Source::Mic) {
                    Some(name) => SpeakerLabel::Named(name.to_string()),
                    None => SpeakerLabel::User,
                },
                Label::Named(name) => SpeakerLabel::Named(name),
                Label::Person(n) => SpeakerLabel::Person(n),
            };
        }
        if let Some(label) = self.speaker_label_for_source(source) {
            return SpeakerLabel::Named(label.to_string());
        }
        match source {
            Source::Mic => SpeakerLabel::User,
            Source::System => SpeakerLabel::Others,
        }
    }

    /// The label the user's own lines carry, as a prompt writes them: their
    /// voice's rename, else the microphone track's name, else `self_name`.
    /// None when those lines just say "You".
    pub fn user_label(&self, self_name: Option<&str>) -> Option<String> {
        let voice = self.names.as_ref().and_then(|n| n.user()).map(|id| id.0);
        match self.speaker(Source::Mic, None, voice) {
            SpeakerLabel::Named(name) => Some(name),
            SpeakerLabel::User => self_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            SpeakerLabel::Person(_) | SpeakerLabel::Others => None,
        }
    }

    // A microphone can carry both sides of an interview. A recording account
    // alone cannot identify who answered the questions on that track.
    pub fn microphone_may_be_shared(&self) -> bool {
        if self.user_label(None).is_some() {
            return false;
        }
        let mut other_words = 0;
        let mut mic = String::new();
        let mut last = 0;
        for turn in self.turns().iter().filter(|turn| !self.turn_left_out(turn)) {
            if turn.source != Source::Mic
                || matches!(self.turn_speaker(turn), SpeakerLabel::Named(_))
            {
                other_words += turn.text.split_whitespace().take(2).count();
                if other_words > 1 {
                    return false;
                }
                continue;
            }
            if turn.start_ms.saturating_sub(last) >= TURN_GAP_MS {
                mic.push('.');
            }
            mic.push(' ');
            mic.push_str(&turn.text);
            last = turn.end_ms;
        }
        mic.match_indices('?')
            .filter(|&(index, _)| {
                let question = mic[..index]
                    .rsplit(['.', '!', '?'])
                    .next()
                    .unwrap_or_default();
                let reply = mic[index + 1..]
                    .split(['.', '!', '?'])
                    .next()
                    .unwrap_or_default();
                question
                    .split_whitespace()
                    .any(|w| w.eq_ignore_ascii_case("you"))
                    && reply
                        .split_whitespace()
                        .take(8)
                        .filter_map(|word| word.split(['\'', '’']).next())
                        .any(|w| w.eq_ignore_ascii_case("I"))
            })
            .nth(1)
            .is_some()
    }

    pub fn turn_speaker(&self, turn: &Turn) -> SpeakerLabel {
        self.speaker(turn.source, turn.speaker.as_deref(), turn.speaker_id)
    }

    pub fn label(
        &self,
        source: Source,
        speaker: Option<&str>,
        speaker_id: Option<u32>,
        self_name: Option<&str>,
    ) -> String {
        self.speaker(source, speaker, speaker_id).english(self_name)
    }

    /// How many people the transcript heard: each voice with a line left
    /// in, the user included. Everyone on the computer's audio whose voices
    /// were not told apart counts once.
    pub fn speaker_count(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        for u in &self.utterances {
            if u.text.trim().is_empty() {
                continue;
            }
            if !self.is_left_out(u.source, u.speaker.as_deref(), u.speaker_id) {
                seen.insert(self.speaker(u.source, u.speaker.as_deref(), u.speaker_id));
            }
        }
        seen.len()
    }

    /// Everyone heard in the meeting by name, the user first, for the
    /// participant list of a prompt. Numbered voices are left out.
    pub fn named_speakers(&self, self_name: Option<&str>) -> Vec<(String, bool)> {
        let mut out: Vec<(String, bool)> = Vec::new();
        let mine = self.user_label(self_name);
        for turn in self.turns() {
            if self.turn_left_out(&turn) {
                continue;
            }
            let label = self.turn_speaker(&turn);
            let entry = match &label {
                SpeakerLabel::User => mine.clone().map(|name| (name, true)),
                SpeakerLabel::Named(name) => {
                    Some((name.clone(), mine.as_deref() == Some(name.as_str())))
                }
                SpeakerLabel::Person(_) | SpeakerLabel::Others => None,
            };
            if let Some(entry) = entry
                && !out
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(&entry.0))
            {
                out.push(entry);
            }
        }
        out.sort_by_key(|(_, user)| !user);
        out
    }

    pub fn apply(&mut self, line: LogLine) {
        match line {
            LogLine::Upsert { utterance } => {
                self.upsert(utterance);
            }
            LogLine::Delete { ids } => {
                self.remove(&ids);
            }
            LogLine::TrimEcho { mic, call } => {
                if let Some((reply, _)) = self
                    .get(&mic)
                    .zip(self.get(&call))
                    .and_then(|(mic, call)| split_echo(mic, call))
                {
                    self.upsert(reply);
                }
            }
            LogLine::RenameSpeaker { from, to } => {
                self.rename_speaker(&from, &to);
            }
            LogLine::SourceLabel { source, label } => {
                self.set_speaker_label_for_source(source, label);
            }
            LogLine::Speakers { assign } => {
                self.assign_speakers(&assign);
            }
            LogLine::SpeakerNames { names } => self.set_names(names),
            LogLine::Gap { gap } => self.open_gap(gap),
            LogLine::GapClosed { ids } => {
                self.close_gaps(&ids);
            }
            LogLine::LeaveOut { voice, out, forget } => {
                self.choose_voice(voice, (!forget).then_some(out))
            }
        }
    }

    /// Stretches of saved audio still waiting for their words.
    pub fn gaps(&self) -> &[Gap] {
        &self.gaps
    }

    pub fn open_gap(&mut self, gap: Gap) {
        if gap.id.is_empty() || gap.end_sample <= gap.start_sample {
            return;
        }
        match self.gaps.iter_mut().find(|g| g.id == gap.id) {
            Some(existing) => {
                if *existing != gap {
                    *existing = gap;
                    self.push_change(Change::Reset);
                }
            }
            None => {
                self.gaps.push(gap);
                self.push_change(Change::Reset);
            }
        }
    }

    pub fn close_gaps<S: AsRef<str>>(&mut self, ids: &[S]) -> usize {
        let before = self.gaps.len();
        self.gaps
            .retain(|g| !ids.iter().any(|id| id.as_ref() == g.id));
        let removed = before - self.gaps.len();
        if removed > 0 {
            self.push_change(Change::Reset);
        }
        removed
    }

    pub fn visit_turns(&self, mut visit: impl FnMut(TurnRef<'_>)) {
        let mut included = vec![false; self.utterances.len()];
        let mut ids: Vec<&str> = Vec::new();
        let mut text_owned = String::new();
        let mut has_pending = false;
        let mut p_source = Source::Mic;
        let mut p_speaker: Option<&str> = None;
        let mut p_speaker_id: Option<u32> = None;
        let mut p_start_ms = 0u64;
        let mut p_end_ms = 0u64;
        let mut p_partial = false;
        let mut p_borrowed: Option<&str> = None;
        for (index, u) in self.utterances.iter().enumerate() {
            if included[index] || u.text.trim().is_empty() {
                continue;
            }
            let filled = filled_pauses(&self.utterances, index);
            let inserts: &[usize] = filled
                .as_ref()
                .map_or(&[], |(_, inserts)| inserts.as_slice());
            for &i in inserts {
                included[i] = true;
            }
            if has_pending
                && p_source == u.source
                && p_speaker == u.speaker.as_deref()
                && p_speaker_id == u.speaker_id
                && u.start_ms.saturating_sub(p_end_ms) < TURN_GAP_MS
            {
                if let Some(first) = p_borrowed.take() {
                    text_owned.clear();
                    text_owned.push_str(first);
                }
                text_owned.push(' ');
                match &filled {
                    Some((text, _)) => text_owned.push_str(text.trim()),
                    None => text_owned.push_str(u.text.trim()),
                }
                ids.push(u.id.as_str());
                for &i in inserts {
                    ids.push(self.utterances[i].id.as_str());
                }
                p_end_ms = p_end_ms.max(u.end_ms);
                p_partial |= !u.is_final;
                continue;
            }
            if has_pending {
                let shown = p_borrowed.unwrap_or(text_owned.as_str());
                visit(TurnRef {
                    source: p_source,
                    speaker: p_speaker,
                    speaker_id: p_speaker_id,
                    start_ms: p_start_ms,
                    end_ms: p_end_ms,
                    text: shown,
                    utterance_ids: &ids,
                    partial: p_partial,
                });
                ids.clear();
                text_owned.clear();
            }
            has_pending = true;
            p_source = u.source;
            p_speaker = u.speaker.as_deref();
            p_speaker_id = u.speaker_id;
            p_start_ms = u.start_ms;
            p_end_ms = u.end_ms;
            p_partial = !u.is_final;
            match &filled {
                Some((text, _)) => {
                    p_borrowed = None;
                    text_owned.clear();
                    text_owned.push_str(text.trim());
                }
                None => p_borrowed = Some(u.text.trim()),
            }
            ids.clear();
            ids.push(u.id.as_str());
            for &i in inserts {
                ids.push(self.utterances[i].id.as_str());
            }
        }
        if has_pending {
            let shown = p_borrowed.unwrap_or(text_owned.as_str());
            visit(TurnRef {
                source: p_source,
                speaker: p_speaker,
                speaker_id: p_speaker_id,
                start_ms: p_start_ms,
                end_ms: p_end_ms,
                text: shown,
                utterance_ids: &ids,
                partial: p_partial,
            });
        }
    }

    pub fn turns(&self) -> Vec<Turn> {
        let mut turns = Vec::new();
        self.visit_turns(|turn| {
            turns.push(Turn {
                source: turn.source,
                speaker: turn.speaker.map(str::to_string),
                speaker_id: turn.speaker_id,
                start_ms: turn.start_ms,
                end_ms: turn.end_ms,
                text: turn.text.to_string(),
                utterance_ids: turn
                    .utterance_ids
                    .iter()
                    .map(|id| (*id).to_string())
                    .collect(),
            });
        });
        turns
    }

    pub fn minute_groups(&self) -> Vec<MinuteGroup> {
        let mut groups: Vec<MinuteGroup> = Vec::new();
        for turn in self.turns() {
            let minute = turn.start_ms / 60_000;
            match groups.last_mut() {
                Some(group) if group.minute == minute => group.turns.push(turn),
                _ => groups.push(MinuteGroup {
                    minute,
                    turns: vec![turn],
                }),
            }
        }
        groups
    }

    pub fn to_plain_text(&self, header: &Header) -> String {
        let mut out = String::new();
        let title = header.title.trim();
        if !title.is_empty() {
            out.push_str(title);
            out.push('\n');
        }
        if let Some(date) = header
            .date
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        {
            out.push_str(date);
            out.push('\n');
        }
        let participants: Vec<&str> = header
            .participants
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .collect();
        if !participants.is_empty() {
            out.push_str("Participants: ");
            out.push_str(&participants.join(", "));
            out.push('\n');
        }
        if !out.is_empty() {
            out.push('\n');
        }
        for turn in self.turns() {
            let label = self
                .turn_speaker(&turn)
                .english(header.self_name.as_deref());
            out.push_str(&format!(
                "[{}] {}: {}\n",
                format_timestamp(turn.start_ms),
                label,
                turn.text
            ));
        }
        out
    }

    pub fn labelled_for_prompt(
        &self,
        max_chars: usize,
        self_name: Option<&str>,
    ) -> PromptTranscript {
        // Every line of the user's carries one label, so a line the voices
        // never placed reads the same as their renamed voice.
        let mine = self.user_label(self_name);
        let lines: Vec<String> = self
            .turns()
            .iter()
            .filter(|t| !self.turn_left_out(t))
            .map(|t| {
                let label = match self.turn_speaker(t) {
                    SpeakerLabel::User => mine.clone().unwrap_or_else(|| "You".to_string()),
                    other => other.english(self_name),
                };
                format!("{label}: {}", t.text)
            })
            .collect();
        let total =
            lines.iter().map(|l| char_count(l)).sum::<usize>() + lines.len().saturating_sub(1);
        if total <= max_chars {
            return PromptTranscript {
                text: lines.join("\n"),
                truncated: false,
            };
        }
        if let Some(text) = start_and_end(&lines, max_chars) {
            return PromptTranscript {
                text,
                truncated: true,
            };
        }
        let mut kept: Vec<String> = Vec::new();
        let mut used = 0usize;
        let mut truncated = false;
        for line in lines.iter().rev() {
            let cost = char_count(line) + usize::from(!kept.is_empty());
            if used + cost <= max_chars {
                used += cost;
                kept.push(line.clone());
                continue;
            }
            truncated = true;
            let room = max_chars
                .saturating_sub(used)
                .saturating_sub(usize::from(!kept.is_empty()));
            if room > 1 {
                kept.push(tail_chars(line, room - 1));
            }
            break;
        }
        kept.reverse();
        PromptTranscript {
            text: kept.join("\n"),
            truncated,
        }
    }

    pub fn search(&self, query: &str) -> Vec<Hit> {
        let needle = fold_query(query);
        if needle.is_empty() {
            return Vec::new();
        }
        self.utterances
            .iter()
            .filter_map(|u| {
                find_ci(&u.text, &needle).map(|(start, end)| Hit {
                    utterance_id: u.id.clone(),
                    source: u.source,
                    start_ms: u.start_ms,
                    byte_range: (start, end),
                    snippet: snippet(&u.text, start, end, 40),
                })
            })
            .collect()
    }

    pub fn stats(&self) -> TranscriptStats {
        let mut stats = TranscriptStats {
            utterances: self.utterances.len(),
            ..TranscriptStats::default()
        };
        for u in &self.utterances {
            stats.total_chars = stats.total_chars.saturating_add(char_count(&u.text));
            let duration = u.end_ms.saturating_sub(u.start_ms);
            match u.source {
                Source::Mic => stats.mic_speech_ms = stats.mic_speech_ms.saturating_add(duration),
                Source::System => {
                    stats.system_speech_ms = stats.system_speech_ms.saturating_add(duration)
                }
            }
            if !u.text.trim().is_empty() {
                stats.last_speech_end_ms =
                    Some(stats.last_speech_end_ms.unwrap_or(0).max(u.end_ms));
            }
        }
        stats
    }

    pub fn suppress_echo(&mut self, config: &EchoConfig) -> Vec<String> {
        self.suppress_echo_report(config).removed
    }

    pub fn suppress_echo_report(&mut self, config: &EchoConfig) -> EchoReport {
        let everywhere = [(0, u64::MAX)];
        let spans: &[(u64, u64)] = if config.short_echoes {
            &everywhere
        } else {
            &[]
        };
        self.suppress_echo_in(config, spans)
    }

    /// As [`Self::suppress_echo_report`], with 1-3 word microphone lines
    /// judged only when they start inside one of `short_spans` (ms, end
    /// excluded): the stretches of the meeting where the microphone was
    /// known to hear the call. `config.short_echoes` is not read.
    pub fn suppress_echo_in(
        &mut self,
        config: &EchoConfig,
        short_spans: &[(u64, u64)],
    ) -> EchoReport {
        let cache_matches = self.echo_cache.as_ref().is_some_and(|cache| {
            cache.config == *config && cache.short_spans.as_slice() == short_spans
        });
        if !cache_matches {
            let cache = self.build_echo_cache(config, short_spans);
            self.echo_cache = Some(cache);
        }
        if self
            .echo_cache
            .as_ref()
            .is_none_or(|cache| cache.calls.is_empty())
        {
            return EchoReport::default();
        }
        let mut cache = self.echo_cache.take().unwrap();
        let mut heard_at_ms = Vec::new();
        let mut echoes = Vec::new();
        let mut replies = Vec::new();
        for mic in self.utterances.iter().filter(|u| u.source == Source::Mic) {
            let id = mic.id.as_str();
            if cache.seen.contains_key(id) && !cache.dirty.contains(id) {
                continue;
            }
            if !cache.mic_words.contains_key(id) {
                let words = timed_words(mic);
                cache.mic_words.insert(mic.id.clone(), words);
            }
            let mut short_hit = false;
            {
                let words = cache.mic_words.get(id).unwrap();
                if words.len() < ECHO_MIN_WORDS {
                    let judged = short_spans
                        .iter()
                        .any(|&(from, until)| (from..until).contains(&mic.start_ms));
                    short_hit = judged && short_echo(words, &cache.far);
                } else if words.len() <= config.max_words {
                    let from = mic.start_ms.saturating_sub(config.slack_ms);
                    let to = mic.end_ms.saturating_add(ECHO_EARLY_SLACK_MS);
                    let mut trimmed = false;
                    if mic.is_final {
                        for (key, _) in cache.calls.range((from, String::new())..) {
                            let (call_start, call_id) = key;
                            if *call_start > to {
                                break;
                            }
                            let Some(utterance) = self.get(call_id) else {
                                continue;
                            };
                            if let Some((reply, at)) = split_echo(mic, utterance) {
                                heard_at_ms.push(at);
                                replies.push((reply, call_id.clone()));
                                trimmed = true;
                                break;
                            }
                        }
                    }
                    if !trimmed {
                        let first = cache.far.partition_point(|w| w.start_ms < from);
                        let within = cache.far[first..].partition_point(|w| w.start_ms <= to);
                        let end = first + within.min(config.max_words.saturating_mul(2));
                        let overlapping = &cache.far[first..end];
                        if !overlapping.is_empty()
                            && words.len() as f64 <= overlapping.len() as f64 * config.max_mic_ratio
                            && let Some((common, (mic_first, far_first), far_last)) =
                                align(words, overlapping)
                        {
                            let start = words[mic_first].start_ms;
                            let lags = start.saturating_add(ECHO_EARLY_SLACK_MS)
                                >= overlapping[far_first].start_ms;
                            // An echo starts while the call is still saying the sentence.
                            // Someone reading it back ("four one five two nine") waits for
                            // the end.
                            let during = start < overlapping[far_last].start_ms;
                            if lags
                                && during
                                && common as f64 >= config.min_containment * words.len() as f64
                            {
                                heard_at_ms.push(mic.start_ms);
                                echoes.push(mic.id.clone());
                            }
                        }
                    }
                }
            }
            if short_hit {
                echoes.push(mic.id.clone());
            }
            record_seen_mic(&mut cache, mic);
        }
        self.echo_cache = Some(cache);
        self.remove(&echoes);
        let mut trimmed = Vec::new();
        for (reply, call) in replies {
            trimmed.push(LogLine::TrimEcho {
                mic: reply.id.clone(),
                call,
            });
            self.upsert(reply);
        }
        EchoReport {
            removed: echoes,
            trimmed,
            heard: !heard_at_ms.is_empty(),
            heard_at_ms,
        }
    }

    fn build_echo_cache(&self, config: &EchoConfig, short_spans: &[(u64, u64)]) -> EchoCache {
        let mut calls = BTreeMap::new();
        let mut call_keys = HashMap::new();
        let mut far = Vec::new();
        for utterance in &self.utterances {
            if utterance.source == Source::System && utterance.is_final {
                let words = timed_words(utterance);
                far.extend(words.iter().cloned());
                let key = (utterance.start_ms, utterance.id.clone());
                call_keys.insert(utterance.id.clone(), key.clone());
                calls.insert(key, CachedCall { words });
            }
        }
        far.sort_by_key(|word| word.start_ms);
        EchoCache {
            config: *config,
            short_spans: short_spans.to_vec(),
            calls,
            call_keys,
            far,
            mic_words: HashMap::new(),
            seen: HashMap::new(),
            mic_index: Vec::new(),
            mic_max_end: Vec::new(),
            dirty: HashSet::new(),
        }
    }

    fn echo_side(&self, utterance: &Utterance) -> Option<OldEchoSide> {
        let cache = self.echo_cache.as_ref()?;
        let is_mic = utterance.source == Source::Mic;
        let is_call = utterance.source == Source::System && utterance.is_final;
        let fallback_call = if is_call
            && cache
                .call_keys
                .get(utterance.id.as_str())
                .and_then(|key| cache.calls.get(key))
                .is_none()
        {
            let words = timed_words(utterance);
            Some((
                utterance.start_ms,
                words.iter().map(|word| word.start_ms).collect(),
            ))
        } else {
            None
        };
        Some(OldEchoSide {
            is_mic,
            is_call,
            fallback_call,
        })
    }

    fn echo_side_for(&self, utterance: &Utterance) -> Option<NewEchoSide> {
        self.echo_cache.as_ref()?;
        let is_mic = utterance.source == Source::Mic;
        let is_call = utterance.source == Source::System && utterance.is_final;
        let call = is_call.then(|| (utterance.start_ms, timed_words(utterance)));
        Some(NewEchoSide { is_mic, call })
    }

    pub fn load_jsonl(path: &Path) -> io::Result<(Transcript, LoadReport)> {
        let mut transcript = Transcript::new();
        let mut report = LoadReport::default();
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((transcript, report)),
            Err(e) => return Err(e),
        };
        let mut reader = BufReader::new(file);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            if reader.read_until(b'\n', &mut buf)? == 0 {
                break;
            }
            if buf.last() == Some(&b'\n') {
                buf.pop();
            }
            let line = String::from_utf8_lossy(&buf);
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            report.lines += 1;
            match parse_line(line) {
                Some(entry) => transcript.apply(entry),
                None => report.skipped += 1,
            }
        }
        Ok((transcript, report))
    }

    pub fn to_log_lines(&self) -> Vec<LogLine> {
        let mut lines: Vec<LogLine> = [Source::Mic, Source::System]
            .into_iter()
            .filter_map(|source| {
                self.speaker_label_for_source(source)
                    .map(|label| LogLine::SourceLabel {
                        source,
                        label: Some(label.to_string()),
                    })
            })
            .collect();
        if let Some(names) = &self.names {
            lines.push(LogLine::SpeakerNames {
                names: names.clone(),
            });
        }
        lines.extend(
            self.utterances
                .iter()
                .filter(|u| u.is_final)
                .map(|u| LogLine::Upsert {
                    utterance: u.clone(),
                }),
        );
        lines.extend(
            self.gaps
                .iter()
                .map(|gap| LogLine::Gap { gap: gap.clone() }),
        );
        lines.extend(
            self.left_out
                .iter()
                .map(|(voice, out)| LogLine::leave_out(voice.clone(), Some(*out))),
        );
        lines
    }
}

fn field_present<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let _ = serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(true)
}

fn parse_line(line: &str) -> Option<LogLine> {
    if let Ok(entry) = serde_json::from_str::<LogLine>(line) {
        return Some(entry);
    }
    #[derive(Deserialize)]
    struct HasOp {
        #[serde(default, deserialize_with = "field_present")]
        op: bool,
    }
    if serde_json::from_str::<HasOp>(line).ok()?.op {
        return None;
    }
    serde_json::from_str::<Utterance>(line)
        .ok()
        .filter(|u| !u.id.is_empty())
        .map(|utterance| LogLine::Upsert { utterance })
}

pub fn append_jsonl(path: &Path, lines: &[LogLine]) -> io::Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    let mut buf = String::new();
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0u8; 1];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            buf.push('\n');
        }
    }
    for line in lines {
        buf.push_str(&serde_json::to_string(line)?);
        buf.push('\n');
    }
    file.write_all(buf.as_bytes())?;
    file.flush()?;
    file.sync_data()
}

pub fn format_timestamp(ms: u64) -> String {
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// The line that stands for the middle of a meeting too long to send whole.
/// The notes prompt looks for it.
pub const MIDDLE_LEFT_OUT: &str = "[The middle of the meeting is left out here.]";

/// The first and last whole lines that fit in half of `max_chars` each, with
/// [`MIDDLE_LEFT_OUT`] between them, so a long meeting keeps its agenda and
/// its decisions. `None` when either half has no room for a whole line.
fn start_and_end(lines: &[String], max_chars: usize) -> Option<String> {
    let room = max_chars.checked_sub(char_count(MIDDLE_LEFT_OUT) + 2)?;
    let start = whole_lines(lines.iter(), room / 2);
    let mut end = whole_lines(lines.iter().rev(), room - room / 2);
    if start.is_empty() || end.is_empty() || start.len() + end.len() >= lines.len() {
        return None;
    }
    end.reverse();
    Some(format!(
        "{}\n{MIDDLE_LEFT_OUT}\n{}",
        start.join("\n"),
        end.join("\n")
    ))
}

/// The leading lines of `lines` that fit in `budget` characters, newlines
/// between them counted.
fn whole_lines<'a>(lines: impl Iterator<Item = &'a String>, budget: usize) -> Vec<&'a str> {
    let mut kept: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for line in lines {
        let cost = char_count(line) + usize::from(!kept.is_empty());
        if used + cost > budget {
            break;
        }
        used += cost;
        kept.push(line);
    }
    kept
}

fn tail_chars(line: &str, keep: usize) -> String {
    let total = char_count(line);
    let skip = total.saturating_sub(keep);
    let tail: String = line.chars().skip(skip).collect();
    let tail = match tail.find(char::is_whitespace) {
        Some(i) if skip > 0 && i < tail.len() / 2 => tail[i..].trim_start().to_string(),
        _ => tail,
    };
    format!("\u{2026}{tail}")
}

const ECHO_MIN_WORDS: usize = 4;
const ECHO_EARLY_SLACK_MS: u64 = 250;
/// How late a short echo may be heard after the call said it: laptop
/// speakers measured within 60 ms, and a Bluetooth speaker adds a couple of
/// hundred.
const SHORT_ECHO_LAG_MS: u64 = 300;

#[derive(Clone, Debug)]
struct EchoCache {
    config: EchoConfig,
    short_spans: Vec<(u64, u64)>,
    calls: BTreeMap<(u64, String), CachedCall>,
    call_keys: HashMap<String, (u64, String)>,
    far: Vec<TimedWord>,
    mic_words: HashMap<String, Vec<TimedWord>>,
    seen: HashMap<String, SeenMic>,
    mic_index: Vec<MicInterval>,
    mic_max_end: Vec<u64>,
    dirty: HashSet<String>,
}

#[derive(Clone, Debug)]
struct CachedCall {
    words: Vec<TimedWord>,
}

#[derive(Clone, Copy, Debug)]
struct SeenMic {
    interval_start_ms: u64,
}

#[derive(Clone, Debug)]
struct MicInterval {
    start_ms: u64,
    end_ms: u64,
    id: String,
}

struct OldEchoSide {
    is_mic: bool,
    is_call: bool,
    fallback_call: Option<(u64, Vec<u64>)>,
}

struct NewEchoSide {
    is_mic: bool,
    call: Option<(u64, Vec<TimedWord>)>,
}

fn rebuild_echo_far(cache: &mut EchoCache) {
    let mut far = Vec::new();
    for call in cache.calls.values() {
        far.extend(call.words.iter().cloned());
    }
    far.sort_by_key(|word| word.start_ms);
    cache.far = far;
}

fn rebuild_mic_max_end(cache: &mut EchoCache, from: usize) {
    let mut max_end = if from == 0 {
        0
    } else {
        cache.mic_max_end[from - 1]
    };
    cache.mic_max_end.truncate(from);
    for entry in &cache.mic_index[from..] {
        max_end = max_end.max(entry.end_ms);
        cache.mic_max_end.push(max_end);
    }
}

fn forget_mic(cache: &mut EchoCache, id: &str) {
    cache.mic_words.remove(id);
    cache.dirty.remove(id);
    if let Some(seen) = cache.seen.remove(id) {
        let pos = cache.mic_index.partition_point(|entry| {
            (entry.start_ms, entry.id.as_str()) < (seen.interval_start_ms, id)
        });
        if let Some(entry) = cache.mic_index.get(pos)
            && entry.start_ms == seen.interval_start_ms
            && entry.id == id
        {
            cache.mic_index.remove(pos);
            rebuild_mic_max_end(cache, pos);
        }
    }
}

fn record_seen_mic(cache: &mut EchoCache, mic: &Utterance) {
    let id = mic.id.as_str();
    cache.dirty.remove(id);
    if cache.seen.contains_key(id) {
        return;
    }
    let slack = cache.config.slack_ms;
    let mut interval_start_ms = mic.start_ms.saturating_sub(slack);
    let mut interval_end_ms = mic.end_ms.saturating_add(ECHO_EARLY_SLACK_MS);
    if let Some(words) = cache.mic_words.get(id) {
        for word in words {
            let from = word.start_ms.saturating_sub(SHORT_ECHO_LAG_MS);
            let to = word.start_ms.saturating_add(ECHO_EARLY_SLACK_MS);
            interval_start_ms = interval_start_ms.min(from);
            interval_end_ms = interval_end_ms.max(to);
        }
    }
    cache
        .seen
        .insert(mic.id.clone(), SeenMic { interval_start_ms });
    let entry = MicInterval {
        start_ms: interval_start_ms,
        end_ms: interval_end_ms,
        id: mic.id.clone(),
    };
    let pos = cache.mic_index.partition_point(|item| {
        (item.start_ms, item.id.as_str()) < (entry.start_ms, entry.id.as_str())
    });
    cache.mic_index.insert(pos, entry);
    rebuild_mic_max_end(cache, pos);
}

fn mark_echo_cache_dirty(cache: &mut EchoCache, call_starts: &[u64], word_starts: &[u64]) {
    if cache.seen.is_empty() || (call_starts.is_empty() && word_starts.is_empty()) {
        return;
    }
    let mut events = Vec::with_capacity(call_starts.len() + word_starts.len());
    events.extend_from_slice(call_starts);
    events.extend_from_slice(word_starts);
    events.sort_unstable();
    events.dedup();
    for event in events {
        let mut index = cache
            .mic_index
            .partition_point(|entry| entry.start_ms <= event);
        while index > 0 {
            let at = index - 1;
            if cache.mic_max_end[at] < event {
                break;
            }
            if cache.mic_index[at].end_ms >= event {
                let id = &cache.mic_index[at].id;
                if !cache.dirty.contains(id.as_str()) {
                    let id = id.clone();
                    cache.dirty.insert(id);
                }
            }
            index = at;
        }
    }
}

fn update_echo_cache_upsert(
    cache: &mut EchoCache,
    id: &str,
    old: Option<OldEchoSide>,
    new: NewEchoSide,
) {
    let mut call_starts = Vec::new();
    let mut word_starts = Vec::new();
    let mut rebuild = false;
    if let Some(old) = old {
        if old.is_mic {
            forget_mic(cache, id);
        }
        if old.is_call {
            if let Some(key) = cache.call_keys.remove(id)
                && let Some(call) = cache.calls.remove(&key)
            {
                call_starts.push(key.0);
                word_starts.extend(call.words.iter().map(|word| word.start_ms));
            } else if let Some((start_ms, starts)) = old.fallback_call {
                call_starts.push(start_ms);
                word_starts.extend(starts);
            }
            rebuild = true;
        }
    }
    if let Some((start_ms, words)) = new.call {
        call_starts.push(start_ms);
        word_starts.extend(words.iter().map(|word| word.start_ms));
        let key = (start_ms, id.to_string());
        let appended = cache
            .calls
            .last_key_value()
            .is_none_or(|(last, _)| last < &key);
        let sorted = words
            .windows(2)
            .all(|window| window[0].start_ms <= window[1].start_ms);
        let after = cache.far.last().is_none_or(|last| {
            words
                .first()
                .is_none_or(|first| first.start_ms >= last.start_ms)
        });
        if rebuild || !appended || !sorted || !after {
            rebuild = true;
        } else {
            cache.far.extend(words.iter().cloned());
        }
        cache.call_keys.insert(id.to_string(), key.clone());
        cache.calls.insert(key, CachedCall { words });
    } else if new.is_mic {
        cache.dirty.insert(id.to_string());
    } else {
        cache.dirty.remove(id);
    }
    if rebuild {
        rebuild_echo_far(cache);
    }
    mark_echo_cache_dirty(cache, &call_starts, &word_starts);
}

#[derive(Clone, Debug)]
struct TimedWord {
    text: Arc<str>,
    start_ms: u64,
    /// The time is the word's own, not spread over its line.
    exact: bool,
}

// A closing mic segment can contain a whole question from the loudspeakers
// followed by the user's reply. Only cut a simultaneous copy at an
// edge, where the remaining words still form one line with the original id.
fn split_echo(mic: &Utterance, call: &Utterance) -> Option<(Utterance, u64)> {
    let n = call.words.len();
    if n < ECHO_MIN_WORDS
        || n >= mic.words.len()
        || !mic.is_final
        || !call.is_final
        || mic.source != Source::Mic
        || call.source != Source::System
    {
        return None;
    }
    let matches = |copy: &[Word]| {
        copy[0].start_ms < call.words[n - 1].start_ms
            && copy.iter().zip(&call.words).enumerate().all(|(i, (m, s))| {
                m.start_ms.saturating_add(ECHO_EARLY_SLACK_MS) >= s.start_ms
                    && m.start_ms <= s.start_ms.saturating_add(SHORT_ECHO_LAG_MS)
                    && {
                        let left = normalised_words(&m.text);
                        let right = normalised_words(&s.text);
                        let affirmative = |words: &[String]| {
                            matches!(words, [w] if matches!(w.as_str(), "yes" | "yeah" | "yep"))
                        };
                        (!left.is_empty() && left == right)
                            || (i == 0
                                && n > ECHO_MIN_WORDS
                                && affirmative(&left)
                                && affirmative(&right))
                    }
            })
    };
    let split = mic.words.len() - n;
    let (keep, at) = if matches(&mic.words[..n]) {
        (&mic.words[n..], mic.start_ms)
    } else if matches(&mic.words[split..]) {
        (&mic.words[..split], mic.words[split].start_ms)
    } else {
        return None;
    };
    if !has_original_words(mic) || !has_original_words(call) {
        return None;
    }
    let reply = Utterance {
        id: mic.id.clone(),
        source: mic.source,
        speaker: mic.speaker.clone(),
        speaker_id: mic.speaker_id,
        is_final: true,
        words: keep.to_vec(),
        text: keep
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        start_ms: keep.first()?.start_ms,
        end_ms: keep.last()?.end_ms,
    };
    Some((reply, at))
}

/// A line too short to compare as a sentence ("Merci.", "Soft heart,") is
/// the call coming out of the speakers when every word of it, in order, is
/// a word the call said at that same moment. Word times on both sides are
/// required: spread over a line they are too rough to tell an echo from
/// someone answering "Yes" while the other person talks.
fn short_echo(mic: &[TimedWord], far: &[TimedWord]) -> bool {
    if mic.is_empty() || mic.iter().any(|w| !w.exact) {
        return false;
    }
    let mut next = 0;
    for word in mic {
        let from = word.start_ms.saturating_sub(SHORT_ECHO_LAG_MS);
        let to = word.start_ms.saturating_add(ECHO_EARLY_SLACK_MS);
        let first = next.max(far.partition_point(|w| w.start_ms < from));
        let Some(found) = far[first..]
            .iter()
            .take_while(|w| w.start_ms <= to)
            .position(|w| w.exact && w.text == word.text)
        else {
            return false;
        };
        next = first + found + 1;
    }
    true
}

fn timed_words(u: &Utterance) -> Vec<TimedWord> {
    if !u.words.is_empty() && !words_match_text(u) {
        return Vec::new();
    }
    let timed: Vec<TimedWord> = u
        .words
        .iter()
        .flat_map(|w| {
            normalised_words(&w.text)
                .into_iter()
                .map(move |text| TimedWord {
                    text: Arc::from(text),
                    start_ms: w.start_ms,
                    exact: true,
                })
        })
        .collect();
    if !timed.is_empty() {
        return timed;
    }
    let words = normalised_words(&u.text);
    let count = words.len().max(1) as u64;
    let span = u.end_ms.saturating_sub(u.start_ms);
    words
        .into_iter()
        .enumerate()
        .map(|(i, text)| TimedWord {
            text: Arc::from(text),
            start_ms: u
                .start_ms
                .saturating_add(span / count * i as u64 + span % count * i as u64 / count),
            exact: false,
        })
        .collect()
}

/// The common words of `mic` and `far` in order: how many, where the first
/// pair is, and the index in `far` of the last one.
fn align(mic: &[TimedWord], far: &[TimedWord]) -> Option<(usize, (usize, usize), usize)> {
    let width = far.len() + 1;
    let mut table = vec![0u16; (mic.len() + 1) * width];
    for i in (0..mic.len()).rev() {
        for j in (0..far.len()).rev() {
            table[i * width + j] = if mic[i].text == far[j].text {
                table[(i + 1) * width + j + 1].saturating_add(1)
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let common = usize::from(table[0]);
    let (mut i, mut j) = (0, 0);
    let mut first = None;
    let mut last = 0;
    while i < mic.len() && j < far.len() {
        if mic[i].text == far[j].text && table[i * width + j] == table[(i + 1) * width + j + 1] + 1
        {
            first.get_or_insert((i, j));
            last = j;
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    first.map(|first| (common, first, last))
}
