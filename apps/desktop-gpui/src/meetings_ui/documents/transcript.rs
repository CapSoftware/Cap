use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use cap_diarize::SpeakerId;
use cap_meetings::{
    library::DocMeta,
    transcript::{Source, SpeakerLabel, TURN_GAP_MS, Transcript, format_timestamp},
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
    meetings::{MeetingEvent, Meetings, MergeTarget, SpeakerRef},
    theme::{Appearance, Theme},
    ui::{TextInput, TextInputEvent, TextInputState},
};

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
    pub text: String,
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

struct TurnSpan {
    row_index: usize,
    first_utt: usize,
    prefix_max_end_utt_exclusive: usize,
    start_ms: u64,
    end_ms: u64,
    prefix_max_end_ms: u64,
    minute: u64,
}

pub(super) struct LiveRowsCache {
    version: (u64, u64, u64),
    started_at: Option<DateTime<Utc>>,
    self_name: Option<String>,
    colours: SpeakerColours,
    spans: Vec<TurnSpan>,
}

pub(super) struct RowSplice {
    pub(super) prefix: usize,
    pub(super) old_len: usize,
    pub(super) new_len: usize,
    #[cfg(test)]
    pub(super) incremental: bool,
    #[cfg(test)]
    pub(super) restart_utt: usize,
}

struct RowBuildCursor<'a> {
    start_index: usize,
    colours: &'a SpeakerColours,
    started_at: Option<DateTime<Utc>>,
    self_name: Option<&'a str>,
    base_row_index: usize,
    last_minute: Option<u64>,
    prefix_max_end_utt_exclusive: usize,
    prefix_max_end_ms: u64,
}

fn append_turn_rows(
    transcript: &Transcript,
    cursor: RowBuildCursor<'_>,
    rows: &mut Vec<TRow>,
    mut spans: Option<&mut Vec<TurnSpan>>,
) {
    let RowBuildCursor {
        start_index,
        colours,
        started_at,
        self_name,
        base_row_index,
        mut last_minute,
        mut prefix_max_end_utt_exclusive,
        mut prefix_max_end_ms,
    } = cursor;
    let partial: HashSet<&str> = transcript
        .utterances()
        .get(start_index..)
        .unwrap_or_default()
        .iter()
        .filter(|u| !u.is_final)
        .map(|u| u.id.as_str())
        .collect();
    let names = transcript.names();
    for (turn, first_utt, end_utt_exclusive) in transcript.turns_with_spans_from(start_index) {
        let minute = turn.start_ms / 60_000;
        if last_minute != Some(minute) {
            rows.push(TRow::Minute {
                minute,
                label: minute_label(started_at, minute),
            });
            last_minute = Some(minute);
        }
        let who = transcript.turn_speaker(&turn);
        let label = export::word_speaker(&who, self_name);
        let placeholder = match &who {
            SpeakerLabel::Named(_) => false,
            SpeakerLabel::User => self_name.is_none_or(|n| n.trim().is_empty()),
            SpeakerLabel::Person(_) | SpeakerLabel::Others => true,
        };
        let color = colours.of(&turn, &who);
        let voice = turn
            .speaker
            .as_deref()
            .is_none_or(|n| n.trim().is_empty())
            .then_some(turn.speaker_id)
            .flatten()
            .map(SpeakerId);
        let you = voice
            .is_some_and(|id| names.and_then(|n| n.label(id)) == Some(cap_diarize::Label::User));
        let disowned = voice.is_some_and(|id| names.is_some_and(|n| n.is_not_user(id)));
        let left_out = transcript.turn_left_out(&turn);
        let row_index = base_row_index + rows.len();
        prefix_max_end_utt_exclusive = prefix_max_end_utt_exclusive.max(end_utt_exclusive);
        prefix_max_end_ms = prefix_max_end_ms.max(turn.end_ms);
        if let Some(spans) = spans.as_deref_mut() {
            spans.push(TurnSpan {
                row_index,
                first_utt,
                prefix_max_end_utt_exclusive,
                start_ms: turn.start_ms,
                end_ms: turn.end_ms,
                prefix_max_end_ms,
                minute,
            });
        }
        rows.push(TRow::Turn(TurnRow {
            source: turn.source,
            speaker: turn.speaker.clone(),
            speaker_id: turn.speaker_id,
            label,
            placeholder,
            color,
            start_ms: turn.start_ms,
            partial: !partial.is_empty()
                && turn
                    .utterance_ids
                    .iter()
                    .any(|id| partial.contains(id.as_str())),
            text: turn.text,
            ids: turn.utterance_ids,
            you,
            disowned,
            left_out,
        }));
    }
}

pub fn build_rows(
    transcript: &Transcript,
    started_at: Option<DateTime<Utc>>,
    self_name: Option<&str>,
    hidden: &HashSet<String>,
) -> Vec<TRow> {
    let colours = SpeakerColours::new(transcript, self_name);
    let filtered;
    let transcript = if hidden.is_empty() {
        transcript
    } else {
        let mut copy = transcript.clone();
        let ids: Vec<&String> = hidden.iter().collect();
        copy.remove(&ids);
        filtered = copy;
        &filtered
    };
    let mut rows = Vec::new();
    append_turn_rows(
        transcript,
        RowBuildCursor {
            start_index: 0,
            colours: &colours,
            started_at,
            self_name,
            base_row_index: 0,
            last_minute: None,
            prefix_max_end_utt_exclusive: 0,
            prefix_max_end_ms: 0,
        },
        &mut rows,
        None,
    );
    rows
}

