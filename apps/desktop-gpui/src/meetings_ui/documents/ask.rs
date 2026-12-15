use smallvec::SmallVec;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext as _, AvailableSpace, Bounds,
    ClipboardItem, Context, CursorStyle, DispatchPhase, Div, Element, ElementId, Entity,
    EventEmitter, FocusHandle, FontWeight, GlobalElementId, HighlightStyle, Hsla,
    InspectorElementId, InteractiveElement, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, StyledText, Subscription, Task,
    TextAlign, TextLayout, TextStyle, WeakEntity, Window, WrappedLine, div, ease_out_quint, fill,
    point, prelude::FluentBuilder, px, relative, size, svg,
};

mod select;
#[cfg(test)]
mod tests;
mod thinking;

pub(super) use select::{AnswerDoc, IncrementalDoc, Pos, answer_doc};

use super::{ASK_THREAD_CONTEXT, AskCopy, AskSelectAll, glass, style::Palette};
use crate::{
    i18n::tr,
    meetings::{AiAccess, AskTurn, MeetingEvent, Meetings, NotesError, generate::AskRole},
    theme::{Appearance, Theme},
    ui::{TextInput, TextInputEvent, TextInputState},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskEvent {
    Error(NotesError),
    WriteNotes,
    Upgrade(String),
    SignIn,
    /// An answer finished; its sentences can now be linked to the lines.
    Answered(usize),
    /// Show these transcript lines (an answer's timestamp was clicked).
    Reveal(Vec<String>),
    /// A question was sent.
    Asked,
    CloseSheet,
    /// The suggestions above the field appeared, went or changed height.
    Room,
}

/// Where each sentence of an answer came from: its timestamp and lines.
pub type AnswerLinks = Rc<Vec<Option<(SharedString, Vec<String>)>>>;

/// The latest line of a live meeting, shown at the top of the Ask sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveLine {
    pub label: String,
    pub color: Hsla,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lock {
    Upgrade,
    SignIn,
    /// A free meeting is asked about once its notes are written.
    NotesFirst,
}

pub fn lock_for(access: AiAccess, has_notes: bool, in_call: bool) -> Option<Lock> {
    match access {
        AiAccess::Trial { remaining } if remaining > 0 && (in_call || !has_notes) => {
            Some(Lock::NotesFirst)
        }
        _ if access.can_ask(has_notes) => None,
        AiAccess::NeedsSignIn => Some(Lock::SignIn),
        AiAccess::Unavailable => None,
        _ => Some(Lock::Upgrade),
    }
}

/// What a refused question shows: while free meetings remain and this one's
/// notes are not written yet, it waits for them rather than offering Cap Pro.
/// A free meeting whose questions are used up: the app let the question go
/// and the server still asked for Cap Pro.
fn questions_used(access: AiAccess, has_notes: bool, in_call: bool) -> bool {
    access != AiAccess::Ready && lock_for(access, has_notes, in_call).is_none()
}

pub fn upgrade_refused(access: AiAccess, has_notes: bool, in_call: bool) -> Lock {
    match lock_for(access, has_notes, in_call) {
        Some(Lock::NotesFirst) => Lock::NotesFirst,
        _ => Lock::Upgrade,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskChip {
    WriteNotes,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Exchange {
    question: String,
    answer: String,
    error: Option<NotesError>,
    locked: Option<Lock>,
    /// Refused because this free meeting's questions are used up.
    used_up: bool,
    done: bool,
    canceled: bool,
    /// Which lines were left out of what the answer was given.
    left_out: String,
    started_at: Option<Instant>,
    thought_for: Option<Duration>,
    answer_rev: u64,
}

impl Exchange {
    fn thinking(&self) -> bool {
        !self.done
            && !self.canceled
            && self.answer.is_empty()
            && self.error.is_none()
            && self.locked.is_none()
    }

    fn completed(&self) -> bool {
        self.done && !self.canceled && self.error.is_none() && self.locked.is_none()
    }

    fn first_words(&mut self, now: Instant) {
        if self.thought_for.is_none()
            && !self.answer.is_empty()
            && let Some(started) = self.started_at
        {
            self.thought_for = Some(now.saturating_duration_since(started));
        }
    }

    fn thought_secs(&self) -> Option<u64> {
        let shown = !self.answer.is_empty() && self.error.is_none() && self.locked.is_none();
        self.thought_for
            .map(|thought| thought.as_secs())
            .filter(|secs| shown && *secs >= 1)
    }
}

fn animates(thread: &[Exchange], still: bool) -> bool {
    !still && thread.last().is_some_and(Exchange::thinking)
}

fn stays_still(reduced_motion: bool, specs: Option<&gpui::GpuSpecs>) -> bool {
    reduced_motion || specs.is_some_and(crate::onboarding_window::draws_on_cpu)
}

const COPIED_FOR: Duration = Duration::from_millis(1600);
const DRAG_SLOP: f32 = 3.;
const PROGRESS_FLUSH: Duration = Duration::from_millis(16);

#[cfg(test)]
pub(super) mod stats {
    use std::cell::Cell;

    thread_local! {
        static ANSWER_DOC_CALLS: Cell<u64> = const { Cell::new(0) };
        static LINES_PARSED: Cell<u64> = const { Cell::new(0) };
        static LINES_SHAPED: Cell<u64> = const { Cell::new(0) };
        static BLOCKS_SHAPED: Cell<u64> = const { Cell::new(0) };
        static ANSWERS_REUSED: Cell<u64> = const { Cell::new(0) };
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Snapshot {
        pub answer_doc_calls: u64,
        pub lines_parsed: u64,
        pub lines_shaped: u64,
        pub blocks_shaped: u64,
        pub answers_reused: u64,
    }

    pub fn reset() {
        ANSWER_DOC_CALLS.set(0);
        LINES_PARSED.set(0);
        LINES_SHAPED.set(0);
        BLOCKS_SHAPED.set(0);
        ANSWERS_REUSED.set(0);
    }

    pub fn snapshot() -> Snapshot {
        Snapshot {
            answer_doc_calls: ANSWER_DOC_CALLS.get(),
            lines_parsed: LINES_PARSED.get(),
            lines_shaped: LINES_SHAPED.get(),
            blocks_shaped: BLOCKS_SHAPED.get(),
            answers_reused: ANSWERS_REUSED.get(),
        }
    }

    pub(super) fn answer_doc_call() {
        ANSWER_DOC_CALLS.set(ANSWER_DOC_CALLS.get() + 1);
    }

    pub(super) fn line_parsed() {
        LINES_PARSED.set(LINES_PARSED.get() + 1);
    }

    pub(super) fn line_shaped() {
        LINES_SHAPED.set(LINES_SHAPED.get() + 1);
    }

    pub(super) fn block_shaped() {
        BLOCKS_SHAPED.set(BLOCKS_SHAPED.get() + 1);
    }

    pub(super) fn answer_reused() {
        ANSWERS_REUSED.set(ANSWERS_REUSED.get() + 1);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Granularity {
    Char,
    Word,
    Block,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Selection {
    exchange: usize,
    anchor: Pos,
    head: Pos,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Press {
    pub pos: Pos,
    pub exact: bool,
    pub at: Point<Pixels>,
    pub clicks: usize,
    pub shift: bool,
}

struct Drag {
    granularity: Granularity,
    origin: Range<Pos>,
    down: Point<Pixels>,
    moved: bool,
    reveal: Option<Vec<String>>,
}

pub struct AskPanel {
    doc_id: Option<String>,
    palette: Palette,
    input: Entity<TextInputState>,
    thread: Vec<Exchange>,
    task: Option<Task<()>>,
    focused: bool,
    /// The suggested prompts, reachable from the field with Tab or Down.
    chip_focus: [FocusHandle; 3],
    /// Height the suggestions take above the field, gap included (0 while
    /// hidden), so the page can keep its text clear of them.
    chips_room: Rc<Cell<f32>>,
    serial: u64,
    scroll: ScrollHandle,
    chip: Option<AskChip>,
    access: AiAccess,
    has_notes: bool,
    in_call: bool,
    /// Shown as a side sheet with room for answers, mid-call.
    sheet: bool,
    live: Option<LiveLine>,
    links: HashMap<usize, AnswerLinks>,
    links_rev: u64,
    /// Focused by a click in the answers, so the copy keys reach them.
    answer_focus: FocusHandle,
    selection: Option<Selection>,
    drag: Option<Drag>,
    render_cache: RefCell<HashMap<usize, Rc<RefCell<ExchangeRenderCache>>>>,
    render_width: Cell<f32>,
    pending_delta: String,
    pending_flush: Option<Task<()>>,
    hover_stamp: bool,
    copied: Option<usize>,
    software_render: Option<bool>,
    _copied_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AskEvent> for AskPanel {}

pub fn suggestions() -> [&'static str; 3] {
    [
        tr::documents::ask::suggest_decisions(),
        tr::documents::ask::suggest_actions(),
        tr::documents::ask::suggest_follow_up(),
    ]
}

impl AskPanel {
    pub fn new(palette: Palette, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInputState::single_line(window, cx);
            input.set_placeholder(tr::documents::ask::placeholder());
            input
        });
        let focus = input.read(cx).focus_handle();
        let chip_focus: [FocusHandle; 3] = std::array::from_fn(|_| cx.focus_handle());
        let mut subscriptions = vec![
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &TextInputEvent, _, cx| match event {
                    TextInputEvent::Confirmed => this.submit(None, cx),
                    TextInputEvent::Cancelled => this.close(cx),
                    TextInputEvent::Blurred => {
                        this.focused = false;
                        cx.notify();
                    }
                    TextInputEvent::Changed => {}
                },
            ),
            cx.on_focus(&focus, window, |this, _, cx| {
                this.focused = true;
                cx.notify();
            }),
        ];
        for handle in &chip_focus {
            subscriptions.push(cx.on_blur(handle, window, |_, _, cx| cx.notify()));
        }
        if let Some(meetings) = Meetings::try_global(cx) {
            subscriptions.push(
                cx.subscribe(&meetings, |this, _, event: &MeetingEvent, cx| {
                    if let MeetingEvent::AskProgress { doc_id, delta } = event
                        && Some(doc_id) == this.doc_id.as_ref()
                    {
                        this.queue_progress(delta, cx);
                    }
                }),
            );
        }
        Self {
            doc_id: None,
            palette,
            input,
            thread: Vec::new(),
            task: None,
            focused: false,
            chip_focus,
            chips_room: Rc::new(Cell::new(0.)),
            serial: 0,
            scroll: ScrollHandle::new(),
            chip: None,
            access: AiAccess::Ready,
            has_notes: false,
            in_call: false,
            sheet: false,
            live: None,
            links: HashMap::new(),
            links_rev: 0,
            answer_focus: cx.focus_handle(),
            selection: None,
            drag: None,
            render_cache: RefCell::new(HashMap::new()),
            render_width: Cell::new(0.),
            pending_delta: String::new(),
            pending_flush: None,
            hover_stamp: false,
            copied: None,
            software_render: None,
            _copied_task: None,
            _subscriptions: subscriptions,
        }
    }

    fn queue_progress(&mut self, delta: &str, cx: &mut Context<Self>) {
        let active = self
            .thread
            .last()
            .is_some_and(|last| !last.done && !last.canceled);
        if !active || delta.is_empty() {
            return;
        }
        self.pending_delta.push_str(delta);
        if self.pending_flush.is_none() {
            self.pending_flush = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PROGRESS_FLUSH).await;
                this.update(cx, |this, cx| {
                    this.pending_flush = None;
                    let delta = std::mem::take(&mut this.pending_delta);
                    if !delta.is_empty() {
                        this.progress(&delta, cx);
                    }
                })
                .ok();
            }));
        }
    }

    fn cancel_pending_progress(&mut self) {
        self.pending_flush = None;
        self.pending_delta.clear();
    }

    fn progress(&mut self, delta: &str, cx: &mut Context<Self>) {
        let Some(last) = self
            .thread
            .last_mut()
            .filter(|last| !last.done && !last.canceled)
        else {
            return;
        };
        last.answer.push_str(delta);
        last.answer_rev = last.answer_rev.wrapping_add(1);
        last.first_words(Instant::now());
        if self.drag.is_none() {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    pub fn chips_room(&self) -> f32 {
        self.chips_room.get()
    }

    fn set_chips_room(room: &Cell<f32>, height: f32, weak: WeakEntity<Self>, cx: &mut App) {
        if (room.replace(height) - height).abs() > 0.5 {
            cx.defer(move |cx| {
                weak.update(cx, |_, cx| cx.emit(AskEvent::Room)).ok();
            });
        }
    }

    fn chip_at(&self, window: &Window) -> Option<usize> {
        self.chip_focus.iter().position(|h| h.is_focused(window))
    }

    /// Tab or Down from the field steps onto the suggestions; arrows and Tab
    /// walk them; Escape, or stepping back past the first, returns to the
    /// field. Enter and Space press the focused one.
    fn chip_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if !self.thread.is_empty()
            || self.task.is_some()
            || modifiers.platform
            || modifiers.control
            || modifiers.alt
        {
            return;
        }
        let last = self.chip_focus.len() - 1;
        let field = self.input.read(cx).focus_handle();
        let target = match (
            self.chip_at(window),
            keystroke.key.as_str(),
            modifiers.shift,
        ) {
            (None, "tab", false) | (None, "down", _) if field.is_focused(window) => Some(Some(0)),
            (Some(i), "right" | "down", _) | (Some(i), "tab", false) => {
                Some(if i < last { Some(i + 1) } else { None })
            }
            (Some(0), "left" | "up", _) | (Some(0), "tab", true) => Some(None),
            (Some(i), "left" | "up", _) | (Some(i), "tab", true) => Some(Some(i - 1)),
            (Some(_), "escape", _) => Some(None),
            _ => None,
        };
        let Some(target) = target else {
            return;
        };
        match target {
            Some(i) => window.focus(&self.chip_focus[i], cx),
            None => window.focus(&field, cx),
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    pub fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        self.palette = palette;
        cx.notify();
    }

    pub fn set_sheet(&mut self, sheet: bool, cx: &mut Context<Self>) {
        if self.sheet != sheet {
            self.sheet = sheet;
            cx.notify();
        }
    }

    pub fn set_live(&mut self, live: Option<LiveLine>, cx: &mut Context<Self>) {
        if self.live != live {
            self.live = live;
            if self.sheet {
                cx.notify();
            }
        }
    }

    pub fn input_focus(&self, cx: &App) -> gpui::FocusHandle {
        self.input.read(cx).focus_handle()
    }

    pub fn answer(&self, index: usize) -> Option<&str> {
        self.thread
            .get(index)
            .filter(|e| e.completed())
            .map(|e| e.answer.as_str())
    }

    pub fn set_answer_links(&mut self, index: usize, links: AnswerLinks, cx: &mut Context<Self>) {
        if self.selection.is_some_and(|s| s.exchange == index) {
            self.clear_selection();
        }
        self.links_rev = self.links_rev.wrapping_add(1);
        self.links.insert(index, links);
        cx.notify();
    }

    fn clear_selection(&mut self) {
        self.selection = None;
        self.drag = None;
        self.hover_stamp = false;
    }

    fn clear_render_state(&mut self) {
        self.render_cache.get_mut().clear();
    }

    fn invalidate_exchange(&mut self, index: usize) {
        self.render_cache.get_mut().remove(&index);
    }

    fn reset_answers(&mut self) {
        self.clear_selection();
        self.copied = None;
        self._copied_task = None;
        self.cancel_pending_progress();
        self.clear_render_state();
    }

    pub fn set_doc(&mut self, doc_id: Option<String>, cx: &mut Context<Self>) {
        if self.doc_id != doc_id {
            self.doc_id = doc_id;
            self.reset_answers();
            self.links.clear();
            self.links_rev = self.links_rev.wrapping_add(1);
            self.thread.clear();
            self.task = None;
            self.input.update(cx, |input, cx| input.set_text("", cx));
            cx.notify();
        }
    }

    pub fn set_chip(&mut self, chip: Option<AskChip>, cx: &mut Context<Self>) {
        if self.chip != chip {
            self.chip = chip;
            cx.notify();
        }
    }

    pub fn set_access(
        &mut self,
        access: AiAccess,
        has_notes: bool,
        in_call: bool,
        cx: &mut Context<Self>,
    ) {
        if (self.access, self.has_notes, self.in_call) != (access, has_notes, in_call) {
            self.access = access;
            self.has_notes = has_notes;
            self.in_call = in_call;
            if let Some(current) = self.lock() {
                for exchange in self.thread.iter_mut().filter(|e| e.locked.is_some()) {
                    exchange.locked = Some(current);
                }
            }
            cx.notify();
        }
    }

    fn lock(&self) -> Option<Lock> {
        lock_for(self.access, self.has_notes, self.in_call)
    }

    /// The Cap Pro tag by the suggestions, for an account Ask is locked for.
    pub(super) fn pro_tag(&self) -> bool {
        matches!(self.lock(), Some(Lock::Upgrade | Lock::SignIn))
    }

    pub fn send_after_upgrade(&mut self, question: String, cx: &mut Context<Self>) {
        self.reset_answers();
        self.thread
            .retain(|e| !(e.locked.is_some() && e.question == question));
        self.submit(Some(question), cx);
    }

    fn ask_now(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.thread.len() {
            self.reset_answers();
            let exchange = self.thread.remove(index);
            self.submit(Some(exchange.question), cx);
        }
    }

    pub fn is_open(&self) -> bool {
        !self.thread.is_empty()
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.clear_selection();
        if self.sheet {
            cx.emit(AskEvent::CloseSheet);
            return;
        }
        self.reset_answers();
        self.thread.clear();
        self.links.clear();
        self.links_rev = self.links_rev.wrapping_add(1);
        self.task = None;
        cx.notify();
    }

    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if let Some(last) = self.thread.pop() {
            self.reset_answers();
            self.links.remove(&self.thread.len());
            self.submit(Some(last.question), cx);
        }
    }

    pub fn submit(&mut self, question: Option<String>, cx: &mut Context<Self>) {
        let question = question
            .unwrap_or_else(|| self.input.read(cx).text().to_string())
            .trim()
            .to_string();
        if question.is_empty() {
            return;
        }
        let Some(doc_id) = self.doc_id.clone() else {
            return;
        };
        let Some(meetings) = Meetings::try_global(cx) else {
            return;
        };
        self.cancel_pending_progress();
        let history: Vec<AskTurn> = self
            .thread
            .iter()
            .filter(|e| e.completed())
            .flat_map(|e| {
                [
                    AskTurn {
                        role: AskRole::User,
                        content: e.question.clone(),
                        left_out: e.left_out.clone(),
                    },
                    AskTurn {
                        role: AskRole::Assistant,
                        content: e.answer.clone(),
                        left_out: e.left_out.clone(),
                    },
                ]
            })
            .collect();
        self.input.update(cx, |input, cx| input.set_text("", cx));
        if self.thread.is_empty() {
            self.serial += 1;
        }
        if let Some(lock) = self.lock() {
            let index = self.thread.len();
            self.invalidate_exchange(index);
            self.thread.push(Exchange {
                question,
                answer: String::new(),
                error: None,
                locked: Some(lock),
                used_up: false,
                done: true,
                left_out: String::new(),
                ..Default::default()
            });
            self.scroll.scroll_to_bottom();
            cx.emit(AskEvent::Asked);
            cx.notify();
            return;
        }
        if let Some(prev) = self.thread.last_mut().filter(|prev| !prev.done) {
            prev.canceled = true;
        }
        let index = self.thread.len();
        self.invalidate_exchange(index);
        self.thread.push(Exchange {
            question: question.clone(),
            answer: String::new(),
            error: None,
            locked: None,
            used_up: false,
            done: false,
            left_out: String::new(),
            started_at: Some(Instant::now()),
            ..Default::default()
        });
        let task = meetings.update(cx, |m, cx| m.ask(&doc_id, &question, &history, cx));
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.doc_id.as_deref() != Some(doc_id.as_str()) {
                    return;
                }
                this.cancel_pending_progress();
                let index = this.thread.len().saturating_sub(1);
                if let Some(last) = this.thread.last_mut() {
                    last.done = true;
                    match result {
                        Ok(answer) => {
                            last.answer = answer.text;
                            last.answer_rev = last.answer_rev.wrapping_add(1);
                            last.left_out = answer.left_out;
                            last.first_words(Instant::now());
                            cx.emit(AskEvent::Answered(index));
                        }
                        Err(NotesError::UpgradeRequired) => {
                            last.locked =
                                Some(upgrade_refused(this.access, this.has_notes, this.in_call));
                            last.used_up =
                                questions_used(this.access, this.has_notes, this.in_call);
                        }
                        Err(NotesError::NotSignedIn) => last.locked = Some(Lock::SignIn),
                        Err(error) => {
                            last.error = Some(error.clone());
                            cx.emit(AskEvent::Error(error));
                        }
                    }
                }
                this.task = None;
                if this.drag.is_none() {
                    this.scroll.scroll_to_bottom();
                }
                cx.notify();
            })
            .ok();
        }));
        self.scroll.scroll_to_bottom();
        cx.emit(AskEvent::Asked);
        cx.notify();
    }
}

