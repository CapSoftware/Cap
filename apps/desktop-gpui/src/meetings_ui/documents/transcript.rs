use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use cap_diarize::SpeakerId;
#[cfg(test)]
use cap_diarize::SpeakerNames;
#[cfg(test)]
use cap_meetings::transcript::{TurnRef, Voice};
use cap_meetings::{
    library::DocMeta,
    transcript::{
        Change, Source, SpeakerLabel, TURN_GAP_MS, Transcript, Turn, Utterance, UtteranceState,
        filled_pauses_at, format_timestamp,
    },
};
use chrono::{DateTime, Utc};
use gpui::{
    AnimationExt as _, AnyElement, AnyView, App, AppContext as _, AvailableSpace, Bounds,
    ClickEvent, ContentMask, Context, Element, ElementId, Entity, FocusHandle, Focusable,
    FontWeight, GlobalElementId, InteractiveElement, IntoElement, LayoutId, ListAlignment,
    ListState, MouseButton, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Style, StyleRefinement, Styled, Subscription, Task, WeakEntity,
    Window, canvas, div, prelude::FluentBuilder, px, relative, size, svg,
};

use super::{
    CopySelection, DeleteSelection, ExtendSelectionDown, ExtendSelectionUp, FindInTranscript,
    SelectionDown, SelectionUp, TRANSCRIPT_CONTEXT, commands, doodles, evidence, export, format,
    home::emphasised,
    player::{self, Player},
    style::{self, COLUMN_WIDTH, Palette, column_padding},
    window::DocumentsWindow,
};
use crate::{
    i18n::tr,
    meetings::{MeetingEvent, Meetings, SpeakerRef},
    theme::{Appearance, Theme},
    ui::{TextInput, TextInputEvent, TextInputState},
};

#[cfg(test)]
pub(super) mod perf_stats {
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub static ROWS_BUILT: AtomicUsize = AtomicUsize::new(0);
    pub static RENDERED_ROWS: AtomicUsize = AtomicUsize::new(0);
    pub static FIND_SCANNED_ROWS: AtomicUsize = AtomicUsize::new(0);
    pub static FIND_MATCH_CHECKS: AtomicUsize = AtomicUsize::new(0);
    pub static FIND_QUERY_READS: AtomicUsize = AtomicUsize::new(0);

    #[derive(Clone, Copy, Debug, Default)]
    pub struct Stats {
        pub rows_built: usize,
        pub rendered_rows: usize,
        pub find_scanned_rows: usize,
        pub find_match_checks: usize,
        pub find_query_reads: usize,
    }

    pub fn reset() {
        ROWS_BUILT.store(0, Ordering::Relaxed);
        RENDERED_ROWS.store(0, Ordering::Relaxed);
        FIND_SCANNED_ROWS.store(0, Ordering::Relaxed);
        FIND_MATCH_CHECKS.store(0, Ordering::Relaxed);
        FIND_QUERY_READS.store(0, Ordering::Relaxed);
    }

