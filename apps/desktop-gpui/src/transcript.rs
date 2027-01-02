//! Text-based editing: the Transcript tab of the editor's side panel, where
//! deleting words cuts them out of the video.
//!
//! The source of truth never changes shape. Caption words stay in source time
//! in `project.captions`, the clip list in `project.timeline` says what plays,
//! and a word is shown as cut when less than half of it plays. Deleting words
//! therefore only edits clips (with the same all-track ripple the timeline's
//! own delete uses), a cut made on the timeline shows up struck through here,
//! and restoring a word grows the clips back over it.

pub(crate) mod automation;
pub(crate) mod cuts;
pub(crate) mod energy;
pub(crate) mod model;
#[cfg(test)]
mod tests;
mod view;
pub(crate) mod word_edit;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use cap_project::disfluency::{Disfluency, DisfluencyKind};
use gpui::{FocusHandle, ListAlignment, ListOffset, ListState, Pixels, Point, TextLayout, px};

use self::cuts::PauseCut;
use self::energy::EnergyEnvelope;
use self::model::{TranscriptDoc, TranscriptEdl};

pub(crate) const STORE_SECTION: &str = "editorTranscript";
const PAUSE_LONGER_KEY: &str = "pauseLongerThan";
const PAUSE_KEEP_KEY: &str = "pauseKeep";

pub(crate) const DEFAULT_PAUSE_LONGER_THAN: f64 = 1.0;
pub(crate) const DEFAULT_PAUSE_KEEP: f64 = 0.5;
pub(crate) const PAUSE_LONGER_RANGE: (f64, f64) = (0.3, 5.0);
pub(crate) const PAUSE_KEEP_RANGE: (f64, f64) = (0.1, 2.0);

/// After the user scrolls the transcript by hand, playback stops pulling it
/// along for this long.
pub(crate) const FOLLOW_PAUSE: std::time::Duration = std::time::Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WordSelection {
    pub anchor: usize,
    pub focus: usize,
}

impl WordSelection {
    pub fn single(word: usize) -> Self {
        Self {
            anchor: word,
            focus: word,
        }
    }

    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.focus)..self.anchor.max(self.focus) + 1
    }
}