pub(super) fn update_live_rows(
    rows: &mut Rc<Vec<TRow>>,
    cache: &mut Option<LiveRowsCache>,
    transcript: &Transcript,
    started_at: Option<DateTime<Utc>>,
    self_name: Option<&str>,
    hidden: &HashSet<String>,
) -> Option<RowSplice> {
    if !hidden.is_empty() {
        *cache = None;
        let fresh = build_rows(transcript, started_at, self_name, hidden);
        let prefix = common_prefix(rows, &fresh);
        let old_len = rows.len();
        let new_len = fresh.len();
        if prefix == old_len && prefix == new_len {
            return None;
        }
        *rows = Rc::new(fresh);
        return Some(RowSplice {
            prefix,
            old_len,
            new_len,
            #[cfg(test)]
            incremental: false,
            #[cfg(test)]
            restart_utt: 0,
        });
    }

    let version = transcript.version();
    if let Some(cached) = cache.as_mut()
        && cached.started_at == started_at
        && cached.self_name.as_deref() == self_name
    {
        if cached.version == version {
            return None;
        }
        if let Some(dirty_idx) = transcript.dirty_since(cached.version)
            && cached.colours.contains_all_in(transcript, dirty_idx)
        {
            let utterances = transcript.utterances();
            let mut keep_count = cached.spans.len();
            let mut restart_utt = dirty_idx;
            // `prefix_max_end_utt_exclusive <= restart_utt` guarantees every old
            // utterance at `>= restart_utt` belongs to a dropped span (even when
            // `filled_pauses` interleaved turns across sources), so folding
            // dropped spans' `start_ms` into `cutoff_ms` catches removed blockers.
            let mut dropped_min_start_ms = u64::MAX;
            while keep_count > 0 {
                let span = &cached.spans[keep_count - 1];
                let cutoff_ms = utterances
                    .get(restart_utt)
                    .map_or(u64::MAX, |u| u.start_ms)
                    .min(dropped_min_start_ms);
                let crosses_boundary = if span.prefix_max_end_utt_exclusive <= restart_utt
                    && span.prefix_max_end_ms <= cutoff_ms
                {
                    utterances
                        .get(restart_utt..)
                        .unwrap_or_default()
                        .iter()
                        .find(|u| !u.text.trim().is_empty())
                        .is_some_and(|next| {
                            let TRow::Turn(prev) = &rows[span.row_index] else {
                                return true;
                            };
                            next.start_ms.saturating_sub(span.end_ms) < TURN_GAP_MS
                                && prev.source == next.source
                                && prev.speaker_id == next.speaker_id
                                && prev.speaker == next.speaker
                        })
                } else {
                    true
                };
                if !crosses_boundary {
                    break;
                }
                keep_count -= 1;
                restart_utt = restart_utt.min(span.first_utt);
                dropped_min_start_ms = dropped_min_start_ms.min(span.start_ms);
            }
            let (keep_rows, last_minute, prefix_max_end_utt_exclusive, prefix_max_end_ms) =
                if keep_count > 0 {
                    let kept = &cached.spans[keep_count - 1];
                    (
                        kept.row_index + 1,
                        Some(kept.minute),
                        kept.prefix_max_end_utt_exclusive,
                        kept.prefix_max_end_ms,
                    )
                } else {
                    (0, None, 0, 0)
                };
            let mut tail_rows = Vec::new();
            let mut tail_spans = Vec::new();
            append_turn_rows(
                transcript,
                RowBuildCursor {
                    start_index: restart_utt,
                    colours: &cached.colours,
                    started_at,
                    self_name,
                    base_row_index: keep_rows,
                    last_minute,
                    prefix_max_end_utt_exclusive,
                    prefix_max_end_ms,
                },
                &mut tail_rows,
                Some(&mut tail_spans),
            );
            cached.spans.truncate(keep_count);
            cached.spans.extend(tail_spans);
            cached.version = version;
            let tail_prefix = common_prefix(&rows[keep_rows..], &tail_rows);
            let prefix = keep_rows + tail_prefix;
            let old_len = rows.len();
            let new_len = keep_rows + tail_rows.len();
            if prefix == old_len && prefix == new_len {
                return None;
            }
            let vec = Rc::make_mut(rows);
            vec.truncate(prefix);
            vec.extend(tail_rows.into_iter().skip(tail_prefix));
            return Some(RowSplice {
                prefix,
                old_len,
                new_len,
                #[cfg(test)]
                incremental: true,
                #[cfg(test)]
                restart_utt,
            });
        }
    }

    let colours = SpeakerColours::new(transcript, self_name);
    let mut fresh = Vec::new();
    let mut spans = Vec::new();
    append_turn_rows(
        transcript,
        RowBuildCursor {
            start_index: 0,
            colours: &colours,
            started_at,
            self_name,
            base_row_index: 0,
            last_minute: None,
            prefix_max_end_utt_exclusive: 0,
            prefix_max_end_ms: 0,
        },
        &mut fresh,
        Some(&mut spans),
    );
    *cache = Some(LiveRowsCache {
        version,
        started_at,
        self_name: self_name.map(str::to_string),
        colours,
        spans,
    });
    let prefix = common_prefix(rows, &fresh);
    let old_len = rows.len();
    let new_len = fresh.len();
    if prefix == old_len && prefix == new_len {
        return None;
    }
    *rows = Rc::new(fresh);
    Some(RowSplice {
        prefix,
        old_len,
        new_len,
        #[cfg(test)]
        incremental: false,
        #[cfg(test)]
        restart_utt: 0,
    })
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
}