/// An answer's lines as they are shown: list markers and headings taken
/// off, bold markers kept, and whether a blank line came before each.
fn marked_lines(text: &str) -> Vec<(AnswerLine, String, bool)> {
    let mut out = Vec::new();
    let mut gap = false;
    for line in text.lines() {
        match select::classify_line(line) {
            Some((kind, rest)) => out.push((kind, rest, std::mem::take(&mut gap))),
            None => gap = !out.is_empty(),
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerLine {
    Text,
    Bullet(usize),
    Heading,
}

fn trimmed_range(line: &str, range: Range<usize>) -> Range<usize> {
    let part = &line[range.clone()];
    let start = range.start + (part.len() - part.trim_start().len());
    let end = range.end - (part.len() - part.trim_end().len());
    start..end.max(start)
}

/// Split a line into sentences, each keeping its closing punctuation.
fn sentence_ranges(line: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = line.as_bytes();
    for (i, c) in line.char_indices() {
        if matches!(c, '.' | '?' | '!')
            && bytes.get(i + 1).is_none_or(|b| *b == b' ')
            && !line[start..i].trim().is_empty()
        {
            out.push(trimmed_range(line, start..i + 1));
            start = i + 1;
        }
    }
    if !line[start..].trim().is_empty() {
        out.push(trimmed_range(line, start..line.len()));
    }
    out
}

/// Every sentence of an answer, in order, as the linker sees them. Headings
/// are not claims and never link.
pub fn answer_sentences(text: &str) -> Vec<String> {
    marked_lines(text)
        .into_iter()
        .flat_map(|(kind, line, _)| {
            let line = line.replace("**", "");
            sentence_ranges(&line)
                .into_iter()
                .map(|range| {
                    if kind == AnswerLine::Heading {
                        String::new()
                    } else {
                        line[range].to_string()
                    }
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Motion is reduced, by Cap's setting or the system's.
fn motion_reduced(cx: &App) -> bool {
    super::style::reduce_motion() || cx.reduce_motion()
}

fn selection_tint(palette: &Palette) -> Hsla {
    Hsla {
        a: if palette.dark { 0.34 } else { 0.22 },
        ..palette.accent
    }
}

/// A line's bold words, times and selected part as one sorted, non
/// overlapping list, the shape `StyledText` asks for.
fn block_highlights(
    block: &select::Block,
    selected: Option<Range<usize>>,
    palette: &Palette,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    let stamp = HighlightStyle {
        color: Some(palette.accent),
        font_weight: Some(FontWeight::MEDIUM),
        ..Default::default()
    };
    let tint = HighlightStyle {
        background_color: Some(selection_tint(palette)),
        ..Default::default()
    };
    let layers: Vec<(Range<usize>, HighlightStyle)> = block
        .bold
        .iter()
        .map(|r| (r.clone(), bold))
        .chain(block.stamps.iter().map(|r| (r.clone(), stamp)))
        .chain(selected.map(|r| (r, tint)))
        .collect();
    let mut cuts: Vec<usize> = layers.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|pair| {
            let span = pair[0]..pair[1];
            layers
                .iter()
                .filter(|(r, _)| r.start <= span.start && span.end <= r.end)
                .map(|(_, style)| *style)
                .reduce(HighlightStyle::highlight)
                .map(|style| (span, style))
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
struct ShapeContext {
    dark: bool,
    accent: Hsla,
    width_bits: u32,
}

struct ShapedBlock {
    text: SharedString,
    bold: Vec<Range<usize>>,
    stamps: Vec<Range<usize>>,
    base: Vec<(Range<usize>, HighlightStyle)>,
}

impl ShapedBlock {
    fn shape(block: &select::Block, palette: &Palette) -> Self {
        #[cfg(test)]
        stats::line_shaped();
        Self {
            text: SharedString::from(block.text.clone()),
            bold: block.bold.clone(),
            stamps: block.stamps.clone(),
            base: block_highlights(block, None, palette),
        }
    }

    fn matches(&self, block: &select::Block) -> bool {
        self.text.as_ref() == block.text && self.bold == block.bold && self.stamps == block.stamps
    }
}

enum CachedDoc {
    Streaming(IncrementalDoc),
    Settled(Rc<AnswerDoc>),
}

impl CachedDoc {
    fn doc(&self) -> &AnswerDoc {
        match self {
            Self::Streaming(doc) => doc.doc(),
            Self::Settled(doc) => doc,
        }
    }

    fn rc(&self) -> Rc<AnswerDoc> {
        match self {
            Self::Streaming(doc) => doc.doc_rc(),
            Self::Settled(doc) => doc.clone(),
        }
    }
}

#[derive(Default)]
struct ExchangeRenderCache {
    answer_len: usize,
    answer_rev: u64,
    settled: bool,
    links_key: Option<(usize, u64)>,
    doc: Option<CachedDoc>,
    shaped: Vec<ShapedBlock>,
    shape_ctx: Option<ShapeContext>,
    doc_version: u64,
    prepared: PreparedAnswer,
}

#[derive(Default)]
struct PreparedAnswer {
    version: Option<u64>,
    selection: Option<Range<Pos>>,
    tint: Option<Hsla>,
    style: Option<TextStyle>,
    font_size: Pixels,
    line_height: Pixels,
    width: Pixels,
    blocks: Vec<PreparedBlock>,
    total_height: Pixels,
    #[cfg(test)]
    touched: bool,
}

struct PreparedBlock {
    kind: AnswerLine,
    text: String,
    base: Vec<(Range<usize>, HighlightStyle)>,
    selected: Option<Range<usize>>,
    width: Pixels,
    text_height: Pixels,
    height: Pixels,
    lines: SmallVec<[WrappedLine; 1]>,
    bounds: Bounds<Pixels>,
    bullet: Option<Bounds<Pixels>>,
    text_len: usize,
}

fn push_runs(
    runs: &mut Vec<gpui::TextRun>,
    text: &str,
    style: &TextStyle,
    highlights: &[(Range<usize>, HighlightStyle)],
) {
    let mut ix = 0;
    for (range, highlight) in highlights {
        if ix < range.start {
            runs.push(style.to_run(range.start - ix));
        }
        runs.push(style.clone().highlight(*highlight).to_run(range.len()));
        ix = range.end;
    }
    if ix < text.len() {
        runs.push(style.to_run(text.len() - ix));
    }
}

struct PrepareCtx<'a> {
    doc: &'a AnswerDoc,
    shaped: &'a [ShapedBlock],
    selected: Option<&'a Range<Pos>>,
    palette: &'a Palette,
    version: u64,
    text_style: &'a TextStyle,
    font_size: Pixels,
    line_height: Pixels,
    width: Pixels,
}

impl PreparedAnswer {
    fn clear(
        &mut self,
        text_style: &TextStyle,
        font_size: Pixels,
        line_height: Pixels,
        width: Pixels,
    ) {
        self.version = None;
        self.selection = None;
        self.tint = None;
        self.style = Some(text_style.clone());
        self.font_size = font_size;
        self.line_height = line_height;
        self.width = width;
        self.blocks.clear();
        self.total_height = px(0.);
    }

    fn prepare(&mut self, ctx: PrepareCtx, window: &mut Window) {
        let PrepareCtx {
            doc,
            shaped,
            selected,
            palette,
            version,
            text_style,
            font_size,
            line_height,
            width,
        } = ctx;
        let tint_color = selection_tint(palette);
        if self.version == Some(version)
            && self.selection.as_ref() == selected
            && self.tint == Some(tint_color)
            && self.style.as_ref() == Some(text_style)
            && self.font_size == font_size
            && self.line_height == line_height
            && self.width == width
            && self.blocks.len() == doc.blocks.len()
        {
            #[cfg(test)]
            if !self.touched {
                self.touched = true;
                stats::answer_reused();
            }
            return;
        }
        #[cfg(test)]
        {
            self.touched = true;
        }
        let restyled = self.style.as_ref() != Some(text_style)
            || self.font_size != font_size
            || self.line_height != line_height
            || self.width != width
            || self.blocks.len() > doc.blocks.len();
        if restyled {
            self.style = Some(text_style.clone());
            self.font_size = font_size;
            self.line_height = line_height;
            self.width = width;
            self.blocks.clear();
        }
        self.version = Some(version);
        self.selection = selected.cloned();
        self.tint = Some(tint_color);
        let tint = HighlightStyle {
            background_color: Some(tint_color),
            ..Default::default()
        };
        let mut total = px(0.);
        for (ix, block) in doc.blocks.iter().enumerate() {
            let Some(shaped) = shaped.get(ix) else {
                continue;
            };
            let base = &shaped.base;
            let span = selected.and_then(|range| doc.span_in(ix, range));
            let text_width = match block.kind {
                AnswerLine::Bullet(indent) => {
                    (width - px(4. + indent as f32 * 14. + 12.)).max(px(0.))
                }
                _ => width,
            };
            let reuse = self.blocks.get(ix).is_some_and(|prepared| {
                prepared.kind == block.kind
                    && prepared.text == block.text
                    && prepared.base.as_slice() == base.as_slice()
                    && prepared.selected == span
                    && prepared.width == text_width
            });
            if !reuse {
                #[cfg(test)]
                stats::block_shaped();
                let mut runs = Vec::new();
                let effective = if block.kind == AnswerLine::Heading {
                    text_style.clone().highlight(FontWeight::SEMIBOLD)
                } else {
                    text_style.clone()
                };
                if let Some(span) = span.clone() {
                    let highlights = selected_highlights(base, span, tint);
                    push_runs(&mut runs, &block.text, &effective, &highlights);
                } else {
                    push_runs(&mut runs, &block.text, &effective, base);
                }
                let text: SharedString = SharedString::from(block.text.clone());
                let lines = window
                    .text_system()
                    .shape_text(text, font_size, &runs, Some(text_width), None)
                    .unwrap_or_default();
                let text_height = lines
                    .iter()
                    .fold(px(0.), |sum, line| sum + line.size(line_height).height);
                let height = match block.kind {
                    AnswerLine::Heading => text_height + px(4.),
                    AnswerLine::Bullet(_) => text_height.max(px(12.)),
                    AnswerLine::Text => text_height,
                };
                let prepared = PreparedBlock {
                    kind: block.kind,
                    text: block.text.clone(),
                    base: base.clone(),
                    selected: span,
                    width: text_width,
                    text_height,
                    height,
                    lines,
                    bounds: Bounds::default(),
                    bullet: None,
                    text_len: block.text.len(),
                };
                if ix < self.blocks.len() {
                    self.blocks[ix] = prepared;
                } else {
                    self.blocks.push(prepared);
                }
            }
            total += self.blocks[ix].height;
        }
        self.blocks.truncate(doc.blocks.len());
        let gaps = px(6. * self.blocks.len().saturating_sub(1) as f32);
        self.total_height = total + gaps;
    }

    fn place(&mut self, origin: Point<Pixels>) {
        let mut y = origin.y;
        for (ix, block) in self.blocks.iter_mut().enumerate() {
            if ix > 0 {
                y += px(6.);
            }
            let (text_x, text_y, bullet) = match block.kind {
                AnswerLine::Heading => (origin.x, y + px(4.), None),
                AnswerLine::Bullet(indent) => {
                    let left = 4. + indent as f32 * 14.;
                    let dot =
                        Bounds::new(point(origin.x + px(left), y + px(8.)), size(px(4.), px(4.)));
                    (origin.x + px(left + 12.), y, Some(dot))
                }
                AnswerLine::Text => (origin.x, y, None),
            };
            block.bounds = Bounds::new(point(text_x, text_y), size(block.width, block.text_height));
            block.bullet = bullet;
            y += block.height;
        }
    }
}

struct AnswerBlocks {
    cache: Rc<RefCell<ExchangeRenderCache>>,
    selected: Option<Range<Pos>>,
    palette: Palette,
}

impl IntoElement for AnswerBlocks {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for AnswerBlocks {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ()) {
        let text_style = window.text_style();
        let rem_size = window.rem_size();
        let font_size = text_style.font_size.to_pixels(rem_size);
        let line_height =
            window.pixel_snap(text_style.line_height.to_pixels(font_size.into(), rem_size));
        let cache = self.cache.clone();
        #[cfg(test)]
        {
            cache.borrow_mut().prepared.touched = false;
        }
        let selected = self.selected.clone();
        let palette = self.palette;
        let mut style = gpui::Style::default();
        style.size.width = relative(1.).into();
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, _| {
                let width = known
                    .width
                    .or_else(|| match available.width {
                        AvailableSpace::Definite(width) => Some(width),
                        _ => None,
                    })
                    .unwrap_or(px(0.));
                let mut cache = cache.borrow_mut();
                let ExchangeRenderCache {
                    doc,
                    shaped,
                    doc_version,
                    prepared,
                    ..
                } = &mut *cache;
                if let Some(doc) = doc.as_ref().map(CachedDoc::doc) {
                    prepared.prepare(
                        PrepareCtx {
                            doc,
                            shaped: shaped.as_slice(),
                            selected: selected.as_ref(),
                            palette: &palette,
                            version: *doc_version,
                            text_style: &text_style,
                            font_size,
                            line_height,
                            width,
                        },
                        window,
                    );
                } else {
                    prepared.clear(&text_style, font_size, line_height, width);
                }
                size(width, prepared.total_height)
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        self.cache.borrow_mut().prepared.place(bounds.origin);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let cache = self.cache.borrow();
        let prepared = &cache.prepared;
        let line_height = prepared.line_height;
        let align = prepared
            .style
            .as_ref()
            .map_or(TextAlign::Left, |style| style.text_align);
        let clip = window.content_mask().bounds;
        for block in &prepared.blocks {
            if let Some(dot) = block.bullet
                && dot.bottom() + px(8.) >= clip.top()
                && dot.top() - px(8.) <= clip.bottom()
            {
                window.paint_quad(fill(dot, self.palette.muted).corner_radii(px(2.)));
            }
            let bounds = block.bounds;
            let mut origin = bounds.origin;
            for line in &block.lines {
                let height = line.size(line_height).height;
                if origin.y + height + px(32.) >= clip.top() && origin.y - px(32.) <= clip.bottom()
                {
                    let _ =
                        line.paint_background(origin, line_height, align, Some(bounds), window, cx);
                    let _ = line.paint(origin, line_height, align, Some(bounds), window, cx);
                }
                origin.y += height;
            }
        }
    }
}

fn sync_answer_cache(
    cache: &mut ExchangeRenderCache,
    exchange: &Exchange,
    links: Option<&AnswerLinks>,
    link_key: Option<(usize, u64)>,
    palette: &Palette,
    ctx: ShapeContext,
) {
    let settled = exchange.done || exchange.canceled;
    let mut shape_from = usize::MAX;
    if cache.doc.is_none() {
        cache.doc = Some(if !settled && links.is_none() {
            CachedDoc::Streaming(IncrementalDoc::from_text(&exchange.answer))
        } else {
            CachedDoc::Settled(Rc::new(answer_doc(&exchange.answer, links)))
        });
        cache.settled = settled;
        cache.links_key = link_key;
        cache.answer_rev = exchange.answer_rev;
        cache.answer_len = exchange.answer.len();
        shape_from = 0;
    } else if cache.links_key != link_key {
        let doc = answer_doc(&exchange.answer, links);
        cache.doc = Some(CachedDoc::Settled(Rc::new(doc)));
        cache.settled = settled;
        cache.links_key = link_key;
        cache.answer_rev = exchange.answer_rev;
        cache.answer_len = exchange.answer.len();
        shape_from = 0;
    } else if settled {
        if !cache.settled
            || cache.answer_rev != exchange.answer_rev
            || cache.answer_len != exchange.answer.len()
        {
            let doc = answer_doc(&exchange.answer, links);
            cache.doc = Some(CachedDoc::Settled(Rc::new(doc)));
            cache.settled = true;
            cache.answer_rev = exchange.answer_rev;
            cache.answer_len = exchange.answer.len();
            shape_from = 0;
        }
    } else if cache.settled {
        cache.doc = Some(CachedDoc::Streaming(IncrementalDoc::from_text(
            &exchange.answer,
        )));
        cache.settled = false;
        cache.links_key = link_key;
        cache.answer_rev = exchange.answer_rev;
        cache.answer_len = exchange.answer.len();
        shape_from = 0;
    } else if cache.answer_rev != exchange.answer_rev || cache.answer_len != exchange.answer.len() {
        match cache.doc.as_mut() {
            Some(CachedDoc::Streaming(stream)) => {
                shape_from = if exchange.answer.len() >= cache.answer_len {
                    stream.push(&exchange.answer[cache.answer_len..])
                } else {
                    *stream = IncrementalDoc::from_text(&exchange.answer);
                    0
                };
            }
            _ => {
                cache.doc = Some(CachedDoc::Streaming(IncrementalDoc::from_text(
                    &exchange.answer,
                )));
                shape_from = 0;
            }
        }
        cache.answer_rev = exchange.answer_rev;
        cache.answer_len = exchange.answer.len();
    }
    if cache.shape_ctx != Some(ctx) {
        cache.shape_ctx = Some(ctx);
        cache.shaped.clear();
        shape_from = 0;
    }
    let Some(doc) = cache.doc.as_ref() else {
        return;
    };
    let blocks = &doc.doc().blocks;
    if cache.shaped.len() > blocks.len() {
        cache.shaped.truncate(blocks.len());
    }
    let mut i = if shape_from == usize::MAX {
        cache.shaped.len()
    } else {
        shape_from.min(cache.shaped.len())
    };
    while i < blocks.len() {
        if let Some(existing) = cache.shaped.get(i)
            && existing.matches(&blocks[i])
        {
            i += 1;
            continue;
        }
        let shaped = ShapedBlock::shape(&blocks[i], palette);
        if i < cache.shaped.len() {
            cache.shaped[i] = shaped;
        } else {
            cache.shaped.truncate(i);
            cache.shaped.push(shaped);
        }
        i += 1;
    }
    if shape_from != usize::MAX {
        cache.doc_version = cache.doc_version.wrapping_add(1);
    }
}

fn selected_highlights(
    base: &[(Range<usize>, HighlightStyle)],
    span: Range<usize>,
    tint: HighlightStyle,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut cuts: Vec<usize> = base
        .iter()
        .flat_map(|(range, _)| [range.start, range.end])
        .chain([span.start, span.end])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|pair| {
            let slice = pair[0]..pair[1];
            let base_style = base
                .iter()
                .find(|(range, _)| range.start <= slice.start && slice.end <= range.end)
                .map(|(_, style)| *style);
            let inside = span.start <= slice.start && slice.end <= span.end;
            match (base_style, inside) {
                (Some(style), true) => Some((slice, style.highlight(tint))),
                (Some(style), false) => Some((slice, style)),
                (None, true) => Some((slice, tint)),
                (None, false) => None,
            }
        })
        .collect()
}

/// An answer as text that can be selected, with each line's layout for
/// finding the character under the pointer.
pub(super) fn render_doc(
    doc: &AnswerDoc,
    palette: &Palette,
    selected: Option<&Range<Pos>>,
) -> (Div, Vec<TextLayout>) {
    let mut blocks = div().flex().flex_col().gap(px(6.));
    let mut layouts = Vec::with_capacity(doc.blocks.len());
    for (ix, block) in doc.blocks.iter().enumerate() {
        let span = selected.and_then(|range| doc.span_in(ix, range));
        let text = StyledText::new(block.text.clone())
            .with_highlights(block_highlights(block, span, palette));
        layouts.push(text.layout().clone());
        blocks = blocks.child(match block.kind {
            AnswerLine::Bullet(indent) => div()
                .pl(px(4. + indent as f32 * 14.))
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .mt(px(8.))
                        .size(px(4.))
                        .rounded_full()
                        .bg(palette.muted)
                        .flex_shrink_0(),
                )
                .child(div().flex_1().min_w_0().child(text)),
            AnswerLine::Heading => div()
                .pt(px(4.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text),
            AnswerLine::Text => div().child(text),
        });
    }
    (blocks, layouts)
}

#[cfg(test)]
fn render_doc_legacy(
    doc: &AnswerDoc,
    shaped: &[ShapedBlock],
    palette: &Palette,
    selected: Option<&Range<Pos>>,
) -> Div {
    let mut blocks = div().flex().flex_col().gap(px(6.));
    let tint = HighlightStyle {
        background_color: Some(selection_tint(palette)),
        ..Default::default()
    };
    for (ix, block) in doc.blocks.iter().enumerate() {
        let cached = &shaped[ix];
        let highlights = match selected.and_then(|range| doc.span_in(ix, range)) {
            Some(span) => selected_highlights(&cached.base, span, tint),
            None => cached.base.clone(),
        };
        let text = StyledText::new(cached.text.clone()).with_highlights(highlights);
        blocks = blocks.child(match block.kind {
            AnswerLine::Bullet(indent) => div()
                .pl(px(4. + indent as f32 * 14.))
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .mt(px(8.))
                        .size(px(4.))
                        .rounded_full()
                        .bg(palette.muted)
                        .flex_shrink_0(),
                )
                .child(div().flex_1().min_w_0().child(text)),
            AnswerLine::Heading => div()
                .pt(px(4.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text),
            AnswerLine::Text => div().child(text),
        });
    }
    blocks
}

#[cfg(test)]
fn bench_legacy_render() -> bool {
    static LEGACY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LEGACY.get_or_init(|| std::env::var_os("CAP_ASK_BENCH_LEGACY").is_some())
}

fn block_index_for_position(
    block: &PreparedBlock,
    line_height: Pixels,
    at: Point<Pixels>,
) -> Result<usize, usize> {
    let bounds = block.bounds;
    if at.y < bounds.top() {
        return Err(0);
    }
    let mut line_origin = bounds.origin;
    let mut line_start_ix = 0;
    for line in &block.lines {
        let line_bottom = line_origin.y + line.size(line_height).height;
        if at.y > line_bottom {
            line_origin.y = line_bottom;
            line_start_ix += line.len() + 1;
        } else {
            let result = line.index_for_position(at - line_origin, line_height);
            return result
                .map(|index| line_start_ix + index)
                .map_err(|index| line_start_ix + index);
        }
    }
    Err(line_start_ix.saturating_sub(1))
}

impl AskPanel {
    fn doc(&self, exchange: usize) -> Option<Rc<AnswerDoc>> {
        let e = self
            .thread
            .get(exchange)
            .filter(|e| e.error.is_none() && e.locked.is_none() && !e.answer.is_empty())?;
        let links = self.links.get(&exchange).filter(|_| e.done);
        let link_key = links.map(|links| (Rc::as_ptr(links) as usize, self.links_rev));
        let ctx = ShapeContext {
            dark: self.palette.dark,
            accent: self.palette.accent,
            width_bits: self.render_width.get().to_bits(),
        };
        let cache = self
            .render_cache
            .borrow_mut()
            .entry(exchange)
            .or_default()
            .clone();
        let mut cache = cache.borrow_mut();
        sync_answer_cache(&mut cache, e, links, link_key, &self.palette, ctx);
        Some(cache.doc.as_ref()?.rc())
    }

    fn selected_range(&self, exchange: usize, doc: &AnswerDoc) -> Option<Range<Pos>> {
        let selection = self.selection.filter(|s| s.exchange == exchange)?;
        let range = doc.ordered(selection.anchor, selection.head);
        (range.start != range.end).then_some(range)
    }

    pub(super) fn selected_text(&self) -> Option<String> {
        let exchange = self.selection?.exchange;
        let doc = self.doc(exchange)?;
        let range = self.selected_range(exchange, &doc)?;
        Some(doc.text(range)).filter(|text| !text.is_empty())
    }

    fn copy_selection(&mut self, _: &AskCopy, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected_text() {
            Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            None => cx.propagate(),
        }
    }

    fn select_all(&mut self, _: &AskSelectAll, _: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .selection
            .map(|s| s.exchange)
            .into_iter()
            .chain((0..self.thread.len()).rev())
            .find_map(|i| self.doc(i).map(|doc| (i, doc)));
        let Some((exchange, doc)) = target else {
            return;
        };
        self.drag = None;
        self.selection = Some(Selection {
            exchange,
            anchor: doc.start(),
            head: doc.end(),
        });
        cx.notify();
    }

    pub(super) fn copy_answer(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.answer(index).is_none() {
            return;
        }
        let Some(text) = self.doc(index).map(|doc| doc.plain()) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(index);
        self._copied_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            this.update(cx, |this, cx| {
                this.copied = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn hit(&self, exchange: usize, at: Point<Pixels>) -> Option<(Pos, bool)> {
        let cache = self.render_cache.borrow().get(&exchange)?.clone();
        let cache = cache.borrow();
        let prepared = &cache.prepared;
        let blocks = &prepared.blocks;
        let last = blocks.len().checked_sub(1)?;
        for (ix, block) in blocks.iter().enumerate() {
            let bounds = block.bounds;
            if at.y < bounds.top() {
                return Some((Pos::new(ix, 0), false));
            }
            if at.y > bounds.bottom() && ix < last {
                continue;
            }
            if at.y > bounds.bottom() {
                return Some((Pos::new(ix, block.text_len), false));
            }
            return Some(
                match block_index_for_position(block, prepared.line_height, at) {
                    Ok(i) => (Pos::new(ix, i), true),
                    Err(i) => (Pos::new(ix, i), false),
                },
            );
        }
        None
    }

    pub(super) fn press(&mut self, exchange: usize, press: Press, cx: &mut Context<Self>) {
        let Some(doc) = self.doc(exchange) else {
            return;
        };
        let Press {
            exact,
            at,
            clicks,
            shift,
            ..
        } = press;
        let pos = doc.clamp(press.pos);
        let (granularity, origin) = match clicks {
            0 | 1 => (Granularity::Char, pos..pos),
            2 => (Granularity::Word, doc.word_at(pos)),
            _ => (Granularity::Block, doc.block_range(pos.block)),
        };
        let held = self
            .selection
            .filter(|s| shift && granularity == Granularity::Char && s.exchange == exchange)
            .map(|s| s.anchor);
        let reveal = if granularity == Granularity::Char && !shift && exact {
            doc.stamp_at(pos).map(<[String]>::to_vec)
        } else {
            None
        };
        let (anchor, head, origin) = match held {
            Some(anchor) => (anchor, pos, anchor..anchor),
            None => (origin.start, origin.end, origin),
        };
        self.selection = Some(Selection {
            exchange,
            anchor,
            head,
        });
        self.drag = Some(Drag {
            granularity,
            origin,
            down: at,
            moved: held.is_some(),
            reveal,
        });
        cx.notify();
    }

    pub(super) fn drag_to(&mut self, pos: Pos, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(exchange) = self.selection.map(|s| s.exchange) else {
            return;
        };
        let Some(doc) = self.doc(exchange) else {
            return;
        };
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        if !drag.moved {
            let moved = at - drag.down;
            if f32::from(moved.x).hypot(f32::from(moved.y)) < DRAG_SLOP {
                return;
            }
            drag.moved = true;
            drag.reveal = None;
        }
        let pos = doc.clamp(pos);
        let target = match drag.granularity {
            Granularity::Char => pos..pos,
            Granularity::Word => doc.word_at(pos),
            Granularity::Block => doc.block_range(pos.block),
        };
        let (anchor, head) = if target.start < drag.origin.start {
            (drag.origin.end, target.start)
        } else {
            (drag.origin.start, target.end.max(drag.origin.end))
        };
        self.selection = Some(Selection {
            exchange,
            anchor,
            head,
        });
        cx.notify();
    }

    pub(super) fn release(&mut self, cx: &mut Context<Self>) {
        let Some(Drag { moved, reveal, .. }) = self.drag.take() else {
            return;
        };
        if !moved && let Some(ids) = reveal {
            self.selection = None;
            cx.emit(AskEvent::Reveal(ids));
        }
        cx.notify();
    }

    fn drag_at(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.release(cx);
            return;
        }
        let Some(exchange) = self.selection.map(|s| s.exchange) else {
            return;
        };
        if let Some((pos, _)) = self.hit(exchange, event.position) {
            self.drag_to(pos, event.position, cx);
        }
    }

    /// While a selection is dragged, follows the pointer anywhere in the
    /// window, so dragging past the answers keeps selecting.
    fn drag_tracker(&self, cx: &mut Context<Self>) -> gpui::Canvas<()> {
        let dragging = self.drag.is_some();
        let weak = cx.weak_entity();
        gpui::canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let moved = weak.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        moved.update(cx, |this, cx| this.drag_at(event, cx)).ok();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        weak.update(cx, |this, cx| this.release(cx)).ok();
                    }
                });
            },
        )
        .absolute()
        .size(px(0.))
    }

    fn render_selectable(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(exchange) = self
            .thread
            .get(i)
            .filter(|e| e.error.is_none() && e.locked.is_none() && !e.answer.is_empty())
        else {
            return div().into_any_element();
        };
        let links = self.links.get(&i).filter(|_| exchange.done);
        let link_key = links.map(|links| (Rc::as_ptr(links) as usize, self.links_rev));
        let ctx = ShapeContext {
            dark: self.palette.dark,
            accent: self.palette.accent,
            width_bits: self.render_width.get().to_bits(),
        };
        let cache = self.render_cache.borrow_mut().entry(i).or_default().clone();
        let doc = {
            let mut cache = cache.borrow_mut();
            sync_answer_cache(&mut cache, exchange, links, link_key, &self.palette, ctx);
            let Some(doc) = cache.doc.as_ref().map(CachedDoc::rc) else {
                return div().into_any_element();
            };
            doc
        };
        let selected = self.selected_range(i, &doc);
        #[cfg(test)]
        let blocks: AnyElement = if bench_legacy_render() {
            let cache = cache.borrow();
            render_doc_legacy(&doc, &cache.shaped, &self.palette, selected.as_ref())
                .into_any_element()
        } else {
            AnswerBlocks {
                cache: cache.clone(),
                selected,
                palette: self.palette,
            }
            .into_any_element()
        };
        #[cfg(not(test))]
        let blocks: AnyElement = AnswerBlocks {
            cache: cache.clone(),
            selected,
            palette: self.palette,
        }
        .into_any_element();
        div()
            .id(("ask-answer", i))
            .debug_selector(move || format!("ask-answer-{i}"))
            .cursor(if self.hover_stamp {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if let Some((pos, exact)) = this.hit(i, event.position) {
                        let press = Press {
                            pos,
                            exact,
                            at: event.position,
                            clicks: event.click_count,
                            shift: event.modifiers.shift,
                        };
                        this.press(i, press, cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release(cx)),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if this.drag.is_some() {
                    return;
                }
                let over = this.hit(i, event.position).is_some_and(|(pos, exact)| {
                    exact && this.doc(i).is_some_and(|doc| doc.stamp_at(pos).is_some())
                });
                if over != this.hover_stamp {
                    this.hover_stamp = over;
                    cx.notify();
                }
            }))
            .child(blocks)
            .into_any_element()
    }

    fn render_copy(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let palette = self.palette;
        let copied = self.copied == Some(i);
        let label = if copied {
            tr::common::copied()
        } else {
            tr::menu::edit::copy()
        };
        div()
            .flex()
            .child(
                div()
                    .id(("ask-copy", i))
                    .debug_selector(move || format!("ask-copy-{i}"))
                    .role(gpui::Role::Button)
                    .when(palette.keyboard, crate::ui::keyboard_nav::stop)
                    .aria_label(label)
                    .ml(px(-7.))
                    .h(px(24.))
                    .pl(px(7.))
                    .pr(px(9.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .rounded_full()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .cursor_pointer()
                    .hover(move |s| s.bg(palette.hover).text_color(palette.text))
                    .child(
                        svg()
                            .path(if copied {
                                "icons/check.svg"
                            } else {
                                "icons/copy.svg"
                            })
                            .size(px(12.))
                            .text_color(palette.muted),
                    )
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.copy_answer(i, cx))),
            )
            .into_any_element()
    }
}

impl AskPanel {
    /// What a held question says, and its button. A refusal while this free
    /// meeting's notes are still to come waits for them, never offering Cap
    /// Pro.
    fn locked_copy(
        &self,
        locked: Option<Lock>,
        used_up: bool,
    ) -> (Lock, &'static str, Option<&'static str>) {
        let current = self.lock();
        if used_up && self.access != AiAccess::Ready {
            return (
                Lock::Upgrade,
                tr::cap_ai::ask::locked_upgrade(),
                Some(tr::cap_ai::card::get_pro()),
            );
        }
        let lock = match locked {
            Some(Lock::SignIn) => Lock::SignIn,
            _ if current == Some(Lock::NotesFirst) => Lock::NotesFirst,
            Some(lock) => lock,
            None => Lock::Upgrade,
        };
        if current.is_none() {
            return (
                lock,
                tr::cap_ai::ask::ready(),
                Some(tr::cap_ai::ask::send_now()),
            );
        }
        match lock {
            Lock::SignIn => (
                lock,
                tr::cap_ai::ask::locked_sign_in(),
                Some(tr::cap_ai::card::sign_in()),
            ),
            Lock::NotesFirst => (lock, tr::cap_ai::ask::locked_notes_first(), None),
            Lock::Upgrade => (
                lock,
                tr::cap_ai::ask::locked_upgrade(),
                Some(tr::cap_ai::card::get_pro()),
            ),
        }
    }

    fn render_locked(
        &self,
        index: usize,
        exchange: &Exchange,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.palette;
        let (lock, text, label) = self.locked_copy(exchange.locked, exchange.used_up);
        let now_open =
            self.lock().is_none() && !(exchange.used_up && self.access != AiAccess::Ready);
        let question = exchange.question.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_color(palette.muted).child(text))
            .children(label.map(|label| {
                div().flex().child(
                    super::style::ink_pill(&palette, ("ask-locked", index))
                        .aria_label(label)
                        .h(px(28.))
                        .px(px(13.))
                        .text_size(px(12.5))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if now_open {
                                this.ask_now(index, cx);
                            } else if lock == Lock::SignIn {
                                cx.emit(AskEvent::SignIn);
                            } else {
                                cx.emit(AskEvent::Upgrade(question.clone()));
                            }
                        })),
                )
            }))
            .into_any_element()
    }
}

impl AskPanel {
    fn render_exchange_answer(
        &self,
        i: usize,
        exchange: &Exchange,
        still: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.palette;
        match (&exchange.error, exchange.answer.is_empty()) {
            _ if exchange.locked.is_some() => self.render_locked(i, exchange, cx),
            (Some(error), _) => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .text_color(palette.muted)
                        .child(super::pane::notes_error_text(error)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .children(super::pane::notes_error_action(error, &palette))
                        .child(
                            div()
                                .id(("ask-retry", i))
                                .h(px(26.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .rounded_full()
                                .bg(palette.field)
                                .cursor_pointer()
                                .text_size(px(12.))
                                .child(tr::documents::notes::retry())
                                .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                        ),
                )
                .into_any_element(),
            (None, true) => thinking::render(
                &palette,
                i,
                exchange
                    .started_at
                    .map(|at| at.elapsed())
                    .unwrap_or_default(),
                still || !exchange.thinking(),
            ),
            (None, false) => {
                let answer = div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(exchange.thought_secs().map(|secs| {
                        div()
                            .text_size(px(12.))
                            .text_color(palette.faint)
                            .child(tr::documents::ask::thought_for(secs))
                    }))
                    .child(self.render_selectable(i, cx))
                    .when(exchange.done, |el| el.child(self.render_copy(i, cx)));
                if still {
                    return answer.into_any_element();
                }
                answer
                    .with_animation(
                        ("ask-answer-in", i),
                        Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                        |el, t| el.opacity(t),
                    )
                    .into_any_element()
            }
        }
    }

    /// Ask as a side sheet: the latest live line on top, the conversation
    /// with room to read, and the field at the bottom.
    fn render_sheet(&mut self, theme: &Theme, still: bool, cx: &mut Context<Self>) -> AnyElement {
        let palette = self.palette;
        let busy = self.task.is_some();
        let exchanges: Vec<AnyElement> = self
            .thread
            .iter()
            .enumerate()
            .map(|(i, exchange)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div().flex().justify_end().child(
                            div()
                                .max_w(px(300.))
                                .px(px(12.))
                                .py(px(7.))
                                .rounded(px(12.))
                                .bg(palette.selected)
                                .child(exchange.question.clone()),
                        ),
                    )
                    .child(self.render_exchange_answer(i, exchange, still, cx))
                    .into_any_element()
            })
            .collect();
        let empty = exchanges.is_empty();
        let live = self.live.clone().map(|live| {
            div()
                .mx(px(12.))
                .mb(px(4.))
                .px(px(12.))
                .py(px(10.))
                .flex()
                .items_start()
                .gap(px(8.))
                .rounded(px(10.))
                .bg(palette.content)
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(palette.muted)
                .child(
                    div()
                        .mt(px(6.))
                        .size(px(7.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(palette.live),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_color(live.color)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(live.label),
                        )
                        .child(div().line_clamp(3).child(live.text)),
                )
        });
        let suggestions = empty.then(|| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .children(suggestions().into_iter().enumerate().map(|(i, text)| {
                    glass::chip(&palette, ("ask-sheet-suggestion", i), &self.chip_focus[i])
                        .aria_label(text)
                        .h(px(30.))
                        .px(px(14.))
                        .text_size(px(13.))
                        .child(text)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.submit(Some(text.to_string()), cx)
                        }))
                }))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::chip_key))
            .child(
                div()
                    .h(px(44.))
                    .flex_shrink_0()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        super::style::icon_button(
                            &palette,
                            "ask-sheet-close",
                            "icons/x.svg",
                            28.,
                            tr::common::close(),
                        )
                        .tooltip(|_, cx| {
                            crate::ui::Tooltip::new(
                                &Theme::new(Appearance::Dark),
                                tr::common::close(),
                            )
                            .view(cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_selection();
                            cx.emit(AskEvent::CloseSheet);
                        })),
                    ),
            )
            .children(live)
            .children(suggestions)
            .when(!empty, |el| {
                el.child(
                    div()
                        .id("ask-sheet-thread")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .px(px(18.))
                        .py(px(10.))
                        .flex()
                        .flex_col()
                        .gap(px(16.))
                        .text_size(px(13.5))
                        .line_height(px(21.))
                        .text_color(palette.text)
                        .key_context(ASK_THREAD_CONTEXT)
                        .track_focus(&self.answer_focus)
                        .on_action(cx.listener(Self::copy_selection))
                        .on_action(cx.listener(Self::select_all))
                        .child(self.drag_tracker(cx))
                        .children(exchanges),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(12.))
                    .border_t(px(1.))
                    .border_color(palette.hairline)
                    .child(
                        div()
                            .h(px(42.))
                            .pl(px(14.))
                            .pr(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .rounded_full()
                            .border(px(1.5))
                            .border_color(palette.track)
                            .bg(palette.content)
                            .child(
                                TextInput::bare(theme, "ask-sheet-input", &self.input)
                                    .text_size(px(14.))
                                    .text_color(palette.text)
                                    .placeholder_color(palette.muted)
                                    .height(px(28.)),
                            )
                            .child(
                                div()
                                    .id("ask-sheet-send")
                                    .role(gpui::Role::Button)
                                    .when(palette.keyboard, crate::ui::keyboard_nav::stop)
                                    .aria_label(tr::cap_ai::ask::send_now())
                                    .size(px(34.))
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .rounded_full()
                                    .when(busy, |el| el.opacity(0.4))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(palette.hover))
                                    .child(
                                        svg()
                                            .path("icons/corner-down-left.svg")
                                            .size(px(14.))
                                            .text_color(palette.muted),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| this.submit(None, cx))),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for AskPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.palette.keyboard = crate::ui::keyboard_nav::active(window, cx);
        self.render_width
            .set(f32::from(window.viewport_size().width));
        let palette = self.palette;
        let theme = Theme::new(if palette.dark {
            Appearance::Dark
        } else {
            Appearance::Light
        });
        let software = *self
            .software_render
            .get_or_insert_with(|| stays_still(false, window.gpu_specs().as_ref()));
        let still = motion_reduced(cx) || software;
        if animates(&self.thread, still) {
            window.request_animation_frame();
        }
        if self.sheet {
            return self.render_sheet(&theme, still, cx);
        }
        let busy = self.task.is_some();
        let show_suggestions =
            self.thread.is_empty() && (self.focused || self.chip_at(window).is_some());
        let chip = self.chip.filter(|_| self.thread.is_empty() && !busy);
        let thread = (!self.thread.is_empty()).then(|| {
            let exchanges = self.thread.iter().enumerate().map(|(i, exchange)| {
                let answer = self.render_exchange_answer(i, exchange, still, cx);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div().flex().justify_end().child(
                            div()
                                .max_w(px(420.))
                                .px(px(11.))
                                .py(px(6.))
                                .rounded(px(12.))
                                .bg(palette.field)
                                .child(exchange.question.clone()),
                        ),
                    )
                    .child(answer)
            });
            let exchanges: Vec<_> = exchanges.collect();
            div()
                .w_full()
                .child(
                    super::menu::surface(&palette)
                        .rounded(px(20.))
                        .border(px(1.5))
                        .w_full()
                        .flex()
                        .flex_col()
                        .relative()
                        .child(
                            div().absolute().top(px(6.)).right(px(6.)).child(
                                div()
                                    .id("ask-close")
                                    .role(gpui::Role::Button)
                                    .when(palette.keyboard, crate::ui::keyboard_nav::stop)
                                    .aria_label(tr::common::close())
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
                                            .size(px(12.))
                                            .text_color(palette.muted),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            ),
                        )
                        .child(
                            div()
                                .id("ask-thread")
                                .max_h(px(300.))
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .pl(px(14.))
                                .pr(px(34.))
                                .py(px(12.))
                                .flex()
                                .flex_col()
                                .gap(px(14.))
                                .text_size(px(13.5))
                                .line_height(px(20.))
                                .key_context(ASK_THREAD_CONTEXT)
                                .track_focus(&self.answer_focus)
                                .on_action(cx.listener(Self::copy_selection))
                                .on_action(cx.listener(Self::select_all))
                                .child(self.drag_tracker(cx))
                                .children(exchanges),
                        ),
                )
                .map(|thread| {
                    if still {
                        return thread.into_any_element();
                    }
                    thread
                        .with_animation(
                            ("ask-thread-in", self.serial),
                            Animation::new(Duration::from_millis(160))
                                .with_easing(ease_out_quint()),
                            |el, t| el.opacity(t).mt(px((1. - t) * 8.)),
                        )
                        .into_any_element()
                })
        });
        let locked = self.pro_tag();
        if !show_suggestions {
            Self::set_chips_room(&self.chips_room, 0., cx.weak_entity(), cx);
        }
        let room = self.chips_room.clone();
        let weak = cx.weak_entity();
        let suggestions = show_suggestions.then(|| {
            let probe = gpui::canvas(
                move |bounds, _, cx| {
                    let height = f32::from(bounds.size.height) + 8.;
                    Self::set_chips_room(&room, height, weak, cx);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full();
            div()
                .relative()
                .child(probe)
                .flex()
                .flex_wrap()
                .justify_center()
                .items_center()
                .gap(px(6.))
                .when(locked, |el| {
                    el.child(
                        div()
                            .h(px(20.))
                            .px(px(8.))
                            .mr(px(2.))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(palette.accent_soft)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent)
                            .child(tr::cap_ai::ask::tag()),
                    )
                })
                .children(suggestions().into_iter().enumerate().map(|(i, text)| {
                    glass::chip(&palette, ("ask-suggestion", i), &self.chip_focus[i])
                        .aria_label(text)
                        .child(text)
                        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                            window.prevent_default()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.submit(Some(text.to_string()), cx)
                        }))
                }))
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .on_key_down(cx.listener(Self::chip_key))
            .children(thread)
            .children(suggestions)
            .child(
                div()
                    .h(px(46.))
                    .w_full()
                    .pl(px(14.))
                    .pr(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        TextInput::bare(&theme, "ask-input", &self.input)
                            .text_size(px(14.))
                            .text_color(palette.text)
                            .placeholder_color(palette.muted)
                            .height(px(28.)),
                    )
                    .children(chip.map(|chip| {
                        match chip {
                            AskChip::WriteNotes => super::style::ink_pill(&palette, "ask-chip")
                                .aria_label(tr::documents::bar::write_notes())
                                .flex_shrink_0()
                                .h(px(32.))
                                .px(px(14.))
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .child(tr::documents::bar::write_notes()),
                                )
                                .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                                    window.prevent_default()
                                })
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(AskEvent::WriteNotes))),
                        }
                    }))
                    .child(
                        div()
                            .id("ask-send")
                            .role(gpui::Role::Button)
                            .when(palette.keyboard, crate::ui::keyboard_nav::stop)
                            .aria_label(tr::cap_ai::ask::send_now())
                            .size(px(34.))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .when(busy, |el| el.opacity(0.4))
                            .cursor_pointer()
                            .hover(move |s| s.bg(palette.hover))
                            .child(
                                svg()
                                    .path("icons/corner-down-left.svg")
                                    .size(px(14.))
                                    .text_color(palette.muted),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.submit(None, cx))),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