    pub fn snapshot() -> Stats {
        Stats {
            rows_built: ROWS_BUILT.load(Ordering::Relaxed),
            rendered_rows: RENDERED_ROWS.load(Ordering::Relaxed),
            find_scanned_rows: FIND_SCANNED_ROWS.load(Ordering::Relaxed),
            find_match_checks: FIND_MATCH_CHECKS.load(Ordering::Relaxed),
            find_query_reads: FIND_QUERY_READS.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnRow {
    pub source: Source,
    pub speaker: Option<String>,
    pub speaker_id: Option<u32>,
    pub label: String,
    /// The label is a stand-in ("Person 2", "Me"), not someone's name, so
    /// renaming starts with it selected and typing replaces it.
    pub placeholder: bool,
    pub color: Option<usize>,
    pub start_ms: u64,
    pub stamp: SharedString,
    pub text: SharedString,
    pub partial: bool,
    pub ids: Vec<String>,
    /// The voice is shown as the user's, so "That's not me" can be offered.
    pub you: bool,
    /// The person said this voice was not them ("That's me" takes it back).
    pub disowned: bool,
    /// Left out of the notes: shown dimmed, never in a summary or Ask.
    pub left_out: bool,
}

impl TurnRow {
    /// The label as drawn: a stand-in when it is someone's real name and
    /// streaming mode is on.
    pub fn shown_label(&self) -> String {
        if self.placeholder {
            self.label.clone()
        } else {
            crate::streaming_mode::person(&self.label).into_owned()
        }
    }

    fn shown_label_shared(&self) -> SharedString {
        if self.placeholder {
            SharedString::from(self.label.as_str())
        } else {
            SharedString::from(crate::streaming_mode::person(&self.label).as_ref())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TRow {
    Minute { minute: u64, label: String },
    Turn(TurnRow),
}

pub fn minute_label(started_at: Option<DateTime<Utc>>, minute: u64) -> String {
    match started_at {
        Some(at) => format::clock(format::local(at + chrono::Duration::minutes(minute as i64))),
        None => format_timestamp(minute * 60_000),
    }
}

pub fn unnamed_user(rows: &[TRow]) -> Option<&TurnRow> {
    let label = tr::documents::transcript::you();
    rows.iter().find_map(|row| match row {
        TRow::Turn(turn) if turn.placeholder && turn.label == label => Some(turn),
        _ => None,
    })
}

#[cfg(test)]
fn filtered_transcript(transcript: &Transcript, hidden: &HashSet<String>) -> Option<Transcript> {
    if hidden.is_empty() || !hidden.iter().any(|id| transcript.get(id).is_some()) {
        return None;
    }
    let mut copy = transcript.clone();
    let ids: Vec<&String> = hidden.iter().collect();
    copy.remove(&ids);
    Some(copy)
}

#[cfg(test)]
fn build_turn_row(
    turn: &TurnRef<'_>,
    colours: &SpeakerColours,
    transcript: &Transcript,
    self_name: Option<&str>,
) -> TurnRow {
    let who = transcript.speaker(turn.source, turn.speaker, turn.speaker_id);
    let label = export::word_speaker(&who, self_name);
    let placeholder = match &who {
        SpeakerLabel::Named(_) => false,
        SpeakerLabel::User => self_name.is_none_or(|n| n.trim().is_empty()),
        SpeakerLabel::Person(_) | SpeakerLabel::Others => true,
    };
    let color = colours.of_parts(turn.source, turn.speaker, turn.speaker_id, &who);
    let voice = turn
        .speaker
        .is_none_or(|n| n.trim().is_empty())
        .then_some(turn.speaker_id)
        .flatten()
        .map(SpeakerId);
    let names = transcript.names();
    let you =
        voice.is_some_and(|id| names.and_then(|n| n.label(id)) == Some(cap_diarize::Label::User));
    let disowned = voice.is_some_and(|id| names.is_some_and(|n| n.is_not_user(id)));
    let left_out = transcript.is_left_out(turn.source, turn.speaker, turn.speaker_id);
    TurnRow {
        source: turn.source,
        speaker: turn.speaker.map(str::to_string),
        speaker_id: turn.speaker_id,
        label,
        placeholder,
        color,
        start_ms: turn.start_ms,
        stamp: SharedString::from(format_timestamp(turn.start_ms)),
        text: SharedString::from(turn.text),
        partial: turn.partial,
        ids: turn
            .utterance_ids
            .iter()
            .map(|id| (*id).to_string())
            .collect(),
        you,
        disowned,
        left_out,
    }
}

#[cfg(test)]
pub fn build_rows(
    transcript: &Transcript,
    started_at: Option<DateTime<Utc>>,
    self_name: Option<&str>,
    hidden: &HashSet<String>,
) -> Vec<TRow> {
    let filtered = filtered_transcript(transcript, hidden);
    let transcript = filtered.as_ref().unwrap_or(transcript);
    let colours = SpeakerColours::new(transcript, self_name);
    let mut rows = Vec::new();
    let mut last_minute = None;
    transcript.visit_turns(|turn| {
        let minute = turn.start_ms / 60_000;
        if last_minute != Some(minute) {
            last_minute = Some(minute);
            rows.push(TRow::Minute {
                minute,
                label: minute_label(started_at, minute),
            });
        }
        rows.push(TRow::Turn(build_turn_row(
            &turn, &colours, transcript, self_name,
        )));
    });
    #[cfg(test)]
    perf_stats::ROWS_BUILT.fetch_add(rows.len(), Ordering::Relaxed);
    rows
}

/// Which colour each speaker in one meeting gets. It is worked out from what
/// the meeting saved (its voices' numbers, their names, the lines' names),
/// never from the order lines arrived in, so a speaker has the same colour
/// live, after Stop and after a relaunch, in the transcript, the name chips
/// and the Ask sheet.
///
/// Slot 0 is "them": the computer's audio before voices are told apart, and
/// the one calendar attendee's voice. Told-apart voices take 1, 2, 3... in
/// the order they were numbered, without gaps; a line moved to a name takes
/// the colour of the voice or person with that name, and a name nobody else
/// has takes the slots from the top down. So no two speakers share a colour
/// until there are more speakers than colours. The user is never coloured.
pub struct SpeakerColours {
    voices: HashMap<u32, Option<usize>>,
    names: HashMap<String, Option<usize>>,
    raw_names: HashMap<String, Option<usize>>,
}

impl SpeakerColours {
    fn empty() -> Self {
        Self {
            voices: HashMap::new(),
            names: HashMap::new(),
            raw_names: HashMap::new(),
        }
    }

    pub fn new(transcript: &Transcript, self_name: Option<&str>) -> Self {
        let key = |name: &str| name.trim().to_lowercase();
        let mut voices: HashMap<u32, Option<usize>> = HashMap::new();
        let mut names: HashMap<String, Option<usize>> = HashMap::new();
        for name in [self_name, transcript.speaker_label_for_source(Source::Mic)]
            .into_iter()
            .flatten()
            .filter(|name| !name.trim().is_empty())
        {
            names.insert(key(name), None);
        }
        if let Some(known) = transcript.names() {
            if let Some(user) = known.user() {
                voices.insert(user.0, None);
            }
            let mut numbered: Vec<(u32, SpeakerId)> =
                known.numbers().iter().map(|(id, n)| (*n, *id)).collect();
            numbered.sort();
            for (rank, (_, id)) in numbered.into_iter().enumerate() {
                voices.entry(id.0).or_insert(Some(rank + 1));
            }
            for (id, name) in known.renames() {
                if let Some(slot) = voices.get(&id.0) {
                    names.entry(key(name)).or_insert(*slot);
                }
            }
            for id in transcript.utterances().iter().filter_map(|u| u.speaker_id) {
                if !voices.contains_key(&id)
                    && let Some(cap_diarize::Label::Named(name)) = known.label(SpeakerId(id))
                {
                    names.entry(key(&name)).or_insert(Some(0));
                }
            }
        }
        let mut alone = 0;
        let mut raw_names: HashMap<String, Option<usize>> = HashMap::new();
        for utterance in transcript.utterances() {
            let Some(name) = utterance
                .speaker
                .as_deref()
                .filter(|n| !n.trim().is_empty())
            else {
                continue;
            };
            let name = name.trim();
            if raw_names.contains_key(name) {
                continue;
            }
            let slot = *names.entry(key(name)).or_insert_with(|| {
                let slot = style::SPEAKER_COLOURS - 1 - alone % style::SPEAKER_COLOURS;
                alone += 1;
                Some(slot)
            });
            raw_names.insert(name.to_string(), slot);
        }
        Self {
            voices,
            names,
            raw_names,
        }
    }

    pub fn of(&self, turn: &cap_meetings::transcript::Turn, who: &SpeakerLabel) -> Option<usize> {
        self.of_parts(turn.source, turn.speaker.as_deref(), turn.speaker_id, who)
    }

    pub fn of_parts(
        &self,
        source: Source,
        speaker: Option<&str>,
        speaker_id: Option<u32>,
        who: &SpeakerLabel,
    ) -> Option<usize> {
        if *who == SpeakerLabel::User {
            return None;
        }
        if let Some(name) = speaker.map(str::trim).filter(|name| !name.is_empty()) {
            if let Some(slot) = self.raw_names.get(name) {
                return *slot;
            }
            return self
                .names
                .get(&name.to_lowercase())
                .copied()
                .unwrap_or(Some(0));
        }
        match speaker_id {
            Some(id) => self.voices.get(&id).copied().unwrap_or(Some(0)),
            None if source == Source::Mic => None,
            None => Some(0),
        }
    }
}

/// What a rename of this line's speaker renames.
pub fn rename_target(turn: &TurnRow) -> SpeakerRef {
    match (turn.speaker.clone(), turn.speaker_id) {
        (Some(named), _) => SpeakerRef::Named(named),
        (None, Some(id)) => SpeakerRef::Id(id),
        (None, None) => SpeakerRef::Source(turn.source),
    }
}

#[cfg(test)]
pub fn common_prefix(old: &[TRow], new: &[TRow]) -> usize {
    old.iter().zip(new).take_while(|(a, b)| a == b).count()
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct RowSplice {
    pub start: usize,
    pub old_len: usize,
    pub new_len: usize,
    #[cfg(test)]
    pub rebuilt_rows: usize,
}

impl RowSplice {
    pub fn changed(&self) -> bool {
        self.new_len > 0 || self.old_len > 0
    }
}

struct ScannedTurn {
    turn: Turn,
    absorbed: Vec<String>,
}

struct ColourDelta {
    names: HashMap<String, i64>,
    voices: HashMap<u32, i64>,
}

pub(super) struct RowProjection {
    transcript_id: u64,
    revision: u64,
    started_at: Option<DateTime<Utc>>,
    self_name: Option<String>,
    hidden_revision: u64,
    colours: SpeakerColours,
    name_counts: HashMap<String, usize>,
    name_first: HashMap<String, (u64, Source, String)>,
    speaker_counts: HashMap<u32, usize>,
    turns: Vec<Turn>,
    turn_absorbed: Vec<Vec<String>>,
    absorbed_owner: HashMap<String, Vec<usize>>,
    turn_rows: Vec<usize>,
    prefix_max_end: Vec<u64>,
    pub(super) rows: Vec<TRow>,
    pub(super) folded: Vec<String>,
    pub(super) rows_built_total: u64,
    pub(super) full_rebuilds: u64,
    pub(super) incremental_updates: u64,
}

impl Default for RowProjection {
    fn default() -> Self {
        Self {
            transcript_id: 0,
            revision: 0,
            started_at: None,
            self_name: None,
            hidden_revision: 0,
            colours: SpeakerColours::empty(),
            name_counts: HashMap::new(),
            name_first: HashMap::new(),
            speaker_counts: HashMap::new(),
            turns: Vec::new(),
            turn_absorbed: Vec::new(),
            absorbed_owner: HashMap::new(),
            turn_rows: Vec::new(),
            prefix_max_end: Vec::new(),
            rows: Vec::new(),
            folded: Vec::new(),
            rows_built_total: 0,
            full_rebuilds: 0,
            incremental_updates: 0,
        }
    }
}

fn speaker_name_key(state: &UtteranceState) -> Option<String> {
    state
        .speaker
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_lowercase)
}

fn turn_row(
    transcript: &Transcript,
    colours: &SpeakerColours,
    self_name: Option<&str>,
    turn: &Turn,
) -> TurnRow {
    let who = transcript.turn_speaker(turn);
    let label = export::word_speaker(&who, self_name);
    let placeholder = match &who {
        SpeakerLabel::Named(_) => false,
        SpeakerLabel::User => self_name.is_none_or(|n| n.trim().is_empty()),
        SpeakerLabel::Person(_) | SpeakerLabel::Others => true,
    };
    let color = colours.of(turn, &who);
    let voice = turn
        .speaker
        .as_deref()
        .is_none_or(|n| n.trim().is_empty())
        .then_some(turn.speaker_id)
        .flatten()
        .map(SpeakerId);
    let names = transcript.names();
    let you =
        voice.is_some_and(|id| names.and_then(|n| n.label(id)) == Some(cap_diarize::Label::User));
    let disowned = voice.is_some_and(|id| names.is_some_and(|n| n.is_not_user(id)));
    let left_out = transcript.turn_left_out(turn);
    let partial = turn
        .utterance_ids
        .iter()
        .any(|id| transcript.get(id).is_some_and(|u| !u.is_final));
    TurnRow {
        source: turn.source,
        speaker: turn.speaker.clone(),
        speaker_id: turn.speaker_id,
        label,
        placeholder,
        color,
        start_ms: turn.start_ms,
        stamp: SharedString::from(format_timestamp(turn.start_ms)),
        text: SharedString::from(turn.text.as_str()),
        partial,
        ids: turn.utterance_ids.clone(),
        you,
        disowned,
        left_out,
    }
}

fn scan_turns(
    utterances: &[Utterance],
    hidden: &HashSet<String>,
    absorbed_owner: &HashMap<String, Vec<usize>>,
    prefix_turns: usize,
    from: usize,
) -> Vec<ScannedTurn> {
    let mut out: Vec<ScannedTurn> = Vec::new();
    let mut included: HashSet<usize> = HashSet::new();
    for index in from..utterances.len() {
        let u = &utterances[index];
        if hidden.contains(&u.id) {
            continue;
        }
        if absorbed_owner
            .get(&u.id)
            .is_some_and(|owners| owners.iter().any(|owner| *owner < prefix_turns))
        {
            continue;
        }
        if included.contains(&index) || u.text.trim().is_empty() {
            continue;
        }
        let filled = filled_pauses_at(utterances, index, |other| hidden.contains(&other.id));
        let (text, inserts) = match &filled {
            Some((text, inserts)) => (text.trim(), inserts.as_slice()),
            None => (u.text.trim(), &[][..]),
        };
        for &i in inserts {
            included.insert(i);
        }
        let ids =
            std::iter::once(u.id.clone()).chain(inserts.iter().map(|&i| utterances[i].id.clone()));
        let absorbed: Vec<String> = inserts.iter().map(|&i| utterances[i].id.clone()).collect();
        if let Some(last) = out.last_mut()
            && last.turn.source == u.source
            && last.turn.speaker == u.speaker
            && last.turn.speaker_id == u.speaker_id
            && u.start_ms.saturating_sub(last.turn.end_ms) < TURN_GAP_MS
        {
            last.turn.text.push(' ');
            last.turn.text.push_str(text);
            last.turn.end_ms = last.turn.end_ms.max(u.end_ms);
            last.turn.utterance_ids.extend(ids);
            last.absorbed.extend(absorbed);
            continue;
        }
        out.push(ScannedTurn {
            turn: Turn {
                source: u.source,
                speaker: u.speaker.clone(),
                speaker_id: u.speaker_id,
                start_ms: u.start_ms,
                end_ms: u.end_ms,
                text: text.to_string(),
                utterance_ids: ids.collect(),
            },
            absorbed,
        });
    }
    out
}

impl RowProjection {
    fn mark_dirty(&self, start: u64, end: u64, dirty_min: &mut usize) {
        let turns = &self.turns;
        if turns.is_empty() {
            return;
        }
        let upper = turns.partition_point(|t| t.start_ms <= end.saturating_add(TURN_GAP_MS));
        let lower = self
            .prefix_max_end
            .partition_point(|m| m.saturating_add(TURN_GAP_MS) < start);
        if lower < upper {
            *dirty_min = (*dirty_min).min(lower);
        }
        if upper < turns.len() {
            *dirty_min = (*dirty_min).min(upper);
        }
    }

    fn colour_delta(&self, changes: &[Change]) -> Option<ColourDelta> {
        let mut delta = ColourDelta {
            names: HashMap::new(),
            voices: HashMap::new(),
        };
        for change in changes {
            let Change::Utterance { id, old, new } = change else {
                return None;
            };
            if let (Some(before), Some(after)) = (old, new)
                && before.speaker == after.speaker
                && before.speaker_id == after.speaker_id
                && before.start_ms == after.start_ms
                && before.source == after.source
            {
                continue;
            }
            let old_order = old
                .as_ref()
                .map(|state| (state.start_ms, state.source, id.clone()));
            let new_order = new
                .as_ref()
                .map(|state| (state.start_ms, state.source, id.clone()));
            let old_key = old.as_ref().and_then(speaker_name_key);
            let new_key = new.as_ref().and_then(speaker_name_key);
            if let Some(key) = &old_key {
                *delta.names.entry(key.clone()).or_default() -= 1;
            }
            if let Some(key) = &new_key {
                *delta.names.entry(key.clone()).or_default() += 1;
            }
            if let Some(state) = old
                && let Some(voice) = state.speaker_id
            {
                *delta.voices.entry(voice).or_default() -= 1;
            }
            if let Some(state) = new
                && let Some(voice) = state.speaker_id
            {
                *delta.voices.entry(voice).or_default() += 1;
            }
            let same_order_same_key = old_key == new_key && old_order == new_order;
            if same_order_same_key {
                continue;
            }
            if let Some(key) = &old_key
                && let Some(order) = &old_order
                && self.name_first.get(key).is_some_and(|first| first == order)
            {
                return None;
            }
            if let Some(key) = &new_key
                && let Some(order) = &new_order
            {
                match self.name_first.get(key) {
                    None => return None,
                    Some(first) if order < first => return None,
                    Some(_) => {}
                }
            }
        }
        for (key, amount) in &delta.names {
            let before = self.name_counts.get(key).copied().unwrap_or(0) as i64;
            let after = before + amount;
            if after < 0 || (before == 0) != (after == 0) {
                return None;
            }
        }
        for (voice, amount) in &delta.voices {
            let before = self.speaker_counts.get(voice).copied().unwrap_or(0) as i64;
            let after = before + amount;
            if after < 0 || (before == 0) != (after == 0) {
                return None;
            }
        }
        Some(delta)
    }

    fn apply_counts(&mut self, delta: ColourDelta) {
        for (key, amount) in delta.names {
            let entry = self.name_counts.entry(key.clone()).or_default();
            *entry = (*entry as i64 + amount) as usize;
            if *entry == 0 {
                self.name_counts.remove(&key);
            }
        }
        for (voice, amount) in delta.voices {
            let entry = self.speaker_counts.entry(voice).or_default();
            *entry = (*entry as i64 + amount) as usize;
            if *entry == 0 {
                self.speaker_counts.remove(&voice);
            }
        }
    }

    pub(super) fn sync(
        &mut self,
        transcript: &Transcript,
        started_at: Option<DateTime<Utc>>,
        self_name: Option<&str>,
        hidden: &HashSet<String>,
        hidden_revision: u64,
    ) -> RowSplice {
        let meta_same = self.transcript_id == transcript.identity()
            && self.started_at == started_at
            && self.self_name.as_deref() == self_name
            && self.hidden_revision == hidden_revision;
        if meta_same && self.revision == transcript.revision() {
            return RowSplice::default();
        }
        if meta_same && let Some(changes) = transcript.changes_since(self.revision) {
            if changes.is_empty() {
                self.revision = transcript.revision();
                return RowSplice::default();
            }
            if changes.len() <= 256
                && !changes.iter().any(|change| matches!(change, Change::Reset))
                && let Some(splice) = self.try_incremental(transcript, changes, self_name, hidden)
            {
                return splice;
            }
        }
        self.rebuild_full(transcript, started_at, self_name, hidden, hidden_revision)
    }

    fn try_incremental(
        &mut self,
        transcript: &Transcript,
        changes: &[Change],
        self_name: Option<&str>,
        hidden: &HashSet<String>,
    ) -> Option<RowSplice> {
        let delta = self.colour_delta(changes)?;
        let old_turns_len = self.turns.len();
        let mut dirty_min = old_turns_len;
        for change in changes {
            let Change::Utterance { old, new, .. } = change else {
                return None;
            };
            if let Some(state) = old {
                self.mark_dirty(state.start_ms, state.end_ms, &mut dirty_min);
            }
            if let Some(state) = new {
                self.mark_dirty(state.start_ms, state.end_ms, &mut dirty_min);
            }
        }
        let start_turn = if old_turns_len == 0 || dirty_min == 0 {
            0
        } else {
            (dirty_min - 1).min(old_turns_len - 1)
        };
        let trusted = old_turns_len > 0 && start_turn < dirty_min;
        let from = if start_turn == 0 || old_turns_len == 0 {
            0
        } else {
            let primary = self.turns[start_turn].utterance_ids.first()?;
            transcript.index_of(primary)?
        };
        let scanned = scan_turns(
            transcript.utterances(),
            hidden,
            &self.absorbed_owner,
            start_turn,
            from,
        );
        if trusted {
            let first = scanned.first()?;
            if first.turn != self.turns[start_turn]
                || first.absorbed != self.turn_absorbed[start_turn]
            {
                return None;
            }
        }
        let old_rows_len = self.rows.len();
        let mut minute_state = if start_turn > 0 {
            self.turns
                .get(start_turn - 1)
                .map(|turn| turn.start_ms / 60_000)
        } else {
            None
        };
        let prefix_rows = if start_turn < old_turns_len {
            let row = self.turn_rows[start_turn];
            if minute_state == Some(self.turns[start_turn].start_ms / 60_000) {
                row
            } else {
                row.saturating_sub(1)
            }
        } else {
            old_rows_len
        };
        let mut new_rows = Vec::with_capacity(scanned.len() + 1);
        let mut new_folded = Vec::with_capacity(scanned.len() + 1);
        let mut new_turn_rows = Vec::with_capacity(scanned.len());
        for scanned_turn in &scanned {
            let minute = scanned_turn.turn.start_ms / 60_000;
            if minute_state != Some(minute) {
                new_rows.push(TRow::Minute {
                    minute,
                    label: minute_label(self.started_at, minute),
                });
                new_folded.push(String::new());
                minute_state = Some(minute);
            }
            let row = turn_row(transcript, &self.colours, self_name, &scanned_turn.turn);
            new_turn_rows.push(prefix_rows + new_rows.len());
            new_folded.push(scanned_turn.turn.text.to_lowercase());
            new_rows.push(TRow::Turn(row));
        }
        let rows_equal = self.rows[prefix_rows..] == new_rows[..];
        for turn_index in start_turn..self.turns.len() {
            for id in &self.turn_absorbed[turn_index] {
                if let Some(owners) = self.absorbed_owner.get_mut(id) {
                    owners.retain(|owner| *owner != turn_index);
                }
                if self.absorbed_owner.get(id).is_some_and(Vec::is_empty) {
                    self.absorbed_owner.remove(id);
                }
            }
        }
        self.turns.truncate(start_turn);
        self.turn_absorbed.truncate(start_turn);
        self.turn_rows.truncate(start_turn);
        self.prefix_max_end.truncate(start_turn);
        let mut max_end = self.prefix_max_end.last().copied().unwrap_or(0);
        let base_turn = self.turns.len();
        for (offset, scanned_turn) in scanned.into_iter().enumerate() {
            max_end = max_end.max(scanned_turn.turn.end_ms);
            self.prefix_max_end.push(max_end);
            for id in &scanned_turn.absorbed {
                self.absorbed_owner
                    .entry(id.clone())
                    .or_default()
                    .push(base_turn + offset);
            }
            self.turns.push(scanned_turn.turn);
            self.turn_absorbed.push(scanned_turn.absorbed);
        }
        self.turn_rows.extend(new_turn_rows);
        self.apply_counts(delta);
        self.revision = transcript.revision();
        self.rows_built_total = self.rows_built_total.saturating_add(new_rows.len() as u64);
        #[cfg(test)]
        perf_stats::ROWS_BUILT.fetch_add(new_rows.len(), Ordering::Relaxed);
        self.incremental_updates = self.incremental_updates.saturating_add(1);
        if rows_equal {
            return Some(RowSplice::default());
        }
        let new_len = new_rows.len();
        self.rows.truncate(prefix_rows);
        self.rows.extend(new_rows);
        self.folded.truncate(prefix_rows);
        self.folded.extend(new_folded);
        Some(RowSplice {
            start: prefix_rows,
            old_len: old_rows_len - prefix_rows,
            new_len,
            #[cfg(test)]
            rebuilt_rows: new_len,
        })
    }

    fn rebuild_full(
        &mut self,
        transcript: &Transcript,
        started_at: Option<DateTime<Utc>>,
        self_name: Option<&str>,
        hidden: &HashSet<String>,
        hidden_revision: u64,
    ) -> RowSplice {
        let old_rows_len = self.rows.len();
        let colours = SpeakerColours::new(transcript, self_name);
        let mut raw_counts: HashMap<&str, usize> = HashMap::new();
        let mut raw_first: HashMap<&str, (u64, Source, String)> = HashMap::new();
        let mut speaker_counts: HashMap<u32, usize> = HashMap::new();
        for u in transcript.utterances() {
            if let Some(raw) = u.speaker.as_deref() {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    *raw_counts.entry(trimmed).or_default() += 1;
                    let order = (u.start_ms, u.source, u.id.clone());
                    raw_first
                        .entry(trimmed)
                        .and_modify(|first| {
                            if order < *first {
                                *first = order.clone();
                            }
                        })
                        .or_insert(order);
                }
            }
            if let Some(id) = u.speaker_id {
                *speaker_counts.entry(id).or_default() += 1;
            }
        }
        let mut name_counts: HashMap<String, usize> = HashMap::new();
        let mut name_first: HashMap<String, (u64, Source, String)> = HashMap::new();
        for (raw, count) in raw_counts {
            let key = raw.to_lowercase();
            *name_counts.entry(key.clone()).or_default() += count;
            if let Some(first) = raw_first.get(raw) {
                name_first
                    .entry(key)
                    .and_modify(|existing| {
                        if first < existing {
                            *existing = first.clone();
                        }
                    })
                    .or_insert_with(|| first.clone());
            }
        }
        let scanned = scan_turns(transcript.utterances(), hidden, &HashMap::new(), 0, 0);
        let mut turns = Vec::with_capacity(scanned.len());
        let mut turn_absorbed = Vec::with_capacity(scanned.len());
        let mut turn_rows = Vec::with_capacity(scanned.len());
        let mut prefix_max_end = Vec::with_capacity(scanned.len());
        let mut absorbed_owner: HashMap<String, Vec<usize>> = HashMap::new();
        let mut rows: Vec<TRow> = Vec::new();
        let mut folded: Vec<String> = Vec::new();
        let mut minute_state = None;
        let mut max_end = 0u64;
        for (turn_index, scanned_turn) in scanned.into_iter().enumerate() {
            let minute = scanned_turn.turn.start_ms / 60_000;
            if minute_state != Some(minute) {
                rows.push(TRow::Minute {
                    minute,
                    label: minute_label(started_at, minute),
                });
                folded.push(String::new());
                minute_state = Some(minute);
            }
            for id in &scanned_turn.absorbed {
                absorbed_owner
                    .entry(id.clone())
                    .or_default()
                    .push(turn_index);
            }
            turn_rows.push(rows.len());
            folded.push(scanned_turn.turn.text.to_lowercase());
            let row = turn_row(transcript, &colours, self_name, &scanned_turn.turn);
            rows.push(TRow::Turn(row));
            max_end = max_end.max(scanned_turn.turn.end_ms);
            prefix_max_end.push(max_end);
            turns.push(scanned_turn.turn);
            turn_absorbed.push(scanned_turn.absorbed);
        }
        let changed = self.rows != rows;
        self.transcript_id = transcript.identity();
        self.revision = transcript.revision();
        self.started_at = started_at;
        self.self_name = self_name.map(str::to_string);
        self.hidden_revision = hidden_revision;
        self.colours = colours;
        self.name_counts = name_counts;
        self.name_first = name_first;
        self.speaker_counts = speaker_counts;
        self.turns = turns;
        self.turn_absorbed = turn_absorbed;
        self.absorbed_owner = absorbed_owner;
        self.turn_rows = turn_rows;
        self.prefix_max_end = prefix_max_end;
        self.rows_built_total = self.rows_built_total.saturating_add(rows.len() as u64);
        #[cfg(test)]
        perf_stats::ROWS_BUILT.fetch_add(rows.len(), Ordering::Relaxed);
        self.full_rebuilds = self.full_rebuilds.saturating_add(1);
        if !changed {
            return RowSplice::default();
        }
        self.rows = rows;
        self.folded = folded;
        RowSplice {
            start: 0,
            old_len: old_rows_len,
            new_len: self.rows.len(),
            #[cfg(test)]
            rebuilt_rows: self.rows.len(),
        }
    }
}

pub(super) fn matched_rows(folded: &[String], query: &str) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    folded
        .iter()
        .enumerate()
        .filter(|(_, text)| text.contains(query))
        .map(|(index, _)| index)
        .collect()
}

pub(super) fn splice_matches(
    mut old: Vec<usize>,
    folded: &[String],
    query: &str,
    start: usize,
    old_end: usize,
    new_len: usize,
) -> Vec<usize> {
    if query.is_empty() {
        old.clear();
        return old;
    }
    let prefix_end = old.partition_point(|&index| index < start);
    let tail_start = old.partition_point(|&index| index < old_end);
    if tail_start == old.len() {
        old.truncate(prefix_end);
        for (offset, text) in folded[start..start + new_len].iter().enumerate() {
            if text.contains(query) {
                old.push(start + offset);
            }
        }
        return old;
    }
    let delta = new_len as isize - (old_end - start) as isize;
    let tail: Vec<usize> = old[tail_start..]
        .iter()
        .filter_map(|&index| {
            let shifted = index as isize + delta;
            (shifted >= 0).then_some(shifted as usize)
        })
        .collect();
    old.truncate(prefix_end);
    for (offset, text) in folded[start..start + new_len].iter().enumerate() {
        if text.contains(query) {
            old.push(start + offset);
        }
    }
    old.extend(tail);
    old
}

struct Find {
    input: Entity<TextInputState>,
    query: String,
    folded_query: String,
    matches: Vec<usize>,
    matched: Vec<bool>,
    current: usize,
    _subscription: Subscription,
}

pub struct TranscriptView {
    root: WeakEntity<DocumentsWindow>,
    palette: Palette,
    doc_id: Option<String>,
    meta: Option<DocMeta>,
    focus: FocusHandle,
    list: ListState,
    projection: RowProjection,
    rows_revision: u64,
    hidden_revision: u64,
    passages: Arc<Vec<evidence::Passage>>,
    audio_revision: u64,
    live: bool,
    loaded: bool,
    hidden: HashSet<String>,
    pending_delete: Vec<String>,
    selection: Option<(usize, usize)>,
    renaming: Option<Rename>,
    /// Names the meeting's words suggest for its numbered voices ("I'm
    /// Kristen"), offered beside "Person n" for one click.
    suggestions: Rc<HashMap<u32, String>>,
    names_offer_hidden: bool,
    find: Option<Find>,
    load: Option<Task<()>>,
    player: Option<Player>,
    player_tick: Option<Task<()>>,
    scrubber: Rc<Cell<Bounds<Pixels>>>,
    width: f32,
    inline: bool,
    shown_at: std::time::Instant,
    /// The row and byte under the pointer in a line's text, for "Always
    /// spell as" on right-click.
    hover: Rc<Cell<Option<(usize, usize)>>>,
    spell: Option<Spell>,
    /// Items the page puts ahead of the lines (its title, the summary), so
    /// the note and its transcript share one scroll. All but the last are
    /// laid over spacers by [`PageScroll`] rather than drawn by the list.
    lead: Option<Lead>,
    /// The lines of the page's one scroll as a view of their own, so a key
    /// typed in the summary above them does not repaint them.
    lines: Option<Entity<LinesView>>,
    /// Heights of the page's items that float over the lines (all but the
    /// last), each over a spacer of its height at the top of the list.
    lead_height: Spacers,
    /// Width the page's first item is laid out at.
    lead_width: Rc<Cell<Pixels>>,
    /// Bumped on every change, so the lines know when to repaint.
    revision: u64,
    lines_drawn: Rc<Cell<Option<u64>>>,
    #[cfg(any(test, debug_assertions))]
    lead_resizes: Rc<Cell<usize>>,
    /// The page shows only the transcript's heading. Saved per user when
    /// toggled; a source clicked, Find or Show Transcript opens it for the
    /// page in view without changing what is saved.
    collapsed: bool,
    /// Lines a point in the notes came from, lit while it is hovered.
    lit: Option<Lit>,
    lit_serial: u64,
    #[cfg(debug_assertions)]
    debug_live: bool,
    /// Under a live transcript on a computer too slow for live captions.
    cue: Entity<ListeningCue>,
    /// A screen reader is reading this window, the window has focus and the
    /// transcript is open: finished live lines are announced through
    /// `announcer`. Nothing is gathered for it otherwise, and nothing is read
    /// while the window is in the background.
    a11y: bool,
    announcer: super::announce::Announcer,
    announce_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// One calm line under a live transcript on a computer too slow for live
/// captions, while someone speaks and nothing new has shown for a few
/// seconds (`Meetings::listening_cue`). It repaints only when it shows,
/// hides or its level step changes, never with every level reading, and
/// the next words take it away.
pub struct ListeningCue {
    palette: Palette,
    on: bool,
    step: u8,
    _subscription: Option<Subscription>,
}

impl ListeningCue {
    fn new(palette: Palette, cx: &mut Context<Self>) -> Self {
        let subscription = Meetings::try_global(cx).map(|meetings| {
            cx.subscribe(&meetings, |this, meetings, event: &MeetingEvent, cx| {
                if matches!(
                    event,
                    MeetingEvent::ActiveChanged
                        | MeetingEvent::TranscriptChanged { .. }
                        | MeetingEvent::RecordingStopped { .. }
                ) {
                    this.update(&meetings, cx);
                }
            })
        });
        let forced = Self::forced();
        Self {
            palette,
            on: forced,
            step: if forced { 2 } else { 0 },
            _subscription: subscription,
        }
    }

    /// Debug builds: `CAP_GPUI_DEBUG_LISTENING_CUE=1` shows it (screenshots).
    fn forced() -> bool {
        cfg!(debug_assertions)
            && std::env::var("CAP_GPUI_DEBUG_LISTENING_CUE").is_ok_and(|v| v.trim() == "1")
    }

    fn update(&mut self, meetings: &Entity<Meetings>, cx: &mut Context<Self>) {
        if Self::forced() {
            return;
        }
        let meetings = meetings.read(cx);
        let on = meetings.listening_cue();
        let step = match (on, meetings.active()) {
            (true, Some(active)) => crate::meetings_ui::live::model::meter_step(
                active.mic.level.max(active.system.level),
            ),
            _ => 0,
        };
        if (on, step) != (self.on, self.step) {
            self.on = on;
            self.step = step;
            cx.notify();
        }
    }

    fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        self.palette = palette;
        if self.on {
            cx.notify();
        }
    }
}

impl Render for ListeningCue {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if !self.on {
            return div().into_any_element();
        }
        let palette = self.palette;
        let bars = crate::meetings_ui::live::model::meter_bars(self.step.max(1));
        let pill = div()
            .id("listening-cue")
            .h(px(28.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded_full()
            .bg(palette.capsule)
            .border_1()
            .border_color(palette.capsule_border)
            .text_size(px(12.))
            .text_color(palette.muted)
            .child(
                div()
                    .h(px(10.))
                    .flex()
                    .items_end()
                    .gap(px(2.))
                    .children(bars.map(|bar| {
                        div()
                            .w(px(2.))
                            .h(px(10. * bar))
                            .rounded_full()
                            .bg(palette.faint)
                    })),
            )
            .child(tr::documents::transcript::listening_slow());
        div()
            .w_full()
            .flex_none()
            .flex()
            .justify_center()
            .pt(px(4.))
            .pb(px(10.))
            .child(pill)
            .into_any_element()
    }
}

pub type LeadRender = Rc<dyn Fn(usize, &mut Window, &mut App) -> AnyElement>;

/// Heights of the page's floating items, by index.
type Spacers = Rc<std::cell::RefCell<Vec<Pixels>>>;

struct Lead {
    count: usize,
    render: LeadRender,
    /// Room after the last line so it clears the page's bottom bar.
    tail: f32,
}

struct Lit {
    ids: HashSet<String>,
    serial: u64,
}

const LIT_FADE: Duration = Duration::from_millis(160);

/// The small "Always spell as" popover over a transcript word.
/// A speaker's name as a small pill in their colour: the place to click to
/// rename them. `hint` is a name the meeting suggests, shown softly inside.
pub fn speaker_badge(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    hint: Option<String>,
    color: gpui::Hsla,
    active: bool,
    palette: &Palette,
) -> gpui::Stateful<gpui::Div> {
    let tint = |a: f32| gpui::Hsla { a, ..color };
    let muted = palette.muted;
    let tip = tr::documents::transcript::rename_hint();
    let label = label.into();
    div()
        .id(id)
        .h(px(22.))
        .px(px(9.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(6.))
        .rounded_full()
        .bg(tint(if active { 0.24 } else { 0.12 }))
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .cursor_pointer()
        .hover(move |s| s.bg(tint(0.2)))
        .tooltip(move |_, cx| crate::ui::Tooltip::new(&Theme::new(Appearance::Dark), tip).view(cx))
        .child(label)
        .children(hint.map(|hint| {
            div()
                .font_weight(FontWeight::NORMAL)
                .text_color(muted)
                .child(hint)
        }))
}

/// The popover a speaker's name badge opens: the name, names the meeting
/// suggests, "Same person as" and "Just this line".
struct Rename {
    turn: TurnRow,
    input: Entity<TextInputState>,
    /// Where the badge was clicked, in window coordinates.
    at: gpui::Point<Pixels>,
    /// Only the clicked line moves to the typed name; the voice keeps its own.
    line_only: bool,
    /// "That's not me" and "Leave this voice out of the notes", reached
    /// with Tab from the name field.
    choices: [FocusHandle; 2],
    _subscription: Subscription,
}

struct Spell {
    wrong: String,
    at: gpui::Point<Pixels>,
    input: Entity<TextInputState>,
    _subscription: Subscription,
}

/// The word (letters, digits and inner apostrophes or hyphens) around a byte
/// of a line, without punctuation or a possessive.
pub fn word_at(text: &str, at: usize) -> Option<String> {
    let at = at.min(text.len());
    let is_word = |c: char| c.is_alphanumeric() || c == '\'' || c == '\u{2019}' || c == '-';
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(at, |(i, _)| i);
    let end = text[at..]
        .char_indices()
        .find(|(_, c)| !is_word(*c))
        .map_or(text.len(), |(i, _)| at + i);
    let word = text[start..end].trim_matches(|c: char| !c.is_alphanumeric());
    // "Kap's" is the word Kap: the dictionary keeps possessives itself.
    let word = ["'s", "\u{2019}s"]
        .iter()
        .find_map(|tail| word.strip_suffix(tail).filter(|w| !w.is_empty()))
        .unwrap_or(word);
    (!word.is_empty()).then(|| word.to_string())
}

impl TranscriptView {
    pub fn new(
        root: WeakEntity<DocumentsWindow>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(meetings) = Meetings::try_global(cx) {
            subscriptions.push(
                cx.subscribe(&meetings, |this, _, event: &MeetingEvent, cx| match event {
                    MeetingEvent::TranscriptChanged { doc_id }
                        if Some(doc_id) == this.doc_id.as_ref() =>
                    {
                        this.refresh(cx)
                    }
                    MeetingEvent::RecordingStarted { doc_id }
                    | MeetingEvent::RecordingStopped { doc_id, .. }
                        if Some(doc_id) == this.doc_id.as_ref() =>
                    {
                        this.refresh(cx)
                    }
                    _ => {}
                }),
            );
        }
        let cue = cx.new(|cx| ListeningCue::new(palette, cx));
        let list = ListState::new(0, ListAlignment::Top, px(600.));
        let weak = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            weak.update(cx, |this, cx| this.changed(cx)).ok();
        });
        Self {
            root,
            palette,
            doc_id: None,
            meta: None,
            focus: cx.focus_handle(),
            list,
            projection: RowProjection::default(),
            rows_revision: 0,
            hidden_revision: 0,
            passages: Arc::default(),
            audio_revision: 0,
            live: false,
            loaded: false,
            hidden: HashSet::new(),
            pending_delete: Vec::new(),
            selection: None,
            renaming: None,
            suggestions: Rc::new(HashMap::new()),
            names_offer_hidden: crate::store::store_section("meetings")
                .get(NAMES_OFFER_KEY)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            find: None,
            load: None,
            player: None,
            player_tick: None,
            scrubber: Rc::new(Cell::new(Bounds::default())),
            width: 800.,
            inline: false,
            shown_at: std::time::Instant::now(),
            hover: Rc::new(Cell::new(None)),
            spell: None,
            lead: None,
            lines: None,
            lead_height: Rc::new(std::cell::RefCell::new(Vec::new())),
            lead_width: Rc::new(Cell::new(px(0.))),
            revision: 0,
            lines_drawn: Rc::new(Cell::new(None)),
            #[cfg(any(test, debug_assertions))]
            lead_resizes: Rc::new(Cell::new(0)),
            collapsed: saved_collapsed(),
            lit: None,
            lit_serial: 0,
            #[cfg(debug_assertions)]
            debug_live: false,
            cue,
            a11y: false,
            announcer: Default::default(),
            announce_task: None,
            _subscriptions: subscriptions,
        }
    }

    /// Every change goes through here rather than a bare notify, so the
    /// page's lines repaint exactly when something they show changed.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        self.revision = self.revision.wrapping_add(1);
        cx.notify();
    }

    pub fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        self.palette = palette;
        self.cue.update(cx, |cue, cx| cue.set_palette(palette, cx));
        self.changed(cx);
    }

    pub fn set_width(&mut self, width: f32, cx: &mut Context<Self>) {
        if (self.width - width).abs() > 0.5 {
            self.width = width;
            self.changed(cx);
        }
    }

    /// Shown in the page itself rather than the bottom panel, so the sticky
    /// minute label takes the page colour.
    pub fn set_inline(&mut self, inline: bool, cx: &mut Context<Self>) {
        if self.inline != inline {
            self.inline = inline;
            self.changed(cx);
        }
    }

    pub fn set_doc(&mut self, meta: Option<DocMeta>, cx: &mut Context<Self>) {
        let id = meta.as_ref().map(|m| m.id.clone());
        let changed = id != self.doc_id;
        self.meta = meta;
        if !changed {
            return;
        }
        self.commit_hidden(cx);
        self.hidden.clear();
        self.hidden_revision = self.hidden_revision.wrapping_add(1);
        self.doc_id = id;
        self.projection = RowProjection::default();
        self.rows_revision = self.rows_revision.wrapping_add(1);
        self.passages = Arc::default();
        self.selection = None;
        self.renaming = None;
        self.find = None;
        self.loaded = false;
        self.player = None;
        self.player_tick = None;
        self.shown_at = std::time::Instant::now();
        #[cfg(debug_assertions)]
        {
            self.debug_live = false;
        }
        self.lit = None;
        self.collapsed = saved_collapsed();
        self.list
            .reset(self.lead_count() + usize::from(self.lead.is_some()));
        self.load_player(cx);
        self.refresh(cx);
    }

    pub fn update_meta(&mut self, meta: DocMeta, cx: &mut Context<Self>) {
        let audio_changed = self
            .meta
            .as_ref()
            .and_then(|m| m.meeting.as_ref())
            .map(|m| (&m.audio, m.extra.get("audioParts")))
            != meta
                .meeting
                .as_ref()
                .map(|m| (&m.audio, m.extra.get("audioParts")));
        self.meta = Some(meta);
        if audio_changed {
            self.player = None;
            self.player_tick = None;
            self.audio_revision = self.audio_revision.wrapping_add(1);
            self.load_player(cx);
        }
        self.changed(cx);
    }

    fn load_player(&mut self, cx: &mut Context<Self>) {
        let Some(meta) = self.meta.as_ref() else {
            return;
        };
        let Some(meeting) = meta.meeting.as_ref().filter(|m| !m.audio.is_empty()) else {
            self.player = None;
            return;
        };
        if self.player.is_some() {
            return;
        }
        let Some(library) = super::store::library(cx) else {
            return;
        };
        let parts = player::parts(&library, &meta.id, meeting);
        if parts.is_empty() {
            return;
        }
        self.player = Some(Player::new(parts, meeting.duration_ms));
    }

    fn started_at(&self) -> Option<DateTime<Utc>> {
        self.meta
            .as_ref()
            .and_then(|m| m.meeting.as_ref())
            .and_then(|m| m.started_at)
    }

    fn self_name(&self) -> Option<String> {
        self.meta.as_ref().and_then(export::self_name)
    }

    /// Reads the waiting live lines once their turn comes (see `Announcer`).
    fn schedule_announcement(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        let Some(wait) = self.announcer.due(now) else {
            return;
        };
        if wait.is_zero() {
            if self.announcer.flush(now) {
                cx.notify();
            }
            return;
        }
        if self.announce_task.is_some() {
            return;
        }
        self.announce_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                this.announce_task = None;
                this.schedule_announcement(cx);
            })
            .ok();
        }));
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.doc_id.clone() else {
            return;
        };
        let started_at = self.started_at();
        let self_name = self.self_name();
        let announce = self.a11y;
        let projection = &mut self.projection;
        let hidden = &self.hidden;
        let hidden_revision = self.hidden_revision;
        let live_rows = Meetings::try_global(cx).and_then(|meetings| {
            meetings.update(cx, |m, _| {
                if !m.is_finishing(&id) {
                    return None;
                }
                let transcript = m.transcript(&id)?;
                let splice = projection.sync(
                    &transcript,
                    started_at,
                    self_name.as_deref(),
                    hidden,
                    hidden_revision,
                );
                let finals: Option<Vec<(String, String)>> = announce.then(|| {
                    transcript
                        .utterances()
                        .iter()
                        .filter(|u| u.is_final)
                        .map(|u| (u.id.clone(), u.text.clone()))
                        .collect()
                });
                Some((splice, finals))
            })
        });
        let recording = Meetings::try_global(cx)
            .and_then(|m| m.read(cx).active().map(|a| a.doc_id == id))
            .unwrap_or(false);
        if let Some((splice, finals)) = live_rows {
            self.load = None;
            if !self.passages.is_empty() {
                self.passages = Arc::default();
                self.changed(cx);
            }
            if let Some(finals) = finals
                && self.announcer.observe(&id, &self.projection.rows, &finals)
            {
                self.schedule_announcement(cx);
            }
            if recording != self.live {
                self.live = recording;
                self.list
                    .set_follow_mode(if recording && !self.collapsed() {
                        gpui::FollowMode::Tail
                    } else {
                        gpui::FollowMode::Normal
                    });
            }
            self.loaded = true;
            self.apply_splice(splice, cx);
            return;
        }
        if self.live {
            self.live = false;
            self.list.set_follow_mode(gpui::FollowMode::Normal);
        }
        let task = commands::load_transcript(&id, cx);
        self.load = Some(cx.spawn(async move |this, cx| {
            let transcript = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.doc_id.as_deref() != Some(id.as_str()) {
                    return;
                }
                let splice = this.projection.sync(
                    &transcript,
                    started_at,
                    self_name.as_deref(),
                    &this.hidden,
                    this.hidden_revision,
                );
                let passages = evidence::passages(&transcript, &this.hidden);
                if *this.passages != passages {
                    this.passages = Arc::new(passages);
                    this.changed(cx);
                }
                this.loaded = true;
                let suggestions: HashMap<u32, String> = this
                    .meta
                    .as_ref()
                    .map(|meta| {
                        crate::meetings::speakers::name_guesses(&transcript, meta)
                            .into_iter()
                            .map(|(id, name, _)| (id, name))
                            .collect()
                    })
                    .unwrap_or_default();
                if *this.suggestions != suggestions {
                    this.suggestions = Rc::new(suggestions);
                    this.changed(cx);
                }
                this.apply_splice(splice, cx);
            })
            .ok();
        }));
    }

    fn apply_splice(&mut self, splice: RowSplice, cx: &mut Context<Self>) {
        if !splice.changed() {
            return;
        }
        let lead = self.lead_count();
        if !self.collapsed() {
            self.list.splice(
                lead + splice.start..lead + splice.start + splice.old_len,
                splice.new_len,
            );
        }
        self.rows_revision = self.rows_revision.wrapping_add(1);
        if let Some((a, b)) = self.selection
            && (a.max(b) >= self.projection.rows.len())
        {
            self.selection = None;
        }
        self.sync_find_after_splice(
            splice.start,
            splice.start + splice.old_len,
            splice.new_len,
            cx,
        );
        self.changed(cx);
    }

    pub fn reveal(&mut self, cx: &mut Context<Self>) {
        self.shown_at = std::time::Instant::now();
        if self.live && !self.collapsed() {
            self.list.set_follow_mode(gpui::FollowMode::Tail);
            self.list.scroll_to_end();
        }
        self.changed(cx);
    }

    fn is_live(&self) -> bool {
        #[cfg(debug_assertions)]
        if self.debug_live {
            return true;
        }
        self.live
    }

    /// The last few lines, newest last: who (and their colour), what, and
    /// whether the words may still change.
    pub fn latest(&self, n: usize) -> Vec<(String, gpui::Hsla, String, bool, String)> {
        let mut out: Vec<_> = self
            .projection
            .rows
            .iter()
            .rev()
            .filter_map(|row| match row {
                TRow::Turn(turn) if !turn.text.trim().is_empty() => Some((
                    turn.shown_label(),
                    match turn.color {
                        None => self.palette.accent,
                        Some(i) => self.palette.speaker(i),
                    },
                    turn.text.to_string(),
                    turn.partial,
                    turn.ids.first().cloned().unwrap_or_default(),
                )),
                _ => None,
            })
            .take(n)
            .collect();
        out.reverse();
        out
    }

    /// Tests: show these lines as if loaded from the library.
    #[cfg(test)]
    pub(super) fn load_for_test(&mut self, transcript: &Transcript, cx: &mut Context<Self>) {
        let started_at = self.started_at();
        let splice = self.projection.sync(
            transcript,
            started_at,
            None,
            &self.hidden,
            self.hidden_revision,
        );
        self.loaded = true;
        self.apply_splice(splice, cx);
    }

    #[cfg(test)]
    pub(super) fn set_live_for_test(&mut self, cx: &mut Context<Self>) {
        self.live = true;
        self.list.set_follow_mode(gpui::FollowMode::Tail);
        self.changed(cx);
    }

    #[cfg(test)]
    pub(super) fn stream_for_test(&mut self, transcript: &Transcript, cx: &mut Context<Self>) {
        let started_at = self.started_at();
        let splice = self.projection.sync(
            transcript,
            started_at,
            None,
            &self.hidden,
            self.hidden_revision,
        );
        self.loaded = true;
        self.apply_splice(splice, cx);
    }

    #[cfg(test)]
    pub(super) fn select_for_test(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        self.selection = Some((from, to));
        self.changed(cx);
    }

    #[cfg(test)]
    pub(super) fn find_for_test(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_find(window, cx);
        if let Some(find) = self.find.as_ref() {
            let input = find.input.clone();
            let query = query.to_string();
            input.update(cx, |i, cx| i.set_text(query, cx));
        }
        self.refresh_find(cx);
    }

    /// Tests: the first line of each turn left out of the notes, and of
    /// each turn the user said was not them.
    #[cfg(test)]
    pub(super) fn voice_choices_shown(&self) -> (Vec<String>, Vec<String>) {
        let first = |pick: fn(&TurnRow) -> bool| {
            self.projection
                .rows
                .iter()
                .filter_map(|row| match row {
                    TRow::Turn(turn) if pick(turn) => turn.ids.first().cloned(),
                    _ => None,
                })
                .collect()
        };
        (first(|t| t.left_out), first(|t| t.disowned))
    }

    pub(super) fn source_revision(&self) -> (usize, usize, u64) {
        (
            self.rows_revision as usize,
            Arc::as_ptr(&self.passages) as usize,
            self.audio_revision,
        )
    }

    pub(super) fn source_audio(&self) -> Option<(Arc<Vec<evidence::Passage>>, Vec<player::Part>)> {
        let player = self.player.as_ref()?;
        Some((self.passages.clone(), player.parts.clone()))
    }

    pub fn lead_count(&self) -> usize {
        self.lead.as_ref().map_or(0, |l| l.count)
    }

    /// Put the page's own items ahead of the lines (and room after them),
    /// or take them away.
    pub fn set_lead(&mut self, lead: Option<(usize, LeadRender, f32)>, cx: &mut Context<Self>) {
        let old = self.lead_count();
        let old_tail = usize::from(self.lead.is_some());
        let old_shown = self.listed_rows();
        let new = lead.as_ref().map_or(0, |(count, _, _)| *count);
        let new_tail = usize::from(lead.is_some());
        if lead.is_some() && self.lines.is_none() {
            let transcript = cx.weak_entity();
            self.lines = Some(cx.new(|_| LinesView {
                transcript,
                #[cfg(any(test, debug_assertions))]
                renders: 0,
            }));
        }
        self.lead = lead.map(|(count, render, tail)| Lead {
            count,
            render,
            tail,
        });
        let new_shown = self.listed_rows();
        if old_tail != new_tail {
            self.list
                .splice(old + old_shown..old + old_shown + old_tail, new_tail);
        }
        if old_shown != new_shown {
            self.list.splice(old..old + old_shown, new_shown);
        }
        if old != new {
            self.list.splice(0..old, new);
        }
        self.changed(cx);
    }

    /// Width the page's first item is laid out at, as of the frame being
    /// drawn (set before it is built).
    pub fn lead_width(&self) -> Pixels {
        self.lead_width.get()
    }

    /// The last measured height of the page's n-th floating item (zero
    /// until it has been laid out).
    pub fn float_height(&self, index: usize) -> Pixels {
        self.lead_height
            .borrow()
            .get(index)
            .copied()
            .unwrap_or_default()
    }

    /// Room after the page's last line, so it clears whatever floats over
    /// the bottom of the page (the bar, and any line above it).
    pub fn set_tail(&mut self, tail: f32, cx: &mut Context<Self>) {
        if let Some(lead) = self.lead.as_mut()
            && (lead.tail - tail).abs() > 0.5
        {
            lead.tail = tail;
            self.changed(cx);
        }
    }

    pub fn list_state(&self) -> ListState {
        self.list.clone()
    }

    /// The lines as the notes see them: each turn's words, who said it,
    /// when, and the utterance it starts with.
    pub fn turns(&self) -> Vec<(String, String, u64, String)> {
        self.projection
            .rows
            .iter()
            .filter_map(|row| match row {
                TRow::Turn(turn) if !turn.partial && !turn.left_out => Some((
                    turn.text.to_string(),
                    turn.label.clone(),
                    turn.start_ms,
                    turn.ids.first().cloned().unwrap_or_default(),
                )),
                _ => None,
            })
            .collect()
    }

    fn row_of(&self, id: &str) -> Option<usize> {
        self.projection.rows.iter().position(|row| match row {
            TRow::Turn(turn) => turn.ids.iter().any(|i| i == id),
            TRow::Minute { .. } => false,
        })
    }

    /// Light the lines a point came from (none to put them out).
    pub fn light(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let ids: HashSet<String> = ids.iter().cloned().collect();
        if self.lit.as_ref().map(|l| &l.ids) == Some(&ids) || (ids.is_empty() && self.lit.is_none())
        {
            return;
        }
        if ids.is_empty() {
            self.lit = None;
        } else {
            self.lit_serial += 1;
            self.lit = Some(Lit {
                ids,
                serial: self.lit_serial,
            });
        }
        self.changed(cx);
    }

    /// Bring the first of these lines into view, two lines of context above.
    pub fn reveal_ids(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let Some(row) = ids.iter().find_map(|id| self.row_of(id)) else {
            return;
        };
        self.set_collapsed(false, false, cx);
        self.list.scroll_to(gpui::ListOffset {
            item_ix: self.lead_count() + row.saturating_sub(2),
            offset_in_item: px(0.),
        });
        self.changed(cx);
    }

    /// Scroll the page so the transcript's first line sits at the top.
    pub fn reveal_start(&mut self, cx: &mut Context<Self>) {
        self.set_collapsed(false, false, cx);
        let lead = self.lead_count();
        self.list.scroll_to(gpui::ListOffset {
            item_ix: lead.saturating_sub(1),
            offset_in_item: px(0.),
        });
        self.changed(cx);
    }

    /// Whether the page shows only the heading. Only the page collapses;
    /// the side panel shows its lines whatever was saved.
    pub fn collapsed(&self) -> bool {
        self.collapsed && self.lead.is_some()
    }

    /// How many lines the list holds after the page's items.
    fn listed_rows(&self) -> usize {
        if self.collapsed() {
            0
        } else {
            self.projection.rows.len()
        }
    }

    /// The heading's toggle: the choice is saved for every note.
    pub fn toggle_collapsed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let collapsed = !self.collapsed();
        if collapsed && self.find.is_some() {
            self.close_find(window, cx);
        }
        self.set_collapsed(collapsed, true, cx);
    }

    pub fn set_collapsed(&mut self, collapsed: bool, remember: bool, cx: &mut Context<Self>) {
        if remember {
            save_collapsed(collapsed);
        }
        if self.collapsed == collapsed {
            return;
        }
        let old_shown = self.listed_rows();
        self.collapsed = collapsed;
        let new_shown = self.listed_rows();
        if old_shown != new_shown {
            let lead = self.lead_count();
            self.list.splice(lead..lead + old_shown, new_shown);
        }
        if collapsed {
            self.selection = None;
            self.list.set_follow_mode(gpui::FollowMode::Normal);
        }
        self.changed(cx);
    }

    pub fn has_transcript(&self) -> bool {
        self.projection
            .rows
            .iter()
            .any(|r| matches!(r, TRow::Turn(_)))
    }

    fn turn(&self, index: usize) -> Option<&TurnRow> {
        match self.projection.rows.get(index) {
            Some(TRow::Turn(turn)) => Some(turn),
            _ => None,
        }
    }

    fn selected_range(&self) -> Option<(usize, usize)> {
        self.selection.map(|(a, b)| (a.min(b), a.max(b)))
    }

    fn selected_turns(&self) -> Vec<&TurnRow> {
        let Some((a, b)) = self.selected_range() else {
            return Vec::new();
        };
        (a..=b).filter_map(|i| self.turn(i)).collect()
    }

    fn click_turn(
        &mut self,
        index: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if event.modifiers().shift
            && let Some((anchor, _)) = self.selection
        {
            self.selection = Some((anchor, index));
        } else if self.selection == Some((index, index)) {
            self.selection = None;
        } else {
            self.selection = Some((index, index));
        }
        self.changed(cx);
    }

    fn step(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self.collapsed() {
            return;
        }
        let turns: Vec<usize> = self
            .projection
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, TRow::Turn(_)))
            .map(|(i, _)| i)
            .collect();
        if turns.is_empty() {
            return;
        }
        let head = self.selection.map(|(_, b)| b);
        let position = head
            .and_then(|h| turns.iter().position(|t| *t == h))
            .map(|p| (p as isize + delta).clamp(0, turns.len() as isize - 1) as usize)
            .unwrap_or(if delta > 0 { 0 } else { turns.len() - 1 });
        let next = turns[position];
        self.selection = match (self.selection, extend) {
            (Some((anchor, _)), true) => Some((anchor, next)),
            _ => Some((next, next)),
        };
        self.list.scroll_to_reveal_item(self.lead_count() + next);
        self.changed(cx);
    }

    fn open_spell(
        &mut self,
        row: usize,
        at: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((hovered, byte)) = self.hover.get().filter(|(r, _)| *r == row) else {
            return;
        };
        let Some(TRow::Turn(turn)) = self.projection.rows.get(hovered) else {
            return;
        };
        let Some(wrong) = word_at(&turn.text, byte) else {
            return;
        };
        let input = cx.new(|cx| {
            let mut input = TextInputState::single_line(window, cx);
            input.set_text(wrong.clone(), cx);
            input
        });
        let subscription =
            cx.subscribe(
                &input,
                |this, input, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Confirmed => {
                        let right = input.read(cx).text().trim().to_string();
                        this.apply_spell(right, cx);
                    }
                    TextInputEvent::Cancelled => {
                        this.spell = None;
                        this.changed(cx);
                    }
                    _ => {}
                },
            );
        input.update(cx, |input, cx| input.focus_and_select_all(window, cx));
        self.spell = Some(Spell {
            wrong,
            at,
            input,
            _subscription: subscription,
        });
        self.changed(cx);
    }

    fn apply_spell(&mut self, right: String, cx: &mut Context<Self>) {
        let Some(spell) = self.spell.take() else {
            return;
        };
        self.changed(cx);
        let (Some(doc_id), Some(meetings)) = (self.doc_id.clone(), Meetings::try_global(cx)) else {
            return;
        };
        if right.is_empty() || right == spell.wrong {
            return;
        }
        let saved = meetings.update(cx, |m, cx| {
            m.always_spell(&doc_id, &spell.wrong, &right, cx)
        });
        self.root
            .update(cx, |root, cx| {
                if saved {
                    root.show_toast(tr::documents::transcript::spelled(right), None, None, cx);
                } else {
                    root.show_toast(
                        tr::recordings_overlay::progress::save_failed(),
                        None,
                        None,
                        cx,
                    );
                }
            })
            .ok();
    }

    /// A name chip in the rename popover: "Same person as" names apply at
    /// once; a suggestion fills the field (or moves the line in "Just this
    /// line"), so it can still be adjusted before Return.
    fn pick_name(
        name: String,
        merge: bool,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
            if merge || this.renaming.as_ref().is_some_and(|r| r.line_only) {
                this.finish_rename(Some(name.clone()), cx);
            } else if let Some(rename) = this.renaming.as_ref() {
                let name = name.clone();
                rename
                    .input
                    .update(cx, |input, cx| input.set_text(name, cx));
            }
            cx.stop_propagation();
        })
    }

    fn render_rename(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rename = self.renaming.as_ref()?;
        let palette = self.palette;
        let theme = input_theme(&palette);
        let turn = &rename.turn;
        let color = match turn.color {
            None => palette.accent,
            Some(i) => palette.speaker(i),
        };
        let chip = move |id: (&'static str, usize), name: String| {
            div()
                .id(id)
                .h(px(24.))
                .px(px(9.))
                .flex()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(palette.hairline)
                .text_size(px(12.))
                .text_color(palette.muted)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .child(name)
        };
        let caption = |text: &'static str| {
            div()
                .text_size(px(11.5))
                .text_color(palette.faint)
                .child(text)
        };
        let suggested = self.suggested_names(turn);
        let others = if rename.line_only {
            self.other_speakers("")
                .into_iter()
                .filter(|n| *n != turn.label)
                .collect::<Vec<_>>()
        } else {
            self.other_speakers(&turn.label)
        };
        let line_only = rename.line_only;
        let pick = Self::pick_name;
        let suggested_row = (!suggested.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(caption(tr::documents::transcript::suggested()))
                .child(div().flex().flex_wrap().gap(px(6.)).children(
                    suggested.into_iter().enumerate().map(|(i, name)| {
                        chip(("speaker-suggest", i), name.clone()).on_click(pick(name, false, cx))
                    }),
                ))
        });
        let others_row = (!others.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(caption(tr::documents::transcript::same_as()))
                .child(div().flex().flex_wrap().gap(px(6.)).children(
                    others.into_iter().enumerate().map(|(i, name)| {
                        chip(("speaker-merge", i), name.clone()).on_click(pick(name, true, cx))
                    }),
                ))
        });
        let check = div()
            .id("speaker-line-only")
            .flex()
            .items_center()
            .gap(px(7.))
            .text_size(px(12.5))
            .text_color(if line_only {
                palette.text
            } else {
                palette.muted
            })
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(
                div()
                    .size(px(14.))
                    .rounded(px(4.))
                    .border(px(1.5))
                    .border_color(if line_only {
                        palette.accent
                    } else {
                        palette.faint
                    })
                    .when(line_only, |el| el.bg(palette.accent))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(line_only, |el| {
                        el.child(
                            svg()
                                .path("icons/check.svg")
                                .size(px(10.))
                                .text_color(palette.content),
                        )
                    }),
            )
            .child(tr::documents::transcript::just_this_line())
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(rename) = this.renaming.as_mut() {
                    rename.line_only = !rename.line_only;
                    this.changed(cx);
                }
            }));
        let choice = |id: &'static str, focus: &FocusHandle, text: &'static str| {
            let ring = super::glass::focus_ring(&palette);
            div()
                .id(id)
                .track_focus(focus)
                .h(px(30.))
                .px(px(8.))
                .mx(px(-4.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .text_size(px(13.))
                .text_color(palette.muted)
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                .focus_visible(move |s| s.shadow(ring).text_color(palette.text))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .child(text)
        };
        let me_choice = (!line_only && (turn.you || turn.disowned)).then(|| {
            let disowned = turn.disowned;
            choice(
                "speaker-not-me",
                &rename.choices[0],
                if disowned {
                    tr::documents::transcript::is_me()
                } else {
                    tr::documents::transcript::not_me()
                },
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.choose_not_me(!disowned, cx);
                cx.stop_propagation();
            }))
        });
        let out_choice = (!line_only).then(|| {
            let left_out = turn.left_out;
            choice(
                "speaker-leave-out",
                &rename.choices[1],
                if left_out {
                    tr::documents::transcript::include()
                } else {
                    tr::documents::transcript::leave_out()
                },
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.choose_left_out(!left_out, cx);
                cx.stop_propagation();
            }))
        });
        let choices = (me_choice.is_some() || out_choice.is_some()).then(|| {
            div()
                .flex()
                .flex_col()
                .pt(px(6.))
                .border_t_1()
                .border_color(palette.hairline)
                .children(me_choice)
                .children(out_choice)
        });
        let apply = style::ink_pill(&palette, "speaker-apply")
            .h(px(28.))
            .px(px(12.))
            .child(if line_only {
                tr::documents::transcript::move_line()
            } else {
                tr::documents::transcript::rename_all()
            })
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|this, _, _, cx| {
                let name = this
                    .renaming
                    .as_ref()
                    .map(|r| r.input.read(cx).text().trim().to_string());
                this.finish_rename(name, cx);
            }));
        Some(super::menu::float(
            gpui::point(rename.at.x - px(18.), rename.at.y + px(16.)),
            super::menu::surface(&palette)
                .id("speaker-popover")
                .w(px(288.))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_rename(cx)))
                .on_key_down(cx.listener(Self::rename_key))
                .child(
                    div()
                        .h(px(34.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(8.))
                        .bg(palette.field)
                        .child(div().size(px(8.)).rounded_full().bg(color).flex_shrink_0())
                        .child(
                            TextInput::bare(&theme, "speaker-rename", &rename.input)
                                .text_size(px(14.))
                                .text_color(palette.text)
                                .height(px(22.)),
                        ),
                )
                .children(suggested_row)
                .children(others_row)
                .children(choices)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(check)
                        .child(apply),
                )
                .into_any_element(),
        ))
    }

    fn render_spell(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let spell = self.spell.as_ref()?;
        let palette = self.palette;
        let theme = input_theme(&palette);
        Some(super::menu::float(
            gpui::point(spell.at.x - px(12.), spell.at.y + px(10.)),
            super::menu::surface(&palette)
                .id("spell-popover")
                .w(px(260.))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.spell = None;
                    this.changed(cx);
                }))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(palette.muted)
                        .child(tr::documents::transcript::always_spell(spell.wrong.clone())),
                )
                .child(
                    div()
                        .h(px(32.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded(px(8.))
                        .bg(palette.field)
                        .child(
                            TextInput::bare(&theme, "spell-input", &spell.input)
                                .text_size(px(14.))
                                .text_color(palette.text)
                                .height(px(22.)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(palette.faint)
                                .child(tr::documents::transcript::spell_note()),
                        )
                        .child(
                            style::ink_pill(&palette, "spell-save")
                                .h(px(28.))
                                .px(px(12.))
                                .child(tr::documents::transcript::spell_save())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let right = this
                                        .spell
                                        .as_ref()
                                        .map(|s| s.input.read(cx).text().trim().to_string())
                                        .unwrap_or_default();
                                    this.apply_spell(right, cx);
                                })),
                        ),
                )
                .into_any_element(),
        ))
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let turns = self.selected_turns();
        if turns.is_empty() {
            return;
        }
        let text = turns
            .iter()
            .map(|t| format!("[{}] {}: {}", format_timestamp(t.start_ms), t.label, t.text))
            .collect::<Vec<_>>()
            .join("\n");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.root
            .update(cx, |root, cx| {
                root.show_toast(tr::documents::toast::copied(), None, None, cx)
            })
            .ok();
    }

    fn delete_selection(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .selected_turns()
            .iter()
            .flat_map(|t| t.ids.iter().cloned())
            .collect();
        if ids.is_empty() {
            return;
        }
        let turns = self.selected_turns().len();
        self.commit_hidden(cx);
        self.hidden.extend(ids.iter().cloned());
        self.hidden_revision = self.hidden_revision.wrapping_add(1);
        self.pending_delete = ids.clone();
        self.selection = None;
        self.rebuild_from_scratch(cx);
        let entity = cx.weak_entity();
        let undo_entity = entity.clone();
        let undo_ids = ids.clone();
        let undo: super::window::ToastAction = Rc::new(move |_, cx| {
            let ids = undo_ids.clone();
            undo_entity
                .update(cx, |this, cx| {
                    if this.pending_delete != ids {
                        return;
                    }
                    this.pending_delete.clear();
                    for id in &ids {
                        this.hidden.remove(id);
                    }
                    this.hidden_revision = this.hidden_revision.wrapping_add(1);
                    this.rebuild_from_scratch(cx);
                })
                .ok();
        });
        let expire: super::window::ToastExpire = Rc::new(move |cx| {
            entity.update(cx, |this, cx| this.commit_hidden(cx)).ok();
        });
        self.root
            .update(cx, |root, cx| {
                root.show_toast(
                    tr::documents::toast::deleted_lines(turns),
                    Some((tr::documents::toast::undo().into(), undo)),
                    Some(expire),
                    cx,
                )
            })
            .ok();
    }

    fn commit_hidden(&mut self, cx: &mut Context<Self>) {
        if self.pending_delete.is_empty() {
            return;
        }
        let ids = std::mem::take(&mut self.pending_delete);
        if let (Some(doc), Some(meetings)) = (self.doc_id.clone(), Meetings::try_global(cx)) {
            meetings.update(cx, |m, cx| m.delete_utterances(&doc, ids, cx));
        }
    }

    fn rebuild_from_scratch(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
    }

    fn start_rename(
        &mut self,
        turn: TurnRow,
        at: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::streaming_mode::enabled() {
            self.root
                .update(cx, |root, cx| {
                    root.show_toast(tr::streaming_mode::rename_blocked(), None, None, cx)
                })
                .ok();
            return;
        }
        let input = cx.new(|cx| {
            let mut input = TextInputState::single_line(window, cx);
            input.set_text(turn.label.clone(), cx);
            input
        });
        let subscription =
            cx.subscribe(
                &input,
                |this, input, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Confirmed => {
                        let name = input.read(cx).text().trim().to_string();
                        this.finish_rename(Some(name), cx)
                    }
                    TextInputEvent::Cancelled => this.finish_rename(None, cx),
                    TextInputEvent::Changed | TextInputEvent::Blurred => {}
                },
            );
        // A stand-in like "Person 2" is selected so typing replaces it; a
        // real name keeps the caret at its end so it can be corrected.
        let placeholder = turn.placeholder;
        input.update(cx, |input, cx| {
            if placeholder {
                input.focus_and_select_all(window, cx);
            } else {
                window.focus(&input.focus_handle(), cx);
                input.move_to_end(cx);
            }
        });
        self.renaming = Some(Rename {
            turn,
            input,
            at,
            line_only: false,
            choices: [cx.focus_handle(), cx.focus_handle()],
            _subscription: subscription,
        });
        self.changed(cx);
    }

    /// Tab from the name field steps onto the popover's choices ("That's not
    /// me", "Leave this voice out of the notes") and back; Shift+Tab walks
    /// back. Enter or Space presses the focused choice.
    fn rename_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rename) = self.renaming.as_ref() else {
            return;
        };
        let keystroke = &event.keystroke;
        if keystroke.modifiers.platform || keystroke.modifiers.control {
            return;
        }
        let focused = rename.choices.iter().position(|h| h.is_focused(window));
        if let Some(at) = focused {
            let turn = &rename.turn;
            match keystroke.key.as_str() {
                "enter" | "space" => {
                    window.prevent_default();
                    cx.stop_propagation();
                    if at == 0 {
                        let not_me = !turn.disowned;
                        self.choose_not_me(not_me, cx);
                    } else {
                        let out = !turn.left_out;
                        self.choose_left_out(out, cx);
                    }
                    return;
                }
                "escape" => {
                    window.prevent_default();
                    cx.stop_propagation();
                    self.finish_rename(None, cx);
                    return;
                }
                _ => {}
            }
        }
        if keystroke.key != "tab" {
            return;
        }
        let turn = &rename.turn;
        let shown: Vec<FocusHandle> = [
            (!rename.line_only && (turn.you || turn.disowned)).then(|| rename.choices[0].clone()),
            (!rename.line_only).then(|| rename.choices[1].clone()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if shown.is_empty() {
            return;
        }
        let field = rename.input.read(cx).focus_handle();
        let mut ring = vec![field];
        ring.extend(shown);
        let at = ring.iter().position(|h| h.is_focused(window)).unwrap_or(0);
        let next = if keystroke.modifiers.shift {
            (at + ring.len() - 1) % ring.len()
        } else {
            (at + 1) % ring.len()
        };
        window.focus(&ring[next], cx);
        window.prevent_default();
        cx.stop_propagation();
        self.changed(cx);
    }

    /// "That's not me" on the voice shown as the user (or "That's me" to take
    /// it back): this meeting only, with an undo.
    fn choose_not_me(&mut self, not_me: bool, cx: &mut Context<Self>) {
        let Some(rename) = self.renaming.take() else {
            return;
        };
        self.changed(cx);
        let (Some(doc), Some(meetings), Some(id)) = (
            self.doc_id.clone(),
            Meetings::try_global(cx),
            rename.turn.speaker_id,
        ) else {
            return;
        };
        let Some(undo) = meetings.update(cx, |m, cx| m.set_not_me(&doc, id, not_me, cx)) else {
            return;
        };
        let message = not_me_message(doc.clone(), id, not_me, cx);
        let root = self.root.clone();
        cx.spawn(async move |_, cx| {
            let message = message.await;
            cx.update(|cx| {
                let action: super::window::ToastAction = Rc::new(move |_, cx| {
                    let undo = undo.clone();
                    if let Some(meetings) = Meetings::try_global(cx) {
                        meetings.update(cx, |m, cx| m.undo_speaker_choice(&doc, undo, cx));
                    }
                });
                root.update(cx, |root, cx| {
                    root.show_toast(
                        message,
                        Some((tr::documents::toast::undo().into(), action)),
                        None,
                        cx,
                    )
                })
                .ok();
            });
        })
        .detach();
    }

    /// "Leave this voice out of the notes" (or back in). The lines stay
    /// here, dimmed; the next summary and Ask leave them out. When the note
    /// already has a summary, the toast offers to write it again.
    fn choose_left_out(&mut self, out: bool, cx: &mut Context<Self>) {
        let Some(rename) = self.renaming.take() else {
            return;
        };
        self.changed(cx);
        let (Some(doc), Some(meetings)) = (self.doc_id.clone(), Meetings::try_global(cx)) else {
            return;
        };
        let speaker = rename_target(&rename.turn);
        let Some(undo) = meetings.update(cx, |m, cx| m.leave_out_speaker(&doc, speaker, out, cx))
        else {
            return;
        };
        let root = self.root.clone();
        let has_summary = root
            .upgrade()
            .is_some_and(|root| root.read(cx).pane.read(cx).has_enhanced());
        let message = if out {
            tr::documents::toast::left_out()
        } else {
            tr::documents::toast::back_in()
        };
        let action: (SharedString, super::window::ToastAction) = if has_summary {
            let root = root.clone();
            let update: super::window::ToastAction = Rc::new(move |_, cx| {
                if let Some(root) = root.upgrade() {
                    let pane = root.read(cx).pane.clone();
                    pane.update(cx, |pane, cx| pane.write_notes(None, cx));
                }
            });
            (tr::documents::notes::update_notes().into(), update)
        } else {
            let undo: super::window::ToastAction = Rc::new(move |_, cx| {
                let undo = undo.clone();
                if let Some(meetings) = Meetings::try_global(cx) {
                    meetings.update(cx, |m, cx| m.undo_speaker_choice(&doc, undo, cx));
                }
            });
            (tr::documents::toast::undo().into(), undo)
        };
        root.update(cx, |root, cx| {
            root.show_toast(message, Some(action), None, cx)
        })
        .ok();
    }

    fn finish_rename(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let name = name.filter(|_| !crate::streaming_mode::enabled());
        let Some(rename) = self.renaming.take() else {
            return;
        };
        if rename.line_only {
            self.move_line(rename.turn, name, cx);
        } else {
            self.rename_to(rename.turn, name, cx);
        }
        self.changed(cx);
    }

    /// A click outside the popover keeps what was typed, the way leaving a
    /// field does; an untouched popover just closes.
    fn close_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.renaming.as_ref() else {
            return;
        };
        let name = rename.input.read(cx).text().trim().to_string();
        let changed = !name.is_empty() && name != rename.turn.label;
        self.finish_rename(changed.then_some(name), cx);
    }

    /// "Just this line": the clicked line was someone else; the voice keeps
    /// its name everywhere else.
    fn move_line(&mut self, turn: TurnRow, name: Option<String>, cx: &mut Context<Self>) {
        let Some(name) = name.filter(|n| !n.is_empty() && *n != turn.label) else {
            return;
        };
        let (Some(doc), Some(meetings)) = (self.doc_id.clone(), Meetings::try_global(cx)) else {
            return;
        };
        let undo = meetings.update(cx, |m, cx| m.reassign_lines(&doc, &turn.ids, &name, cx));
        if let Some(lines) = undo {
            let action: super::window::ToastAction = Rc::new(move |_, cx| {
                let lines = lines.clone();
                let doc = doc.clone();
                if let Some(meetings) = Meetings::try_global(cx) {
                    meetings.update(cx, |m, cx| m.restore_lines(&doc, lines, cx));
                }
            });
            self.root
                .update(cx, |root, cx| {
                    root.show_toast(
                        tr::documents::toast::moved_line(&crate::streaming_mode::person(&name)),
                        Some((tr::documents::toast::undo().into(), action)),
                        None,
                        cx,
                    )
                })
                .ok();
        }
    }

    /// Names worth offering for this voice: what the meeting's words or the
    /// meeting app suggested, then calendar attendees, without the names
    /// already on screen.
    fn suggested_names(&self, turn: &TurnRow) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if turn.speaker.is_none()
            && let Some(name) = turn.speaker_id.and_then(|id| self.suggestions.get(&id))
        {
            out.push(name.clone());
        }
        if let Some(meta) = self.meta.as_ref() {
            for name in export::participants(meta) {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        let shown: HashSet<&str> = self
            .projection
            .rows
            .iter()
            .filter_map(|row| match row {
                TRow::Turn(t) => Some(t.label.as_str()),
                _ => None,
            })
            .collect();
        out.retain(|name| !shown.contains(name.as_str()));
        out.truncate(4);
        out
    }

    fn rename_to(&mut self, turn: TurnRow, name: Option<String>, cx: &mut Context<Self>) {
        if let Some(name) = name.filter(|n| !n.is_empty() && *n != turn.label)
            && let (Some(doc), Some(meetings)) = (self.doc_id.clone(), Meetings::try_global(cx))
        {
            let speaker = rename_target(&turn);
            let undo = meetings.update(cx, |m, cx| m.rename_speaker(&doc, speaker, &name, cx));
            if let Some(undo) = undo {
                let action: super::window::ToastAction = Rc::new(move |_, cx| {
                    let undo = undo.clone();
                    let doc = doc.clone();
                    if let Some(meetings) = Meetings::try_global(cx) {
                        meetings.update(cx, |m, cx| m.undo_rename(&doc, undo, cx));
                    }
                });
                self.root
                    .update(cx, |root, cx| {
                        root.show_toast(
                            tr::documents::toast::renamed(&crate::streaming_mode::person(&name)),
                            Some((tr::documents::toast::undo().into(), action)),
                            None,
                            cx,
                        )
                    })
                    .ok();
            }
        }
        self.changed(cx);
    }

    /// How a label from [`Self::people`] is drawn: hidden while streaming
    /// unless it is a stand-in such as "Person 2".
    pub fn shown_name(&self, label: &str) -> String {
        self.projection
            .rows
            .iter()
            .find_map(|row| match row {
                TRow::Turn(turn) if turn.label == label => Some(turn.shown_label()),
                _ => None,
            })
            .unwrap_or_else(|| crate::streaming_mode::person(label).into_owned())
    }

    /// Everyone heard, by the label the transcript shows and their colour,
    /// for the name pills in the summary.
    pub fn people(&self) -> Vec<(String, gpui::Hsla)> {
        let mut out: Vec<(String, gpui::Hsla)> = Vec::new();
        for row in self.projection.rows.iter() {
            if let TRow::Turn(turn) = row
                && !turn.partial
                && !out.iter().any(|(name, _)| *name == turn.label)
            {
                let color = match turn.color {
                    None => self.palette.accent,
                    Some(i) => self.palette.speaker(i),
                };
                out.push((turn.label.clone(), color));
            }
        }
        out
    }

    /// The names the summary may use for these people. AI notes call an
    /// unnamed user by the prompt's English label, not the one shown here,
    /// so that label is added for the same person.
    pub fn summary_people(&self) -> Vec<(String, gpui::Hsla)> {
        let mut out = self.people();
        let prompt = SpeakerLabel::User.english(None);
        if !out.iter().any(|(name, _)| *name == prompt)
            && let Some(turn) = unnamed_user(&self.projection.rows)
        {
            let color = match turn.color {
                None => self.palette.accent,
                Some(i) => self.palette.speaker(i),
            };
            out.push((prompt, color));
        }
        out
    }

    /// Opens the rename popover for whoever the transcript labels `label`
    /// (a name clicked in the summary).
    pub fn rename_label(
        &mut self,
        label: &str,
        at: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let turn = self
            .projection
            .rows
            .iter()
            .find_map(|row| match row {
                TRow::Turn(turn) if turn.label == label => Some(turn.clone()),
                _ => None,
            })
            .or_else(|| {
                (label == SpeakerLabel::User.english(None))
                    .then(|| unnamed_user(&self.projection.rows).cloned())
                    .flatten()
            });
        if let Some(turn) = turn {
            self.start_rename(turn, at, window, cx);
        }
    }

    /// The other names in this meeting, for "Same person as": picking one
    /// gives this voice that name, so both read as one person everywhere.
    fn other_speakers(&self, label: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for row in self.projection.rows.iter() {
            if let TRow::Turn(turn) = row
                && turn.label != label
                && !out.contains(&turn.label)
            {
                out.push(turn.label.clone());
            }
        }
        out.truncate(4);
        out
    }

    /// For the screenshot harness: opens the rename field on the first line
    /// labelled `label` with `text` typed, and commits it when `commit` is set.
    pub fn debug_rename(
        &mut self,
        label: &str,
        text: &str,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(turn) = self.projection.rows.iter().find_map(|row| match row {
            TRow::Turn(turn) if turn.label == label => Some(turn.clone()),
            _ => None,
        }) else {
            tracing::warn!(label, "no transcript line with that speaker");
            return;
        };
        self.start_rename(turn, gpui::point(px(360.), px(260.)), window, cx);
        if commit {
            self.finish_rename(Some(text.to_string()), cx);
        } else if let Some(rename) = self.renaming.as_ref() {
            rename
                .input
                .update(cx, |input, cx| input.set_text(text.to_string(), cx));
        }
    }

    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_collapsed(false, false, cx);
        if let Some(find) = self.find.as_ref() {
            let input = find.input.clone();
            input.update(cx, |input, cx| input.focus_and_select_all(window, cx));
            return;
        }
        let input = cx.new(|cx| {
            let mut input = TextInputState::single_line(window, cx);
            input.set_placeholder(tr::documents::transcript::find());
            input
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Changed => this.refresh_find(cx),
                TextInputEvent::Confirmed => this.find_step(1, cx),
                TextInputEvent::Cancelled => this.close_find(window, cx),
                TextInputEvent::Blurred => {}
            },
        );
        input.update(cx, |input, cx| input.focus_and_select_all(window, cx));
        self.find = Some(Find {
            input,
            query: String::new(),
            folded_query: String::new(),
            matches: Vec::new(),
            matched: Vec::new(),
            current: 0,
            _subscription: subscription,
        });
        self.changed(cx);
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        window.focus(&self.focus, cx);
        self.changed(cx);
    }

    fn find_query(&self, cx: &App) -> String {
        self.find
            .as_ref()
            .map(|f| f.input.read(cx).text().trim().to_string())
            .unwrap_or_default()
    }

    fn refresh_find(&mut self, cx: &mut Context<Self>) {
        let query = self.find_query(cx);
        let folded = query.to_lowercase();
        let matches = matched_rows(&self.projection.folded, &folded);
        #[cfg(test)]
        perf_stats::FIND_SCANNED_ROWS.fetch_add(self.projection.rows.len(), Ordering::Relaxed);
        let mut matched = vec![false; self.projection.rows.len()];
        for &index in &matches {
            matched[index] = true;
        }
        let Some(find) = self.find.as_mut() else {
            return;
        };
        find.query = query;
        find.folded_query = folded;
        find.matches = matches;
        find.matched = matched;
        find.current = find.current.min(find.matches.len().saturating_sub(1));
        if let Some(index) = find.matches.get(find.current).copied() {
            self.list.scroll_to_reveal_item(self.lead_count() + index);
        }
        self.changed(cx);
    }

    fn sync_find_after_splice(
        &mut self,
        start: usize,
        old_end: usize,
        new_len: usize,
        _cx: &mut Context<Self>,
    ) {
        let folded = &self.projection.folded;
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if find.folded_query.is_empty() {
            find.matches.clear();
            find.matched.clear();
            find.current = 0;
            return;
        }
        let updated = splice_matches(
            std::mem::take(&mut find.matches),
            folded,
            &find.folded_query,
            start,
            old_end,
            new_len,
        );
        let tail: Vec<bool> = if old_end < find.matched.len() {
            find.matched.drain(old_end..).collect()
        } else {
            Vec::new()
        };
        find.matched.truncate(start);
        find.matched.extend(
            folded[start..start + new_len]
                .iter()
                .map(|text| text.contains(&find.folded_query)),
        );
        find.matched.extend(tail);
        #[cfg(test)]
        perf_stats::FIND_SCANNED_ROWS.fetch_add(new_len, Ordering::Relaxed);
        find.matches = updated;
        find.current = find.current.min(find.matches.len().saturating_sub(1));
        let scroll = find.matches.get(find.current).copied();
        if let Some(index) = scroll {
            self.list.scroll_to_reveal_item(self.lead_count() + index);
        }
    }

    fn find_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if find.matches.is_empty() {
            return;
        }
        let len = find.matches.len() as isize;
        find.current = (find.current as isize + delta).rem_euclid(len) as usize;
        let index = find.matches[find.current];
        let lead = self.lead_count();
        self.list.scroll_to_reveal_item(lead + index);
        self.changed(cx);
    }

    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.renaming.is_some() {
            self.finish_rename(None, cx);
            return true;
        }
        if self.find.is_some() {
            self.close_find(window, cx);
            return true;
        }
        if self.selection.take().is_some() {
            self.changed(cx);
            return true;
        }
        false
    }

    fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(gpui::FollowMode::Tail);
        self.list.scroll_to_end();
        self.changed(cx);
    }

    pub(super) fn play_excerpt(&mut self, excerpt: evidence::Excerpt, cx: &mut Context<Self>) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        player.play_excerpt(excerpt);
        self.ensure_player_tick(cx);
        cx.notify();
    }

    fn play_from(&mut self, ms: u64, cx: &mut Context<Self>) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        player.play_from(ms.saturating_sub(300));
        self.ensure_player_tick(cx);
        cx.notify();
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        if player.is_playing() {
            player.pause();
        } else if player.position_ms() == 0 && player.shared.emitted.load(Ordering::Relaxed) == 0 {
            player.play_from(0);
        } else {
            player.resume();
        }
        self.ensure_player_tick(cx);
        cx.notify();
    }

    fn ensure_player_tick(&mut self, cx: &mut Context<Self>) {
        if self.player_tick.is_some() {
            return;
        }
        self.player_tick = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            loop {
                let keep = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.player.as_ref().is_some_and(Player::is_playing)
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
            }
            this.update(cx, |this, _| this.player_tick = None).ok();
        }));
    }

    fn seek_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let bounds = self.scrubber.get();
        let Some(player) = self.player.as_ref() else {
            return;
        };
        if bounds.size.width <= px(1.) {
            return;
        }
        let fraction = ((x - bounds.left()) / bounds.size.width).clamp(0., 1.);
        player.play_from((player.duration_ms as f32 * fraction) as u64);
        self.ensure_player_tick(cx);
        cx.notify();
    }
}