impl SpeakerColours {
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
        for utterance in transcript.utterances() {
            let Some(name) = utterance.speaker.as_deref().filter(|n| !n.trim().is_empty()) else {
                continue;
            };
            names.entry(key(name)).or_insert_with(|| {
                let slot = style::SPEAKER_COLOURS - 1 - alone % style::SPEAKER_COLOURS;
                alone += 1;
                Some(slot)
            });
        }
        Self { voices, names }
    }

    pub fn of(&self, turn: &cap_meetings::transcript::Turn, who: &SpeakerLabel) -> Option<usize> {
        if *who == SpeakerLabel::User {
            return None;
        }
        if let Some(name) = turn.speaker.as_deref().filter(|n| !n.trim().is_empty()) {
            return self
                .names
                .get(&name.trim().to_lowercase())
                .copied()
                .unwrap_or(Some(0));
        }
        match turn.speaker_id {
            Some(id) => self.voices.get(&id).copied().unwrap_or(Some(0)),
            None if turn.source == Source::Mic => None,
            None => Some(0),
        }
    }

    fn contains_all_in(&self, transcript: &Transcript, from: usize) -> bool {
        let known = transcript.names();
        transcript
            .utterances()
            .get(from..)
            .unwrap_or_default()
            .iter()
            .all(|u| {
                let named_ok = u.speaker.as_deref().map(str::trim).is_none_or(|name| {
                    name.is_empty() || self.names.contains_key(&name.to_lowercase())
                });
                let voice_ok = u.speaker_id.is_none_or(|id| {
                    self.voices.contains_key(&id)
                        || !matches!(
                            known.and_then(|n| n.label(SpeakerId(id))),
                            Some(cap_diarize::Label::Named(_))
                        )
                });
                named_ok && voice_ok
            })
    }
}

/// What a rename of this line's speaker renames.
pub fn rename_target(turn: &TurnRow) -> SpeakerRef {
    SpeakerRef::of(turn.source, turn.speaker.as_deref(), turn.speaker_id)
}

pub fn common_prefix(old: &[TRow], new: &[TRow]) -> usize {
    old.iter().zip(new).take_while(|(a, b)| a == b).count()
}