impl AskPanel {
    /// The copy and button each held question shows.
    pub(super) fn held_copy(&self) -> Vec<(&'static str, Option<&'static str>)> {
        self.thread
            .iter()
            .filter(|e| e.locked.is_some())
            .map(|e| {
                let (_, text, label) = self.locked_copy(e.locked, e.used_up);
                (text, label)
            })
            .collect()
    }

    pub(super) fn answered(
        &mut self,
        question: &str,
        answer: &str,
        links: Option<AnswerLinks>,
        cx: &mut Context<Self>,
    ) {
        let index = self.thread.len();
        self.invalidate_exchange(index);
        self.thread.push(Exchange {
            question: question.to_string(),
            answer: answer.to_string(),
            error: None,
            locked: None,
            used_up: false,
            done: true,
            left_out: String::new(),
            ..Default::default()
        });
        if let Some(links) = links {
            self.links_rev = self.links_rev.wrapping_add(1);
            self.links.insert(self.thread.len() - 1, links);
        }
        cx.notify();
    }

    /// A question just sent, its answer not started.
    pub(super) fn waiting(&mut self, question: &str, cx: &mut Context<Self>) {
        let index = self.thread.len();
        self.invalidate_exchange(index);
        self.thread.push(Exchange {
            question: question.to_string(),
            started_at: Some(Instant::now()),
            ..Default::default()
        });
        cx.notify();
    }