impl Focusable for TranscriptView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TranscriptView {
    fn render_row(&self, index: usize, entity: &Entity<Self>, _cx: &App) -> AnyElement {
        #[cfg(test)]
        perf_stats::RENDERED_ROWS.fetch_add(1, Ordering::Relaxed);
        let palette = self.palette;
        let pad = column_padding(self.width);
        let column = |child: AnyElement| {
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(px(pad))
                .child(div().w_full().max_w(px(COLUMN_WIDTH)).child(child))
                .into_any_element()
        };
        match self.projection.rows.get(index) {
            Some(TRow::Minute { label, .. }) => column(
                div()
                    .pt(px(if index == 0 { 4. } else { 14. }))
                    .pb(px(2.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.faint)
                    .child(label.clone())
                    .into_any_element(),
            ),
            Some(TRow::Turn(turn)) => {
                let selected = self
                    .selected_range()
                    .is_some_and(|(a, b)| (a..=b).contains(&index));
                let find = self.find.as_ref();
                let current_match = find
                    .and_then(|f| f.matches.get(f.current))
                    .is_some_and(|m| *m == index);
                let query = if let Some(find) = find {
                    #[cfg(test)]
                    perf_stats::FIND_MATCH_CHECKS.fetch_add(1, Ordering::Relaxed);
                    if find.matched.get(index).copied().unwrap_or(false) {
                        #[cfg(test)]
                        perf_stats::FIND_QUERY_READS.fetch_add(1, Ordering::Relaxed);
                        find.query.as_str()
                    } else {
                        ""
                    }
                } else {
                    ""
                };
                let color = match turn.color {
                    None => palette.accent,
                    Some(i) => palette.speaker(i),
                };
                let editing = self
                    .renaming
                    .as_ref()
                    .is_some_and(|r| r.turn.ids.first() == turn.ids.first());
                let has_audio = self.player.is_some();
                let click_entity = entity.clone();
                let rename_entity = entity.clone();
                let play_entity = entity.clone();
                let start_ms = turn.start_ms;
                // A gentle hint, never applied by itself: the name the
                // meeting suggests for this voice, inside its badge.
                let hint = turn
                    .speaker
                    .is_none()
                    .then(|| turn.speaker_id.and_then(|id| self.suggestions.get(&id)))
                    .flatten()
                    .map(|name| {
                        tr::documents::transcript::maybe(&crate::streaming_mode::person(name))
                    });
                let label = speaker_badge(
                    ("speaker", index),
                    turn.shown_label_shared(),
                    hint,
                    color,
                    editing,
                    &palette,
                )
                .on_click(move |event, window, cx| {
                    let at = event.position();
                    rename_entity.update(cx, |this, cx| {
                        let Some(TRow::Turn(turn)) = this.projection.rows.get(index) else {
                            return;
                        };
                        let turn = turn.clone();
                        this.start_rename(turn, at, window, cx);
                    });
                    cx.stop_propagation();
                })
                .into_any_element();
                let stamp = div()
                    .id(("stamp", index))
                    .text_size(px(11.5))
                    .text_color(palette.faint)
                    .child(turn.stamp.clone())
                    .when(has_audio, |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.text_color(palette.accent))
                            .on_click(move |_, _, cx| {
                                play_entity.update(cx, |this, cx| this.play_from(start_ms, cx));
                                cx.stop_propagation();
                            })
                    });
                let text: AnyElement = if query.is_empty() && !turn.partial {
                    let hover = self.hover.clone();
                    gpui::InteractiveText::new(
                        ("turn-text", index),
                        gpui::StyledText::new(turn.text.clone()),
                    )
                    .on_hover(move |at, _, _, _| hover.set(at.map(|at| (index, at))))
                    .into_any_element()
                } else if query.is_empty() {
                    div().child(turn.text.clone()).into_any_element()
                } else {
                    div()
                        .child(emphasised(turn.text.clone(), query, &palette))
                        .into_any_element()
                };
                let lit = self
                    .lit
                    .as_ref()
                    .filter(|lit| turn.ids.iter().any(|id| lit.ids.contains(id)))
                    .map(|lit| lit.serial);
                let row = div()
                    .id(("turn", index))
                    .mx(px(-10.))
                    .my(px(2.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .when(selected, |el| el.bg(palette.accent_soft))
                    .when(current_match && !selected, |el| el.bg(palette.hover))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .on_click(move |event, window, cx| {
                        click_entity
                            .update(cx, |this, cx| this.click_turn(index, event, window, cx));
                    })
                    .on_mouse_down(MouseButton::Right, {
                        let entity = entity.clone();
                        move |event, window, cx| {
                            let at = event.position;
                            entity.update(cx, |this, cx| this.open_spell(index, at, window, cx));
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(label)
                            .child(stamp)
                            .when(turn.left_out, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(palette.faint)
                                        .child(tr::documents::transcript::left_out()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(22.))
                            .text_color(if turn.left_out {
                                palette.muted
                            } else {
                                palette.text
                            })
                            .when(turn.partial, |el| el.opacity(0.5))
                            .when(turn.left_out && !turn.partial, |el| el.opacity(0.7))
                            .child(text),
                    );
                let row = match lit {
                    Some(serial) if !selected => {
                        let wash = palette.accent_soft;
                        if style::reduce_motion() {
                            row.bg(wash).into_any_element()
                        } else {
                            row.with_animation(
                                ("turn-lit", serial),
                                gpui::Animation::new(LIT_FADE).with_easing(gpui::ease_out_quint()),
                                move |el, t| {
                                    el.bg(gpui::Hsla {
                                        a: wash.a * t,
                                        ..wash
                                    })
                                },
                            )
                            .into_any_element()
                        }
                    }
                    _ => row.into_any_element(),
                };
                column(row)
            }
            None => div().into_any_element(),
        }
    }

    fn sticky_label(&self) -> Option<String> {
        let top = self.list.logical_scroll_top();
        let lead = self.lead_count();
        if self.collapsed()
            || top.item_ix < lead
            || (top.item_ix == 0 && top.offset_in_item <= px(0.5))
        {
            return None;
        }
        let top_row = top.item_ix - lead;
        if self.projection.rows.is_empty() {
            return None;
        }
        self.projection.rows[..=top_row.min(self.projection.rows.len() - 1)]
            .iter()
            .rev()
            .find_map(|row| match row {
                TRow::Minute { label, .. } => Some(label.clone()),
                TRow::Turn(_) => None,
            })
    }

    fn render_player(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let player = self.player.as_ref()?;
        let palette = self.palette;
        let playing = player.is_playing();
        let position = player.position_ms();
        let duration = player.duration_ms.max(1);
        let fraction = position as f32 / duration as f32;
        let scrubber = self.scrubber.clone();
        let pad = column_padding(self.width);
        Some(
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(px(pad))
                .pb(px(6.))
                .child(
                    div()
                        .w_full()
                        .max_w(px(COLUMN_WIDTH))
                        .h(px(34.))
                        .px(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .rounded(px(10.))
                        .bg(palette.field)
                        .child(
                            div()
                                .id("player-toggle")
                                .size(px(26.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.hover))
                                .child(
                                    svg()
                                        .path(if playing {
                                            "icons/pause.svg"
                                        } else {
                                            "icons/play.svg"
                                        })
                                        .size(px(12.))
                                        .text_color(palette.text),
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
                        )
                        .child(
                            div()
                                .id("player-scrubber")
                                .flex_1()
                                .h(px(20.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .relative()
                                .child(
                                    canvas(
                                        move |bounds, _, _| scrubber.set(bounds),
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .size_full(),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(4.))
                                        .rounded_full()
                                        .bg(palette.hairline)
                                        .child(
                                            div()
                                                .h_full()
                                                .rounded_full()
                                                .bg(palette.accent)
                                                .w(gpui::relative(fraction.clamp(0., 1.))),
                                        ),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                                        this.seek_to(event.position.x, cx)
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .pr(px(8.))
                                .text_size(px(12.))
                                .text_color(palette.muted)
                                .child(format!(
                                    "{} / {}",
                                    format::elapsed(position),
                                    format::elapsed(duration)
                                )),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let palette = self.palette;
        let count = if find.matches.is_empty() {
            if find.query.is_empty() {
                String::new()
            } else {
                tr::documents::transcript::no_matches().to_string()
            }
        } else {
            format!("{}/{}", find.current + 1, find.matches.len())
        };
        let button = |id: &'static str, icon: &'static str| {
            div()
                .id(id)
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |s| s.bg(palette.hover))
                .child(svg().path(icon).size(px(13.)).text_color(palette.muted))
        };
        Some(
            div()
                .absolute()
                .top(px(6.))
                .right(px(16.))
                .child(
                    super::menu::surface(&palette)
                        .w(px(300.))
                        .h(px(36.))
                        .pl(px(10.))
                        .pr(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            svg()
                                .path("icons/search.svg")
                                .size(px(13.))
                                .text_color(palette.faint),
                        )
                        .child(
                            TextInput::bare(&input_theme(&palette), "transcript-find", &find.input)
                                .text_size(px(13.))
                                .text_color(palette.text)
                                .placeholder_color(palette.faint)
                                .height(px(24.)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.))
                                .text_color(palette.muted)
                                .child(count),
                        )
                        .child(
                            button("find-prev", "icons/chevron-up.svg")
                                .on_click(cx.listener(|this, _, _, cx| this.find_step(-1, cx))),
                        )
                        .child(
                            button("find-next", "icons/chevron-down.svg")
                                .on_click(cx.listener(|this, _, _, cx| this.find_step(1, cx))),
                        )
                        .child(button("find-close", "icons/x.svg").on_click(
                            cx.listener(|this, _, window, cx| this.close_find(window, cx)),
                        )),
                )
                .into_any_element(),
        )
    }

    fn render_selection_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.selected_turns().len();
        if count == 0 {
            return None;
        }
        let palette = self.palette;
        let action = |id: &'static str, label: &'static str, danger: bool| {
            div()
                .id(id)
                .h(px(26.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded_full()
                .cursor_pointer()
                .text_color(if danger { palette.danger } else { palette.text })
                .hover(move |s| s.bg(palette.hover))
                .child(label)
        };
        Some(
            div()
                .absolute()
                .top(px(6.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    super::menu::surface(&palette)
                        .rounded_full()
                        .h(px(36.))
                        .pl(px(14.))
                        .pr(px(5.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            div()
                                .mr(px(6.))
                                .text_color(palette.muted)
                                .child(tr::documents::transcript::selected(count)),
                        )
                        .child(
                            action("sel-copy", tr::documents::transcript::copy(), false)
                                .on_click(cx.listener(|this, _, _, cx| this.copy_selection(cx))),
                        )
                        .child(
                            action("sel-delete", tr::documents::transcript::delete(), true)
                                .on_click(cx.listener(|this, _, _, cx| this.delete_selection(cx))),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn input_theme(palette: &Palette) -> Theme {
    Theme::new(if palette.dark {
        Appearance::Dark
    } else {
        Appearance::Light
    })
}

impl TranscriptView {
    /// The lines (after the page's own items, if any) in one list. With a
    /// page, all but its last item are only spacers: [`PageScroll`] lays the
    /// title and the summary over them.
    fn render_list(
        entity: Entity<Self>,
        list: ListState,
        lead: Option<(usize, LeadRender, f32)>,
        spacers: Spacers,
    ) -> gpui::List {
        gpui::list(list, move |index, window, cx| {
            if let Some((count, render, tail)) = &lead {
                if index + 1 < *count {
                    let height = spacers.borrow().get(index).copied().unwrap_or_default();
                    return div().h(height).into_any_element();
                }
                if index < *count {
                    return render(index, window, cx);
                }
                if index - count >= entity.read(cx).listed_rows() {
                    return div().h(px(*tail)).into_any_element();
                }
            }
            let row = index - lead.as_ref().map_or(0, |l| l.0);
            entity.read(cx).render_row(row, &entity, cx)
        })
        .size_full()
    }

    /// How often the page's lines were drawn afresh (dev builds; 0 in
    /// release).
    pub(crate) fn lines_renders(&self, cx: &App) -> usize {
        #[cfg(any(test, debug_assertions))]
        {
            self.lines.as_ref().map_or(0, |l| l.read(cx).renders)
        }
        #[cfg(not(any(test, debug_assertions)))]
        {
            let _ = cx;
            0
        }
    }

    /// How often the page's first item changed height, each one repainting
    /// the lines (dev builds; 0 in release).
    pub(crate) fn lead_resizes(&self) -> usize {
        #[cfg(any(test, debug_assertions))]
        {
            self.lead_resizes.get()
        }
        #[cfg(not(any(test, debug_assertions)))]
        {
            0
        }
    }
}

/// The page's lines, which [`PageScroll`] draws as a cached view.
pub struct LinesView {
    transcript: WeakEntity<TranscriptView>,
    #[cfg(any(test, debug_assertions))]
    renders: usize,
}

impl Render for LinesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(any(test, debug_assertions))]
        {
            self.renders += 1;
        }
        let Some(entity) = self.transcript.upgrade() else {
            return div().into_any_element();
        };
        let t = entity.read(cx);
        let (list, spacer) = (t.list.clone(), t.lead_height.clone());
        let lead = t.lead.as_ref().map(|l| (l.count, l.render.clone(), l.tail));
        TranscriptView::render_list(entity, list, lead, spacer).into_any_element()
    }
}

/// The page's one scroll: the lines as a cached view, with the title and the
/// summary laid over the spacers at their top. A key typed in the summary
/// repaints the summary only; the lines repaint when they change, scroll,
/// or a floating item grows or shrinks.
struct PageScroll {
    lines: Entity<LinesView>,
    lead: LeadRender,
    /// How many of the page's items float (all but the last).
    floats: usize,
    list: ListState,
    heights: Spacers,
    width: Rc<Cell<Pixels>>,
    revision: u64,
    drawn: Rc<Cell<Option<u64>>>,
    #[cfg(any(test, debug_assertions))]
    resizes: Rc<Cell<usize>>,
}

impl IntoElement for PageScroll {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for PageScroll {
    type RequestLayoutState = ();
    type PrepaintState = (AnyElement, Vec<AnyElement>);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.width.set(bounds.size.width);
            let mut fresh = self.drawn.get() != Some(self.revision);
            // Each floating item is built only while some of it shows, as the
            // list does with its own items, and laid out before the lines so
            // a new height reaches its spacer this frame.
            let top = self.list.logical_scroll_top();
            // Never borrowed across building an item: the page reads these
            // heights while it builds them (its header's last height).
            self.heights.borrow_mut().resize(self.floats, px(0.));
            let mut y = -top.offset_in_item;
            let mut built: Vec<(usize, AnyElement)> = Vec::new();
            for index in top.item_ix..self.floats {
                let known = self.heights.borrow()[index];
                if y >= bounds.size.height {
                    break;
                }
                let shows = known == px(0.) || y + known > px(0.);
                if shows {
                    let mut item = (self.lead)(index, window, cx);
                    let space = size(
                        AvailableSpace::Definite(bounds.size.width),
                        AvailableSpace::MinContent,
                    );
                    let height = item.layout_as_root(space, window, cx).height;
                    if height != known {
                        #[cfg(any(test, debug_assertions))]
                        self.resizes.set(self.resizes.get() + 1);
                        self.heights.borrow_mut()[index] = height;
                        self.list.remeasure_items(index..index + 1);
                        fresh = true;
                    }
                    built.push((index, item));
                }
                y += self.heights.borrow()[index];
            }
            self.drawn.set(Some(self.revision));
            let view = AnyView::from(self.lines.clone());
            let mut lines = if fresh {
                view.into_any_element()
            } else {
                view.cached(StyleRefinement::default().size_full())
                    .into_any_element()
            };
            lines.layout_as_root(bounds.size.into(), window, cx);
            lines.prepaint_at(bounds.origin, window, cx);
            // Placed after the lines, where the list put their spacers, and
            // above them so their clicks and hovers come first, as before.
            let mut placed = Vec::with_capacity(built.len());
            let mut shown = Vec::with_capacity(built.len());
            for (index, mut item) in built {
                if let Some(at) = self.list.bounds_for_item(index) {
                    item.prepaint_at(at.origin, window, cx);
                    placed.push(item);
                    shown.push(index);
                }
            }
            let missed = (0..self.floats).any(|index| {
                !shown.contains(&index)
                    && self
                        .list
                        .bounds_for_item(index)
                        .is_some_and(|at| at.intersects(&bounds))
            });
            if missed {
                // The list scrolled back to the items while laying out.
                window.request_animation_frame();
            }
            (lines, placed)
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        (lines, placed): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            lines.paint(window, cx);
            for item in placed {
                item.paint(window, cx);
            }
        });
    }
}

impl Render for TranscriptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.palette.keyboard = crate::ui::keyboard_nav::active(window, cx);
        if crate::streaming_mode::enabled() && self.renaming.is_some() {
            self.finish_rename(None, cx);
        }
        // The window redraws when it gains or loses focus; lines finished
        // while it was in the background (or the transcript was collapsed)
        // are not read on return. What is there on return is noted right
        // away, so the next line to finish is the first one read.
        let reader = window.is_a11y_active();
        let a11y = reader && window.is_window_active() && !self.collapsed();
        if a11y != self.a11y {
            self.a11y = a11y;
            self.announcer.pause();
            self.announce_task = None;
            if a11y {
                cx.defer_in(window, |this, _, cx| this.refresh(cx));
            }
        }
        let palette = self.palette;
        let entity = cx.entity();
        let empty = self.loaded && !self.has_transcript();
        let following = self.list.is_following_tail();
        let sticky = self.sticky_label();
        let sticky_bg = if self.inline || self.lead.is_some() {
            palette.content
        } else {
            palette.capsule
        };
        let pad = column_padding(self.width);
        let body: AnyElement = if self.lead.is_none() && (empty || !self.loaded) {
            let live = self.is_live();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .when(self.loaded, |el| {
                    el.child(style::art(
                        &doodles::TALK,
                        palette.doodle(),
                        self.shown_at,
                        96.,
                        84.,
                    ))
                    .child(
                        div()
                            .mt(px(6.))
                            .text_size(px(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text)
                            .child(if live {
                                tr::documents::transcript::listening()
                            } else {
                                tr::documents::transcript::empty()
                            }),
                    )
                    .child(
                        div()
                            .max_w(px(320.))
                            .text_center()
                            .text_size(px(13.5))
                            .line_height(px(20.))
                            .text_color(palette.muted)
                            .child(if live {
                                tr::documents::panel::listening_hint()
                            } else {
                                tr::documents::panel::empty_hint()
                            }),
                    )
                })
                .into_any_element()
        } else {
            let scroll = match (&self.lead, &self.lines) {
                (Some(lead), Some(lines)) => PageScroll {
                    lines: lines.clone(),
                    lead: lead.render.clone(),
                    floats: lead.count.saturating_sub(1),
                    list: self.list.clone(),
                    heights: self.lead_height.clone(),
                    width: self.lead_width.clone(),
                    revision: self.revision,
                    drawn: self.lines_drawn.clone(),
                    #[cfg(any(test, debug_assertions))]
                    resizes: self.lead_resizes.clone(),
                }
                .into_any_element(),
                _ => Self::render_list(
                    entity.clone(),
                    self.list.clone(),
                    None,
                    self.lead_height.clone(),
                )
                .into_any_element(),
            };
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(scroll)
                .children(sticky.map(|label| {
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(26.))
                        .bg(sticky_bg)
                        .flex()
                        .justify_center()
                        .px(px(pad))
                        .child(
                            div()
                                .w_full()
                                .max_w(px(COLUMN_WIDTH))
                                .pt(px(6.))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.faint)
                                .child(label),
                        )
                }))
                .when(self.is_live() && !following && !self.collapsed(), |el| {
                    el.child(
                        div()
                            .absolute()
                            .bottom(px(12.))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .id("jump-latest")
                                    .h(px(28.))
                                    .px(px(12.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .rounded_full()
                                    .bg(palette.capsule)
                                    .border_1()
                                    .border_color(palette.capsule_border)
                                    .shadow(palette.shadow())
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .child(
                                        svg()
                                            .path("icons/arrow-down.svg")
                                            .size(px(12.))
                                            .text_color(palette.text),
                                    )
                                    .child(tr::documents::transcript::jump_to_latest())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.jump_to_latest(cx)),
                                    ),
                            ),
                    )
                })
                .into_any_element()
        };
        div()
            .id("transcript-view")
            .key_context(TRANSCRIPT_CONTEXT)
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &FindInTranscript, window, cx| this.open_find(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectionUp, _, cx| this.step(-1, false, cx)))
            .on_action(cx.listener(|this, _: &SelectionDown, _, cx| this.step(1, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendSelectionUp, _, cx| this.step(-1, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendSelectionDown, _, cx| this.step(1, true, cx)))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &DeleteSelection, _, cx| this.delete_selection(cx)))
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .children(
                self.lead
                    .is_none()
                    .then(|| self.render_names_offer(cx))
                    .flatten(),
            )
            .child(body)
            .when(self.is_live() && following && !self.collapsed(), |el| {
                el.child(self.cue.clone())
            })
            .when(reader && self.is_live(), |el| {
                // Polite: read after whatever is being spoken, never over it.
                // It stays while the window is in the background (a screen
                // reader ignores a region that leaves and comes back), and is
                // new for each note.
                el.child(
                    div()
                        .id(ElementId::Name(
                            format!(
                                "transcript-announce-{}",
                                self.doc_id.as_deref().unwrap_or_default()
                            )
                            .into(),
                        ))
                        .role(gpui::Role::Status)
                        .aria_live(gpui::Live::Polite)
                        // VoiceOver hears a live region's value; Narrator and
                        // Orca hear its name.
                        .when(cfg!(target_os = "macos"), |el| {
                            el.aria_value(self.announcer.text.clone())
                        })
                        .when(!cfg!(target_os = "macos"), |el| {
                            el.aria_label(self.announcer.text.clone())
                        })
                        .absolute()
                        .top_0()
                        .left_0()
                        .size(px(1.))
                        .overflow_hidden(),
                )
            })
            .children(self.render_player(cx))
            .children(self.render_selection_bar(cx))
            .children(self.render_find(cx))
            .children(self.render_spell(cx))
            .children(self.render_rename(cx))
    }
}

const NAMES_OFFER_KEY: &str = "meetingsSpeakerNamesOfferDismissed";
#[cfg_attr(test, allow(dead_code))]
const COLLAPSED_SECTION: &str = "documentsWindow";
#[cfg_attr(test, allow(dead_code))]
const COLLAPSED_KEY: &str = "transcriptCollapsed";

#[cfg(test)]
thread_local! {
    // Tests share one store file per process; each keeps its own choice.
    static SAVED_COLLAPSED: Cell<bool> = const { Cell::new(false) };
}

fn saved_collapsed() -> bool {
    #[cfg(test)]
    {
        SAVED_COLLAPSED.get()
    }
    #[cfg(not(test))]
    {
        crate::store::store_section(COLLAPSED_SECTION)
            .get(COLLAPSED_KEY)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }
}

fn save_collapsed(collapsed: bool) {
    #[cfg(test)]
    SAVED_COLLAPSED.set(collapsed);
    #[cfg(not(test))]
    crate::store::set_store_setting(
        COLLAPSED_SECTION,
        COLLAPSED_KEY,
        serde_json::json!(collapsed),
    );
}

#[cfg(test)]
pub(super) fn saved_collapsed_for_test() -> bool {
    saved_collapsed()
}

/// What the toast says after "That's not me" (or "That's me"), read once the
/// choice is saved, so it names the voice as it is now and never the one it
/// replaced.
pub(super) fn not_me_message(
    doc: String,
    id: u32,
    not_me: bool,
    cx: &mut App,
) -> Task<SharedString> {
    let saved = super::writer::run(|| ());
    cx.spawn(async move |cx| {
        saved.await;
        if !not_me {
            return tr::documents::toast::now_you().into();
        }
        let name = cx.update(|cx| {
            Meetings::try_global(cx).and_then(|meetings| {
                meetings.update(cx, |m, _| {
                    m.transcript(&doc).map(|t| {
                        export::word_speaker(&t.speaker(Source::System, None, Some(id)), None)
                    })
                })
            })
        });
        let name = name.unwrap_or_default();
        tr::documents::toast::moved_line(&crate::streaming_mode::person(&name)).into()
    })
}

impl TranscriptView {
    /// After a call in a meeting app, while voices are still "Person n" and
    /// Cap may not read the meeting app's window: one calm line offering to
    /// let it, so the next call's speakers get their names. Shown only here,
    /// never while starting or recording, and gone for good once dismissed.
    pub fn render_names_offer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !cfg!(target_os = "macos")
            || !cap_meeting_platform::NAMES_FROM_MEETING_APPS
            || crate::permissions::grants_are_settings_only()
            || self.is_live()
            || self.names_offer_hidden
        {
            return None;
        }
        let from_app = self
            .meta
            .as_ref()
            .and_then(|m| m.meeting.as_ref())
            .is_some_and(|m| m.app_id.is_some());
        let numbered = self.projection.rows.iter().any(|row| {
            matches!(row, TRow::Turn(t) if t.speaker.is_none() && t.speaker_id.is_some()
                && t.label.chars().last().is_some_and(|c| c.is_ascii_digit()))
        });
        if !from_app || !numbered || cap_meeting_platform::accessibility_trusted() {
            return None;
        }
        let palette = self.palette;
        let pad = column_padding(self.width);
        Some(
            div()
                .px(px(pad))
                .pt(px(10.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(px(COLUMN_WIDTH))
                        .min_h(px(32.))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(13.))
                        .text_color(palette.muted)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(200.))
                                .child(tr::documents::transcript::names_offer()),
                        )
                        .child(
                            style::quiet_pill(&palette, "names-offer-allow")
                                .h(px(26.))
                                .child(tr::documents::transcript::names_offer_allow())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    crate::meetings_ui::settings::shared::request_accessibility();
                                    this.names_offer_hidden = true;
                                    this.changed(cx);
                                })),
                        )
                        .child(
                            div()
                                .id("names-offer-dismiss")
                                .size(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.hover))
                                .child(
                                    svg()
                                        .path("icons/x.svg")
                                        .size(px(11.))
                                        .text_color(palette.faint),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    crate::store::set_store_setting(
                                        "meetings",
                                        NAMES_OFFER_KEY,
                                        serde_json::json!(true),
                                    );
                                    this.names_offer_hidden = true;
                                    this.changed(cx);
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(debug_assertions)]
impl TranscriptView {
    pub fn debug_loaded(&self) -> bool {
        self.loaded
    }

    pub fn debug_set_live(&mut self, cx: &mut Context<Self>) {
        self.debug_live = true;
        self.shown_at = std::time::Instant::now();
        self.changed(cx);
    }

    pub fn debug_follow(&mut self, cx: &mut Context<Self>) {
        self.jump_to_latest(cx);
    }

    pub fn debug_find(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(window, cx);
        if let Some(find) = self.find.as_ref() {
            let input = find.input.clone();
            let query = query.to_string();
            input.update(cx, |i, cx| i.set_text(query, cx));
        }
        self.refresh_find(cx);
    }

    pub fn debug_select(&mut self, cx: &mut Context<Self>) {
        let turns: Vec<usize> = self
            .projection
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, TRow::Turn(_)))
            .map(|(i, _)| i)
            .skip(1)
            .take(3)
            .collect();
        if let (Some(a), Some(b)) = (turns.first(), turns.last()) {
            self.selection = Some((*a, *b));
            self.changed(cx);
        }
    }
}