struct Find {
    input: Entity<TextInputState>,
    matches: Vec<usize>,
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
    rows: Rc<Vec<TRow>>,
    rows_revision: u64,
    live_cache: Option<LiveRowsCache>,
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
    id: SharedString,
    label: String,
    hint: Option<String>,
    color: gpui::Hsla,
    active: bool,
    palette: &Palette,
) -> gpui::Stateful<gpui::Div> {
    let tint = |a: f32| gpui::Hsla { a, ..color };
    let muted = palette.muted;
    let tip = tr::documents::transcript::rename_hint();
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
            rows: Rc::new(Vec::new()),
            rows_revision: 0,
            live_cache: None,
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
        self.doc_id = id;
        self.rows = Rc::new(Vec::new());
        self.rows_revision = self.rows_revision.wrapping_add(1);
        self.live_cache = None;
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
        let live_update = Meetings::try_global(cx).and_then(|meetings| {
            meetings.update(cx, |m, _| {
                if !m.is_finishing(&id) {
                    return None;
                }
                let transcript = m.transcript(&id)?;
                let splice = update_live_rows(
                    &mut self.rows,
                    &mut self.live_cache,
                    &transcript,
                    started_at,
                    self_name.as_deref(),
                    &self.hidden,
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
        if let Some((splice, finals)) = live_update {
            self.load = None;
            if !self.passages.is_empty() {
                self.passages = Arc::default();
                self.changed(cx);
            }
            if let Some(finals) = finals
                && self.announcer.observe(&id, &self.rows, &finals)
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
            if let Some(splice) = splice {
                self.apply_splice(splice, cx);
            }
            return;
        }
        self.live_cache = None;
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
                let rows = build_rows(&transcript, started_at, self_name.as_deref(), &this.hidden);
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
                this.apply(rows, cx);
            })
            .ok();
        }));
    }

    fn apply(&mut self, rows: Vec<TRow>, cx: &mut Context<Self>) {
        self.live_cache = None;
        let prefix = common_prefix(&self.rows, &rows);
        let old_len = self.rows.len();
        let new_len = rows.len();
        if prefix == old_len && prefix == new_len {
            return;
        }
        self.rows = Rc::new(rows);
        self.apply_splice(
            RowSplice {
                prefix,
                old_len,
                new_len,
                #[cfg(test)]
                incremental: false,
                #[cfg(test)]
                restart_utt: 0,
            },
            cx,
        );
    }

    fn apply_splice(&mut self, splice: RowSplice, cx: &mut Context<Self>) {
        self.rows_revision = self.rows_revision.wrapping_add(1);
        let lead = self.lead_count();
        if !self.collapsed() {
            self.list.splice(
                lead + splice.prefix..lead + splice.old_len,
                splice.new_len - splice.prefix,
            );
        }
        if let Some((a, b)) = self.selection
            && (a.max(b) >= self.rows.len())
        {
            self.selection = None;
        }
        self.refresh_find_from(splice.prefix, cx);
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
                    turn.text.clone(),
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
        let rows = build_rows(transcript, self.started_at(), None, &self.hidden);
        self.loaded = true;
        self.apply(rows, cx);
    }

    #[cfg(test)]
    pub(super) fn labels_shown(&self) -> Vec<(String, String)> {
        self.rows
            .iter()
            .flat_map(|row| match row {
                TRow::Turn(turn) => turn
                    .ids
                    .iter()
                    .map(|id| (id.clone(), turn.label.clone()))
                    .collect(),
                TRow::Minute { .. } => Vec::new(),
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn pick_same_person(
        &mut self,
        label: &str,
        into: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<String> {
        self.debug_rename(label, "", false, window, cx);
        let offered = self
            .renaming
            .as_ref()
            .map(|rename| self.other_speakers(&rename.turn.label))
            .unwrap_or_default();
        self.merge_into(into.to_string(), cx);
        offered
    }

    /// Tests: the first line of each turn left out of the notes, and of
    /// each turn the user said was not them.
    #[cfg(test)]
    pub(super) fn voice_choices_shown(&self) -> (Vec<String>, Vec<String>) {
        let first = |pick: fn(&TurnRow) -> bool| {
            self.rows
                .iter()
                .filter_map(|row| match row {
                    TRow::Turn(turn) if pick(turn) => turn.ids.first().cloned(),
                    _ => None,
                })
                .collect()
        };
        (first(|t| t.left_out), first(|t| t.disowned))
    }

    pub(super) fn source_revision(&self) -> (u64, usize, u64) {
        (
            self.rows_revision,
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
        self.lead_height.borrow().get(index).copied().unwrap_or_default()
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
        self.rows
            .iter()
            .filter_map(|row| match row {
                TRow::Turn(turn) if !turn.partial && !turn.left_out => Some((
                    turn.text.clone(),
                    turn.label.clone(),
                    turn.start_ms,
                    turn.ids.first().cloned().unwrap_or_default(),
                )),
                _ => None,
            })
            .collect()
    }

    fn row_of(&self, id: &str) -> Option<usize> {
        self.rows.iter().position(|row| match row {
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
        if self.collapsed() { 0 } else { self.rows.len() }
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
        self.rows.iter().any(|r| matches!(r, TRow::Turn(_)))
    }

    fn turn(&self, index: usize) -> Option<&TurnRow> {
        match self.rows.get(index) {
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
        let Some(TRow::Turn(turn)) = self.rows.get(hovered) else {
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
            let line_only = this.renaming.as_ref().is_some_and(|r| r.line_only);
            if merge && !line_only {
                this.merge_into(name.clone(), cx);
            } else if merge || line_only {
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
                .child(
                    div()
                        .id("speaker-merge-list")
                        .max_h(px(100.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .children(others.into_iter().enumerate().map(|(i, name)| {
                            chip(("speaker-merge", i), name.clone()).on_click(pick(name, true, cx))
                        })),
                )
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

    /// "Same person as": every line of the speaker being renamed becomes the
    /// picked speaker's. While the meeting's voices can still change, or the
    /// picked speaker is known only by the other track, the name is given
    /// instead, so lines still to come read as them too.
    fn merge_into(&mut self, name: String, cx: &mut Context<Self>) {
        let (Some(doc), Some(meetings)) = (self.doc_id.clone(), Meetings::try_global(cx)) else {
            return;
        };
        let Some(from) = self.renaming.as_ref().map(|rename| rename.turn.clone()) else {
            return;
        };
        let mut ids: Vec<String> = Vec::new();
        let mut sources: Vec<Source> = Vec::new();
        let mut into: Option<MergeTarget> = None;
        for row in self.rows.iter() {
            let TRow::Turn(turn) = row else {
                continue;
            };
            if turn.partial {
                continue;
            }
            if turn.label == from.label {
                ids.extend(turn.ids.iter().cloned());
                sources.push(turn.source);
            } else if into.is_none() && turn.label == name {
                into = Some(MergeTarget {
                    source: turn.source,
                    speaker: turn.speaker.clone(),
                    speaker_id: turn.speaker_id,
                    label: turn.label.clone(),
                });
            }
        }
        let into = match into {
            Some(into)
                if !self.live
                    && !meetings.read(cx).voices_settling(&doc)
                    && sources.iter().all(|source| into.joins(*source)) =>
            {
                into
            }
            _ => {
                self.finish_rename(Some(name), cx);
                return;
            }
        };
        self.renaming = None;
        let speaker = rename_target(&from);
        let undo = meetings.update(cx, |m, cx| m.merge_lines(&doc, &speaker, &ids, &into, cx));
        if let Some(undo) = undo {
            let action: super::window::ToastAction = Rc::new(move |_, cx| {
                let undo = undo.clone();
                let doc = doc.clone();
                if let Some(meetings) = Meetings::try_global(cx) {
                    meetings.update(cx, |m, cx| m.undo_merge(&doc, undo, cx));
                }
            });
            self.root
                .update(cx, |root, cx| {
                    root.show_toast(
                        tr::documents::toast::merged(&crate::streaming_mode::person(&name)),
                        Some((tr::documents::toast::undo().into(), action)),
                        None,
                        cx,
                    )
                })
                .ok();
        }
        self.changed(cx);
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
        self.rows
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
        for row in self.rows.iter() {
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
            && let Some(turn) = unnamed_user(&self.rows)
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
            .rows
            .iter()
            .find_map(|row| match row {
                TRow::Turn(turn) if turn.label == label => Some(turn.clone()),
                _ => None,
            })
            .or_else(|| {
                (label == SpeakerLabel::User.english(None))
                    .then(|| unnamed_user(&self.rows).cloned())
                    .flatten()
            });
        if let Some(turn) = turn {
            self.start_rename(turn, at, window, cx);
        }
    }

    /// The other speakers in this meeting, for "Same person as": picking one
    /// makes both one person everywhere. Every one is offered, so a voice
    /// split in two can always be put back together.
    fn other_speakers(&self, label: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for row in self.rows.iter() {
            if let TRow::Turn(turn) = row
                && !turn.partial
                && turn.label != label
                && !out.contains(&turn.label)
            {
                out.push(turn.label.clone());
            }
        }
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
        let Some(turn) = self.rows.iter().find_map(|row| match row {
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
            matches: Vec::new(),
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
        self.refresh_find_from(0, cx);
    }

    fn refresh_find_from(&mut self, from: usize, cx: &mut Context<Self>) {
        if self.find.is_none() {
            return;
        }
        let query = self.find_query(cx).to_lowercase();
        let Some(find) = self.find.as_mut() else {
            return;
        };
        if query.is_empty() {
            find.matches.clear();
        } else {
            let keep = find.matches.partition_point(|&i| i < from);
            find.matches.truncate(keep);
            find.matches.extend(
                self.rows
                    .iter()
                    .enumerate()
                    .skip(from)
                    .filter(|(_, row)| match row {
                        TRow::Turn(turn) => turn.text.to_lowercase().contains(&query),
                        TRow::Minute { .. } => false,
                    })
                    .map(|(i, _)| i),
            );
        }
        find.current = find.current.min(find.matches.len().saturating_sub(1));
        if let Some(index) = find.matches.get(find.current).copied() {
            self.list.scroll_to_reveal_item(self.lead_count() + index);
        }
        self.changed(cx);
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
        self.changed(cx);
    }

    fn play_from(&mut self, ms: u64, cx: &mut Context<Self>) {
        let Some(player) = self.player.as_ref() else {
            return;
        };
        player.play_from(ms.saturating_sub(300));
        self.ensure_player_tick(cx);
        self.changed(cx);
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
        self.changed(cx);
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
                        this.changed(cx);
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
        self.changed(cx);
    }
}

impl Focusable for TranscriptView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TranscriptView {
    fn render_row(&self, index: usize, entity: &Entity<Self>, cx: &App) -> AnyElement {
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
        match self.rows.get(index) {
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
                let query = if find.is_some_and(|f| f.matches.contains(&index)) {
                    self.find_query(cx)
                } else {
                    String::new()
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
                let rename_turn = turn.clone();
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
                    SharedString::from(format!("speaker-{index}")),
                    turn.shown_label(),
                    hint,
                    color,
                    editing,
                    &palette,
                )
                .on_click(move |event, window, cx| {
                    let turn = rename_turn.clone();
                    let at = event.position();
                    rename_entity.update(cx, |this, cx| this.start_rename(turn, at, window, cx));
                    cx.stop_propagation();
                })
                .into_any_element();
                let stamp = div()
                    .id(SharedString::from(format!("stamp-{index}")))
                    .text_size(px(11.5))
                    .text_color(palette.faint)
                    .child(format_timestamp(turn.start_ms))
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
                        SharedString::from(format!("turn-text-{index}")),
                        gpui::StyledText::new(turn.text.clone()),
                    )
                    .on_hover(move |at, _, _, _| hover.set(at.map(|at| (index, at))))
                    .into_any_element()
                } else if query.is_empty() {
                    div().child(turn.text.clone()).into_any_element()
                } else {
                    div()
                        .child(emphasised(turn.text.clone().into(), &query, &palette))
                        .into_any_element()
                };
                let lit = self
                    .lit
                    .as_ref()
                    .filter(|lit| turn.ids.iter().any(|id| lit.ids.contains(id)))
                    .map(|lit| lit.serial);
                let row = div()
                        .id(SharedString::from(format!("turn-{index}")))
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
                                entity
                                    .update(cx, |this, cx| this.open_spell(index, at, window, cx));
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
                                move |el, t| el.bg(gpui::Hsla { a: wash.a * t, ..wash }),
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
        if self.rows.is_empty() {
            return None;
        }
        self.rows[..=top_row.min(self.rows.len() - 1)]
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
            if self.find_query(cx).is_empty() {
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
        let numbered = self.rows.iter().any(|row| {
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

#[cfg(test)]
mod live_rows_tests {
    use super::*;
    use cap_meetings::transcript::{Utterance, Voice, Word};

    fn utt(
        id: &str,
        source: Source,
        start_ms: u64,
        end_ms: u64,
        text: &str,
        is_final: bool,
    ) -> Utterance {
        Utterance {
            id: id.into(),
            source,
            start_ms,
            end_ms,
            text: text.into(),
            speaker: None,
            speaker_id: None,
            words: Vec::new(),
            is_final,
        }
    }

    fn word(text: &str, start_ms: u64, end_ms: u64) -> Word {
        Word {
            text: text.into(),
            start_ms,
            end_ms,
        }
    }

    fn assert_matches_full(
        rows: &mut Rc<Vec<TRow>>,
        cache: &mut Option<LiveRowsCache>,
        transcript: &Transcript,
        started_at: Option<DateTime<Utc>>,
        self_name: Option<&str>,
        hidden: &HashSet<String>,
    ) -> Option<RowSplice> {
        let before = (**rows).clone();
        let expected = build_rows(transcript, started_at, self_name, hidden);
        let expected_prefix = common_prefix(&before, &expected);
        let splice = update_live_rows(rows, cache, transcript, started_at, self_name, hidden);
        assert_eq!(
            **rows, expected,
            "incremental rows diverged from full build_rows"
        );
        if expected_prefix == before.len() && expected_prefix == expected.len() {
            assert!(splice.is_none(), "expected None splice when rows unchanged");
        } else {
            let s = splice
                .as_ref()
                .expect("expected Some splice when rows changed");
            assert_eq!(s.prefix, expected_prefix);
            assert_eq!(s.old_len, before.len());
            assert_eq!(s.new_len, expected.len());
        }
        splice
    }

    #[test]
    fn incremental_rebuilds_when_removed_filled_pause_insert_sits_behind_other_source() {
        let mut transcript = Transcript::new();
        let mut line = utt("a", Source::Mic, 0, 10_000, "a b", true);
        line.words = vec![word("a", 0, 4_000), word("b", 7_000, 10_000)];
        let sys = utt("k", Source::System, 2_000, 3_000, "sys", true);
        let mut insert = utt("i", Source::Mic, 5_000, 6_000, "x", true);
        insert.words = vec![word("x", 5_000, 6_000)];
        let later = utt("s", Source::Mic, 20_000, 21_000, "later", true);
        transcript.upsert(line);
        transcript.upsert(sys);
        transcript.upsert(insert);
        transcript.upsert(later);

        let mut rows = Rc::new(Vec::new());
        let mut cache = None;
        let hidden = HashSet::new();
        assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden);
        assert!(matches!(&rows[1], TRow::Turn(t) if t.text == "a x b"));

        transcript.remove(&["i"]);
        let splice = assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden);
        assert!(splice.unwrap().incremental);
        assert!(matches!(&rows[1], TRow::Turn(t) if t.text == "a b"));
    }

    #[test]
    fn incremental_rebuilds_when_removed_partial_unblocks_filled_pauses() {
        let mut transcript = Transcript::new();
        let mut line = utt("l", Source::Mic, 0, 10_000, "a b", true);
        line.speaker = Some("Bob".into());
        line.words = vec![word("a", 0, 4_000), word("b", 7_000, 10_000)];
        let mut insert = utt("i", Source::Mic, 5_000, 6_000, "x", true);
        insert.speaker = Some("Bob".into());
        insert.words = vec![word("x", 5_000, 6_000)];
        let blocker = utt("p", Source::Mic, 6_500, 7_000, "p", false);
        transcript.upsert(line);
        transcript.upsert(insert);
        transcript.upsert(blocker);

        let mut rows = Rc::new(Vec::new());
        let mut cache = None;
        let hidden = HashSet::new();
        assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden);

        transcript.retract_partials(Source::Mic);
        let splice = assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden);
        assert!(splice.unwrap().incremental);
        assert!(matches!(&rows[1], TRow::Turn(t) if t.text == "a x b"));
    }

    #[test]
    fn incremental_handles_filled_pauses_cross_source_interleaving() {
        let mut transcript = Transcript::new();
        let mut mic0 = utt("m0", Source::Mic, 0, 10_000, "hello world", true);
        mic0.words = vec![word("hello", 0, 4_000), word("world", 7_000, 10_000)];
        let mut mic2 = utt("m2", Source::Mic, 5_000, 6_000, "middle", true);
        mic2.words = vec![word("middle", 5_000, 6_000)];
        transcript.upsert(mic0);
        transcript.upsert(utt("s1", Source::System, 3_000, 4_000, "sys one", true));
        transcript.upsert(mic2);
        transcript.upsert(utt("s3", Source::System, 5_500, 7_000, "sys two", true));
        transcript.upsert(utt("s4", Source::System, 8_500, 10_000, "sys three", true));
        transcript.upsert(utt("s5", Source::System, 11_500, 12_500, "sys four", true));

        let mut rows = Rc::new(Vec::new());
        let mut cache = None;
        let hidden = HashSet::new();
        assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden);

        transcript.upsert(utt(
            "s6",
            Source::System,
            13_000,
            13_500,
            "sys partial",
            false,
        ));
        let splice = assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden);
        assert!(splice.unwrap().incremental);
    }

    #[test]
    fn incremental_updates_tail_without_rebuilding_prefix() {
        let mut transcript = Transcript::new();
        for i in 0..200u64 {
            let source = if i % 2 == 0 {
                Source::Mic
            } else {
                Source::System
            };
            let start = i * 4_000;
            transcript.upsert(utt(
                &format!("u{i}"),
                source,
                start,
                start + 1_500,
                &format!("utterance number {i}"),
                true,
            ));
        }
        let mut rows = Rc::new(Vec::new());
        let mut cache = None;
        let hidden = HashSet::new();
        let initial = assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden);
        assert!(!initial.unwrap().incremental);

        transcript.upsert(utt(
            "p1",
            Source::Mic,
            200 * 4_000,
            200 * 4_000 + 500,
            "hel",
            false,
        ));
        let s1 =
            assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden).unwrap();
        assert!(s1.incremental);
        assert_eq!(s1.restart_utt, 200);

        let ptr_before = Rc::as_ptr(&rows);
        transcript.upsert(utt(
            "p1",
            Source::Mic,
            200 * 4_000,
            200 * 4_000 + 900,
            "hello",
            false,
        ));
        let s2 =
            assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden).unwrap();
        assert!(s2.incremental);
        assert_eq!(s2.restart_utt, 200);
        assert_eq!(Rc::as_ptr(&rows), ptr_before);

        transcript.retract_partials(Source::Mic);
        let s3 =
            assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden).unwrap();
        assert!(s3.incremental);
        assert_eq!(s3.restart_utt, 200);

        assert!(
            assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden).is_none()
        );

        let cloned = transcript.clone();
        assert_matches_full(&mut rows, &mut cache, &cloned, None, None, &hidden);
        assert_eq!(cache.as_ref().unwrap().version, cloned.version());
    }

    #[test]
    fn incremental_handles_out_of_order_speaker_colours_and_ring_overflow() {
        let mut transcript = Transcript::new();
        let mut u1 = utt("u1", Source::System, 10_000, 11_000, "hi from bob", true);
        u1.speaker = Some("Bob".into());
        transcript.upsert(u1);
        let mut u2 = utt("u2", Source::System, 20_000, 21_000, "hi from alice", true);
        u2.speaker = Some("Alice".into());
        transcript.upsert(u2);

        let mut rows = Rc::new(Vec::new());
        let mut cache = None;
        let hidden = HashSet::new();
        assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden);

        let mut u0 = utt("u0", Source::System, 5_000, 6_000, "earlier alice", true);
        u0.speaker = Some("Alice".into());
        transcript.upsert(u0);
        assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden);

        for i in 0..20u64 {
            transcript.upsert(utt(
                &format!("batch{i}"),
                Source::Mic,
                30_000 + i * 3_000,
                31_000 + i * 3_000,
                "burst",
                true,
            ));
        }
        let s =
            assert_matches_full(&mut rows, &mut cache, &transcript, None, None, &hidden).unwrap();
        assert!(!s.incremental);
    }

    #[test]
    fn incremental_matches_full_under_randomized_mutations() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let mut transcript = Transcript::new();
        let mut rows = Rc::new(Vec::new());
        let mut cache = None;
        let mut hidden = HashSet::new();
        let mut next_id = 0u64;
        let mut cursor_ms = 0u64;
        let speakers = [None, Some("Alice"), Some("Bob"), Some("alice")];

        for _ in 0..600 {
            let batch = 1 + (next() % 3) as usize;
            for _ in 0..batch {
                match next() % 10 {
                    0..=4 => {
                        let source = if next() % 2 == 0 {
                            Source::Mic
                        } else {
                            Source::System
                        };
                        let gap = (next() % 4_000) as u64;
                        let start = if next() % 6 == 0 {
                            cursor_ms.saturating_sub(next() % 15_000)
                        } else {
                            cursor_ms += gap;
                            cursor_ms
                        };
                        let dur = 500 + (next() % 8_000);
                        let is_final = next() % 3 != 0;
                        let mut u = if next() % 15 == 0 {
                            utt(
                                &format!("r{next_id}"),
                                source,
                                start,
                                start + dur,
                                "   ",
                                is_final,
                            )
                        } else if next() % 3 == 0 && dur >= 2_000 {
                            let mut u = utt(
                                &format!("r{next_id}"),
                                source,
                                start,
                                start + dur,
                                "hi there",
                                is_final,
                            );
                            u.words = vec![
                                word("hi", start, start + dur / 4),
                                word("there", start + (dur * 3) / 4, start + dur),
                            ];
                            u
                        } else {
                            let mut u = utt(
                                &format!("r{next_id}"),
                                source,
                                start,
                                start + dur,
                                "word",
                                is_final,
                            );
                            u.words = vec![word("word", start, start + dur)];
                            u
                        };
                        if next() % 5 == 0 {
                            u.speaker = speakers[(next() % 4) as usize].map(str::to_string);
                        }
                        if next() % 5 == 0 {
                            u.speaker_id = Some((next() % 3) as u32 + 1);
                        }
                        next_id += 1;
                        transcript.upsert(u);
                    }
                    5 => {
                        let len = transcript.utterances().len();
                        if len > 0 {
                            let idx = if next() % 3 == 0 {
                                len - 1
                            } else {
                                (next() as usize) % len
                            };
                            let mut u = transcript.utterances()[idx].clone();
                            if !u.is_final {
                                u.text.push_str(" more");
                                u.end_ms += 400;
                                if next() % 2 == 0 {
                                    u.is_final = true;
                                }
                                if next() % 4 == 0 {
                                    u.speaker = speakers[(next() % 4) as usize].map(str::to_string);
                                }
                                transcript.upsert(u);
                            }
                        }
                    }
                    6 => {
                        let source = if next() % 2 == 0 {
                            Source::Mic
                        } else {
                            Source::System
                        };
                        transcript.retract_partials(source);
                    }
                    7 => {
                        let len = transcript.utterances().len();
                        if len > 0 {
                            let id = transcript.utterances()[(next() as usize) % len].id.clone();
                            transcript.remove(&[id]);
                        }
                    }
                    8 => {
                        if next() % 2 == 0 {
                            transcript.rename_speaker("Bob", "Robert");
                        } else {
                            transcript
                                .choose_voice(Voice::Source(Source::System), Some(next() % 2 == 0));
                        }
                    }
                    _ => {
                        let len = transcript.utterances().len();
                        if len > 0 && next() % 2 == 0 {
                            hidden.insert(
                                transcript.utterances()[(next() as usize) % len].id.clone(),
                            );
                        } else {
                            hidden.clear();
                        }
                    }
                }
            }
            let started =
                (next() % 2 == 0).then(|| DateTime::from_timestamp(1_700_000_000, 0).unwrap());
            let self_name = (next() % 2 == 0).then_some("Aatman");
            assert_matches_full(
                &mut rows,
                &mut cache,
                &transcript,
                started,
                self_name,
                &hidden,
            );
        }
    }

    #[test]
    #[ignore = "benchmark: run with opt-level=3 and --nocapture"]
    fn bench_live_rows_update() {
        use std::hint::black_box;
        use std::time::Instant;

        fn median(mut values: Vec<f64>) -> (f64, f64, f64) {
            values.sort_by(f64::total_cmp);
            let n = values.len();
            let med = if n % 2 == 0 {
                (values[n / 2 - 1] + values[n / 2]) / 2.0
            } else {
                values[n / 2]
            };
            (med, values[0], values[n - 1])
        }

        let started_at = DateTime::from_timestamp(1_700_000_000, 0);
        let hidden = HashSet::new();

        for label in ["realistic_gaps", "rapid_alternating", "merging_turn"] {
            for count in [100usize, 400, 1200, 2400] {
                let mut base = Transcript::new();
                let mut t = 0u64;
                for i in 0..count {
                    let source = if label == "merging_turn" {
                        if count - i <= 3 {
                            Source::Mic
                        } else if (i / 3) % 2 == 0 {
                            Source::Mic
                        } else {
                            Source::System
                        }
                    } else if label == "rapid_alternating" {
                        if i % 2 == 0 {
                            Source::Mic
                        } else {
                            Source::System
                        }
                    } else if (i / 3) % 2 == 0 {
                        Source::Mic
                    } else {
                        Source::System
                    };
                    let dur = 1_400 + ((i as u64 * 313) % 1_200);
                    let gap = if label == "merging_turn" && count - i <= 3 {
                        500
                    } else if label == "rapid_alternating" {
                        200
                    } else if i % 3 == 2 {
                        2_500
                    } else {
                        600
                    };
                    let mut u = utt(
                        &format!("u{i}"),
                        source,
                        t,
                        t + dur,
                        "We should ship the desktop performance fix this week once benchmarks pass.",
                        true,
                    );
                    if i % 10 == 0 && !(label == "merging_turn" && count - i <= 3) {
                        u.speaker = Some(
                            if source == Source::Mic {
                                "Aatman"
                            } else {
                                "Alex"
                            }
                            .into(),
                        );
                    }
                    base.upsert(u);
                    t += dur + gap;
                }
                let tail_start = t;

                let mut full_rows = Rc::new(build_rows(&base, started_at, Some("Aatman"), &hidden));
                let mut inc_rows = Rc::new(Vec::new());
                let mut cache = None;
                update_live_rows(
                    &mut inc_rows,
                    &mut cache,
                    &base,
                    started_at,
                    Some("Aatman"),
                    &hidden,
                );

                let mut full_us = Vec::with_capacity(25);
                let mut inc_us = Vec::with_capacity(25);
                let mut last_walkback = 0usize;

                for iter in 0..28usize {
                    let mut tr = base.clone();
                    let text = format!("Updating the live partial caption text iteration {iter}");
                    tr.upsert(utt(
                        "live_p",
                        Source::Mic,
                        tail_start,
                        tail_start + 800,
                        &text,
                        false,
                    ));

                    let t0 = Instant::now();
                    let fresh = build_rows(black_box(&tr), started_at, Some("Aatman"), &hidden);
                    let prefix = common_prefix(&full_rows, &fresh);
                    black_box(prefix);
                    full_rows = Rc::new(fresh);
                    let elapsed_full = t0.elapsed().as_secs_f64() * 1e6;

                    base.upsert(utt(
                        "live_p",
                        Source::Mic,
                        tail_start,
                        tail_start + 800,
                        &text,
                        false,
                    ));
                    let t1 = Instant::now();
                    let splice = update_live_rows(
                        black_box(&mut inc_rows),
                        black_box(&mut cache),
                        black_box(&base),
                        started_at,
                        Some("Aatman"),
                        &hidden,
                    );
                    let elapsed_inc = t1.elapsed().as_secs_f64() * 1e6;

                    assert_eq!(*inc_rows, *full_rows);
                    if iter >= 3 {
                        full_us.push(elapsed_full);
                        inc_us.push(elapsed_inc);
                        if let Some(s) = splice {
                            last_walkback = base.utterances().len() - s.restart_utt;
                        }
                    }
                }

                let (fm, fmin, fmax) = median(full_us);
                let (im, imin, imax) = median(inc_us);
                println!(
                    "BENCH {label} U={count}: full={fm:.1}us [{fmin:.1}..{fmax:.1}] inc={im:.2}us [{imin:.2}..{imax:.2}] speedup={:.1}x rebuilt_utts={last_walkback}",
                    fm / im
                );
            }
        }
    }
}