#[derive(Clone)]
pub(crate) struct CachedLayout {
    pub layout: TextLayout,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WordEditor {
    pub word: usize,
    pub text: String,
    pub start: f64,
}

/// Where the edited word sits inside its paragraph's text, measured when the
/// paragraph paints so the field lands exactly over it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WordAnchor {
    pub origin: Point<Pixels>,
    pub width: Pixels,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DragUnit {
    Word,
    Sentence,
    Paragraph,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WordDrag {
    pub unit: DragUnit,
    pub origin: (usize, usize),
}

pub(crate) struct SearchState {
    pub input: gpui::Entity<crate::ui::TextInputState>,
    pub matches: Arc<Vec<Range<usize>>>,
    pub current: usize,
    pub query: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CleanupTab {
    Fillers,
    Pauses,
}

pub(crate) struct CleanupState {
    pub open: bool,
    pub tab: CleanupTab,
    pub categories: [bool; 4],
    pub ignored: HashSet<usize>,
    pub pause_longer_than: f64,
    pub pause_keep: f64,
    pub filler_rows: gpui::UniformListScrollHandle,
    pub pause_rows: gpui::UniformListScrollHandle,
}

impl CleanupState {
    fn new() -> Self {
        let section = crate::store::store_section(STORE_SECTION);
        let read = |key: &str, default: f64, (min, max): (f64, f64)| {
            section
                .get(key)
                .and_then(serde_json::Value::as_f64)
                .filter(|value| value.is_finite())
                .map_or(default, |value| value.clamp(min, max))
        };
        Self {
            open: false,
            tab: CleanupTab::Fillers,
            categories: [true, true, true, false],
            ignored: HashSet::new(),
            pause_longer_than: read(
                PAUSE_LONGER_KEY,
                DEFAULT_PAUSE_LONGER_THAN,
                PAUSE_LONGER_RANGE,
            ),
            pause_keep: read(PAUSE_KEEP_KEY, DEFAULT_PAUSE_KEEP, PAUSE_KEEP_RANGE),
            filler_rows: gpui::UniformListScrollHandle::new(),
            pause_rows: gpui::UniformListScrollHandle::new(),
        }
    }

    pub fn category_enabled(&self, kind: DisfluencyKind) -> bool {
        self.categories[category_index(kind)]
    }

    pub fn persist_pauses(&self) {
        crate::store::set_store_setting(
            STORE_SECTION,
            PAUSE_LONGER_KEY,
            serde_json::json!(self.pause_longer_than),
        );
        crate::store::set_store_setting(
            STORE_SECTION,
            PAUSE_KEEP_KEY,
            serde_json::json!(self.pause_keep),
        );
    }
}

pub(crate) fn category_index(kind: DisfluencyKind) -> usize {
    match kind {
        DisfluencyKind::Hesitation => 0,
        DisfluencyKind::Repetition => 1,
        DisfluencyKind::FalseStart => 2,
        DisfluencyKind::Discourse => 3,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CleanupRevision {
    pub model: u64,
    pub energy: u64,
    pub ignored: u64,
}

pub(crate) struct CleanupCache {
    fillers_revision: Option<(u64, u64)>,
    fillers: Arc<Vec<(usize, Disfluency)>>,
    filler_counts: [usize; 4],
    pauses_revision: Option<(u64, u64, u64, u64)>,
    pauses: Arc<Vec<PauseCut>>,
    pause_saved: f64,
    #[cfg(test)]
    live_fillers_computes: u64,
    #[cfg(test)]
    pause_plan_computes: u64,
}

impl CleanupCache {
    fn new() -> Self {
        Self {
            fillers_revision: None,
            fillers: Arc::new(Vec::new()),
            filler_counts: [0; 4],
            pauses_revision: None,
            pauses: Arc::new(Vec::new()),
            pause_saved: 0.0,
            #[cfg(test)]
            live_fillers_computes: 0,
            #[cfg(test)]
            pause_plan_computes: 0,
        }
    }

    pub fn live_fillers(
        &mut self,
        revision: CleanupRevision,
        doc: Option<&TranscriptDoc>,
        edl: Option<&TranscriptEdl>,
        ignored: &HashSet<usize>,
    ) -> Arc<Vec<(usize, Disfluency)>> {
        let key = (revision.model, revision.ignored);
        if self.fillers_revision != Some(key) {
            let fillers: Vec<(usize, Disfluency)> = match (doc, edl) {
                (Some(doc), Some(edl)) => doc
                    .fillers
                    .iter()
                    .enumerate()
                    .filter(|(_, filler)| {
                        !ignored.contains(&filler.words.start)
                            && filler.words.clone().all(|word| edl.is_kept(word))
                    })
                    .map(|(index, filler)| (index, filler.clone()))
                    .collect(),
                _ => Vec::new(),
            };
            let mut counts = [0usize; 4];
            for (_, filler) in &fillers {
                counts[category_index(filler.kind)] += 1;
            }
            self.fillers = Arc::new(fillers);
            self.filler_counts = counts;
            self.fillers_revision = Some(key);
            #[cfg(test)]
            {
                self.live_fillers_computes += 1;
            }
        }
        Arc::clone(&self.fillers)
    }

    pub fn filler_counts(&self) -> [usize; 4] {
        self.filler_counts
    }

    pub fn pause_plan(
        &mut self,
        revision: CleanupRevision,
        longer_than: f64,
        keep: f64,
        doc: Option<&TranscriptDoc>,
        edl: Option<&TranscriptEdl>,
        energy: Option<&EnergyEnvelope>,
    ) -> (Arc<Vec<PauseCut>>, f64) {
        let key = (
            revision.model,
            revision.energy,
            longer_than.to_bits(),
            keep.to_bits(),
        );
        if self.pauses_revision != Some(key) {
            let plan = match (doc, edl) {
                (Some(doc), Some(edl)) => {
                    cuts::plan_pause_cuts(doc, edl, energy, longer_than, keep)
                }
                _ => Vec::new(),
            };
            let saved: f64 = plan.iter().map(|pause| pause.saves).sum();
            self.pauses = Arc::new(plan);
            self.pause_saved = saved;
            self.pauses_revision = Some(key);
            #[cfg(test)]
            {
                self.pause_plan_computes += 1;
            }
        }
        (Arc::clone(&self.pauses), self.pause_saved)
    }

    #[cfg(test)]
    pub fn live_fillers_computes(&self) -> u64 {
        self.live_fillers_computes
    }

    #[cfg(test)]
    pub fn pause_plan_computes(&self) -> u64 {
        self.pause_plan_computes
    }
}

pub(crate) struct TranscriptState {
    /// Whether the side panel is on its Transcript tab. Switch with
    /// `EditorWindow::set_panel_tab`, which keeps it exclusive with Clips.
    pub open: bool,
    pub doc: Option<Arc<TranscriptDoc>>,
    pub edl: Option<Arc<TranscriptEdl>>,
    /// Set by every project change; the models are only re-derived while the
    /// panel is open, so the feature costs nothing when it is closed.
    pub dirty: bool,
    edl_key: u64,
    pub model_revision: u64,
    pub energy_revision: u64,
    pub ignored_revision: u64,
    pub list: ListState,
    pub selection: Option<WordSelection>,
    pub caret: Option<usize>,
    pub drag: Option<WordDrag>,
    pub editing: Option<WordEditor>,
    pub edit_input: Option<gpui::Entity<crate::ui::TextInputState>>,
    pub edit_anchor: Rc<Cell<Option<WordAnchor>>>,
    /// The press that started this click restored a cut, so its double click
    /// must not also open the word for editing.
    pub restored_on_press: bool,
    pub active: Option<usize>,
    pub hovered_cut: Option<usize>,
    pub user_scrolled: Option<Instant>,
    pub search: Option<SearchState>,
    pub cleanup: CleanupState,
    pub focus: FocusHandle,
    pub layouts: Rc<RefCell<HashMap<usize, CachedLayout>>>,
    pub layout_generation: u64,
    pub layouts_width: Option<f32>,
    pub cleanup_cache: RefCell<CleanupCache>,
    pub energy: Option<Arc<EnergyEnvelope>>,
    pub energy_loading: bool,
    pub energy_offsets: Vec<(f64, f64)>,
    pub voiced_for: usize,
    /// A transcript just landed with captions off: ask once whether to
    /// show them on the video.
    pub offer_captions: bool,
}

impl TranscriptState {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            open: false,
            doc: None,
            edl: None,
            dirty: true,
            edl_key: 0,
            model_revision: 0,
            energy_revision: 0,
            ignored_revision: 0,
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            selection: None,
            caret: None,
            drag: None,
            editing: None,
            edit_input: None,
            edit_anchor: Rc::new(Cell::new(None)),
            restored_on_press: false,
            active: None,
            hovered_cut: None,
            user_scrolled: None,
            search: None,
            cleanup: CleanupState::new(),
            focus,
            layouts: Rc::new(RefCell::new(HashMap::new())),
            layout_generation: 0,
            layouts_width: None,
            cleanup_cache: RefCell::new(CleanupCache::new()),
            energy: None,
            energy_loading: false,
            energy_offsets: Vec::new(),
            voiced_for: 0,
            offer_captions: false,
        }
    }

    pub fn refresh(
        &mut self,
        project: &cap_project::ProjectConfiguration,
        recording_durations: &[f64],
    ) -> bool {
        if !self.dirty && self.doc.is_some() == has_words(project) {
            return false;
        }
        self.dirty = false;
        let Some(captions) = project.captions.as_ref().filter(|_| has_words(project)) else {
            let changed = self.doc.is_some();
            self.doc = None;
            self.editing = None;
            self.edl = None;
            self.list.reset(0);
            self.selection = None;
            self.caret = None;
            self.active = None;
            self.layouts.borrow_mut().clear();
            if changed {
                self.model_revision = self.model_revision.wrapping_add(1);
            }
            return changed;
        };
        let mut changed = false;
        let signature = model::captions_signature(Some(captions));
        if self
            .doc
            .as_ref()
            .is_none_or(|doc| doc.signature != signature)
        {
            let doc = TranscriptDoc::build(captions);
            if let Some(editing) = self.editing.as_mut() {
                match word_edit::locate(&doc.words, editing.word, &editing.text, editing.start) {
                    Some(word) => {
                        editing.word = word;
                        editing.start = doc.words[word].start;
                    }
                    None => self.editing = None,
                }
            }
            let scroll = self.doc.is_some().then(|| self.list.logical_scroll_top());
            self.list.reset(doc.paragraphs.len());
            if let Some(scroll) = scroll.filter(|_| !doc.paragraphs.is_empty()) {
                self.list.scroll_to(ListOffset {
                    item_ix: scroll.item_ix.min(doc.paragraphs.len() - 1),
                    offset_in_item: scroll.offset_in_item,
                });
            }
            self.layouts.borrow_mut().clear();
            self.selection = None;
            self.caret = None;
            self.active = None;
            self.hovered_cut = None;
            let ignored = self.doc.as_deref().map_or_else(HashSet::new, |old| {
                let follow = unedited_words(old, &doc);
                self.cleanup
                    .ignored
                    .iter()
                    .filter_map(|&start| {
                        let kept = old.fillers.iter().find(|row| row.words.start == start)?;
                        let first = follow(kept.words.start)?;
                        let words = first..first + kept.words.len();
                        (kept
                            .words
                            .clone()
                            .zip(words.clone())
                            .all(|(before, after)| follow(before) == Some(after))
                            && doc.fillers.iter().any(|row| row.words == words))
                        .then_some(first)
                    })
                    .collect()
            });
            self.cleanup.ignored = ignored;
            self.ignored_revision = self.ignored_revision.wrapping_add(1);
            self.doc = Some(Arc::new(doc));
            self.edl_key = 0;
            self.voiced_for = 0;
            changed = true;
        }
        let energy_key = self
            .energy
            .as_ref()
            .map_or(1, |energy| Arc::as_ptr(energy) as usize);
        if energy_key != self.voiced_for
            && let Some(doc) = self.doc.as_mut()
        {
            Arc::make_mut(doc).refine_voiced(self.energy.as_deref());
            self.voiced_for = energy_key;
            changed = true;
        }
        let key = timeline_key(project.timeline.as_ref(), recording_durations);
        if changed || key != self.edl_key || self.edl.is_none() {
            self.edl_key = key;
            let doc = self.doc.as_ref().expect("document was just built");
            self.edl = project
                .timeline
                .as_ref()
                .map(|timeline| Arc::new(TranscriptEdl::build(doc, timeline, recording_durations)));
            self.hovered_cut = None;
            changed = true;
        }
        if let (Some(search), Some(doc)) = (self.search.as_mut(), self.doc.as_ref())
            && changed
        {
            search.matches = Arc::new(view::find_matches(doc, &search.query));
            search.current = search.current.min(search.matches.len().saturating_sub(1));
        }
        if changed {
            self.model_revision = self.model_revision.wrapping_add(1);
        }
        changed
    }

    fn cleanup_revision(&self) -> CleanupRevision {
        CleanupRevision {
            model: self.model_revision,
            energy: self.energy_revision,
            ignored: self.ignored_revision,
        }
    }

    pub fn live_fillers(&self) -> Arc<Vec<(usize, Disfluency)>> {
        let revision = self.cleanup_revision();
        let mut cache = self.cleanup_cache.borrow_mut();
        cache.live_fillers(
            revision,
            self.doc.as_deref(),
            self.edl.as_deref(),
            &self.cleanup.ignored,
        )
    }

    pub fn filler_counts(&self) -> [usize; 4] {
        self.cleanup_cache.borrow().filler_counts()
    }

    pub fn pause_plan_with_saved(&self) -> (Arc<Vec<PauseCut>>, f64) {
        let revision = self.cleanup_revision();
        let cleanup = &self.cleanup;
        let mut cache = self.cleanup_cache.borrow_mut();
        cache.pause_plan(
            revision,
            cleanup.pause_longer_than,
            cleanup.pause_keep,
            self.doc.as_deref(),
            self.edl.as_deref(),
            self.energy.as_deref(),
        )
    }

    pub fn ignore_filler(&mut self, start: usize) {
        self.cleanup.ignored.insert(start);
        self.ignored_revision = self.ignored_revision.wrapping_add(1);
    }

    pub fn install_energy(&mut self, envelope: EnergyEnvelope) {
        self.energy = Some(Arc::new(envelope));
        self.energy_revision = self.energy_revision.wrapping_add(1);
        self.dirty = true;
    }

    pub fn clear_energy(&mut self) {
        self.energy = None;
        self.energy_offsets.clear();
        self.energy_revision = self.energy_revision.wrapping_add(1);
        self.dirty = true;
    }
}

/// Lands one caption refinement in the project and in each undo entry: the
/// refined word times go in, then the word cuts made before they were known
/// move with their words.
pub(crate) struct RefinementLanding<'a> {
    refined: &'a crate::transcription::RefinedCaptions,
    recording_durations: &'a [f64],
    removed_takes: &'a [cap_project::TimelineSegment],
    energy: Option<&'a EnergyEnvelope>,
    docs: HashMap<u64, Rc<TranscriptDoc>>,
}

impl<'a> RefinementLanding<'a> {
    pub fn new(
        refined: &'a crate::transcription::RefinedCaptions,
        recording_durations: &'a [f64],
        removed_takes: &'a [cap_project::TimelineSegment],
        energy: Option<&'a EnergyEnvelope>,
    ) -> Self {
        Self {
            refined,
            recording_durations,
            removed_takes,
            energy,
            docs: HashMap::new(),
        }
    }

    fn doc(&mut self, captions: &cap_project::CaptionsData) -> Rc<TranscriptDoc> {
        let energy = self.energy;
        self.docs
            .entry(model::captions_signature(Some(captions)))
            .or_insert_with(|| {
                let mut doc = TranscriptDoc::build(captions);
                doc.refine_voiced(energy);
                Rc::new(doc)
            })
            .clone()
    }

    /// `None` when the refinement changed nothing in `project`, otherwise how
    /// many word cuts moved.
    pub fn land(&mut self, project: &mut cap_project::ProjectConfiguration) -> Option<usize> {
        let before = project
            .captions
            .as_ref()
            .filter(|captions| captions.source_timed)
            .map(|captions| self.doc(captions));
        if !crate::transcription::apply_refined_captions(
            project,
            self.refined,
            self.recording_durations,
        ) {
            return None;
        }
        let after = project.captions.as_ref().map(|captions| self.doc(captions));
        let (Some(before), Some(after), Some(timeline)) =
            (before, after, project.timeline.as_mut())
        else {
            return Some(0);
        };
        let (edited, detached): (Vec<_>, Vec<_>) = std::mem::take(&mut timeline.caption_segments)
            .into_iter()
            .partition(|track| track.piece_clip.is_some());
        timeline.caption_segments = edited;
        let moved = cuts::follow_refined_words(
            timeline,
            self.recording_durations,
            self.removed_takes,
            &before,
            &after,
            self.energy,
        );
        let had_edits = !timeline.caption_segments.is_empty();
        timeline.caption_segments.extend(detached);
        if moved > 0 || had_edits {
            cap_project::synchronize_captions(project, self.recording_durations);
        }
        Some(moved)
    }
}

pub(crate) fn has_words(project: &cap_project::ProjectConfiguration) -> bool {
    project.captions.as_ref().is_some_and(|captions| {
        captions
            .segments
            .iter()
            .any(|segment| !segment.words.is_empty())
    })
}

/// Most word edits between two transcripts [`unedited_words`] lines up;
/// past it, only the ends that match word for word follow.
const MAX_FOLLOWED_EDITS: usize = 256;

/// Where each word of `old` is in `new`, when it is still there. A word with
/// the same text and start is the same word; between those, refined timings
/// move words, so the same text within [`word_edit::LOCATE_WINDOW`] counts.
fn unedited_words(old: &TranscriptDoc, new: &TranscriptDoc) -> impl Fn(usize) -> Option<usize> {
    let exact =
        |x: &model::Word, y: &model::Word| x.text == y.text && (x.start - y.start).abs() < 1e-6;
    let near = |x: &model::Word, y: &model::Word| {
        x.text == y.text && (x.start - y.start).abs() <= word_edit::LOCATE_WINDOW
    };
    let (a, b) = (&old.words, &new.words);
    let prefix = a.iter().zip(b).take_while(|&(x, y)| exact(x, y)).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|&(x, y)| exact(x, y))
        .count();
    let mut map = vec![None; a.len()];
    for (word, slot) in map.iter_mut().enumerate().take(prefix) {
        *slot = Some(word);
    }
    for (word, slot) in map.iter_mut().enumerate().skip(a.len() - suffix) {
        *slot = Some(word + b.len() - a.len());
    }
    let (middle_a, middle_b) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    let anchors = matching_words(middle_a, middle_b, exact, MAX_FOLLOWED_EDITS).unwrap_or_default();
    let mut from = (0, 0);
    for &(x, y) in anchors
        .iter()
        .chain(std::iter::once(&(middle_a.len(), middle_b.len())))
    {
        let gap = matching_words(
            &middle_a[from.0..x],
            &middle_b[from.1..y],
            near,
            MAX_FOLLOWED_EDITS,
        );
        for (gap_x, gap_y) in gap.unwrap_or_default() {
            map[prefix + from.0 + gap_x] = Some(prefix + from.1 + gap_y);
        }
        if x < middle_a.len() {
            map[prefix + x] = Some(prefix + y);
        }
        from = (x + 1, y + 1);
    }
    move |word| map.get(word).copied().flatten()
}

/// The pairs of `same` words a shortest edit script keeps (Myers' diff), or
/// `None` when the two need more than `max_edits` insertions and deletions.
fn matching_words(
    a: &[model::Word],
    b: &[model::Word],
    same: impl Fn(&model::Word, &model::Word) -> bool,
    max_edits: usize,
) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let limit = max_edits.min(a.len() + b.len()) as isize;
    let offset = limit + 1;
    let at = |k: isize| (k + offset) as usize;
    let mut v = vec![0isize; (2 * limit + 3) as usize];
    let mut trace = Vec::new();
    for d in 0..=limit {
        trace.push(v.clone());
        for k in (-d..=d).step_by(2) {
            let mut x = if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) {
                v[at(k + 1)]
            } else {
                v[at(k - 1)] + 1
            };
            let mut y = x - k;
            while x < n && y < m && same(&a[x as usize], &b[y as usize]) {
                x += 1;
                y += 1;
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                let mut pairs = Vec::new();
                let (mut x, mut y) = (n, m);
                for d in (1..=d).rev() {
                    let v = &trace[d as usize];
                    let k = x - y;
                    let previous = if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) {
                        k + 1
                    } else {
                        k - 1
                    };
                    let previous_x = v[at(previous)];
                    let previous_y = previous_x - previous;
                    while x > previous_x && y > previous_y {
                        x -= 1;
                        y -= 1;
                        pairs.push((x as usize, y as usize));
                    }
                    (x, y) = (previous_x, previous_y);
                }
                while x > 0 && y > 0 {
                    x -= 1;
                    y -= 1;
                    pairs.push((x as usize, y as usize));
                }
                pairs.reverse();
                return Some(pairs);
            }
        }
    }
    None
}

fn timeline_key(
    timeline: Option<&cap_project::TimelineConfiguration>,
    recording_durations: &[f64],
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    for duration in recording_durations {
        duration.to_bits().hash(&mut hasher);
    }
    if let Some(timeline) = timeline {
        for segment in &timeline.segments {
            segment.recording_clip.hash(&mut hasher);
            segment.start.to_bits().hash(&mut hasher);
            segment.end.to_bits().hash(&mut hasher);
            segment.timescale.to_bits().hash(&mut hasher);
        }
        for transition in &timeline.transitions {
            transition.segment_index.hash(&mut hasher);
            transition.duration.to_bits().hash(&mut hasher);
        }
        for (start, end) in timeline.hold_windows() {
            start.to_bits().hash(&mut hasher);
            end.to_bits().hash(&mut hasher);
        }
    } else {
        1u8.hash(&mut hasher);
    }
    hasher.finish()
}