    pub(super) fn answer_focus(&self) -> FocusHandle {
        self.answer_focus.clone()
    }

    pub(super) fn copied(&self) -> Option<usize> {
        self.copied
    }

    /// A question the server refused with an upgrade, as an answer that
    /// comes back with one leaves it.
    pub(super) fn refused_by_server(&mut self, question: &str) {
        let index = self.thread.len();
        self.invalidate_exchange(index);
        self.thread.push(Exchange {
            question: question.to_string(),
            answer: String::new(),
            error: None,
            locked: Some(upgrade_refused(self.access, self.has_notes, self.in_call)),
            used_up: questions_used(self.access, self.has_notes, self.in_call),
            done: true,
            left_out: String::new(),
            ..Default::default()
        });
    }
}

#[cfg(debug_assertions)]
impl AskPanel {
    pub fn debug_locked(&mut self, focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if focus {
            let handle = self.input.read(cx).focus_handle();
            window.focus(&handle, cx);
            self.focused = true;
        } else {
            self.submit(Some(suggestions()[1].to_string()), cx);
        }
        cx.notify();
    }

    pub fn debug_exchange(&mut self, question: &str, answer: &str, cx: &mut Context<Self>) {
        self.serial += 1;
        self.reset_answers();
        self.links.clear();
        self.links_rev = self.links_rev.wrapping_add(1);
        self.thread = vec![Exchange {
            question: question.to_string(),
            answer: answer.to_string(),
            error: None,
            locked: None,
            used_up: false,
            done: true,
            left_out: String::new(),
            ..Default::default()
        }];
        cx.notify();
    }

    pub fn debug_thread(&mut self, cx: &mut Context<Self>) {
        self.serial += 1;
        self.reset_answers();
        self.links.clear();
        self.links_rev = self.links_rev.wrapping_add(1);
        self.thread = vec![Exchange {
            question: suggestions()[1].to_string(),
            answer: "### Action items\n\n- Ana: share the onboarding designs by Thursday\n- Ben: follow up with legal about the contract\n- You: write down the pricing decision".into(),
            error: None,
            locked: None,
            used_up: false,
            done: true,
            left_out: String::new(),
            ..Default::default()
        }];
        cx.notify();
    }
}
