//! `ClipsSidebar` (`routes/editor/ClipsSidebar.tsx`) -- the layout mode that
//! replaces the config sidebar while the header's Clips button is active:
//! list, rename, reorder and delete the timeline's clip segments, plus the
//! import and record-a-new-clip entry points.
//!
//! * **Thumbnails** are decoded in-process off the main thread and cached in
//!   memory keyed by `(recording segment, start ms)` -- `get_clip_thumbnail`
//!   (`src-tauri/src/clip_thumbnails.rs`) writes a JPEG cache under the
//!   bundle instead, because a webview needs a URL. Same decode, same key.
//! * **"Existing recording"** ports `add_existing_recording_to_editor`
//!   (`src-tauri/src/import.rs`) whole: the source bundle's segments are
//!   copied into this bundle, the metas and the timeline extended, and the
//!   editor reloaded -- `window.location.reload()`'s native spelling is
//!   [`crate::app_windows::reload_editor`].

use std::{
    cell::RefCell,
    collections::HashMap,
    io::Write as _,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use cap_project::{
    AudioMeta, ClipConfiguration, ClipTransition, CursorEvents, CursorMeta, Cursors,
    MultipleSegment, MultipleSegments, ProjectConfiguration, RecordingMeta, RecordingMetaInner,
    StudioRecordingMeta, StudioRecordingStatus, TimelineConfiguration, TimelineSegment, VideoMeta,
    XY,
};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, CursorStyle, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Point, RenderImage, SharedString, StatefulInteractiveElement as _,
    Styled, StyledImage as _, UniformListScrollHandle, Window, WindowHandle, div, img,
    prelude::FluentBuilder, px, svg, uniform_list,
};

use crate::{
    app_windows,
    editor_edits::{self as edits, TrackSegmentOps},
    editor_timeline::{clip_timeline_offsets, format_time},
    editor_window::EditorWindow,
    i18n::tr,
    session::{Phase, RecordingSession},
    theme::Theme,
    ui,
};

// ---------------------------------------------------------------------------
// Naming (`ClipsSidebar.tsx:558-609`)
// ---------------------------------------------------------------------------

/// `formatClipDuration` (`ClipsSidebar.tsx:79-85`), with hours from an hour on
/// like the editor's clock, where the source counts minutes past 59.
pub(crate) fn format_clip_duration(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0:00".to_string();
    }
    format_time(seconds.round())
}

/// `clipLabel` (`:563`).
pub(crate) fn clip_label(clip_index: usize) -> String {
    tr::editor::clips::clip(clip_index + 1)
}

/// `segmentClipIndex` (`:565-567`). The `?? Math.min(index, ...)` fallback is
/// for a null `recordingSegment`, which the Rust config cannot hold --
/// `#[serde(default)]` already resolves a missing value to 0.
fn segment_clip_index(segment: &TimelineSegment) -> usize {
    segment.recording_clip as usize
}

/// `segmentSplitNumber` (`:569-580`): this segment's 1-based position among
/// the timeline segments cut from the same recording clip.
fn segment_split_number(segments: &[TimelineSegment], index: usize) -> usize {
    let clip = segment_clip_index(&segments[index]);
    segments[..=index]
        .iter()
        .filter(|segment| segment_clip_index(segment) == clip)
        .count()
}

/// `segmentLabel` (`:582-587`): `"Clip N"` for the first piece of a recording
/// clip, `"Split N"` for the later ones.
pub(crate) fn segment_label(segments: &[TimelineSegment], index: usize) -> String {
    let split_number = segment_split_number(segments, index);
    if split_number == 1 {
        clip_label(segment_clip_index(&segments[index]))
    } else {
        tr::editor::clips::split(split_number - 1)
    }
}

/// `displayName` (`:589-592`): the custom name when one is set, the derived
/// label otherwise.
pub(crate) fn display_name(segments: &[TimelineSegment], index: usize) -> String {
    let name = segments[index]
        .name
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if name.is_empty() {
        segment_label(segments, index)
    } else {
        name.to_string()
    }
}

/// `displayNameAt` (`:593-596`) -- the drag ghost's caption.
fn display_name_at(segments: &[TimelineSegment], index: usize) -> String {
    if index < segments.len() {
        display_name(segments, index)
    } else {
        clip_label(index)
    }
}

/// `segmentDescription` (`:598-609`): `m:ss` (`h:mm:ss` from an hour on),
/// prefixed with the parent clip's label for a split.
pub(crate) fn segment_description(segments: &[TimelineSegment], index: usize) -> String {
    let formatted = format_clip_duration(segments[index].duration());
    if segment_split_number(segments, index) > 1 {
        format!(
            "{} · {}",
            clip_label(segment_clip_index(&segments[index])),
            formatted
        )
    } else {
        formatted
    }
}

// ---------------------------------------------------------------------------
// Reorder (`ClipsSidebar.tsx:639-713`, `ED/clip-transitions.ts:277-306`)
// ---------------------------------------------------------------------------

/// `transitionsAfterClipMove` (`ED/clip-transitions.ts:277-306`): a transition
/// survives the move only if the two clips it joined are still adjacent in the
/// new order, in which case it follows them to their new boundary.
pub(crate) fn transitions_after_clip_move(
    segment_count: usize,
    transitions: &[ClipTransition],
    from: usize,
    to: usize,
) -> (Vec<ClipTransition>, Vec<ClipTransition>) {
    let position = |index| {
        if index == from {
            to
        } else if from < index && index <= to {
            index - 1
        } else if to <= index && index < from {
            index + 1
        } else {
            index
        }
    };
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for transition in transitions {
        let original = transition.segment_index as usize;
        let next_index = (original > 0 && original < segment_count)
            .then(|| position(original))
            .filter(|&next| next == position(original - 1) + 1);
        match next_index {
            Some(next) => kept.push(ClipTransition {
                segment_index: next as u32,
                ..*transition
            }),
            None => dropped.push(*transition),
        }
    }

    kept.sort_by_key(|transition| transition.segment_index);
    (kept, dropped)
}

/// `rippleTimelineTrack` (`ED/clip-transitions.ts:208-221`).
pub(crate) fn ripple_track<T: TrackSegmentOps>(track: &mut [T], boundary: f64, shift: f64) {
    for item in track {
        if item.start() >= boundary {
            item.set_start(item.start() + shift);
            item.set_end(item.end() + shift);
        } else if item.end() > boundary {
            item.set_end(item.start().max(item.end() + shift));
        }
    }
}

pub(crate) fn ripple_keyboard_track(
    track: &mut [cap_project::KeyboardTrackSegment],
    boundary: f64,
    shift: f64,
) {
    for segment in track {
        if segment.end <= boundary {
            continue;
        }
        segment.remap_times(|time| if time >= boundary { time + shift } else { time });
    }
}

/// Removes the transition on `segment_index`'s leading boundary and restores
/// the overlap to the video and its effects.
pub(crate) fn drop_clip_transition(
    timeline: &mut TimelineConfiguration,
    segment_index: usize,
) -> bool {
    let Some(effective) = timeline.effective_transition(segment_index) else {
        timeline
            .transitions
            .retain(|candidate| candidate.segment_index as usize != segment_index);
        return false;
    };
    let edges = transition_edges(timeline, segment_index, effective.duration);
    timeline
        .transitions
        .retain(|candidate| candidate.segment_index as usize != segment_index);
    ripple_transition_effects(timeline, edges, effective.duration);
    true
}

/// `setClipTransition` (`ED/context.ts`): puts a `kind` transition on
/// `segment_index`'s leading boundary, `duration` long within the limits of
/// half the shorter clip (`clampTransitionDuration`), and ripples video
/// effects by the overlap it gained or gave back. Returns
/// false when the boundary does not exist or the clips are too short for one.
pub(crate) fn set_clip_transition(
    timeline: &mut TimelineConfiguration,
    segment_index: usize,
    kind: cap_project::ClipTransitionType,
    duration: f64,
) -> bool {
    if segment_index == 0 || segment_index >= timeline.segments.len() {
        return false;
    }
    let maximum = max_transition_duration(timeline, segment_index);
    if !maximum.is_finite() || maximum < cap_project::MIN_CLIP_TRANSITION_DURATION {
        return false;
    }
    let duration = duration.clamp(cap_project::MIN_CLIP_TRANSITION_DURATION, maximum);
    let old = timeline
        .effective_transition(segment_index)
        .map_or(0.0, |transition| transition.duration);
    let edges = transition_edges(timeline, segment_index, old);
    timeline
        .transitions
        .retain(|candidate| candidate.segment_index as usize != segment_index);
    timeline.transitions.push(ClipTransition {
        segment_index: segment_index as u32,
        kind,
        duration,
    });
    timeline
        .transitions
        .sort_by_key(|transition| transition.segment_index);
    let shift = old - duration;
    if shift != 0.0 {
        ripple_transition_effects(timeline, edges, shift);
    }
    true
}

/// `maxTransitionDuration`: half the shorter of the two clips a boundary joins.
pub(crate) fn max_transition_duration(
    timeline: &TimelineConfiguration,
    segment_index: usize,
) -> f64 {
    match (
        segment_index
            .checked_sub(1)
            .and_then(|previous| timeline.segments.get(previous)),
        timeline.segments.get(segment_index),
    ) {
        (Some(previous), Some(current)) => previous.duration().min(current.duration()) / 2.0,
        _ => 0.0,
    }
}

pub(crate) fn can_add_transition(timeline: &TimelineConfiguration, segment_index: usize) -> bool {
    segment_index > 0
        && max_transition_duration(timeline, segment_index)
            >= cap_project::MIN_CLIP_TRANSITION_DURATION
}

/// The length a transition drag asks for: the duration it started from, grown
/// by `grow_by` output seconds and held to the room the two clips have. Below
/// half the minimum the drag removes the transition (`None`), the threshold
/// the clip body drag has always used.
pub(crate) fn dragged_transition_duration(initial: f64, grow_by: f64, maximum: f64) -> Option<f64> {
    if !maximum.is_finite() || maximum < cap_project::MIN_CLIP_TRANSITION_DURATION {
        return None;
    }
    let requested = initial + grow_by;
    if !requested.is_finite() || requested < cap_project::MIN_CLIP_TRANSITION_DURATION / 2.0 {
        return None;
    }
    Some(requested.clamp(cap_project::MIN_CLIP_TRANSITION_DURATION, maximum))
}

/// One step of a transition drag. It always starts again from `base`, the
/// timeline as it was when the drag began, so the other tracks are rippled
/// once by the net change rather than by every pointer move in turn: a
/// shrinking ripple clamps segments it straddles, which is not undone by
/// growing again.
pub(crate) fn apply_dragged_transition(
    base: &TimelineConfiguration,
    segment_index: usize,
    kind: cap_project::ClipTransitionType,
    duration: Option<f64>,
) -> TimelineConfiguration {
    let mut timeline = base.clone();
    match duration {
        Some(duration) => {
            set_clip_transition(&mut timeline, segment_index, kind, duration);
        }
        None => {
            drop_clip_transition(&mut timeline, segment_index);
        }
    }
    timeline
}

/// The output times of a transition that overlaps `segment_index` with the
/// clip before it by `overlap`: where the incoming clip starts, and where the
/// outgoing one ends (the ripple boundary).
#[derive(Clone, Copy)]
struct TransitionEdges {
    incoming: f64,
    boundary: f64,
}

fn transition_edges(
    timeline: &TimelineConfiguration,
    segment_index: usize,
    overlap: f64,
) -> TransitionEdges {
    let start = clip_timeline_offsets(timeline)
        .get(segment_index)
        .copied()
        .unwrap_or(0.);
    let holds = timeline.hold_windows();
    TransitionEdges {
        incoming: edits::effective_to_output(&holds, start),
        boundary: edits::effective_to_output(&holds, start + overlap),
    }
}

/// Imported audio and voiceovers have a fixed source length and no clip link.
/// Video effects at or past the boundary move by `shift`, as does an effect
/// that starts with the incoming clip and runs on past the outgoing clip's end:
/// one laid on a clip's first frame stays on it as the overlap grows, shrinks
/// or goes. The project does not record which clip an effect belongs to, so
/// one that starts there but ends inside the overlap is left with the
/// outgoing clip, which it may equally belong to.
fn ripple_transition_effects(
    timeline: &mut TimelineConfiguration,
    edges: TransitionEdges,
    shift: f64,
) {
    fn ripple<T: TrackSegmentOps>(track: &mut [T], edges: TransitionEdges, shift: f64) {
        for item in track {
            let boundary = edges.boundary_for(item.start(), item.end());
            ripple_track(std::slice::from_mut(item), boundary, shift);
        }
    }
    ripple(&mut timeline.style_segments, edges, shift);
    ripple(&mut timeline.image_segments, edges, shift);
    ripple(&mut timeline.zoom_segments, edges, shift);
    ripple(&mut timeline.scene_segments, edges, shift);
    ripple(&mut timeline.mask_segments, edges, shift);
    ripple(&mut timeline.text_segments, edges, shift);
    ripple(&mut timeline.shape_segments, edges, shift);
    ripple(&mut timeline.caption_segments, edges, shift);
    ripple(&mut timeline.camera3d_segments, edges, shift);
    for segment in &mut timeline.keyboard_segments {
        let boundary = edges.boundary_for(segment.start, segment.end);
        ripple_keyboard_track(std::slice::from_mut(segment), boundary, shift);
    }
}

impl TransitionEdges {
    fn boundary_for(self, start: f64, end: f64) -> f64 {
        if (start - self.incoming).abs() < 1e-6 && end > self.boundary + 1e-6 {
            start
        } else {
            self.boundary
        }
    }
}

pub(crate) fn clip_destination(count: usize, from: usize, insertion: usize) -> Option<usize> {
    if from >= count || insertion > count {
        return None;
    }
    let to = insertion - usize::from(from < insertion);
    (to != from).then_some(to)
}

/// `moveClip` (`ClipsSidebar.tsx:639-690`): reorder `timeline.segments`,
/// remapping the transitions that survive and -- for each one that does not --
/// rippling video effects across the boundary the removed overlap used to
/// occupy, so nothing downstream shifts under the user.
pub(crate) fn move_clip(
    timeline: &mut TimelineConfiguration,
    from: usize,
    insertion_index: usize,
) -> bool {
    let count = timeline.segments.len();
    let Some(to) = clip_destination(count, from, insertion_index) else {
        return false;
    };

    let (kept, mut dropped) = transitions_after_clip_move(count, &timeline.transitions, from, to);
    dropped.sort_by_key(|transition| std::cmp::Reverse(transition.segment_index));

    for transition in &dropped {
        drop_clip_transition(timeline, transition.segment_index as usize);
    }

    if from < to {
        timeline.segments[from..=to].rotate_left(1);
    } else {
        timeline.segments[to..=from].rotate_right(1);
    }
    timeline.transitions = kept;
    true
}

/// `computeDropIndex` (`ClipsSidebar.tsx:692-703`): the insertion point is
/// after every card whose vertical midpoint the pointer has passed.
fn compute_drop_index(pointer_y: Pixels, cards: &[ClipCardBounds]) -> usize {
    let mut insertion = cards.first().map_or(0, |card| card.index);
    for card in cards {
        if pointer_y > card.bounds.origin.y + card.bounds.size.height / 2. {
            insertion = card.index + 1;
        }
    }
    insertion
}

/// `startClipDrag`'s activation threshold (`:729`).
const DRAG_THRESHOLD_PX: f32 = 5.;
const CLIP_CARD_GAP: f32 = 8.;

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// A thumbnail cache key: `(recordingSegment, start ms)` --
/// `clipThumbnailKey` (`ClipsSidebar.tsx:95-99`) minus the project path,
/// which is constant per window.
type ThumbKey = (u32, i64);

enum ClipThumb {
    Loading,
    Ready(Arc<RenderImage>),
    Failed,
}

struct ClipCardBounds {
    index: usize,
    bounds: Bounds<Pixels>,
}

struct ThumbnailRequest {
    key: ThumbKey,
    start: f64,
    display_path: Option<PathBuf>,
}

struct ThumbnailBatchWorker {
    pending: Mutex<Vec<ThumbnailRequest>>,
    cancelled: AtomicBool,
}

/// A live card drag: armed on mouse-down, activated past the 5px threshold.
pub(crate) struct ClipDrag {
    index: usize,
    start: Point<Pixels>,
    position: Point<Pixels>,
    active: bool,
}

/// Everything the clips layout mode owns. Lives on [`EditorWindow`] so the
/// mode is hidden, not destroyed, while closed -- the Tauri sidebar stays
/// mounted with `class="hidden"` (`Editor.tsx:739-746`).
pub(crate) struct ClipsState {
    /// `isClipsMode()` (`Editor.tsx:347-350`).
    pub(crate) open: bool,
    /// The import menu's anchor, while it is up. A native `Menu.popup()` in
    /// the Tauri app (`:541-556`); here the `ui::Menu` shape -- full-window
    /// backdrop, panel at the click position.
    import_menu: Option<Point<Pixels>>,
    /// `importing`.
    importing: bool,
    import_cancelled: Option<Arc<AtomicBool>>,
    import_reload_subscription: Option<gpui::Subscription>,
    prepared_mp4_import: Option<PreparedMp4Import>,
    /// `editingIndex`.
    editing: Option<usize>,
    /// The inline rename field, created on first use (it needs a window).
    rename_input: Option<Entity<ui::TextInputState>>,
    drag: Option<ClipDrag>,
    /// `dropIndex`.
    drop_index: Option<usize>,
    /// Visible card bounds retain timeline indices for scrolled drop targets.
    card_bounds: Rc<RefCell<Vec<ClipCardBounds>>>,
    scroll: UniformListScrollHandle,
    thumbs: HashMap<ThumbKey, ClipThumb>,
    thumb_worker: Option<Arc<ThumbnailBatchWorker>>,
}

impl Default for ClipsState {
    fn default() -> Self {
        Self {
            open: false,
            import_menu: None,
            importing: false,
            import_cancelled: None,
            import_reload_subscription: None,
            prepared_mp4_import: None,
            editing: None,
            rename_input: None,
            drag: None,
            drop_index: None,
            card_bounds: Rc::new(RefCell::new(Vec::new())),
            scroll: UniformListScrollHandle::new(),
            thumbs: HashMap::new(),
            thumb_worker: None,
        }
    }
}

impl ClipsState {
    pub(crate) fn has_open_menu(&self) -> bool {
        self.import_menu.is_some()
    }

    pub(crate) fn is_importing(&self) -> bool {
        self.importing
    }

    /// The clip whose name is being edited, and the input holding the draft.
    pub(crate) fn rename_in_progress(&self) -> Option<(usize, Entity<ui::TextInputState>)> {
        Some((self.editing?, self.rename_input.clone()?))
    }

    fn cancel_thumbnails(&mut self) {
        if let Some(worker) = self.thumb_worker.take() {
            worker.cancelled.store(true, Ordering::Release);
            worker
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
        }
        self.thumbs
            .retain(|_, thumb| !matches!(thumb, ClipThumb::Loading));
    }
}

impl Drop for ClipsState {
    fn drop(&mut self) {
        if let Some(cancelled) = &self.import_cancelled {
            cancelled.store(true, Ordering::Release);
        }
        self.cancel_thumbnails();
    }
}

/// `hover:bg-red-3 hover:text-red-11` (`ClipsSidebar.tsx:953`): the theme
/// carries only the red steps the settings pages use, so these two are the
/// stock Radix values `theme.css` leaves untouched.
fn red_3(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        gpui::rgb(0x3b1219)
    } else {
        gpui::rgb(0xfeebec)
    }
    .into()
}

fn red_11(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        gpui::rgb(0xff9592)
    } else {
        gpui::rgb(0xce2c31)
    }
    .into()
}

/// `bg-gray-2 dark:bg-gray-3` -- the card and the drag ghost (`:877, 1228`).
fn card_bg(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        theme.gray_3
    } else {
        theme.gray_2
    }
    .into()
}

impl EditorWindow {
    fn clip_segments(&self) -> &[TimelineSegment] {
        self.project
            .timeline
            .as_ref()
            .map(|timeline| timeline.segments.as_slice())
            .unwrap_or_default()
    }

    // -- Leaving the tab ---------------------------------------------------------

    /// Leaving the Clips tab. Only [`EditorWindow::set_panel_tab`] calls this.
    pub(crate) fn close_clips(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clips.editing.is_some() {
            self.commit_clip_rename(window, cx);
        }
        self.clips.open = false;
        self.clips.import_menu = None;
        self.clips.drag = None;
        self.clips.drop_index = None;
        self.clips.cancel_thumbnails();
        let session = RecordingSession::global(cx);
        if session.read(cx).phase == Phase::Idle
            && session.read(cx).editor_recording_target().as_ref() == Some(&self.project_path)
        {
            let main = cx.global::<app_windows::AppWindows>().main;
            main.update(cx, |view, _, _| view.cancel_deep_link_start())
                .ok();
            let editor_path = self.project_path.clone();
            cx.defer(move |cx| {
                if RecordingSession::global(cx)
                    .read(cx)
                    .editor_recording_target()
                    .as_ref()
                    == Some(&editor_path)
                {
                    if app_windows::clean_capture_owned(cx) {
                        app_windows::cancel_clean_capture(cx);
                    } else {
                        app_windows::abort_editor_recording_flow(cx);
                    }
                }
            });
        }
        cx.notify();
    }

    /// Escape while a clips overlay is up, checked from the window's own
    /// key handler alongside the other overlay guards.
    pub(crate) fn clips_overlay_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.clips.import_menu.is_some() {
            self.clips.import_menu = None;
            cx.notify();
            return true;
        }
        false
    }

    // -- Rename (`ClipsSidebar.tsx:611-629`) ----------------------------------

    fn ensure_clip_rename_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clips.rename_input.is_some() {
            return;
        }
        let input = cx.new(|cx| ui::TextInputState::single_line(window, cx));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| {
                this.on_clip_rename_event(event, window, cx);
            },
        );
        self.push_text_subscription(subscription);
        self.clips.rename_input = Some(input);
    }

    /// `startRename(index, segment.name ?? "")` (`:613-616`), plus the
    /// focus-and-select the source does through `requestAnimationFrame`. A
    /// rename already live on another card commits first -- in the DOM the
    /// old input blurs before the new one mounts.
    pub(crate) fn start_clip_rename(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.clips.editing.is_some_and(|editing| editing != index) {
            self.commit_clip_rename(window, cx);
        }
        self.ensure_clip_rename_input(window, cx);
        let segments = self.clip_segments();
        if index >= segments.len() {
            return;
        }
        let current = segments[index].name.clone().unwrap_or_default();
        let placeholder = segment_label(segments, index);
        if let Some(input) = self.clips.rename_input.clone() {
            input.update(cx, |input, cx| {
                input.set_placeholder(placeholder);
                input.set_text(current, cx);
                input.focus_and_select_all(window, cx);
            });
        }
        self.clips.editing = Some(index);
        cx.notify();
    }

    /// `commitRename` (`:617-628`): the trimmed draft, or `null` when empty.
    pub(crate) fn commit_clip_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.clips.editing.take() else {
            return;
        };
        let Some(input) = self.clips.rename_input.clone() else {
            return;
        };
        let value = input.read(cx).text().to_string();
        self.edit_project("clip-rename", window, cx, move |project| {
            project
                .timeline
                .as_mut()
                .is_some_and(|timeline| edits::set_clip_name(timeline, index, &value))
        });
        cx.notify();
    }

    fn on_clip_rename_event(
        &mut self,
        event: &ui::TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ui::TextInputEvent::Confirmed => {
                self.commit_clip_rename(window, cx);
                self.focus_root(window, cx);
            }
            ui::TextInputEvent::Cancelled => {
                self.clips.editing = None;
                self.focus_root(window, cx);
                cx.notify();
            }
            ui::TextInputEvent::Blurred => self.commit_clip_rename(window, cx),
            ui::TextInputEvent::Changed => {}
        }
    }

    // -- Delete (`ClipsSidebar.tsx:759-762`) ----------------------------------

    /// `deleteClip`: `projectActions.deleteClipSegment(index)`, whose maths
    /// already lives in [`edits::delete_clip_segments`] -- one undo entry,
    /// selection cleared, last clip protected.
    pub(crate) fn delete_clip(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.clip_segments().len() < 2 {
            return;
        }
        // The trash button stops the press that would blur the rename input,
        // and deleting shifts every later index under the draft.
        self.commit_clip_rename(window, cx);
        self.edit_project("clip-delete", window, cx, move |project| {
            project
                .timeline
                .as_mut()
                .is_some_and(|timeline| edits::delete_clip_segments(timeline, &[index]))
        });
        self.set_selection(None, cx);
    }

    // -- Drag reorder (`ClipsSidebar.tsx:631-757`) -----------------------------

    fn clip_card_mouse_down(
        &mut self,
        index: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left || self.clips.editing == Some(index) {
            return;
        }
        // A press outside the rename input is the DOM's blur: commit.
        if self.clips.editing.is_some() {
            self.commit_clip_rename(window, cx);
        }
        self.clips.drag = Some(ClipDrag {
            index,
            start: event.position,
            position: event.position,
            active: false,
        });
        cx.notify();
    }

    fn clips_drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let card_bounds = self.clips.card_bounds.clone();
        let Some(drag) = self.clips.drag.as_mut() else {
            return;
        };
        if !drag.active {
            let dx = f32::from(event.position.x - drag.start.x);
            let dy = f32::from(event.position.y - drag.start.y);
            if dx.hypot(dy) < DRAG_THRESHOLD_PX {
                return;
            }
            drag.active = true;
        }
        drag.position = event.position;
        self.clips.drop_index = Some(compute_drop_index(event.position.y, &card_bounds.borrow()));
        cx.notify();
    }

    /// `commitDrop` (`:705-713`).
    fn clips_drag_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let drag = self.clips.drag.take();
        let insertion = self.clips.drop_index.take();
        cx.notify();
        let Some(drag) = drag else { return };
        if !drag.active {
            self.select_clip_from_panel(drag.index, cx);
            return;
        }
        let Some(insertion) = insertion else {
            return;
        };

        // `moveClip`'s own no-op gate (`:639-642`), checked here so a no-op
        // drop neither records history nor clears the selection.
        let from = drag.index;
        if clip_destination(self.clip_segments().len(), from, insertion).is_none() {
            return;
        }

        self.edit_project("clip-reorder", window, cx, move |project| {
            project
                .timeline
                .as_mut()
                .is_some_and(|timeline| move_clip(timeline, from, insertion))
        });
        self.set_selection(None, cx);
    }

    // -- Thumbnails ------------------------------------------------------------

    fn request_clip_thumbnail(&mut self, key: ThumbKey, start: f64, cx: &mut Context<Self>) {
        if self.clips.thumbs.contains_key(&key) {
            return;
        }
        self.clips.thumbs.insert(key, ClipThumb::Loading);
        let display_path = self.instance.as_ref().and_then(|instance| {
            resolve_segment_display_path(&instance.render_constants.recording_meta, key.0).ok()
        });
        let request = ThumbnailRequest {
            key,
            start: normalize_thumbnail_time(start),
            display_path,
        };
        if let Some(worker) = self.clips.thumb_worker.as_ref() {
            worker
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(request);
            return;
        }
        let worker = Arc::new(ThumbnailBatchWorker {
            pending: Mutex::new(vec![request]),
            cancelled: AtomicBool::new(false),
        });
        self.clips.thumb_worker = Some(worker.clone());
        self.spawn_thumbnail_worker(worker, cx);
    }

    fn spawn_thumbnail_worker(&self, worker: Arc<ThumbnailBatchWorker>, cx: &mut Context<Self>) {
        let project_path = self.project_path.clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = flume::unbounded();
            let bg_worker = worker.clone();
            cx.background_executor()
                .spawn(async move {
                    drain_thumbnail_queue(&project_path, &bg_worker, &tx);
                })
                .detach();

            while let Ok((key, decoded)) = rx.recv_async().await {
                let alive = this
                    .update(cx, |this, cx| {
                        let entry = match decoded {
                            Ok(image) => ClipThumb::Ready(image),
                            Err(_) if worker.cancelled.load(Ordering::Acquire) => return,
                            Err(error) => {
                                tracing::warn!(
                                    segment = key.0,
                                    start_ms = key.1,
                                    "clip thumbnail decode failed: {error}"
                                );
                                ClipThumb::Failed
                            }
                        };
                        this.clips.thumbs.insert(key, entry);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    worker.cancelled.store(true, Ordering::Release);
                    break;
                }
            }

            this.update(cx, |this, cx| {
                let still_current = this
                    .clips
                    .thumb_worker
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &worker));
                if !still_current {
                    return;
                }
                let has_more = !worker
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty();
                if has_more && !worker.cancelled.load(Ordering::Acquire) {
                    this.spawn_thumbnail_worker(worker, cx);
                } else {
                    this.clips.thumb_worker = None;
                    this.clips
                        .thumbs
                        .retain(|_, thumb| !matches!(thumb, ClipThumb::Loading));
                }
            })
            .ok();
        })
        .detach();
    }

    // -- The sidebar ------------------------------------------------------------

    /// The Clips tab's body, under the panel's switcher: the header row with
    /// the clip count and the Record and Import actions, then the cards.
    pub(crate) fn render_clips_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_hidden()
            .child(self.render_clips_header(cx))
            .child(self.render_clips_body(cx))
    }

    fn render_clips_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let count = self.clip_segments().len();
        let importing = self.clips.importing;
        crate::editor_side_panel::panel_header(
            &theme,
            tr::editor::clips::title(),
            (count > 0).then(|| SharedString::from(tr::editor::clips::count(count))),
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .child(
                    ui::EditorButton::plain(&theme, "clips-record")
                        .left_icon("icons/video.svg")
                        .label(tr::editor::clips::record())
                        .tooltip(&theme, tr::editor::clips::record_new())
                        .disabled(importing)
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.record_new_clip(cx);
                        })),
                )
                .child(
                    ui::EditorButton::plain(&theme, "clips-import")
                        .left_icon("icons/circle-plus.svg")
                        .label(if importing {
                            tr::editor::clips::importing()
                        } else {
                            tr::editor::clips::import()
                        })
                        .disabled(importing)
                        .pressed(self.clips.import_menu.is_some())
                        .on_open(cx.listener(|this, bounds: &Bounds<Pixels>, _window, cx| {
                            if this.clips.importing {
                                return;
                            }
                            this.clips.import_menu =
                                Some(bounds.bottom_left() + gpui::point(px(0.), px(4.)));
                            cx.notify();
                        })),
                ),
        )
    }

    fn render_clips_body(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        if self.clip_segments().is_empty() {
            return self.render_clips_empty().into_any_element();
        }
        div()
            .id("clips-scroll")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px(px(12.))
            .pt(px(12.))
            .pb(px(12.))
            .overflow_hidden()
            .child(self.render_clip_list(cx))
            .into_any_element()
    }

    /// The empty state, the panel's shared one. Record and Import sit in the
    /// header row above it.
    fn render_clips_empty(&self) -> impl IntoElement {
        crate::editor_side_panel::panel_empty_state(
            &self.theme,
            "icons/clapperboard.svg",
            tr::editor::clips::empty_title(),
            tr::editor::clips::empty_description(),
        )
    }

    /// The card list (`:852-964`).
    fn render_clip_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.clip_segments().len();
        self.clips.card_bounds.borrow_mut().clear();

        // Offscreen virtual rows lose their key handlers. Keep the rename input
        // mounted until editing ends so Enter and Escape still reach it.
        if self.clips.editing.is_some() {
            let scroll = self.clips.scroll.0.borrow().base_handle.clone();
            return div()
                .id("clips-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(CLIP_CARD_GAP))
                        .children((0..count).map(|index| self.render_clip_card(index, cx))),
                )
                .into_any_element();
        }

        uniform_list(
            "clips-list",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|index| {
                        div()
                            .pb(px(CLIP_CARD_GAP))
                            .child(this.render_clip_card(index, cx))
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.clips.scroll)
        .flex_1()
        .min_h_0()
        // Clip the last row's gap so the scroll range matches the original list.
        .mb(px(-CLIP_CARD_GAP))
        .into_any_element()
    }

    fn render_clip_card(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let segments = self.clip_segments();
        let segment = &segments[index];
        let count = segments.len();
        let title = display_name(segments, index);
        let subtitle = segment_description(segments, index);
        let editing = self.clips.editing == Some(index);
        let dragging = self.clips.drag.as_ref().is_some_and(|drag| drag.active);
        let is_dragged = dragging
            && self
                .clips
                .drag
                .as_ref()
                .is_some_and(|drag| drag.index == index);
        let selected = self.selection.as_ref().is_some_and(|selection| {
            selection.track == crate::editor_timeline::TrackKind::Clip
                && selection.indices.contains(&index)
        });
        let accent = Hsla::from(theme.editor.accent);
        let show_top_bar = dragging && self.clips.drop_index == Some(index);
        let show_bottom_bar =
            dragging && index == count - 1 && self.clips.drop_index == Some(count);

        let audio_only = self.instance.as_ref().is_some_and(|instance| {
            instance
                .render_constants
                .meta
                .segment_is_audio_only(segment.recording_clip as usize)
        });
        let thumb_key: ThumbKey = (
            segment.recording_clip,
            (segment.start * 1000.0).round() as i64,
        );
        let thumb = match self.clips.thumbs.get(&thumb_key) {
            Some(ClipThumb::Ready(image)) => Some(image.clone()),
            _ => None,
        };
        let group: SharedString = SharedString::from(format!("clip-card-{index}"));
        let probe = {
            let cell = self.clips.card_bounds.clone();
            let editor = cx.weak_entity();
            let start = segment.start;
            gpui::canvas(
                move |bounds, window, cx| {
                    cell.borrow_mut().push(ClipCardBounds { index, bounds });
                    if !audio_only && bounds.intersects(&window.content_mask().bounds) {
                        editor
                            .update(cx, |editor, cx| {
                                editor.request_clip_thumbnail(thumb_key, start, cx);
                            })
                            .ok();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        };

        div()
            .relative()
            // The drop indicators (`:867-872`).
            .children(show_top_bar.then(|| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-4.))
                    .h(px(2.))
                    .rounded_full()
                    .bg(Hsla::from(theme.blue_9))
            }))
            .children(show_bottom_bar.then(|| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(-4.))
                    .h(px(2.))
                    .rounded_full()
                    .bg(Hsla::from(theme.blue_9))
            }))
            .child(
                // The card (`:873-879`).
                div()
                    .id(SharedString::from(format!("clip-card-box-{index}")))
                    .group(group.clone())
                    .relative()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .p(px(8.))
                    .map(|card| {
                        if selected {
                            card.border_color(accent.opacity(0.7))
                                .bg(accent.opacity(0.08))
                        } else {
                            card.border_color(Hsla::from(theme.editor.line))
                                .bg(card_bg(&theme))
                                .hover(move |style| {
                                    style
                                        .border_color(Hsla::from(theme.editor.line_strong))
                                        .bg(Hsla::from(theme.editor.ctl))
                                })
                        }
                    })
                    .cursor(if dragging {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::PointingHand
                    })
                    .when(is_dragged, |this| this.opacity(0.4))
                    .child(probe)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.clip_card_mouse_down(index, event, window, cx);
                        }),
                    )
                    // The thumbnail well (`:881-887`): `w-24 aspect-video
                    // rounded-md bg-gray-4`, the 1-based index as the
                    // placeholder until a frame lands.
                    .child(
                        div()
                            .relative()
                            .overflow_hidden()
                            .w(px(96.))
                            .h(px(54.))
                            .rounded(px(6.))
                            .flex_shrink_0()
                            .bg(Hsla::from(theme.gray_4))
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .justify_center()
                                    .items_center()
                                    .bg(if theme.is_dark() {
                                        Hsla::from(theme.gray_4)
                                    } else {
                                        Hsla::from(theme.gray_3)
                                    })
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Hsla::from(theme.editor.text_3))
                                    .when(audio_only, |well| {
                                        well.child(
                                            svg().path("icons/audio-lines.svg").size(px(22.)),
                                        )
                                    })
                                    .when(!audio_only, |well| well.child((index + 1).to_string())),
                            )
                            .children(thumb.filter(|_| !audio_only).map(|image| {
                                div().absolute().inset_0().child(
                                    img(image).size_full().object_fit(gpui::ObjectFit::Cover),
                                )
                            })),
                    )
                    // Title and duration (`:889-934`).
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .gap(px(2.))
                            .min_w_0()
                            .child(if editing {
                                match self.clips.rename_input.as_ref() {
                                    Some(input) => ui::TextInput::plain(
                                        &theme,
                                        SharedString::from(format!("clip-rename-{index}")),
                                        input,
                                    )
                                    .height(px(24.))
                                    .text_size(px(14.))
                                    .padding_x(px(6.))
                                    .radius(px(4.))
                                    .bg(if theme.is_dark() {
                                        Hsla::from(theme.gray_4)
                                    } else {
                                        Hsla::from(theme.gray_1)
                                    })
                                    .border(Hsla::from(theme.gray_6))
                                    .flex(true)
                                    .into_any_element(),
                                    None => div().into_any_element(),
                                }
                            } else {
                                div()
                                    .id(SharedString::from(format!("clip-title-{index}")))
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .text_color(Hsla::from(theme.gray_12))
                                    .child(title)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |this, event: &MouseDownEvent, window, cx| {
                                                if event.click_count == 2 {
                                                    cx.stop_propagation();
                                                    this.start_clip_rename(index, window, cx);
                                                }
                                            },
                                        ),
                                    )
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(Hsla::from(theme.editor.text_3))
                                    .child(subtitle),
                            ),
                    )
                    // The hover actions (`:935-958`).
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .child(
                                div()
                                    .id(SharedString::from(format!("clip-edit-{index}")))
                                    .flex()
                                    .flex_none()
                                    .justify_center()
                                    .items_center()
                                    .rounded(px(6.))
                                    .size(px(28.))
                                    .opacity(0.)
                                    .group_hover(group.clone(), |style| style.opacity(1.))
                                    .text_color(Hsla::from(theme.editor.text_3))
                                    .hover(move |style| {
                                        style
                                            .bg(Hsla::from(theme.gray_5))
                                            .text_color(Hsla::from(theme.gray_12))
                                    })
                                    .child(svg().path("icons/edit.svg").size(px(14.)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.start_clip_rename(index, window, cx);
                                    })),
                            )
                            .children((count > 1).then(|| {
                                div()
                                    .id(SharedString::from(format!("clip-delete-{index}")))
                                    .flex()
                                    .flex_none()
                                    .justify_center()
                                    .items_center()
                                    .rounded(px(6.))
                                    .size(px(28.))
                                    .opacity(0.)
                                    .group_hover(group.clone(), |style| style.opacity(1.))
                                    .text_color(Hsla::from(theme.editor.text_3))
                                    .hover(move |style| {
                                        style.bg(red_3(&theme)).text_color(red_11(&theme))
                                    })
                                    .child(svg().path("icons/trash.svg").size(px(14.)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.delete_clip(index, window, cx);
                                    }))
                            })),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn clip_import_running(&self) -> bool {
        self.clips.importing
    }

    pub(crate) fn record_new_clip(&mut self, cx: &mut Context<Self>) {
        if !self.begin_editor_recording(cx) {
            return;
        }
        let project_path = self.project_path.clone();
        cx.defer(move |cx| {
            app_windows::open_editor_recording_main(project_path, cx);
        });
    }

    fn begin_editor_recording(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.project_ready() || self.clips.importing {
            return false;
        }
        let session = RecordingSession::global(cx);
        if session.read(cx).phase != Phase::Idle || app_windows::clean_capture_owned(cx) {
            tracing::warn!("a recording is already live; not starting another from the editor");
            return false;
        }
        if self.playing {
            self.stop_playback(cx);
        }
        self.pending_save().borrow_mut().flush();
        if let Err(error) = self.project.write(&self.project_path) {
            tracing::error!("failed to persist the project config before recording: {error}");
            let message = tr::editor::clips::save_before_recording_failed(error);
            cx.spawn(async move |_, _| show_append_error(&message))
                .detach();
            return false;
        }
        crate::library::release_fresh_blank(&self.project_path, cx);
        let main = cx.global::<app_windows::AppWindows>().main;
        if let Err(error) = main.update(cx, |view, _, _| view.cancel_deep_link_start()) {
            let message = tr::editor::clips::prepare_controls_failed(error);
            cx.spawn(async move |_, _| show_append_error(&message))
                .detach();
            return false;
        }
        session.update(cx, |session, cx| {
            session.set_editor_recording_target(Some(self.project_path.clone()));
            cx.notify();
        });
        cx.notify();
        true
    }

    pub(crate) fn editor_picker_dismissed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// `appendRecordedClip` (`Editor.tsx:319-335`), driven by the session
    /// observer where the Tauri app has the `EditorRecordingAdded` event:
    /// stop playback, persist the live config, append the finished bundle
    /// through the same whole-segment-copy the import path uses, delete the
    /// recording directory (best-effort, the `.catch(() => {})`), and reload
    /// the editor. On failure the recording directory is left alone -- it
    /// stays a standalone library project, exactly what an errored append
    /// leaves behind over there.
    pub(crate) fn append_recorded_clip(
        &mut self,
        recording_dir: PathBuf,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::library::release_fresh_blank(&self.project_path, cx);
        if !self.project_ready() {
            tracing::warn!(
                recording = %recording_dir.display(),
                "the editor is not ready; leaving the recording in the library"
            );
            return;
        }
        if self.clips.importing {
            // A concurrent import owns the bundle merge; the capture stays in
            // the library and can be pulled in through "Existing recording".
            tracing::warn!(
                recording = %recording_dir.display(),
                "an import is already running; leaving the recording in the library"
            );
            return;
        }
        if self.playing {
            self.stop_playback(cx);
        }
        self.pending_save().borrow_mut().flush();
        if let Err(error) = self.project.write(&self.project_path) {
            tracing::error!("failed to persist the project config before append: {error}");
            let message = tr::editor::clips::save_before_recording_failed(error);
            cx.spawn(async move |_, _| show_append_error(&message))
                .detach();
            return;
        }
        self.clips.importing = true;
        cx.notify();

        let target = self.project_path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let target = target.clone();
                    let recording_dir = recording_dir.clone();
                    async move {
                        let count = append_cap_project_to_editor(&target, &recording_dir)?;
                        if let Err(error) =
                            crate::recording::delete_recording_directory(&recording_dir)
                        {
                            tracing::warn!(
                                recording = %recording_dir.display(),
                                "could not delete the appended recording: {error}"
                            );
                        }
                        Ok::<usize, String>(count)
                    }
                })
                .await;
            match result {
                Ok(count) => {
                    tracing::info!(
                        count,
                        path = %target.display(),
                        "recorded clip appended to the editor project"
                    );
                    cx.update(|cx| crate::app_windows::reload_editor(&target, cx));
                }
                Err(error) => {
                    tracing::error!("failed to add the recorded clip: {error}");
                    this.update(cx, |this, cx| {
                        this.clips.importing = false;
                        cx.notify();
                    })
                    .ok();
                    show_append_error(&error);
                }
            }
        })
        .detach();
    }

    pub(crate) fn render_clips_overlays(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut overlays = Vec::new();
        if let Some(menu) = self.render_clips_import_menu(cx) {
            overlays.push(menu);
        }
        if let Some(layer) = self.render_clips_drag_layer(cx) {
            overlays.push(layer);
        }
        overlays
    }

    fn render_clips_import_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let origin = self.clips.import_menu?;
        let theme = self.theme;

        let row = |id: &str, label: &'static str| {
            div()
                .id(SharedString::from(id.to_string()))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .h(px(24.))
                .px(px(6.))
                .rounded(px(4.))
                .child(div().w(px(12.)).flex_shrink_0())
                .child(div().flex_1().min_w_0().truncate().child(label))
        };

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .id("clips-import-backdrop")
                        .occlude()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.clips.import_menu = None;
                            cx.notify();
                        })),
                )
                .child(
                    gpui::anchored()
                        .position(origin)
                        .snap_to_window_with_margin(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w(px(180.))
                                .p(px(4.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(Hsla::from(theme.gray_3))
                                .bg(Hsla::from(theme.gray_1))
                                .text_size(px(12.))
                                .text_color(Hsla::from(theme.gray_12))
                                .child(
                                    row(
                                        "clips-import-existing",
                                        tr::editor::clips::import_existing(),
                                    )
                                    .hover(move |style| style.bg(Hsla::from(theme.gray_3)))
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.clips.import_menu = None;
                                            cx.notify();
                                            this.pick_existing_recording(window, cx);
                                        },
                                    )),
                                )
                                .child(
                                    row("clips-import-mp4", tr::editor::clips::import_mp4())
                                        .hover(move |style| style.bg(Hsla::from(theme.gray_3)))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.clips.import_menu = None;
                                            cx.notify();
                                            this.pick_mp4(window, cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The drag layer: gpui has no pointer capture, so while a card drag is
    /// live a full-window transparent layer owns the move/up handlers (the
    /// `createRoot` window listeners at `:726-756`), and the floating ghost
    /// (`:1224-1240`) rides on it.
    fn render_clips_drag_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let drag = self.clips.drag.as_ref()?;
        let theme = self.theme;
        let ghost = drag.active.then(|| {
            let segments = self.clip_segments();
            div()
                .absolute()
                .left(drag.position.x + px(14.))
                .top(drag.position.y + px(14.))
                .flex()
                .flex_col()
                .items_center()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(Hsla::from(theme.gray_6))
                .shadow_lg()
                .bg(card_bg(&theme))
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(Hsla::from(theme.gray_12))
                .child(display_name_at(segments, drag.index))
        });

        Some(
            div()
                .id("clips-drag-layer")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .when(drag.active, |this| this.cursor(CursorStyle::ClosedHand))
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                    this.clips_drag_move(event, cx);
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, window, cx| {
                        this.clips_drag_up(window, cx);
                    }),
                )
                .children(ghost)
                .into_any_element(),
        )
    }

    // -- Import (`ClipsSidebar.tsx:503-539`) -----------------------------------

    /// `pickCapRecording` (`:533-539`): the `.cap` picker, rooted at the
    /// recordings directory where the platform dialog supports a root.
    pub(crate) fn pick_existing_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clips.importing {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            // Blocking modal, so from a spawned task with no borrow held --
            // the `save_file_panel` rule.
            let Some(path) = pick_existing_recording_path(cx).await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.import_recording_path(path, window, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn pick_mp4(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clips.importing {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "macos")]
            let source = crate::platform::open_image_panel(&["mp4"]);
            #[cfg(target_os = "linux")]
            let source = crate::platform::open_file_panel_async(
                &[(tr::editor::clips::mp4_filter(), &["mp4"])],
                None,
                cx,
            )
            .await;
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let source = rfd::FileDialog::new()
                .add_filter(tr::editor::clips::mp4_filter(), &["mp4"])
                .pick_file();
            if let Some(source) = source {
                this.update_in(cx, |this, window, cx| {
                    this.import_recording_path(source, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// `importRecordingPath` (`:503-523`): stop playback, persist the live
    /// config (the `setProjectConfig` call -- the import merges into what is
    /// on disk), run the import off-thread, then reload the editor the way
    /// `window.location.reload()` does.
    pub(crate) fn import_recording_path(
        &mut self,
        source: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project_ready() || self.clips.importing {
            return;
        }
        crate::library::release_fresh_blank(&self.project_path, cx);
        if self.playing {
            self.stop_playback(cx);
        }
        self.pending_save().borrow_mut().flush();
        if let Err(error) = self.project.write(&self.project_path) {
            tracing::error!("failed to persist the project config before import: {error}");
            cx.spawn(async move |_, _| show_import_error(&error.to_string()))
                .detach();
            return;
        }
        if source.is_file() && has_allowed_extension(&source.to_string_lossy(), &["mp4"]) {
            if self.is_audio_only() {
                let error = tr::editor::clips::error::audio_only_mix();
                cx.spawn(async move |_, _| show_import_error(error))
                    .detach();
                return;
            }
            self.import_mp4(source, window, cx);
            return;
        }
        let Some(editor) = window.window_handle().downcast::<Self>() else {
            return;
        };
        self.clips.importing = true;
        cx.notify();

        let target = self.project_path.clone();
        let in_flight = crate::import::InFlightImport::begin();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn({
                    let target = target.clone();
                    async move {
                        let _in_flight = in_flight;
                        append_cap_project_to_editor(&target, &source)
                    }
                })
                .await;
            match result {
                Ok(count) => {
                    tracing::info!(count, path = %target.display(), "clips imported");
                    cx.update(|cx| {
                        if import_editor_is_open(editor, cx) {
                            editor
                                .update(cx, |view, _, cx| view.schedule_import_reload(editor, cx))
                                .ok();
                        }
                    });
                }
                Err(error) => {
                    tracing::error!("failed to import clip: {error}");
                    this.update(cx, |this, cx| {
                        this.clips.importing = false;
                        cx.notify();
                    })
                    .ok();
                    // Outside the update: the modal spins AppKit's own run
                    // loop and may not hold a gpui borrow.
                    show_import_error(&error);
                }
            }
        })
        .detach();
    }

    fn import_mp4(&mut self, source: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = window.window_handle().downcast::<Self>() else {
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        self.clips.import_cancelled = Some(cancelled.clone());
        self.clips.importing = true;
        cx.notify();
        let target = self.project_path.clone();
        let in_flight = crate::import::InFlightImport::begin();
        let worker_cancelled = cancelled.clone();
        let config = self.project.clone();
        let (send, receive) = flume::bounded(1);
        let worker = std::thread::Builder::new()
            .name("cap-editor-import".to_string())
            .stack_size(crate::MEDIA_THREAD_STACK_SIZE)
            .spawn(move || {
                let result = PreparedMp4Import::prepare(
                    &target,
                    &source,
                    &config,
                    worker_cancelled,
                    in_flight,
                );
                let _ = send.send(result);
            });
        if let Err(error) = worker {
            self.clips.import_cancelled = None;
            self.clips.importing = false;
            cx.notify();
            cx.spawn(async move |_, _| show_import_error(&error.to_string()))
                .detach();
            return;
        }
        cx.spawn(async move |_, cx| {
            let result = receive
                .recv_async()
                .await
                .map_err(|error| format!("Video import worker failed: {error}"))
                .and_then(std::convert::identity);
            let completion = cx.update(|cx| {
                if cancelled.load(Ordering::Acquire) || !import_editor_is_open(editor, cx) {
                    return None;
                }
                editor
                    .update(cx, |view, _, cx| {
                        if !view
                            .clips
                            .import_cancelled
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &cancelled))
                        {
                            return None;
                        }
                        match result {
                            Ok(prepared) => {
                                view.clips.prepared_mp4_import = Some(prepared);
                                view.schedule_import_reload(editor, cx);
                                None
                            }
                            Err(error) => {
                                view.clips.import_cancelled = None;
                                view.clips.importing = false;
                                cx.notify();
                                Some(error)
                            }
                        }
                    })
                    .ok()
                    .flatten()
            });
            if let Some(error) = completion {
                show_import_error(&error);
            }
        })
        .detach();
    }

    fn schedule_import_reload(&mut self, editor: WindowHandle<Self>, cx: &mut Context<Self>) {
        let cancelled = self.clips.import_cancelled.clone();
        let observed_cancelled = cancelled.clone();
        let session = RecordingSession::global(cx);
        self.clips.import_reload_subscription =
            Some(cx.observe(&session, move |_, session, cx| {
                if session.read(cx).phase == Phase::Idle {
                    let cancelled = observed_cancelled.clone();
                    cx.defer(move |cx| reload_imported_editor_if_idle(editor, cancelled, cx));
                }
            }));
        cx.defer(move |cx| reload_imported_editor_if_idle(editor, cancelled, cx));
    }
}

fn reload_imported_editor_if_idle(
    editor: WindowHandle<EditorWindow>,
    cancelled: Option<Arc<AtomicBool>>,
    cx: &mut App,
) {
    if cancelled
        .as_ref()
        .is_some_and(|cancelled| cancelled.load(Ordering::Acquire))
        || !import_editor_is_open(editor, cx)
        || RecordingSession::global(cx).read(cx).phase != Phase::Idle
    {
        return;
    }
    let outcome = editor
        .update(cx, |view, window, cx| {
            let owns_import = match (&view.clips.import_cancelled, &cancelled) {
                (Some(current), Some(expected)) => Arc::ptr_eq(current, expected),
                (None, None) => view.clips.importing,
                _ => false,
            };
            if !owns_import {
                return None;
            }
            let phase = RecordingSession::global(cx).read(cx).phase;
            if phase != Phase::Idle {
                return None;
            }
            if view.clips.prepared_mp4_import.is_some() {
                view.pending_save().borrow_mut().flush();
            }
            match PreparedMp4Import::commit_if_idle(
                &mut view.clips.prepared_mp4_import,
                phase,
                &view.project,
            ) {
                Ok(Some(config)) => view.project = config,
                Ok(None) => {}
                Err(error) => {
                    view.clips.import_cancelled = None;
                    view.clips.importing = false;
                    view.clips.import_reload_subscription = None;
                    cx.notify();
                    window.refresh();
                    return Some(Err(error));
                }
            }
            Some(Ok(view.project_path.clone()))
        })
        .ok()
        .flatten();
    match outcome {
        Some(Ok(target)) => app_windows::reload_editor(&target, cx),
        Some(Err(error)) => {
            cx.spawn(async move |_| show_import_error(&error)).detach();
        }
        None => {}
    }
}

fn import_editor_is_open(editor: WindowHandle<EditorWindow>, cx: &App) -> bool {
    cx.try_global::<app_windows::AppWindows>()
        .is_some_and(|windows| windows.editors.iter().any(|(_, handle)| *handle == editor))
}

struct PendingImportDirectory {
    path: PathBuf,
    retain: bool,
}

impl Drop for PendingImportDirectory {
    fn drop(&mut self) {
        if self.retain {
            return;
        }
        let Ok(metadata) = std::fs::symlink_metadata(&self.path) else {
            return;
        };
        if !metadata.is_dir() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.path)
            .and_then(|entries| entries.collect::<Result<Vec<_>, _>>())
        else {
            return;
        };
        if entries.iter().any(|entry| {
            !matches!(
                entry.file_name().to_str(),
                Some("display.mp4" | "display-source.mp4" | "audio.ogg")
            ) || !entry.file_type().is_ok_and(|kind| kind.is_file())
        }) {
            tracing::warn!(path = %self.path.display(), "retaining unexpected import staging contents");
            return;
        }
        for entry in entries {
            if let Err(error) = std::fs::remove_file(entry.path()) {
                tracing::warn!(%error, path = %entry.path().display(), "could not remove partial import");
            }
        }
        if let Err(error) = std::fs::remove_dir(&self.path) {
            tracing::warn!(%error, path = %self.path.display(), "could not remove import staging directory");
        }
    }
}

struct PreparedMp4Import {
    target: PathBuf,
    original_meta: Vec<u8>,
    meta: RecordingMeta,
    fallback_timeline: Option<TimelineConfiguration>,
    segment: MultipleSegment,
    name: Option<String>,
    duration: f64,
    cancelled: Arc<AtomicBool>,
    directory: PendingImportDirectory,
    _upload_lock: cap_recording::upload_resume::UploadLock,
    _in_flight: crate::import::InFlightImport,
}

impl PreparedMp4Import {
    fn commit_if_idle(
        pending: &mut Option<Self>,
        phase: Phase,
        latest: &ProjectConfiguration,
    ) -> Result<Option<ProjectConfiguration>, String> {
        if phase != Phase::Idle {
            return Ok(None);
        }
        pending
            .take()
            .map(|prepared| prepared.commit(latest))
            .transpose()
    }

    fn prepare(
        target: &Path,
        source: &Path,
        config: &ProjectConfiguration,
        cancelled: Arc<AtomicBool>,
        in_flight: crate::import::InFlightImport,
    ) -> Result<Self, String> {
        if cancelled.load(Ordering::Acquire) {
            return Err(tr::editor::clips::error::cancelled().to_string());
        }
        let target = target.canonicalize().map_err(|error| error.to_string())?;
        let upload_lock = cap_recording::upload_resume::UploadLock::acquire(&target)
            .map_err(tr::editor::clips::error::in_use)?;
        let original_meta =
            std::fs::read(target.join("recording-meta.json")).map_err(|error| error.to_string())?;
        let mut meta = RecordingMeta::load_for_project(&target)
            .map_err(|error| format!("Failed to load target project metadata: {error}"))?;
        let RecordingMetaInner::Studio(studio) = &meta.inner else {
            return Err(tr::editor::clips::error::instant_target().to_string());
        };
        if !matches!(studio.status(), StudioRecordingStatus::Complete) {
            return Err(tr::editor::clips::error::unfinished_target().to_string());
        }
        let segments = ensure_multiple_segments(&mut meta)?.segments.clone();
        let fallback_timeline = if config.timeline.is_none() {
            let mut fallback = ProjectConfiguration::default();
            Some(ensure_project_timeline(&mut fallback, &target, &segments)?.clone())
        } else {
            None
        };
        if cancelled.load(Ordering::Acquire) {
            return Err(tr::editor::clips::error::cancelled().to_string());
        }
        let index = u32::try_from(segments.len()).map_err(|error| error.to_string())?;
        let (directory, relative) = unique_segment_dir(&target, index)?;
        let directory = PendingImportDirectory {
            path: directory,
            retain: false,
        };
        let display_path = directory.path.join("display.mp4");
        let audio_path = directory.path.join("audio.ogg");
        let (fps, sample_rate) = crate::import::transcode_editor_video(
            source,
            &display_path,
            &audio_path,
            &target,
            &cancelled,
        )?;
        let duration = get_video_duration_secs(&display_path)?;
        if !duration.is_finite() || duration <= 0.0 {
            return Err(tr::editor::clips::error::no_duration().to_string());
        }
        let system_audio = sample_rate.map(|_| AudioMeta {
            path: format!("{relative}/audio.ogg").into(),
            start_time: Some(0.0),
            device_id: None,
            gap_summary: None,
            digital_silence_ms: None,
        });
        Ok(Self {
            target,
            original_meta,
            meta,
            fallback_timeline,
            segment: MultipleSegment {
                display: VideoMeta {
                    path: format!("{relative}/display.mp4").into(),
                    fps,
                    start_time: Some(0.0),
                    device_id: None,
                },
                camera: None,
                mic: None,
                system_audio,
                cursor: None,
                keyboard: None,
                display_notch: None,
                audio_only: false,
                cursor_shape_version: None,
            },
            name: imported_clip_name(source),
            duration,
            cancelled,
            directory,
            _upload_lock: upload_lock,
            _in_flight: in_flight,
        })
    }

    fn commit(self, latest: &ProjectConfiguration) -> Result<ProjectConfiguration, String> {
        self.commit_with(latest, |config, path| config.write(path))
    }

    fn commit_with(
        mut self,
        latest: &ProjectConfiguration,
        write_config: impl FnOnce(&ProjectConfiguration, &Path) -> std::io::Result<()>,
    ) -> Result<ProjectConfiguration, String> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(tr::editor::clips::error::cancelled().to_string());
        }
        let meta_path = self.target.join("recording-meta.json");
        if std::fs::read(&meta_path).map_err(|error| error.to_string())? != self.original_meta {
            return Err(
                "Recording metadata changed during import; the original project was retained"
                    .to_string(),
            );
        }
        let mut config = latest.clone();
        clear_untouched_canvas(&self.meta, &mut config);
        let inner = ensure_multiple_segments(&mut self.meta)?;
        let index = u32::try_from(inner.segments.len()).map_err(|error| error.to_string())?;
        inner.segments.push(self.segment.clone());
        if config.timeline.is_none() {
            config.timeline = self.fallback_timeline.clone();
        }
        let timeline = config.timeline.as_mut().ok_or("Missing project timeline")?;
        timeline.segments.push(TimelineSegment {
            recording_clip: index,
            timescale: 1.0,
            start: 0.0,
            end: self.duration,
            name: self.name.clone(),
            speed_audio_mode: None,
            hide_cursor: None,
            voice_eq: None,
            volume: None,
        });
        add_clip_configs(&mut config, index, std::slice::from_ref(&self.segment));
        config.validate().map_err(|error| error.to_string())?;
        let backup_path = self
            .directory
            .path
            .join("recording-meta-before-import.json");
        let mut backup = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&backup_path)
            .map_err(|error| error.to_string())?;
        backup
            .write_all(&self.original_meta)
            .map_err(|error| error.to_string())?;
        backup
            .set_permissions(
                std::fs::metadata(&meta_path)
                    .map_err(|error| error.to_string())?
                    .permissions(),
            )
            .map_err(|error| error.to_string())?;
        backup.sync_all().map_err(|error| error.to_string())?;
        drop(backup);
        self.directory.retain = true;
        self.meta
            .save_for_project()
            .map_err(|error| format!("Failed to save project metadata: {error:?}"))?;
        if let Err(error) = write_config(&config, &self.target) {
            let published =
                serde_json::to_vec_pretty(&self.meta).map_err(|error| error.to_string())?;
            if std::fs::read(&meta_path).is_ok_and(|bytes| bytes == published) {
                if let Err(restore_error) = std::fs::rename(&backup_path, &meta_path) {
                    return Err(format!(
                        "Failed to save imported clip: {error}; metadata backup retained at {}: {restore_error}",
                        backup_path.display()
                    ));
                }
            } else {
                return Err(format!(
                    "Failed to save imported clip: {error}; recording changed, so metadata backup was retained at {}",
                    backup_path.display()
                ));
            }
            return Err(format!("Failed to save project config: {error}"));
        }
        if let Err(error) = std::fs::remove_file(&backup_path) {
            tracing::warn!(%error, path = %backup_path.display(), "could not remove completed import backup");
        }
        Ok(config)
    }
}

/// What the "Existing recording" dialog asks the OS for. A `.cap` recording
/// is a package only on macOS, where the open panel returns it like a file.
/// On Windows and Linux it is a plain folder: a file dialog filtered to
/// `*.cap` opens the folder instead of returning it, and nothing inside
/// matches the filter, so the recording can never be chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExistingRecordingPicker {
    Package,
    Folder,
}

const fn existing_recording_picker(macos: bool) -> ExistingRecordingPicker {
    if macos {
        ExistingRecordingPicker::Package
    } else {
        ExistingRecordingPicker::Folder
    }
}

/// `getExistingRecordingPickerOptions` (`ED/existing-recording-picker.ts`):
/// a `.cap` filter on macOS, a directory picker elsewhere, rooted at the
/// recordings directory where the dialog supports one.
async fn pick_existing_recording_path(_cx: &mut gpui::AsyncWindowContext) -> Option<PathBuf> {
    match existing_recording_picker(cfg!(target_os = "macos")) {
        ExistingRecordingPicker::Package => crate::platform::open_image_panel(&["cap"]),
        ExistingRecordingPicker::Folder => {
            let root = crate::recording::recordings_dir();
            #[cfg(target_os = "linux")]
            {
                crate::platform::open_folder_panel_async(Some(root), _cx).await
            }
            #[cfg(not(target_os = "linux"))]
            {
                rfd::FileDialog::new().set_directory(root).pick_folder()
            }
        }
    }
}

/// `toast.error(\`Failed to import clip: ...\`)` (`:520`), as the blocking
/// dialog this app uses where the webview has toasts.
fn imported_clip_name(source: &Path) -> Option<String> {
    let stem = source.file_stem()?.to_string_lossy();
    let name = stem.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn show_import_error(message: &str) {
    let title = tr::editor::clips::import_error_title();
    let description = tr::editor::clips::import_error(message);
    // rfd shows Linux message dialogs through zenity and shows nothing
    // without it, so a folder that is not a recording would import nothing
    // and say nothing.
    #[cfg(target_os = "linux")]
    if !crate::linux_dialog::zenity_available()
        && crate::linux_dialog::show(&crate::linux_dialog::Request {
            title: title.to_string(),
            message: description.to_string(),
            accept: tr::common::ok().to_string(),
            cancel: None,
            cancel_filled: false,
        })
        .is_some()
    {
        return;
    }
    let _ = rfd::MessageDialog::new()
        .set_title(title)
        .set_description(description)
        .set_level(rfd::MessageLevel::Error)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// `toast.error(\`Failed to add clip: ...\`)` (`Editor.tsx:332-333`), same
/// stand-in.
fn show_append_error(message: &str) {
    let _ = rfd::MessageDialog::new()
        .set_title(tr::editor::clips::append_error_title())
        .set_description(tr::editor::clips::append_error(message))
        .set_level(rfd::MessageLevel::Error)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

// ---------------------------------------------------------------------------
// Thumbnail decode -- `decode_clip_thumbnail`
// (`src-tauri/src/clip_thumbnails.rs:67-215`), minus the JPEG cache: the
// frame goes straight into a `RenderImage` and lives in [`ClipsState`].
// ---------------------------------------------------------------------------

/// 96px cards at 2x (`w-24` at `ClipsSidebar.tsx:881`).
const THUMB_MAX_WIDTH: u32 = 192;
const SEEK_DECODE_PACKET_LIMIT: usize = 4096;
const THUMB_DECODE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const FORWARD_STEP_FALLBACK_US: i64 = 350_000;

fn normalize_thumbnail_time(time: f64) -> f64 {
    if time.is_finite() {
        time.max(0.0)
    } else if time == f64::INFINITY {
        f64::MAX
    } else {
        0.0
    }
}

fn resolve_segment_display_path(
    meta: &RecordingMeta,
    recording_segment: u32,
) -> Result<PathBuf, String> {
    let RecordingMetaInner::Studio(studio) = &meta.inner else {
        return Err("Clip thumbnails are only available for studio recordings".to_string());
    };
    match studio.as_ref() {
        StudioRecordingMeta::SingleSegment { segment } => Ok(meta.path(&segment.display.path)),
        StudioRecordingMeta::MultipleSegments { inner } => {
            let segment = inner
                .segments
                .get(recording_segment as usize)
                .ok_or_else(|| format!("Recording segment {recording_segment} not found"))?;
            Ok(meta.path(&segment.display.path))
        }
    }
}

fn thumbnail_batch_parallelism(request_count: usize, cpus: usize) -> (usize, i32) {
    let cpus = cpus.max(1);
    if request_count <= 1 {
        return (1, cpus.clamp(1, 4) as i32);
    }
    let workers = (cpus / 2).clamp(1, 4).min(request_count);
    let threads_per_worker = (cpus / workers).clamp(1, 4) as i32;
    (workers, threads_per_worker)
}

fn configure_thumbnail_decoder_threading(
    context: &mut ffmpeg::codec::context::Context,
    thread_count: i32,
) {
    let thread_count = thread_count.max(1);
    let thread_type = if thread_count > 1 {
        ffmpeg::ffi::FF_THREAD_FRAME | ffmpeg::ffi::FF_THREAD_SLICE
    } else {
        0
    };
    unsafe {
        let codec_ctx = context.as_mut_ptr();
        if !codec_ctx.is_null() {
            (*codec_ctx).thread_count = thread_count;
            (*codec_ctx).thread_type = thread_type;
        }
    }
}

fn drain_thumbnail_queue(
    project_path: &Path,
    worker: &ThumbnailBatchWorker,
    tx: &flume::Sender<(ThumbKey, Result<Arc<RenderImage>, String>)>,
) {
    let mut fallback_meta: Option<Result<RecordingMeta, String>> = None;

    loop {
        if worker.cancelled.load(Ordering::Acquire) {
            break;
        }

        let batch = {
            let mut pending = worker
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if pending.is_empty() {
                break;
            }
            std::mem::take(&mut *pending)
        };

        let mut resolved: Vec<(ThumbKey, f64, PathBuf)> = Vec::with_capacity(batch.len());
        for request in batch {
            let path_result = match request.display_path {
                Some(path) => Ok(path),
                None => {
                    let meta = fallback_meta.get_or_insert_with(|| {
                        RecordingMeta::load_for_project(project_path)
                            .map_err(|error| format!("Failed to load recording meta: {error}"))
                    });
                    match meta {
                        Ok(meta) => resolve_segment_display_path(meta, request.key.0),
                        Err(err) => Err(err.clone()),
                    }
                }
            };
            match path_result {
                Ok(path) => resolved.push((request.key, request.start, path)),
                Err(error) => {
                    if tx.send((request.key, Err(error))).is_err() {
                        return;
                    }
                }
            }
        }

        if resolved.is_empty() {
            continue;
        }

        resolved.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.1.total_cmp(&b.1)));

        let cpus = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(4);
        let (worker_count, threads_per_worker) = thumbnail_batch_parallelism(resolved.len(), cpus);

        if worker_count <= 1 {
            decode_thumbnail_chunk(&resolved, threads_per_worker, &worker.cancelled, tx);
        } else {
            let chunk_size = resolved.len().div_ceil(worker_count);
            std::thread::scope(|scope| {
                let mut chunks = resolved.chunks(chunk_size);
                let first = chunks.next();
                let mut fallback_chunks = Vec::new();
                for chunk in chunks {
                    let spawn_result = std::thread::Builder::new()
                        .name("cap-clip-thumb".into())
                        .spawn_scoped(scope, move || {
                            decode_thumbnail_chunk(
                                chunk,
                                threads_per_worker,
                                &worker.cancelled,
                                tx,
                            );
                        });
                    if spawn_result.is_err() {
                        fallback_chunks.push(chunk);
                    }
                }
                if let Some(chunk) = first {
                    decode_thumbnail_chunk(chunk, threads_per_worker, &worker.cancelled, tx);
                }
                for chunk in fallback_chunks {
                    decode_thumbnail_chunk(chunk, threads_per_worker, &worker.cancelled, tx);
                }
            });
        }
    }
}

fn decode_thumbnail_chunk(
    chunk: &[(ThumbKey, f64, PathBuf)],
    threads: i32,
    cancelled: &AtomicBool,
    tx: &flume::Sender<(ThumbKey, Result<Arc<RenderImage>, String>)>,
) {
    let mut session: Option<ThumbnailDecoderSession> = None;

    for (key, start, display_path) in chunk {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        if session
            .as_ref()
            .is_none_or(|active| active.path() != display_path.as_path())
        {
            session = None;
            match ThumbnailDecoderSession::open(display_path, threads) {
                Ok(opened) => session = Some(opened),
                Err(error) => {
                    if tx.send((*key, Err(error))).is_err() {
                        break;
                    }
                    continue;
                }
            }
        }

        let decoded = session
            .as_mut()
            .expect("session initialized")
            .decode_at(*start);
        if decoded.is_err() {
            session = None;
        }
        if tx.send((*key, decoded)).is_err() {
            break;
        }
    }
}

enum DrainFramesOutcome {
    Continue,
    ReachedTarget,
    Eof,
}

struct ThumbnailDecoderSession {
    path: PathBuf,
    ictx: ffmpeg::format::context::Input,
    stream_index: usize,
    stream_time_base: ffmpeg::Rational,
    stream_start: i64,
    decoder: ffmpeg::decoder::Video,
    scaler: ffmpeg::software::scaling::Context,
    frame: ffmpeg::frame::Video,
    decoded: ffmpeg::frame::Video,
    bgra_frame: ffmpeg::frame::Video,
    last_frame_pts: Option<i64>,
    prev_frame_pts: Option<i64>,
    current_gop_kf_ts: Option<i64>,
    at_stream_start: bool,
    eof_sent: bool,
    eof_drained: bool,
    needs_seek: bool,
}

impl ThumbnailDecoderSession {
    fn open(input: &Path, thread_count: i32) -> Result<Self, String> {
        let ictx =
            ffmpeg::format::input(input).map_err(|e| format!("Failed to open video: {e}"))?;

        let stream = ictx
            .streams()
            .best(ffmpeg::media::Type::Video)
            .ok_or("No video stream found")?;
        let stream_index = stream.index();
        let stream_time_base = stream.time_base();
        if stream_time_base.numerator() <= 0 || stream_time_base.denominator() <= 0 {
            return Err("Invalid video stream time base".to_string());
        }
        let stream_start = match stream.start_time() {
            ffmpeg::ffi::AV_NOPTS_VALUE => 0,
            timestamp => timestamp,
        };

        let mut context = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .map_err(|e| e.to_string())?;
        configure_thumbnail_decoder_threading(&mut context, thread_count);
        let decoder = context.decoder().video().map_err(|e| e.to_string())?;

        let src_width = decoder.width();
        let src_height = decoder.height();
        if src_width == 0 || src_height == 0 {
            return Err("Invalid video dimensions".to_string());
        }

        let scale = (THUMB_MAX_WIDTH as f32 / src_width as f32).min(1.0);
        let target_width = ((src_width as f32 * scale).round() as u32).max(1);
        let target_height = ((src_height as f32 * scale).round() as u32).max(1);

        // Straight to BGRA: gpui's sprite atlas wants BGRA bytes, the same reason
        // `decode_poster` channel-swaps its RGBA (`editor_window.rs:423-443`).
        let scaler = ffmpeg::software::scaling::context::Context::get(
            decoder.format(),
            src_width,
            src_height,
            ffmpeg::format::Pixel::BGRA,
            target_width,
            target_height,
            ffmpeg::software::scaling::flag::Flags::BILINEAR,
        )
        .map_err(|e| e.to_string())?;

        Ok(Self {
            path: input.to_path_buf(),
            ictx,
            stream_index,
            stream_time_base,
            stream_start,
            decoder,
            scaler,
            frame: ffmpeg::frame::Video::empty(),
            decoded: ffmpeg::frame::Video::empty(),
            bgra_frame: ffmpeg::frame::Video::empty(),
            last_frame_pts: None,
            prev_frame_pts: None,
            current_gop_kf_ts: None,
            at_stream_start: true,
            eof_sent: false,
            eof_drained: false,
            needs_seek: false,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn preceding_keyframe_timestamp(&mut self, target_timestamp: i64) -> Option<i64> {
        let mut stream = self.ictx.stream_mut(self.stream_index)?;
        let stream_ptr = unsafe { stream.as_mut_ptr() };
        if stream_ptr.is_null() {
            return None;
        }
        let entry = unsafe {
            ffmpeg::ffi::avformat_index_get_entry_from_timestamp(
                stream_ptr,
                target_timestamp,
                ffmpeg::ffi::AVSEEK_FLAG_BACKWARD,
            )
        };
        if entry.is_null() {
            return None;
        }
        let timestamp = unsafe { (*entry).timestamp };
        (timestamp != ffmpeg::ffi::AV_NOPTS_VALUE).then_some(timestamp)
    }

    fn can_forward_step(
        &self,
        last_pts: i64,
        target_timestamp: i64,
        target_kf_ts: Option<i64>,
    ) -> bool {
        use ffmpeg::rescale::Rescale;

        if self.needs_seek || self.eof_sent || target_timestamp <= last_pts {
            return false;
        }
        if let (Some(current_kf), Some(target_kf)) = (self.current_gop_kf_ts, target_kf_ts) {
            return target_kf == current_kf;
        }
        let fallback_window =
            FORWARD_STEP_FALLBACK_US.rescale((1, 1_000_000), self.stream_time_base);
        fallback_window != ffmpeg::ffi::AV_NOPTS_VALUE
            && target_timestamp.saturating_sub(last_pts) <= fallback_window
    }

    fn invalidate_position(&mut self) {
        self.last_frame_pts = None;
        self.prev_frame_pts = None;
        self.current_gop_kf_ts = None;
        self.at_stream_start = false;
        self.eof_sent = false;
        self.eof_drained = false;
        self.needs_seek = true;
    }

    fn drain_decoder_frames(
        &mut self,
        target_timestamp: i64,
        got_frame: &mut bool,
        packets_tried: usize,
        packet_limit: usize,
        decode_started: std::time::Instant,
        timeout: std::time::Duration,
    ) -> Result<DrainFramesOutcome, String> {
        loop {
            if decode_started.elapsed() >= timeout {
                self.invalidate_position();
                return Err("Thumbnail decode time budget exhausted".to_string());
            }
            match self.decoder.receive_frame(&mut self.decoded) {
                Ok(()) => {
                    self.prev_frame_pts = self.last_frame_pts;
                    std::mem::swap(&mut self.frame, &mut self.decoded);
                    self.last_frame_pts = thumbnail_frame_timestamp(&self.frame);
                    *got_frame = true;
                    if thumbnail_frame_reaches_target(&self.frame, target_timestamp) {
                        return Ok(DrainFramesOutcome::ReachedTarget);
                    }
                }
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => {
                    return Ok(DrainFramesOutcome::Continue);
                }
                Err(ffmpeg::Error::Eof) => {
                    self.eof_drained = true;
                    return Ok(DrainFramesOutcome::Eof);
                }
                Err(e) => {
                    if packets_tried >= packet_limit {
                        self.invalidate_position();
                        return Err(format!("Failed to decode frame: {e}"));
                    }
                    return Ok(DrainFramesOutcome::Continue);
                }
            }
        }
    }

    fn render_current_frame(&mut self) -> Result<Arc<RenderImage>, String> {
        self.scaler
            .run(&self.frame, &mut self.bgra_frame)
            .map_err(|e| e.to_string())?;

        let width = self.bgra_frame.width() as usize;
        let height = self.bgra_frame.height() as usize;
        let src_stride = self.bgra_frame.stride(0);
        let dst_stride = width
            .checked_mul(4)
            .ok_or_else(|| "Thumbnail dimensions overflowed stride".to_string())?;
        if src_stride < dst_stride {
            return Err(format!(
                "Unexpected BGRA stride: src_stride={src_stride}, expected >= {dst_stride}"
            ));
        }
        let buffer = cap_gpui_kernels::frame::copy_rows(
            self.bgra_frame.data(0),
            dst_stride,
            src_stride,
            height,
            false,
        )
        .ok_or_else(|| "Failed to build thumbnail image".to_string())?;

        let image = image::RgbaImage::from_raw(width as u32, height as u32, buffer)
            .ok_or("Failed to build thumbnail image")?;
        Ok(Arc::new(RenderImage::new(smallvec::smallvec![
            image::Frame::new(image)
        ])))
    }

    fn decode_at(&mut self, time: f64) -> Result<Arc<RenderImage>, String> {
        self.decode_at_with_budget(time, SEEK_DECODE_PACKET_LIMIT, THUMB_DECODE_TIMEOUT)
    }

    fn decode_at_with_budget(
        &mut self,
        time: f64,
        packet_limit: usize,
        timeout: std::time::Duration,
    ) -> Result<Arc<RenderImage>, String> {
        use ffmpeg::rescale::{Rescale, TIME_BASE};

        let decode_started = std::time::Instant::now();
        let time = normalize_thumbnail_time(time);
        let position_us = (time * 1_000_000.0).min(i64::MAX as f64) as i64;
        let rescaled_target = position_us.rescale((1, 1_000_000), self.stream_time_base);
        let target_timestamp = if rescaled_target == ffmpeg::ffi::AV_NOPTS_VALUE {
            i64::MAX
        } else {
            rescaled_target.saturating_add(self.stream_start)
        };
        let seek_target = match target_timestamp.rescale(self.stream_time_base, TIME_BASE) {
            ffmpeg::ffi::AV_NOPTS_VALUE => position_us,
            ts => ts,
        };
        let seek_stream_ts = match seek_target.rescale(TIME_BASE, self.stream_time_base) {
            ffmpeg::ffi::AV_NOPTS_VALUE => target_timestamp,
            ts => ts,
        };
        let target_kf_ts = self.preceding_keyframe_timestamp(seek_stream_ts);

        if !self.needs_seek
            && let Some(last_pts) = self.last_frame_pts
        {
            let matches_current_frame = (target_timestamp <= last_pts
                && (self
                    .prev_frame_pts
                    .is_some_and(|prev| prev < target_timestamp)
                    || (self.at_stream_start && self.prev_frame_pts.is_none())))
                || (self.eof_drained && target_timestamp > last_pts);
            if matches_current_frame {
                if decode_started.elapsed() >= timeout {
                    return Err("Thumbnail decode time budget exhausted".to_string());
                }
                return self.render_current_frame();
            }
        }

        let forward_step = self.last_frame_pts.is_some_and(|last_pts| {
            self.can_forward_step(last_pts, target_timestamp, target_kf_ts)
        });

        let mut got_frame = forward_step;
        let mut reached_target = false;
        let mut decoder_finished = false;
        let mut packets_tried = 0usize;

        if !forward_step {
            let fresh_at_zero = self.last_frame_pts.is_none()
                && self.at_stream_start
                && !self.needs_seek
                && time == 0.0;
            if fresh_at_zero {
                self.current_gop_kf_ts = target_kf_ts;
            } else {
                self.decoder.flush();
                let seek_result = self.ictx.seek(seek_target, ..seek_target).or_else(|error| {
                    if time == 0.0 {
                        self.ictx.seek(seek_target, ..)
                    } else {
                        Err(error)
                    }
                });
                if let Err(e) = seek_result {
                    self.invalidate_position();
                    return Err(format!("Failed to seek to {position_us}us: {e}"));
                }
                self.last_frame_pts = None;
                self.prev_frame_pts = None;
                self.current_gop_kf_ts = target_kf_ts;
                self.at_stream_start = time == 0.0;
                self.eof_sent = false;
                self.eof_drained = false;
                self.needs_seek = false;
            }
        } else {
            if target_kf_ts.is_some() {
                self.current_gop_kf_ts = target_kf_ts;
            }
            // Frame-threaded decoding buffers packets ahead of the last returned frame,
            // so drain ready frames before pulling more packets from the demuxer.
            match self.drain_decoder_frames(
                target_timestamp,
                &mut got_frame,
                packets_tried,
                packet_limit,
                decode_started,
                timeout,
            )? {
                DrainFramesOutcome::ReachedTarget => reached_target = true,
                DrainFramesOutcome::Eof => decoder_finished = true,
                DrainFramesOutcome::Continue => {}
            }
        }

        if !reached_target && !decoder_finished {
            'outer: loop {
                if decode_started.elapsed() >= timeout {
                    self.invalidate_position();
                    return Err("Thumbnail decode time budget exhausted".to_string());
                }
                let mut packet = ffmpeg::Packet::empty();
                match packet.read(&mut self.ictx) {
                    Ok(()) => {}
                    Err(ffmpeg::Error::Eof) => break,
                    Err(_) => {
                        packets_tried += 1;
                        if packets_tried >= packet_limit {
                            self.invalidate_position();
                            return Err("Thumbnail decode packet budget exhausted".to_string());
                        }
                        continue;
                    }
                }
                if packet.stream() != self.stream_index {
                    continue;
                }

                packets_tried += 1;

                match self.decoder.send_packet(&packet) {
                    Ok(()) => {}
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => {
                        match self.drain_decoder_frames(
                            target_timestamp,
                            &mut got_frame,
                            packets_tried,
                            packet_limit,
                            decode_started,
                            timeout,
                        )? {
                            DrainFramesOutcome::ReachedTarget => {
                                reached_target = true;
                                break 'outer;
                            }
                            DrainFramesOutcome::Eof => {
                                decoder_finished = true;
                                break 'outer;
                            }
                            DrainFramesOutcome::Continue => {}
                        }
                        if self.decoder.send_packet(&packet).is_err() {
                            if packets_tried >= packet_limit {
                                self.invalidate_position();
                                return Err("Thumbnail decode packet budget exhausted".to_string());
                            }
                            continue;
                        }
                    }
                    Err(_) => {
                        if packets_tried >= packet_limit {
                            self.invalidate_position();
                            return Err("Thumbnail decode packet budget exhausted".to_string());
                        }
                        continue;
                    }
                }

                match self.drain_decoder_frames(
                    target_timestamp,
                    &mut got_frame,
                    packets_tried,
                    packet_limit,
                    decode_started,
                    timeout,
                )? {
                    DrainFramesOutcome::ReachedTarget => {
                        reached_target = true;
                        break 'outer;
                    }
                    DrainFramesOutcome::Eof => {
                        decoder_finished = true;
                        break 'outer;
                    }
                    DrainFramesOutcome::Continue => {}
                }

                if packets_tried >= packet_limit {
                    self.invalidate_position();
                    return Err("Thumbnail decode packet budget exhausted".to_string());
                }
            }
        }

        if !reached_target && !decoder_finished {
            self.eof_sent = true;
            if let Err(e) = self.decoder.send_eof() {
                self.invalidate_position();
                return Err(format!("Failed to flush decoder: {e}"));
            }
            loop {
                if decode_started.elapsed() >= timeout {
                    self.invalidate_position();
                    return Err("Thumbnail decode time budget exhausted".to_string());
                }
                match self.decoder.receive_frame(&mut self.decoded) {
                    Ok(()) => {
                        self.prev_frame_pts = self.last_frame_pts;
                        std::mem::swap(&mut self.frame, &mut self.decoded);
                        self.last_frame_pts = thumbnail_frame_timestamp(&self.frame);
                        got_frame = true;
                        if thumbnail_frame_reaches_target(&self.frame, target_timestamp) {
                            break;
                        }
                    }
                    Err(ffmpeg::Error::Eof) => {
                        self.eof_drained = true;
                        break;
                    }
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
                    Err(e) => {
                        self.invalidate_position();
                        return Err(format!("Failed to flush decoder: {e}"));
                    }
                }
            }
        }

        if !got_frame {
            self.invalidate_position();
            return Err("No decodable frames found".to_string());
        }

        self.render_current_frame()
    }
}

#[cfg(test)]
fn decode_thumbnail_frame(input: &Path, time: f64) -> Result<Arc<RenderImage>, String> {
    decode_thumbnail_frame_with_budget(input, time, SEEK_DECODE_PACKET_LIMIT, THUMB_DECODE_TIMEOUT)
}

#[cfg(test)]
fn decode_thumbnail_frame_with_budget(
    input: &Path,
    time: f64,
    packet_limit: usize,
    timeout: std::time::Duration,
) -> Result<Arc<RenderImage>, String> {
    let cpus = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4);
    let (_, threads) = thumbnail_batch_parallelism(1, cpus);
    ThumbnailDecoderSession::open(input, threads)?.decode_at_with_budget(
        time,
        packet_limit,
        timeout,
    )
}

fn thumbnail_frame_timestamp(frame: &ffmpeg::frame::Video) -> Option<i64> {
    frame.timestamp().or_else(|| frame.pts())
}

fn thumbnail_frame_reaches_target(frame: &ffmpeg::frame::Video, target_timestamp: i64) -> bool {
    thumbnail_frame_timestamp(frame).is_none_or(|timestamp| timestamp >= target_timestamp)
}

// ---------------------------------------------------------------------------
// "Existing recording" -- `add_existing_recording_to_editor` and its helpers
// (`apps/desktop/src-tauri/src/import.rs`), the `.cap` branch. The MP4 branch
// (`append_mp4_to_editor_project`) is the transcode pipeline `crate::import`
// owns and is not duplicated here. Relative paths travel as `String`s: the
// `relative-path` crate is `cap-project`'s dependency, not this workspace's,
// so the type can be assigned (`.into()`) but not named.
// ---------------------------------------------------------------------------

/// `import.rs:38-43` in the Tauri binary.
const VIDEO_IMPORT_EXTENSIONS: &[&str] = &["mp4", "mov", "avi", "mkv", "webm", "wmv", "m4v", "flv"];
const IMAGE_IMPORT_EXTENSIONS: &[&str] =
    &["png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff"];
const AUDIO_IMPORT_EXTENSIONS: &[&str] = &["ogg", "m4a", "mp3", "wav", "aac", "flac"];
const KEYBOARD_IMPORT_EXTENSIONS: &[&str] = &["bin", "json"];
const CURSOR_EVENTS_IMPORT_EXTENSIONS: &[&str] = &["json"];

fn has_allowed_extension(path: &str, extensions: &[&str]) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extensions
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
}

/// `is_cap_project_path` (`import.rs:160-162`).
fn is_cap_project_path(path: &Path) -> bool {
    path.is_dir() && path.join("recording-meta.json").is_file()
}

/// `same_project_path` (`import.rs:267-271`).
fn same_project_path(a: &Path, b: &Path) -> bool {
    let a = a.canonicalize().unwrap_or_else(|_| a.to_path_buf());
    let b = b.canonicalize().unwrap_or_else(|_| b.to_path_buf());
    a == b
}

/// `normalized_metadata_relative_path` (`import.rs:164-184`): reject absolute
/// paths, drive letters and `..` components before a metadata path is allowed
/// to resolve inside either bundle.
fn normalized_relative(raw: &str, asset_kind: &str) -> Result<String, String> {
    let normalized = raw.replace('\\', "/");
    if normalized.is_empty()
        || normalized.starts_with('/')
        || normalized.contains(':')
        || normalized.split('/').any(|component| component == "..")
    {
        return Err(format!(
            "Invalid {asset_kind} path in recording metadata: {normalized}"
        ));
    }
    Ok(normalized)
}

/// `source_asset_path` (`import.rs:186-221`).
fn source_asset_path(
    source_project_path: &Path,
    source_relative_path: &str,
    asset_kind: &str,
    allowed_extensions: &[&str],
) -> Result<Option<PathBuf>, String> {
    let relative = normalized_relative(source_relative_path, asset_kind)?;

    if !has_allowed_extension(&relative, allowed_extensions) {
        return Err(format!("Unsupported {asset_kind} file type: {relative}"));
    }

    let source_path = source_project_path.join(&relative);
    if !source_path.is_file() {
        return Ok(None);
    }

    let source_root = source_project_path
        .canonicalize()
        .map_err(|e| format!("Failed to resolve source project path: {e}"))?;
    let canonical = source_path
        .canonicalize()
        .map_err(|e| format!("Failed to resolve {asset_kind} path: {e}"))?;
    if !canonical.starts_with(&source_root) {
        return Err(format!(
            "{asset_kind} path escapes source project: {relative}"
        ));
    }

    Ok(Some(canonical))
}

/// A blank project that still holds only the canvas it started with gives
/// the canvas's place to the first clip imported into it, so the video starts
/// with that clip. The canvas stays in the recording, unused, and the
/// background stays the project's background.
fn clear_untouched_canvas(meta: &RecordingMeta, config: &mut ProjectConfiguration) {
    let Some(studio) = meta.studio_meta() else {
        return;
    };
    let recording_clips = match studio {
        StudioRecordingMeta::SingleSegment { .. } => 1,
        StudioRecordingMeta::MultipleSegments { inner } => inner.segments.len(),
    };
    if !crate::editor_window::blank_canvas_untouched(
        config,
        studio.is_blank(),
        studio.is_audio_only(),
        recording_clips,
        false,
    ) {
        return;
    }
    if let Some(timeline) = config.timeline.as_mut() {
        timeline.segments.clear();
        timeline.transitions.clear();
    }
}

/// `ensure_multiple_segments` (`import.rs:273-303`): normalise a
/// single-segment studio bundle into the multi-segment shape imports extend.
fn ensure_multiple_segments(meta: &mut RecordingMeta) -> Result<&mut MultipleSegments, String> {
    let RecordingMetaInner::Studio(studio_meta) = &mut meta.inner else {
        return Err(tr::editor::clips::error::instant_target().to_string());
    };

    if let StudioRecordingMeta::SingleSegment { segment } = studio_meta.as_ref() {
        let segment = segment.clone();
        **studio_meta = StudioRecordingMeta::MultipleSegments {
            inner: MultipleSegments {
                segments: vec![MultipleSegment {
                    display: segment.display,
                    camera: segment.camera,
                    mic: segment.audio,
                    system_audio: None,
                    cursor: segment.cursor,
                    keyboard: None,
                    display_notch: None,
                    audio_only: false,
                    cursor_shape_version: None,
                }],
                cursors: Cursors::default(),
                status: Some(StudioRecordingStatus::Complete),
                cursor_shape_version: 0,
                audio_only: false,
                blank: false,
            },
        };
    }

    match studio_meta.as_mut() {
        StudioRecordingMeta::MultipleSegments { inner } => Ok(inner),
        StudioRecordingMeta::SingleSegment { .. } => {
            Err("Failed to normalize project recording segments".to_string())
        }
    }
}

/// `get_media_duration` (`crates/enc-ffmpeg/src/remux.rs:543-557`), which is
/// not a dependency of this workspace.
fn media_duration_secs(path: &Path) -> Option<f64> {
    let input = ffmpeg::format::input(path).ok()?;
    let duration = input.duration();
    (duration > 0).then(|| duration as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE))
}

fn get_video_duration_secs(path: &Path) -> Result<f64, String> {
    media_duration_secs(path)
        .ok_or_else(|| format!("Could not determine video duration: {}", path.display()))
}

/// `full_timeline_for_segments` (`import.rs:311-330`).
fn full_timeline_for_segments(
    project_path: &Path,
    segments: &[MultipleSegment],
) -> Result<Vec<TimelineSegment>, String> {
    segments
        .iter()
        .enumerate()
        .map(|(index, segment)| {
            let duration =
                get_video_duration_secs(&project_path.join(segment.display.path.as_str()))?;
            Ok(TimelineSegment {
                recording_clip: index as u32,
                timescale: 1.0,
                start: 0.0,
                end: duration,
                name: None,
                speed_audio_mode: None,
                hide_cursor: None,
                voice_eq: None,
                volume: None,
            })
        })
        .collect()
}

/// `ensure_project_timeline` (`import.rs:366-390`).
fn ensure_project_timeline<'a>(
    config: &'a mut ProjectConfiguration,
    project_path: &Path,
    segments: &[MultipleSegment],
) -> Result<&'a mut TimelineConfiguration, String> {
    if config.timeline.is_none() {
        config.timeline = Some(TimelineConfiguration {
            segments: full_timeline_for_segments(project_path, segments)?,
            transitions: Vec::new(),
            zoom_segments: Vec::new(),
            scene_segments: Vec::new(),
            mask_segments: Vec::new(),
            text_segments: Vec::new(),
            caption_segments: Vec::new(),
            keyboard_segments: Vec::new(),
            audio_segments: Vec::new(),
            camera3d_segments: Vec::new(),
            style_segments: Vec::new(),
            image_segments: Vec::new(),
            shape_segments: Vec::new(),
        });
    }

    config
        .timeline
        .as_mut()
        .ok_or_else(|| "Failed to prepare project timeline".to_string())
}

/// `add_clip_configs` (`import.rs:392-412`).
fn add_clip_configs(
    config: &mut ProjectConfiguration,
    base_index: u32,
    segments: &[MultipleSegment],
) {
    for (offset, segment) in segments.iter().enumerate() {
        let index = base_index + offset as u32;
        let offsets = segment.calculate_audio_offsets();

        if let Some(existing) = config.clips.iter_mut().find(|clip| clip.index == index) {
            existing.offsets = offsets;
            existing.offsets_auto_calculated = true;
        } else {
            config.clips.push(ClipConfiguration {
                index,
                offsets,
                offsets_auto_calculated: true,
            });
        }
    }
}

/// `unique_segment_dir` (`import.rs:414-435`).
fn unique_segment_dir(project_path: &Path, index: u32) -> Result<(PathBuf, String), String> {
    let content = project_path.join("content");
    let segments_root = content.join("segments");
    for directory in [&content, &segments_root] {
        match std::fs::create_dir(directory) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if !std::fs::symlink_metadata(directory).is_ok_and(|metadata| metadata.is_dir()) {
                    return Err("Imported segment parent must be a directory".to_string());
                }
            }
            Err(error) => {
                return Err(format!(
                    "Failed to create imported segment directory: {error}"
                ));
            }
        }
    }

    let mut counter = 0;
    loop {
        let name = if counter == 0 {
            format!("segment-{index}")
        } else {
            format!("segment-{index}-import-{counter}")
        };
        let path = segments_root.join(&name);
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok((path, format!("content/segments/{name}"))),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => counter += 1,
            Err(error) => {
                return Err(format!(
                    "Failed to create imported segment directory: {error}"
                ));
            }
        }
    }
}

/// `sanitize_filename` (`import.rs:125-132`).
fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect()
}

/// `relative_file_extension` (`import.rs:437-444`).
fn relative_file_extension(path: &str, fallback: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| !ext.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

/// `relative_file_name` (`import.rs:446-453`).
fn relative_file_name(path: &str, fallback: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

/// `unique_file_name` (`import.rs:455-492`).
fn unique_file_name(dir: &Path, preferred: &str) -> String {
    let sanitized = sanitize_filename(preferred);
    let sanitized = if sanitized.is_empty() {
        "file".to_string()
    } else {
        sanitized
    };

    let path = Path::new(&sanitized);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("file")
        .to_string();
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string());

    let mut counter = 0;
    loop {
        let candidate = if counter == 0 {
            sanitized.clone()
        } else if let Some(extension) = &extension {
            format!("{stem}-{counter}.{extension}")
        } else {
            format!("{stem}-{counter}")
        };

        if !dir.join(&candidate).exists() {
            return candidate;
        }

        counter += 1;
    }
}

/// `copy_file_to_relative_path` (`import.rs:494-509`).
fn copy_file_to_relative(
    source_path: &Path,
    target_project_path: &Path,
    target_relative_path: &str,
) -> Result<(), String> {
    let target_path = target_project_path.join(target_relative_path);

    if let Some(parent) = target_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create import directory: {e}"))?;
    }

    std::fs::copy(source_path, &target_path)
        .map(|_| ())
        .map_err(|e| format!("Failed to copy {}: {e}", source_path.display()))
}

/// `probe_video_can_decode` (`crates/enc-ffmpeg/src/remux.rs:322-390`), the
/// same lean transcription `crate::import` carries.
fn probe_video_can_decode(path: &Path) -> Result<bool, String> {
    let input = ffmpeg::format::input(path).map_err(|e| format!("Failed to open file: {e}"))?;

    let input_stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| "No video stream found".to_string())?;

    let decoder_ctx = ffmpeg::codec::context::Context::from_parameters(input_stream.parameters())
        .map_err(|e| format!("Failed to create decoder context: {e}"))?;
    let mut decoder = decoder_ctx
        .decoder()
        .video()
        .map_err(|e| format!("Failed to create video decoder: {e}"))?;

    let stream_index = input_stream.index();
    let mut input =
        ffmpeg::format::input(path).map_err(|e| format!("Failed to reopen file: {e}"))?;

    let mut frame = ffmpeg::frame::Video::empty();
    let mut packets_tried = 0;
    const MAX_PACKETS: usize = 100;

    for (stream, packet) in input.packets() {
        if stream.index() != stream_index {
            continue;
        }

        packets_tried += 1;

        if let Err(e) = decoder.send_packet(&packet) {
            if packets_tried >= MAX_PACKETS {
                return Err(format!(
                    "Failed to send packet after {packets_tried} attempts: {e}"
                ));
            }
            continue;
        }

        match decoder.receive_frame(&mut frame) {
            Ok(()) => return Ok(true),
            Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => continue,
            Err(ffmpeg::Error::Eof) => break,
            Err(e) => {
                if packets_tried >= MAX_PACKETS {
                    return Err(format!(
                        "Failed to decode frame after {packets_tried} packets: {e}"
                    ));
                }
                continue;
            }
        }
    }

    if let Err(e) = decoder.send_eof() {
        return Err(format!("Failed to send EOF: {e}"));
    }

    loop {
        match decoder.receive_frame(&mut frame) {
            Ok(()) => return Ok(true),
            Err(ffmpeg::Error::Eof) => break,
            Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => continue,
            Err(e) => return Err(format!("Failed to receive frame after EOF: {e}")),
        }
    }

    Ok(false)
}

/// `copy_video_meta` (`import.rs:511-552`).
fn copy_video_meta(
    source_project_path: &Path,
    target_project_path: &Path,
    source: &VideoMeta,
    target_relative_dir: &str,
    name: &str,
    required: bool,
) -> Result<Option<VideoMeta>, String> {
    let Some(source_path) = source_asset_path(
        source_project_path,
        source.path.as_str(),
        "video",
        VIDEO_IMPORT_EXTENSIONS,
    )?
    else {
        if required {
            return Err(tr::editor::clips::error::missing_video(
                source_project_path.join(source.path.as_str()).display(),
            ));
        }
        return Ok(None);
    };

    let can_decode = probe_video_can_decode(&source_path)
        .map_err(|e| tr::editor::clips::error::cannot_decode(source_path.display(), e))?;
    if !can_decode {
        if required {
            return Err(tr::editor::clips::error::unsupported_video(
                source_path.display(),
            ));
        }
        return Ok(None);
    }

    let extension = relative_file_extension(source.path.as_str(), "mp4");
    let target_relative_path = format!("{target_relative_dir}/{name}.{extension}");
    copy_file_to_relative(&source_path, target_project_path, &target_relative_path)?;

    let mut copied = source.clone();
    copied.path = target_relative_path.as_str().into();
    Ok(Some(copied))
}

fn validate_audio_clip(source: &Path, segment: &MultipleSegment) -> Result<(), String> {
    let unreadable = || tr::editor::clips::error::unreadable_audio().to_string();
    if segment.mic.is_none() && segment.system_audio.is_none() {
        return Err(unreadable());
    }
    for track in segment.mic.iter().chain(&segment.system_audio) {
        let path = source_asset_path(
            source,
            track.path.as_str(),
            "audio",
            AUDIO_IMPORT_EXTENSIONS,
        )?
        .ok_or_else(unreadable)?;
        if track.start_time.is_some() != segment.display.start_time.is_some()
            || !ffmpeg::format::input(&path)
                .is_ok_and(|input| input.streams().best(ffmpeg::media::Type::Audio).is_some())
        {
            return Err(unreadable());
        }
    }
    Ok(())
}

/// `copy_audio_meta` (`import.rs:554-579`).
fn copy_audio_meta(
    source_project_path: &Path,
    target_project_path: &Path,
    source: &AudioMeta,
    target_relative_dir: &str,
    name: &str,
) -> Result<Option<AudioMeta>, String> {
    let Some(source_path) = source_asset_path(
        source_project_path,
        source.path.as_str(),
        "audio",
        AUDIO_IMPORT_EXTENSIONS,
    )?
    else {
        return Ok(None);
    };

    let extension = relative_file_extension(source.path.as_str(), "ogg");
    let target_relative_path = format!("{target_relative_dir}/{name}.{extension}");
    copy_file_to_relative(&source_path, target_project_path, &target_relative_path)?;

    let mut copied = source.clone();
    copied.path = target_relative_path.as_str().into();
    Ok(Some(copied))
}

/// `copy_keyboard_path` (`import.rs:581-638`): the metadata's own path when
/// it names one, else the two conventional file names next to the display
/// track.
fn copy_keyboard_path(
    source_meta: &RecordingMeta,
    source_segment: &MultipleSegment,
    target_project_path: &Path,
    target_relative_dir: &str,
) -> Result<Option<String>, String> {
    if let Some(source_relative_path) = &source_segment.keyboard {
        let file_name = relative_file_name(
            source_relative_path.as_str(),
            cap_project::KEYBOARD_EVENTS_FILE_NAME,
        );
        let Some(source_path) = source_asset_path(
            &source_meta.project_path,
            source_relative_path.as_str(),
            "keyboard events",
            KEYBOARD_IMPORT_EXTENSIONS,
        )?
        else {
            return Ok(None);
        };

        let target_relative_path =
            format!("{target_relative_dir}/{}", sanitize_filename(&file_name));
        copy_file_to_relative(&source_path, target_project_path, &target_relative_path)?;

        return Ok(Some(target_relative_path));
    }

    let Some(display_dir) = source_segment.display.path.parent() else {
        return Ok(None);
    };

    for file_name in [
        cap_project::KEYBOARD_EVENTS_FILE_NAME,
        cap_project::LEGACY_KEYBOARD_EVENTS_FILE_NAME,
    ] {
        let source_relative_path = display_dir.join(file_name);
        let Some(source_path) = source_asset_path(
            &source_meta.project_path,
            source_relative_path.as_str(),
            "keyboard events",
            KEYBOARD_IMPORT_EXTENSIONS,
        )?
        else {
            continue;
        };

        let target_relative_path =
            format!("{target_relative_dir}/{}", sanitize_filename(file_name));
        copy_file_to_relative(&source_path, target_project_path, &target_relative_path)?;

        return Ok(Some(target_relative_path));
    }

    Ok(None)
}

/// `normalize_cursors_to_correct` (`import.rs:640-662`).
fn normalize_cursors_to_correct(cursors: &mut Cursors) -> &mut HashMap<String, CursorMeta> {
    if let Cursors::Old(old) = cursors {
        let converted = old
            .iter()
            .map(|(id, path)| {
                (
                    id.clone(),
                    CursorMeta {
                        image_path: path.as_str().into(),
                        hotspot: XY::new(0.0, 0.0),
                        shape: None,
                    },
                )
            })
            .collect();
        *cursors = Cursors::Correct(converted);
    }

    match cursors {
        Cursors::Correct(map) => map,
        Cursors::Old(_) => unreachable!(),
    }
}

/// `unique_cursor_id` (`import.rs:664-687`).
fn unique_cursor_id(
    cursors: &HashMap<String, CursorMeta>,
    import_token: &str,
    source_id: &str,
) -> String {
    let source_id = if source_id.is_empty() {
        "cursor"
    } else {
        source_id
    };
    let base = format!("{import_token}-{source_id}");
    if !cursors.contains_key(&base) {
        return base;
    }

    let mut counter = 1;
    loop {
        let candidate = format!("{base}-{counter}");
        if !cursors.contains_key(&candidate) {
            return candidate;
        }
        counter += 1;
    }
}

/// `copy_source_cursor_images` (`import.rs:689-780`).
fn copy_source_cursor_images(
    source_meta: &RecordingMeta,
    source_cursors: &Cursors,
    target_project_path: &Path,
    target_cursors: &mut Cursors,
    import_token: &str,
) -> Result<HashMap<String, String>, String> {
    let target_cursor_dir = target_project_path.join("content").join("cursors");
    std::fs::create_dir_all(&target_cursor_dir)
        .map_err(|e| format!("Failed to create cursor directory: {e}"))?;

    let target_cursors = normalize_cursors_to_correct(target_cursors);
    let mut id_map = HashMap::new();

    // The `Old` arm's values are bare path strings; normalising a copy of the
    // source map first collapses the Tauri version's two near-identical loops
    // (`import.rs:703-777`) into one -- and sidesteps `CursorMeta::shape`'s
    // type, whose crate is not a dependency of this workspace.
    let mut source_cursors = source_cursors.clone();
    let source_map = normalize_cursors_to_correct(&mut source_cursors);

    for (source_id, cursor) in source_map.iter() {
        let source_relative = normalized_relative(cursor.image_path.as_str(), "cursor image")?;
        let Some(source_path) = source_asset_path(
            &source_meta.project_path,
            &source_relative,
            "cursor image",
            IMAGE_IMPORT_EXTENSIONS,
        )?
        else {
            continue;
        };

        let new_id = unique_cursor_id(target_cursors, import_token, source_id);
        let source_file_name = relative_file_name(&source_relative, "cursor.png");
        let target_file_name =
            unique_file_name(&target_cursor_dir, &format!("{new_id}-{source_file_name}"));
        let target_relative_path = format!("content/cursors/{target_file_name}");

        copy_file_to_relative(&source_path, target_project_path, &target_relative_path)?;

        target_cursors.insert(
            new_id.clone(),
            CursorMeta {
                image_path: target_relative_path.as_str().into(),
                hotspot: cursor.hotspot,
                shape: cursor.shape,
            },
        );
        id_map.insert(source_id.clone(), new_id);
    }

    Ok(id_map)
}

/// `copy_cursor_events_path` (`import.rs:782-839`): the events file follows
/// its images, with every cursor id remapped to its imported name.
fn copy_cursor_events_path(
    source_meta: &RecordingMeta,
    source_relative_path: &str,
    target_project_path: &Path,
    target_relative_dir: &str,
    cursor_id_map: &HashMap<String, String>,
) -> Result<Option<String>, String> {
    let Some(source_path) = source_asset_path(
        &source_meta.project_path,
        source_relative_path,
        "cursor events",
        CURSOR_EVENTS_IMPORT_EXTENSIONS,
    )?
    else {
        return Ok(None);
    };

    let target_relative_path = format!("{target_relative_dir}/cursor.json");
    let target_path = target_project_path.join(&target_relative_path);
    if let Some(parent) = target_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create cursor event directory: {e}"))?;
    }

    if cursor_id_map.is_empty() {
        std::fs::copy(&source_path, &target_path)
            .map(|_| ())
            .map_err(|e| format!("Failed to copy cursor events: {e}"))?;
        return Ok(Some(target_relative_path));
    }

    match CursorEvents::load_from_file(&source_path) {
        Ok(mut events) => {
            for event in &mut events.moves {
                if let Some(new_id) = cursor_id_map.get(&event.cursor_id) {
                    event.cursor_id = new_id.clone();
                }
            }
            for event in &mut events.clicks {
                if let Some(new_id) = cursor_id_map.get(&event.cursor_id) {
                    event.cursor_id = new_id.clone();
                }
            }

            let file = std::fs::File::create(&target_path)
                .map_err(|e| format!("Failed to create cursor event file: {e}"))?;
            serde_json::to_writer_pretty(file, &events)
                .map_err(|e| format!("Failed to write cursor event file: {e}"))?;
        }
        Err(_) => {
            std::fs::copy(&source_path, &target_path)
                .map(|_| ())
                .map_err(|e| format!("Failed to copy cursor events: {e}"))?;
        }
    }

    Ok(Some(target_relative_path))
}

/// `single_segment_to_multiple` (`import.rs:841-851`).
fn single_segment_to_multiple(segment: &cap_project::SingleSegment) -> MultipleSegment {
    MultipleSegment {
        display: segment.display.clone(),
        camera: segment.camera.clone(),
        mic: segment.audio.clone(),
        system_audio: None,
        cursor: segment.cursor.clone(),
        keyboard: None,
        display_notch: None,
        audio_only: false,
        cursor_shape_version: None,
    }
}

/// `studio_segments_for_import` (`import.rs:853-860`).
fn studio_segments_for_import(studio_meta: &StudioRecordingMeta) -> Vec<MultipleSegment> {
    match studio_meta {
        StudioRecordingMeta::SingleSegment { segment } => {
            vec![single_segment_to_multiple(segment)]
        }
        StudioRecordingMeta::MultipleSegments { inner } => inner.segments.clone(),
    }
}

/// `full_timeline_for_source_segments` (`import.rs:345-364`).
fn full_timeline_for_source_segments(
    source_meta: &RecordingMeta,
    segments: &[MultipleSegment],
    canvas: Option<u32>,
) -> Result<Vec<TimelineSegment>, String> {
    segments
        .iter()
        .enumerate()
        .filter(|(index, _)| canvas != Some(*index as u32))
        .map(|(index, segment)| {
            let duration = get_source_video_duration_secs(source_meta, &segment.display)?;
            if matches!(
                source_meta.studio_meta(),
                Some(StudioRecordingMeta::MultipleSegments { .. })
            ) {
                check_held_tail_media(source_meta, segment, duration, duration)?;
            }
            Ok(TimelineSegment {
                recording_clip: index as u32,
                timescale: 1.0,
                start: 0.0,
                end: duration,
                name: None,
                speed_audio_mode: None,
                hide_cursor: None,
                voice_eq: None,
                volume: None,
            })
        })
        .collect()
}

/// `get_source_video_duration_secs` (`import.rs:332-343`).
fn get_source_video_duration_secs(
    source_meta: &RecordingMeta,
    video: &VideoMeta,
) -> Result<f64, String> {
    let source_path = source_asset_path(
        &source_meta.project_path,
        video.path.as_str(),
        "video",
        VIDEO_IMPORT_EXTENSIONS,
    )?
    .ok_or_else(|| {
        tr::editor::clips::error::missing_video(
            source_meta.project_path.join(video.path.as_str()).display(),
        )
    })?;
    get_video_duration_secs(&source_path)
}

/// A source project's markers, moved onto the segments they were copied to.
/// Each gets a fresh id so it can never collide with one already in the
/// target project.
fn imported_markers(
    markers: &[cap_project::TimelineMarker],
    source_to_target_index: &HashMap<u32, u32>,
) -> Vec<cap_project::TimelineMarker> {
    markers
        .iter()
        .filter_map(|marker| {
            let target = *source_to_target_index.get(&marker.recording_clip)?;
            Some(cap_project::TimelineMarker {
                label: marker.label.clone(),
                color: marker.color.clone(),
                ..cap_project::TimelineMarker::new(target, marker.time)
            })
        })
        .collect()
}

// A dropped track can change both the trim and its limit on reload. Measured
// from the recording epoch, any surviving track's start can support the hold.
fn check_held_tail_media(
    meta: &RecordingMeta,
    segment: &MultipleSegment,
    duration: f64,
    end: f64,
) -> Result<(), String> {
    let Some(clock) = segment.latest_start_time() else {
        return Ok(());
    };
    let supports_end = |time| end <= duration + (time - clock) + cap_project::MAX_CLIP_OVERRUN_SECS;
    if segment.display.start_time.is_some_and(supports_end) || !segment.has_late_audio() {
        return Ok(());
    }
    for audio in [segment.mic.as_ref(), segment.usable_system_audio()]
        .into_iter()
        .flatten()
    {
        if audio.start_time.is_some_and(supports_end)
            && source_asset_path(
                &meta.project_path,
                audio.path.as_str(),
                "audio",
                AUDIO_IMPORT_EXTENSIONS,
            )?
            .is_some()
        {
            return Ok(());
        }
    }
    if let Some(camera) = &segment.camera
        && camera.start_time.is_some_and(supports_end)
        && let Some(path) = source_asset_path(
            &meta.project_path,
            camera.path.as_str(),
            "video",
            VIDEO_IMPORT_EXTENSIONS,
        )?
        && probe_video_can_decode(&path)?
    {
        return Ok(());
    }
    Err(tr::editor::clips::error::source_unimportable().to_string())
}

fn source_timeline_segments_for_import(
    source_meta: &RecordingMeta,
    studio: &StudioRecordingMeta,
    source_segments: &[MultipleSegment],
    config: &mut ProjectConfiguration,
    canvas: Option<u32>,
) -> Result<Vec<TimelineSegment>, String> {
    let mut durations = vec![0.0; source_segments.len()];
    if let Some(timeline) = &config.timeline {
        for clip in &timeline.segments {
            let index = clip.recording_clip as usize;
            if canvas != Some(clip.recording_clip)
                && let Some(segment) = source_segments.get(index)
                && durations[index] == 0.0
            {
                durations[index] = get_source_video_duration_secs(source_meta, &segment.display)?;
            }
        }
    }
    cap_project::migrate_late_audio_alignment(config, studio, || {
        for (duration, segment) in durations.iter_mut().zip(source_segments) {
            if *duration == 0.0 {
                *duration =
                    get_source_video_duration_secs(source_meta, &segment.display).unwrap_or(0.0);
            }
        }
        durations.clone()
    });
    if config.clips.is_empty() && source_segments.iter().any(MultipleSegment::has_late_audio) {
        config.clips = cap_editor::initial_clip_configuration(&source_meta.project_path, studio);
    }
    let Some(timeline) = config.timeline.take() else {
        return full_timeline_for_source_segments(source_meta, source_segments, canvas);
    };

    if timeline.segments.is_empty() {
        return full_timeline_for_source_segments(source_meta, source_segments, canvas);
    }

    let limits = cap_project::late_audio_trim_limits(studio, &durations);
    let mut imported_segments = Vec::new();

    for segment in timeline.segments {
        let source_index = segment.recording_clip;
        if canvas == Some(source_index) {
            continue;
        }
        let Some(&max_duration) = limits.get(source_index as usize) else {
            continue;
        };

        if max_duration <= 0.0 {
            continue;
        }

        let raw_start = if segment.start.is_finite() {
            segment.start
        } else {
            0.0
        };
        let raw_end = if segment.end.is_finite() {
            segment.end
        } else {
            max_duration
        };
        let start = raw_start.clamp(0.0, max_duration);
        let end = raw_end.clamp(start, max_duration);
        if end <= start {
            continue;
        }

        let index = source_index as usize;
        if max_duration > durations[index] {
            check_held_tail_media(source_meta, &source_segments[index], durations[index], end)?;
        }

        imported_segments.push(TimelineSegment {
            recording_clip: source_index,
            timescale: if segment.timescale.is_finite() && segment.timescale > 0.0 {
                segment.timescale
            } else {
                1.0
            },
            start,
            end,
            name: segment.name,
            speed_audio_mode: segment.speed_audio_mode,
            hide_cursor: segment.hide_cursor,
            voice_eq: segment.voice_eq,
            volume: segment.volume,
        });
    }

    if imported_segments.is_empty() {
        if canvas.is_some() {
            return Err(tr::editor::clips::error::blank_source().to_string());
        }
        full_timeline_for_source_segments(source_meta, source_segments, canvas)
    } else {
        Ok(imported_segments)
    }
}

/// `copy_source_segment` (`import.rs:933-1027`).
fn copy_source_segment(
    source_meta: &RecordingMeta,
    source_segment: &MultipleSegment,
    target_project_path: &Path,
    target_relative_dir: &str,
    cursor_id_map: &HashMap<String, String>,
) -> Result<MultipleSegment, String> {
    let audio_only = source_segment.audio_only
        || source_meta
            .studio_meta()
            .is_some_and(StudioRecordingMeta::is_audio_only);
    let source_cursor_shape_version = source_meta.studio_meta().map_or(0, |studio| {
        studio.segment_cursor_shape_version(source_segment)
    });
    let display = copy_video_meta(
        &source_meta.project_path,
        target_project_path,
        &source_segment.display,
        target_relative_dir,
        "display",
        true,
    )?
    .ok_or_else(|| "Missing display video".to_string())?;

    let camera = source_segment
        .camera
        .as_ref()
        .map(|camera| {
            copy_video_meta(
                &source_meta.project_path,
                target_project_path,
                camera,
                target_relative_dir,
                "camera",
                false,
            )
        })
        .transpose()?
        .flatten();

    let mic = source_segment
        .mic
        .as_ref()
        .map(|mic| {
            copy_audio_meta(
                &source_meta.project_path,
                target_project_path,
                mic,
                target_relative_dir,
                "mic",
            )
        })
        .transpose()?
        .flatten();

    let system_audio = source_segment
        .system_audio
        .as_ref()
        .map(|system_audio| {
            copy_audio_meta(
                &source_meta.project_path,
                target_project_path,
                system_audio,
                target_relative_dir,
                "system-audio",
            )
        })
        .transpose()?
        .flatten();

    if audio_only
        && (mic.is_none() && system_audio.is_none()
            || mic.is_some() != source_segment.mic.is_some()
            || system_audio.is_some() != source_segment.system_audio.is_some())
    {
        return Err(tr::editor::clips::error::unreadable_audio().to_string());
    }

    let cursor = source_segment
        .cursor
        .as_ref()
        .map(|cursor| {
            copy_cursor_events_path(
                source_meta,
                cursor.as_str(),
                target_project_path,
                target_relative_dir,
                cursor_id_map,
            )
        })
        .transpose()?
        .flatten();

    let keyboard = copy_keyboard_path(
        source_meta,
        source_segment,
        target_project_path,
        target_relative_dir,
    )?;

    Ok(MultipleSegment {
        display,
        camera,
        mic,
        system_audio,
        cursor: cursor.map(|path| path.as_str().into()),
        keyboard: keyboard.map(|path| path.as_str().into()),
        display_notch: source_segment.display_notch,
        audio_only,
        cursor_shape_version: Some(source_cursor_shape_version),
    })
}

/// `add_existing_recording_to_editor` +
/// `append_cap_project_to_editor_project` (`import.rs:1746-1895`), the
/// studio-`.cap` branch. Blocking; the caller runs it on the background
/// executor. Returns how many recording segments were imported.
///
/// Deviations, both erroring where the Tauri binary has machinery this app
/// does not: an instant-mode source is routed to the MP4 transcode there, and
/// an in-progress source is awaited (`wait_for_recording_ready`) rather than
/// refused.
pub(crate) fn append_cap_project_to_editor(
    target_project_path: &Path,
    source_path: &Path,
) -> Result<usize, String> {
    if same_project_path(target_project_path, source_path) {
        return Err(tr::editor::clips::error::into_itself().to_string());
    }
    if !is_cap_project_path(source_path) {
        return Err(tr::editor::clips::error::not_a_project().to_string());
    }

    let source_meta = RecordingMeta::load_for_project(source_path)
        .map_err(|e| format!("Failed to load source project metadata: {e}"))?;

    let RecordingMetaInner::Studio(source_studio_meta) = &source_meta.inner else {
        return Err(tr::editor::clips::error::instant_source().to_string());
    };
    match source_studio_meta.status() {
        StudioRecordingStatus::InProgress => {
            return Err(tr::editor::clips::error::source_recording().to_string());
        }
        StudioRecordingStatus::Failed { error } => {
            return Err(tr::editor::clips::error::source_failed(error));
        }
        StudioRecordingStatus::Complete | StudioRecordingStatus::NeedsRemux => {}
    }
    let source_segments = studio_segments_for_import(source_studio_meta);
    // A blank project's first recording is its hidden placeholder canvas;
    // copied in as a clip it would play as a stretch of black, so only the
    // recordings added to it since are taken.
    let canvas = source_studio_meta.is_blank().then_some(0);
    if canvas.is_some() && source_segments.len() < 2 {
        return Err(tr::editor::clips::error::blank_source().to_string());
    }

    let mut target_meta = RecordingMeta::load_for_project(target_project_path)
        .map_err(|e| format!("Failed to load target project metadata: {e}"))?;
    if target_meta
        .studio_meta()
        .is_some_and(StudioRecordingMeta::is_audio_only)
        && !source_studio_meta.is_audio_only()
    {
        return Err(tr::editor::clips::error::audio_only_mix().to_string());
    }

    if source_segments.is_empty() {
        return Err(tr::editor::clips::error::source_empty().to_string());
    }

    for (index, segment) in source_segments.iter().enumerate() {
        if source_studio_meta.segment_is_audio_only(index) {
            validate_audio_clip(source_path, segment)?;
        }
    }
    let mut source_config = source_meta.project_config_read_only();
    let mut source_timeline = source_timeline_segments_for_import(
        &source_meta,
        source_studio_meta,
        &source_segments,
        &mut source_config,
        canvas,
    )?;
    let source_cursors = match source_studio_meta.as_ref() {
        StudioRecordingMeta::MultipleSegments { inner } => Some(inner.cursors.clone()),
        StudioRecordingMeta::SingleSegment { .. } => None,
    };

    let mut config = ProjectConfiguration::load(target_project_path).unwrap_or_default();
    let existing_segments = {
        let inner = ensure_multiple_segments(&mut target_meta)?;
        inner.status = Some(StudioRecordingStatus::Complete);
        inner.segments.clone()
    };
    clear_untouched_canvas(&target_meta, &mut config);
    ensure_project_timeline(&mut config, target_project_path, &existing_segments)?;

    let (base_index, copied_segments, source_to_target_index) = {
        let inner = ensure_multiple_segments(&mut target_meta)?;
        inner.status = Some(StudioRecordingStatus::Complete);
        let base_index = inner.segments.len() as u32;
        // A uuid in the Tauri binary; only uniqueness matters.
        let import_token = format!(
            "import-{:x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_nanos())
                .unwrap_or_default()
        );
        let cursor_id_map = if let Some(source_cursors) = &source_cursors {
            copy_source_cursor_images(
                &source_meta,
                source_cursors,
                target_project_path,
                &mut inner.cursors,
                &import_token,
            )?
        } else {
            HashMap::new()
        };

        let mut copied_segments = Vec::new();
        let mut source_to_target_index = HashMap::new();

        for (source_index, source_segment) in source_segments.iter().enumerate() {
            if canvas == Some(source_index as u32) {
                continue;
            }
            let target_index = base_index + copied_segments.len() as u32;
            let (_, target_relative_dir) = unique_segment_dir(target_project_path, target_index)?;
            let copied_segment = copy_source_segment(
                &source_meta,
                source_segment,
                target_project_path,
                &target_relative_dir,
                &cursor_id_map,
            )?;

            inner.segments.push(copied_segment.clone());
            copied_segments.push(copied_segment);
            source_to_target_index.insert(source_index as u32, target_index);
        }

        (base_index, copied_segments, source_to_target_index)
    };

    if copied_segments.is_empty() {
        return Err(tr::editor::clips::error::source_unimportable().to_string());
    }

    add_clip_configs(&mut config, base_index, &copied_segments);
    if let StudioRecordingMeta::MultipleSegments { inner } = source_studio_meta.as_ref() {
        for (&source_index, &index) in &source_to_target_index {
            let source = &inner.segments[source_index as usize];
            let copied = &copied_segments[(index - base_index) as usize];
            if !source.has_late_audio() {
                continue;
            }
            let Some((old_start, new_start)) =
                source.latest_start_time().zip(copied.latest_start_time())
            else {
                continue;
            };
            // An optional track dropped during copying may have set the segment start.
            let shift = old_start - new_start;
            if shift != 0.0 {
                for cut in source_timeline
                    .iter_mut()
                    .filter(|cut| cut.recording_clip == source_index)
                {
                    cut.start += shift;
                    cut.end += shift;
                }
                for marker in source_config
                    .markers
                    .iter_mut()
                    .filter(|m| m.recording_clip == source_index)
                {
                    marker.time += shift;
                }
            }
            if let Some(saved) = source_config
                .clips
                .iter()
                .find(|clip| clip.index == source_index)
                && let Some(clip) = config.clips.iter_mut().find(|clip| clip.index == index)
            {
                if copied.mic.is_some() {
                    clip.offsets.mic = saved.offsets.mic - shift as f32;
                }
                if copied.system_audio.is_some() {
                    clip.offsets.system_audio = saved.offsets.system_audio - shift as f32;
                }
                clip.offsets_auto_calculated = saved.offsets_auto_calculated;
            }
        }
    }

    {
        let timeline =
            ensure_project_timeline(&mut config, target_project_path, &existing_segments)?;
        for source_segment in source_timeline {
            let Some(target_index) = source_to_target_index.get(&source_segment.recording_clip)
            else {
                continue;
            };

            timeline.segments.push(TimelineSegment {
                recording_clip: *target_index,
                timescale: source_segment.timescale,
                start: source_segment.start,
                end: source_segment.end,
                name: source_segment.name,
                speed_audio_mode: source_segment.speed_audio_mode,
                hide_cursor: source_segment.hide_cursor,
                voice_eq: source_segment.voice_eq,
                volume: source_segment.volume,
            });
        }
    }

    config.markers.extend(imported_markers(
        &source_config.markers,
        &source_to_target_index,
    ));

    target_meta
        .save_for_project()
        .map_err(|e| format!("Failed to save project metadata: {e:?}"))?;
    config
        .write(target_project_path)
        .map_err(|e| format!("Failed to save project config: {e}"))?;

    Ok(copied_segments.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[cfg(target_os = "linux")]
    mod rename_and_delete {
        use super::*;
        use gpui::Render;

        struct ClipsView {
            editor: Entity<EditorWindow>,
            _project: tempfile::TempDir,
        }

        impl Render for ClipsView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full()
            }
        }

        fn fixture(
            cx: &mut gpui::TestAppContext,
        ) -> (Entity<EditorWindow>, &mut gpui::VisualTestContext) {
            let project = tempfile::tempdir().unwrap();
            let (view, cx) = cx.add_window_view(move |window, cx| {
                let editor = cx.new(|cx| EditorWindow::new(project.path().into(), window, cx));
                ClipsView {
                    editor,
                    _project: project,
                }
            });
            (view.read_with(cx, |view, _| view.editor.clone()), cx)
        }

        fn three_clips(editor: &mut EditorWindow) {
            editor.project.timeline = Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [
                        {"recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 2.0},
                        {"recordingSegment": 0, "timescale": 1.0, "start": 2.0, "end": 4.0},
                        {"recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 6.0}
                    ],
                    "zoomSegments": []
                }))
                .unwrap(),
            );
            editor.history.record(&editor.project);
        }

        /// Deleting shifts every later clip down one index, so a rename still
        /// bound to an index when the delete lands would commit its draft
        /// onto a different clip. Without a loaded recording `edit_project`
        /// applies neither edit here; what this checks is that the delete
        /// closes the rename before it runs, through the same commit a press
        /// on another card uses.
        #[gpui::test]
        fn deleting_a_clip_ends_a_live_rename_first(cx: &mut gpui::TestAppContext) {
            for (renamed, deleted) in [(1, 0), (2, 1), (2, 2), (0, 2)] {
                let (editor, cx) = fixture(cx);
                editor.update_in(cx, |editor, window, cx| {
                    three_clips(editor);
                    editor.start_clip_rename(renamed, window, cx);
                    assert_eq!(editor.clips.editing, Some(renamed));
                    let input = editor.clips.rename_input.clone().unwrap();
                    input.update(cx, |input, cx| input.set_text("Intro".to_string(), cx));
                    editor.delete_clip(deleted, window, cx);
                    assert_eq!(
                        editor.clips.editing, None,
                        "rename of clip {renamed} still live after deleting clip {deleted}"
                    );
                });
            }
        }
    }

    #[test]
    fn appended_recordings_bring_their_markers_onto_the_copied_segments() {
        let markers = vec![
            cap_project::TimelineMarker {
                label: "Intro".into(),
                color: Some("#22c55e".into()),
                ..cap_project::TimelineMarker::new(0, 1.5)
            },
            cap_project::TimelineMarker::new(1, 0.25),
            cap_project::TimelineMarker::new(7, 3.0),
        ];
        let index = HashMap::from([(0, 4), (1, 5)]);
        let imported = imported_markers(&markers, &index);
        assert_eq!(imported.len(), 2);
        assert_eq!((imported[0].recording_clip, imported[0].time), (4, 1.5));
        assert_eq!(imported[0].label, "Intro");
        assert_eq!(imported[0].color.as_deref(), Some("#22c55e"));
        assert_ne!(imported[0].id, markers[0].id);
        assert_eq!((imported[1].recording_clip, imported[1].time), (5, 0.25));
    }

    #[test]
    fn split_thumbnails_use_requested_time_inside_keyframe_interval() {
        let fixture = ImportFixture::new(include_bytes!("../tests/data/clip-thumbnail-gop.mp4"));
        for (time, expected_channel) in [(0.0, 2), (1.5, 1), (2.5, 0), (3.0, 0)] {
            let thumbnail = decode_thumbnail_frame(&fixture.source, time).unwrap();
            let data = thumbnail.as_bytes(0).unwrap();
            let pixel = &data[..4];
            assert!(
                pixel[expected_channel] > 100,
                "requested {time}s, got {pixel:?}"
            );
            for (channel, value) in pixel[..3].iter().enumerate() {
                if channel != expected_channel {
                    assert!(*value < 20, "requested {time}s, got {pixel:?}");
                }
            }
        }
    }

    #[test]
    fn long_gop_thumbnails_reach_requested_time_and_preserve_eof_fallback() {
        let fixture =
            ImportFixture::new(include_bytes!("../tests/data/clip-thumbnail-long-gop.mp4"));
        for time in [8.5, 10.0, 11.0] {
            let thumbnail = decode_thumbnail_frame(&fixture.source, time).unwrap();
            let data = thumbnail.as_bytes(0).unwrap();
            let pixel = &data[..4];
            assert!(
                pixel[0] > 100 && pixel[1] < 20 && pixel[2] < 20,
                "requested {time}s, got {pixel:?}"
            );
        }
    }

    #[test]
    fn exhausted_decode_budget_does_not_return_partial_thumbnail() {
        let fixture =
            ImportFixture::new(include_bytes!("../tests/data/clip-thumbnail-long-gop.mp4"));
        for (packet_limit, timeout, expected_error) in [
            (240, std::time::Duration::from_secs(2), "packet budget"),
            (
                SEEK_DECODE_PACKET_LIMIT,
                std::time::Duration::ZERO,
                "time budget",
            ),
        ] {
            let result =
                decode_thumbnail_frame_with_budget(&fixture.source, 8.5, packet_limit, timeout);
            assert!(result.unwrap_err().contains(expected_error));
        }
    }

    fn decode_thumbnail_baseline_single_shot(
        input: &Path,
        time: f64,
    ) -> Result<Arc<RenderImage>, String> {
        ThumbnailDecoderSession::open(input, 1)?.decode_at(time)
    }

    #[test]
    fn reused_thumbnail_session_matches_fresh_decode_across_seeks_and_same_gop() {
        for bytes in [
            include_bytes!("../tests/data/clip-thumbnail-gop.mp4").as_slice(),
            include_bytes!("../tests/data/clip-thumbnail-long-gop.mp4").as_slice(),
        ] {
            let fixture = ImportFixture::new(bytes);
            let mut session = ThumbnailDecoderSession::open(&fixture.source, 4).unwrap();
            let timestamps = [
                0.0, 0.0, 0.25, 0.5, 1.5, 2.5, 1.5, 0.0, 3.0, 8.5, 9.9, 10.0, 11.0, 2.5, 0.1,
            ];
            for time in timestamps {
                let expected =
                    decode_thumbnail_baseline_single_shot(&fixture.source, time).unwrap();
                let actual = session.decode_at(time).unwrap();
                assert_eq!(
                    actual.as_bytes(0).unwrap(),
                    expected.as_bytes(0).unwrap(),
                    "reused session BGRA mismatch at {time}s"
                );
            }
        }
    }

    #[test]
    fn thumbnail_batch_worker_releases_file_handle_immediately_after_drain() {
        let fixture = ImportFixture::new(include_bytes!("../tests/data/clip-thumbnail-gop.mp4"));
        let worker = ThumbnailBatchWorker {
            pending: Mutex::new(vec![
                ThumbnailRequest {
                    key: (0, 2500),
                    start: 2.5,
                    display_path: Some(fixture.source.clone()),
                },
                ThumbnailRequest {
                    key: (0, 0),
                    start: 0.0,
                    display_path: Some(fixture.source.clone()),
                },
                ThumbnailRequest {
                    key: (0, 1500),
                    start: 1.5,
                    display_path: Some(fixture.source.clone()),
                },
            ]),
            cancelled: AtomicBool::new(false),
        };
        let (tx, rx) = flume::unbounded();
        drain_thumbnail_queue(&fixture.project, &worker, &tx);
        drop(tx);

        let mut results: HashMap<ThumbKey, Arc<RenderImage>> = HashMap::new();
        while let Ok((key, res)) = rx.recv() {
            results.insert(key, res.unwrap());
        }
        assert_eq!(results.len(), 3);
        for (key, time) in [((0, 0), 0.0), ((0, 1500), 1.5), ((0, 2500), 2.5)] {
            let expected = decode_thumbnail_baseline_single_shot(&fixture.source, time).unwrap();
            assert_eq!(
                results[&key].as_bytes(0).unwrap(),
                expected.as_bytes(0).unwrap()
            );
        }

        std::fs::remove_file(&fixture.source).unwrap();
        assert!(!fixture.source.exists());
    }

    #[test]
    fn corrupt_truncated_and_out_of_range_thumbnails_do_not_panic() {
        let fixture = ImportFixture::new(include_bytes!("../tests/data/clip-thumbnail-gop.mp4"));
        let mut session = ThumbnailDecoderSession::open(&fixture.source, 4).unwrap();
        let frame_zero = session.decode_at(0.0).unwrap();
        let frame_zero_bytes = frame_zero.as_bytes(0).unwrap().to_vec();
        assert!(!frame_zero_bytes.is_empty());
        for time in [-5.0, f64::NAN, -f64::NAN, f64::NEG_INFINITY, 0.0] {
            let image = session.decode_at(time).unwrap();
            assert_eq!(image.as_bytes(0).unwrap(), frame_zero_bytes.as_slice());
        }
        for time in [999_999.0, f64::INFINITY] {
            let image = session.decode_at(time).unwrap();
            assert!(!image.as_bytes(0).unwrap().is_empty());
        }

        let corrupt = fixture.root.join("corrupt.mp4");
        std::fs::write(&corrupt, b"not a valid mp4").unwrap();
        assert!(ThumbnailDecoderSession::open(&corrupt, 4).is_err());

        let raw = include_bytes!("../tests/data/clip-thumbnail-gop.mp4");
        let truncated = fixture.root.join("truncated.mp4");
        std::fs::write(&truncated, &raw[..raw.len() / 2]).unwrap();
        let _ = ThumbnailDecoderSession::open(&truncated, 4).and_then(|mut s| s.decode_at(1.5));
    }

    #[test]
    fn thumbnail_batch_parallelism_scales_with_batch_and_cpus() {
        assert_eq!(thumbnail_batch_parallelism(1, 1), (1, 1));
        assert_eq!(thumbnail_batch_parallelism(1, 16), (1, 4));
        assert_eq!(thumbnail_batch_parallelism(8, 2), (1, 2));
        assert_eq!(thumbnail_batch_parallelism(8, 4), (2, 2));
        assert_eq!(thumbnail_batch_parallelism(8, 8), (4, 2));
        assert_eq!(thumbnail_batch_parallelism(2, 16), (2, 4));
        assert_eq!(thumbnail_batch_parallelism(20, 18), (4, 4));
    }

    const MP4_WITHOUT_AUDIO: &[u8] =
        include_bytes!("../../media-server/src/__tests__/fixtures/test-no-audio.mp4");
    const MP4_WITH_AUDIO: &[u8] =
        include_bytes!("../../media-server/src/__tests__/fixtures/test-with-audio.mp4");

    struct ImportFixture {
        root: PathBuf,
        project: PathBuf,
        source: PathBuf,
        config: ProjectConfiguration,
        _imports: std::sync::MutexGuard<'static, ()>,
    }

    impl ImportFixture {
        fn new(source_bytes: &[u8]) -> Self {
            let imports = crate::import::IMPORT_TEST_LOCK.lock().unwrap();
            ffmpeg::init().unwrap();
            let root = std::env::temp_dir().join(format!(
                "cap-editor-import-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            let project = root.join("target.cap");
            let segment_dir = project.join("content/segments/segment-0");
            std::fs::create_dir_all(&segment_dir).unwrap();
            std::fs::write(segment_dir.join("display.mp4"), MP4_WITHOUT_AUDIO).unwrap();
            let source = root.join("source.mp4");
            std::fs::write(&source, source_bytes).unwrap();
            let recording_segment = MultipleSegment {
                display: VideoMeta {
                    path: "content/segments/segment-0/display.mp4".into(),
                    fps: 30,
                    start_time: Some(0.0),
                    device_id: None,
                },
                camera: None,
                mic: None,
                system_audio: None,
                cursor: None,
                keyboard: None,
                display_notch: None,
                audio_only: false,
                cursor_shape_version: None,
            };
            RecordingMeta {
                project_path: project.clone(),
                platform: Some(cap_project::Platform::default()),
                pretty_name: "Existing project".to_string(),
                sharing: None,
                inner: RecordingMetaInner::Studio(Box::new(
                    StudioRecordingMeta::MultipleSegments {
                        inner: MultipleSegments {
                            segments: vec![recording_segment.clone()],
                            cursors: Cursors::default(),
                            status: Some(StudioRecordingStatus::Complete),
                            cursor_shape_version: 0,
                            audio_only: false,
                            blank: false,
                        },
                    },
                )),
                upload: None,
            }
            .save_for_project()
            .unwrap();
            let mut config = ProjectConfiguration::default();
            config.timeline = Some(timeline(vec![segment(0, 0.0, 0.5)]));
            add_clip_configs(&mut config, 0, &[recording_segment]);
            config.write(&project).unwrap();
            Self {
                root,
                project,
                source,
                config,
                _imports: imports,
            }
        }

        fn prepare(&self, cancelled: Arc<AtomicBool>) -> PreparedMp4Import {
            PreparedMp4Import::prepare(
                &self.project,
                &self.source,
                &self.config,
                cancelled,
                crate::import::InFlightImport::begin(),
            )
            .unwrap()
        }

        fn corrupt_last_packet(&self, kind: ffmpeg::media::Type) -> Vec<u8> {
            let mut input = ffmpeg::format::input(&self.source).unwrap();
            let stream_index = input.streams().best(kind).unwrap().index();
            let packet = input
                .packets()
                .filter(|(stream, _)| stream.index() == stream_index)
                .map(|(_, packet)| packet)
                .last()
                .unwrap();
            let start = usize::try_from(packet.position()).unwrap();
            let end = start.checked_add(packet.size()).unwrap();
            let mut bytes = std::fs::read(&self.source).unwrap();
            assert!(packet.size() > 0 && end <= bytes.len());
            bytes[start..end].fill(0xff);
            drop(input);
            std::fs::write(&self.source, &bytes).unwrap();
            bytes
        }

        fn project_bytes(&self) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
            (
                std::fs::read(self.project.join("recording-meta.json")).unwrap(),
                std::fs::read(self.project.join("project-config.json")).unwrap(),
                std::fs::read(self.project.join("content/segments/segment-0/display.mp4")).unwrap(),
            )
        }
    }

    impl Drop for ImportFixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.root).unwrap();
        }
    }

    #[test]
    fn mp4_append_preserves_existing_media_and_edits_made_during_conversion() {
        for source in [MP4_WITHOUT_AUDIO, MP4_WITH_AUDIO] {
            let fixture = ImportFixture::new(source);
            let before = fixture.project_bytes();
            let prepared = fixture.prepare(Arc::new(AtomicBool::new(false)));
            let mut latest = fixture.config.clone();
            latest.background.padding = 37.0;
            latest.timeline.as_mut().unwrap().segments[0].name =
                Some("Edited during import".to_string());
            let result = prepared.commit(&latest).unwrap();
            let meta = RecordingMeta::load_for_project(&fixture.project).unwrap();
            let RecordingMetaInner::Studio(studio) = &meta.inner else {
                panic!("Expected Studio")
            };
            let StudioRecordingMeta::MultipleSegments { inner } = studio.as_ref() else {
                panic!("Expected multiple segments")
            };
            assert_eq!(inner.segments.len(), 2);
            let imported = &inner.segments[1];
            assert!(imported.camera.is_none() && imported.mic.is_none());
            assert_eq!(imported.system_audio.is_some(), source == MP4_WITH_AUDIO);
            assert!(
                cap_enc_ffmpeg::remux::probe_video_can_decode(&meta.path(&imported.display.path))
                    .unwrap()
            );
            if let Some(audio) = &imported.system_audio {
                let input = ffmpeg::format::input(&meta.path(&audio.path)).unwrap();
                assert!(input.streams().best(ffmpeg::media::Type::Audio).is_some());
                assert!(input.duration() > 0);
            }
            assert_eq!(std::fs::read(&fixture.source).unwrap(), source);
            assert_eq!(fixture.project_bytes().2, before.2);
            let timeline = result.timeline.as_ref().unwrap();
            assert_eq!(timeline.segments.len(), 2);
            assert_eq!(timeline.segments[1].recording_clip, 1);
            assert_eq!(timeline.segments[1].name.as_deref(), Some("source"));
            assert!(timeline.segments[1].end > 0.0);
            let mut without_append = result;
            let _ = without_append.timeline.as_mut().unwrap().segments.pop();
            without_append.clips.retain(|clip| clip.index != 1);
            assert_eq!(
                serde_json::to_value(without_append).unwrap(),
                serde_json::to_value(latest).unwrap()
            );
        }
    }

    #[test]
    fn mp4_publication_waits_for_capture_to_be_idle_and_uses_the_latest_edits() {
        let fixture = ImportFixture::new(MP4_WITH_AUDIO);
        let before = fixture.project_bytes();
        let mut pending = Some(fixture.prepare(Arc::new(AtomicBool::new(false))));
        for phase in [
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            assert!(
                PreparedMp4Import::commit_if_idle(&mut pending, phase, &fixture.config)
                    .unwrap()
                    .is_none()
            );
            assert!(pending.is_some());
            assert_eq!(fixture.project_bytes(), before);
        }
        let mut latest = fixture.config.clone();
        latest.background.padding = 41.0;
        let config = PreparedMp4Import::commit_if_idle(&mut pending, Phase::Idle, &latest)
            .unwrap()
            .unwrap();
        assert!(pending.is_none());
        assert_eq!(config.background.padding, 41.0);
        assert_eq!(config.timeline.unwrap().segments.len(), 2);
        assert_eq!(fixture.project_bytes().2, before.2);
        let meta = RecordingMeta::load_for_project(&fixture.project).unwrap();
        let RecordingMetaInner::Studio(studio) = meta.inner else {
            panic!("Studio expected")
        };
        let StudioRecordingMeta::MultipleSegments { inner } = studio.as_ref() else {
            panic!("Multiple segments expected")
        };
        assert_eq!(inner.segments.len(), 2);
    }

    #[test]
    fn closing_while_mp4_publication_waits_keeps_the_original_project() {
        let fixture = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let before = fixture.project_bytes();
        let cancelled = Arc::new(AtomicBool::new(false));
        let prepared = fixture.prepare(cancelled.clone());
        let directory = prepared.directory.path.clone();
        let mut clips = ClipsState::default();
        clips.import_cancelled = Some(cancelled.clone());
        clips.prepared_mp4_import = Some(prepared);
        assert!(
            PreparedMp4Import::commit_if_idle(
                &mut clips.prepared_mp4_import,
                Phase::Recording { paused: false },
                &fixture.config
            )
            .unwrap()
            .is_none()
        );
        drop(clips);
        assert!(cancelled.load(Ordering::Acquire));
        assert_eq!(fixture.project_bytes(), before);
        assert!(!directory.exists());
    }

    #[test]
    fn corrupt_video_and_audio_tails_never_publish_an_import() {
        for kind in [ffmpeg::media::Type::Video, ffmpeg::media::Type::Audio] {
            let fixture = ImportFixture::new(MP4_WITH_AUDIO);
            let before = fixture.project_bytes();
            let source = fixture.corrupt_last_packet(kind);
            let result = PreparedMp4Import::prepare(
                &fixture.project,
                &fixture.source,
                &fixture.config,
                Arc::new(AtomicBool::new(false)),
                crate::import::InFlightImport::begin(),
            );
            assert!(result.is_err(), "corrupt {kind:?} was accepted");
            assert_eq!(fixture.project_bytes(), before);
            assert_eq!(std::fs::read(&fixture.source).unwrap(), source);
        }
    }

    #[test]
    fn unsupported_audio_is_not_imported_as_a_silent_clip() {
        let mut source = MP4_WITH_AUDIO.to_vec();
        let tag = source
            .windows(4)
            .position(|bytes| bytes == b"mp4a")
            .unwrap();
        source[tag..tag + 4].copy_from_slice(b"zzzz");
        let descriptor = source
            .windows(4)
            .position(|bytes| bytes == b"esds")
            .unwrap();
        source[descriptor..descriptor + 4].copy_from_slice(b"free");
        let fixture = ImportFixture::new(&source);
        let before = fixture.project_bytes();
        let input = ffmpeg::format::input(&fixture.source).unwrap();
        let audio = input
            .streams()
            .find(|stream| stream.parameters().medium() == ffmpeg::media::Type::Audio)
            .unwrap();
        assert_eq!(audio.parameters().id(), ffmpeg::codec::Id::None);
        drop(input);
        let result = PreparedMp4Import::prepare(
            &fixture.project,
            &fixture.source,
            &fixture.config,
            Arc::new(AtomicBool::new(false)),
            crate::import::InFlightImport::begin(),
        );
        assert!(result.is_err());
        assert_eq!(fixture.project_bytes(), before);
        assert_eq!(std::fs::read(&fixture.source).unwrap(), source);
    }

    #[test]
    fn dropping_editor_state_cancels_prepared_mp4_without_publishing() {
        let fixture = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let before = fixture.project_bytes();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut clips = ClipsState::default();
        clips.import_cancelled = Some(cancelled.clone());
        let prepared = fixture.prepare(cancelled.clone());
        let directory = prepared.directory.path.clone();
        drop(clips);
        assert!(cancelled.load(Ordering::Acquire));
        assert!(prepared.commit(&fixture.config).is_err());
        assert_eq!(fixture.project_bytes(), before);
        assert_eq!(std::fs::read(&fixture.source).unwrap(), MP4_WITHOUT_AUDIO);
        assert!(!directory.exists());
    }

    #[test]
    fn invalid_mp4_import_preserves_existing_project() {
        let fixture = ImportFixture::new(b"not an MP4");
        let before = fixture.project_bytes();
        let result = PreparedMp4Import::prepare(
            &fixture.project,
            &fixture.source,
            &fixture.config,
            Arc::new(AtomicBool::new(false)),
            crate::import::InFlightImport::begin(),
        );
        assert!(result.is_err());
        assert_eq!(fixture.project_bytes(), before);
        assert_eq!(std::fs::read(&fixture.source).unwrap(), b"not an MP4");
        assert!(!fixture.project.join("content/segments/segment-1").exists());
    }

    #[test]
    fn failed_mp4_config_commit_restores_original_metadata_bytes() {
        let fixture = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let before = fixture.project_bytes();
        let prepared = fixture.prepare(Arc::new(AtomicBool::new(false)));
        let result = prepared.commit_with(&fixture.config, |_, _| {
            Err(std::io::Error::other(
                "injected project config write failure",
            ))
        });
        assert!(result.is_err());
        assert_eq!(fixture.project_bytes(), before);
        assert_eq!(std::fs::read(&fixture.source).unwrap(), MP4_WITHOUT_AUDIO);
    }

    #[test]
    fn mp4_import_refuses_metadata_changed_during_conversion() {
        let fixture = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let prepared = fixture.prepare(Arc::new(AtomicBool::new(false)));
        let mut meta = RecordingMeta::load_for_project(&fixture.project).unwrap();
        meta.pretty_name = "Changed by another operation".to_string();
        meta.save_for_project().unwrap();
        let changed = fixture.project_bytes();
        assert!(prepared.commit(&fixture.config).is_err());
        assert_eq!(fixture.project_bytes(), changed);
    }

    fn blank_target(root: &Path, with_text: bool) -> (PathBuf, ProjectConfiguration) {
        let project = root.join("blank.cap");
        cap_export::audio_project::create_blank_project(&project, "Blank").unwrap();
        let mut config = ProjectConfiguration::load(&project).unwrap();
        if with_text {
            config
                .timeline
                .as_mut()
                .unwrap()
                .text_segments
                .push(crate::style_presets::new_text_segment(1.0, 3.0, 0));
            config.write(&project).unwrap();
        }
        (project, config)
    }

    fn clip_order(project: &Path) -> Vec<u32> {
        ProjectConfiguration::load(project)
            .unwrap()
            .timeline
            .unwrap()
            .segments
            .iter()
            .map(|segment| segment.recording_clip)
            .collect()
    }

    #[test]
    fn the_first_video_takes_an_untouched_blank_canvas_place() {
        let fixture = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let (project, config) = blank_target(&fixture.root, false);
        let prepared = PreparedMp4Import::prepare(
            &project,
            &fixture.source,
            &config,
            Arc::new(AtomicBool::new(false)),
            crate::import::InFlightImport::begin(),
        )
        .unwrap();
        let committed = prepared.commit(&config).unwrap();
        assert_eq!(clip_order(&project), vec![1]);
        let timeline = committed.timeline.unwrap();
        assert_eq!(timeline.segments.len(), 1);
        assert!(
            timeline.duration() < cap_export::audio_project::BLANK_PROJECT_CLIP.as_secs_f64(),
            "{}",
            timeline.duration()
        );
        let meta = RecordingMeta::load_for_project(&project).unwrap();
        assert!(meta.studio_meta().unwrap().is_blank());
        assert!(matches!(
            committed.background.source,
            cap_project::BackgroundSource::AnimatedGradient { .. }
        ));
    }

    #[test]
    fn a_video_imported_over_content_on_the_canvas_goes_after_it() {
        let fixture = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let (project, config) = blank_target(&fixture.root, true);
        let prepared = PreparedMp4Import::prepare(
            &project,
            &fixture.source,
            &config,
            Arc::new(AtomicBool::new(false)),
            crate::import::InFlightImport::begin(),
        )
        .unwrap();
        prepared.commit(&config).unwrap();
        assert_eq!(clip_order(&project), vec![0, 1]);
    }

    #[test]
    fn an_existing_recording_takes_an_untouched_blank_canvas_place() {
        let fixture = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let (project, _) = blank_target(&fixture.root, false);
        assert_eq!(
            append_cap_project_to_editor(&project, &fixture.project).unwrap(),
            1
        );
        assert_eq!(clip_order(&project), vec![1]);

        let other = fixture.root.join("other");
        std::fs::create_dir(&other).unwrap();
        let (project, _) = blank_target(&other, true);
        append_cap_project_to_editor(&project, &fixture.project).unwrap();
        assert_eq!(clip_order(&project), vec![0, 1]);
    }

    #[test]
    fn importing_into_a_recording_keeps_its_clips() {
        let fixture = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let prepared = fixture.prepare(Arc::new(AtomicBool::new(false)));
        prepared.commit(&fixture.config).unwrap();
        assert_eq!(clip_order(&fixture.project), vec![0, 1]);
    }

    #[test]
    fn import_segment_allocation_never_recreates_a_deleted_project() {
        let fixture = ImportFixture::new(MP4_WITHOUT_AUDIO);
        std::fs::remove_dir_all(&fixture.project).unwrap();
        assert!(unique_segment_dir(&fixture.project, 1).is_err());
        assert!(!fixture.project.exists());
    }

    fn segment(recording_clip: u32, start: f64, end: f64) -> TimelineSegment {
        TimelineSegment {
            recording_clip,
            timescale: 1.0,
            start,
            end,
            name: None,
            speed_audio_mode: None,
            hide_cursor: None,
            voice_eq: None,
            volume: None,
        }
    }

    fn timeline(segments: Vec<TimelineSegment>) -> TimelineConfiguration {
        serde_json::from_value(serde_json::json!({
            "segments": [],
            "zoomSegments": []
        }))
        .map(|mut timeline: TimelineConfiguration| {
            timeline.segments = segments;
            timeline
        })
        .unwrap()
    }

    fn transition(segment_index: u32, duration: f64) -> ClipTransition {
        ClipTransition {
            segment_index,
            kind: cap_project::ClipTransitionType::CrossFade,
            duration,
        }
    }

    #[test]
    fn durations_format_like_the_source() {
        assert_eq!(format_clip_duration(0.0), "0:00");
        assert_eq!(format_clip_duration(-3.0), "0:00");
        assert_eq!(format_clip_duration(f64::NAN), "0:00");
        assert_eq!(format_clip_duration(0.4), "0:00");
        assert_eq!(format_clip_duration(0.6), "0:01");
        assert_eq!(format_clip_duration(59.6), "1:00");
        assert_eq!(format_clip_duration(75.0), "1:15");
        assert_eq!(format_clip_duration(3_599.4), "59:59");
        assert_eq!(format_clip_duration(3_599.6), "1:00:00");
        assert_eq!(format_clip_duration(3_905.0), "1:05:05");
        assert_eq!(format_clip_duration(600.0), "10:00");
    }

    /// `segmentLabel` (`ClipsSidebar.tsx:582-587`): the first piece of a
    /// recording clip is "Clip N", the later pieces "Split 1", "Split 2"...
    #[test]
    fn labels_number_clips_and_their_splits() {
        let segments = vec![
            segment(0, 0.0, 10.0),
            segment(0, 10.0, 20.0),
            segment(1, 0.0, 5.0),
            segment(0, 20.0, 30.0),
        ];
        assert_eq!(segment_label(&segments, 0), "Clip 1");
        assert_eq!(segment_label(&segments, 1), "Split 1");
        assert_eq!(segment_label(&segments, 2), "Clip 2");
        assert_eq!(segment_label(&segments, 3), "Split 2");
    }

    #[test]
    fn a_custom_name_wins_and_whitespace_does_not() {
        let mut segments = vec![segment(0, 0.0, 10.0), segment(1, 0.0, 5.0)];
        segments[0].name = Some("Intro".to_string());
        segments[1].name = Some("   ".to_string());
        assert_eq!(display_name(&segments, 0), "Intro");
        assert_eq!(display_name(&segments, 1), "Clip 2");
    }

    /// `segmentDescription` (`:598-609`): splits carry their parent clip's
    /// label ahead of the duration.
    #[test]
    fn descriptions_prefix_splits_with_the_clip_label() {
        let segments = vec![segment(0, 0.0, 90.0), segment(0, 90.0, 100.0)];
        assert_eq!(segment_description(&segments, 0), "1:30");
        assert_eq!(segment_description(&segments, 1), "Clip 1 · 0:10");
    }

    /// `moveClip`'s insertion arithmetic (`:639-642`): an insertion point
    /// after the dragged card shifts down by one once the card is removed.
    #[test]
    fn move_clip_reorders_with_the_insertion_shift() {
        let mut config = timeline(vec![
            segment(0, 0.0, 1.0),
            segment(1, 0.0, 1.0),
            segment(2, 0.0, 1.0),
        ]);
        // Drop clip 0 after clip 1 (insertion index 2 -> to = 1).
        assert!(move_clip(&mut config, 0, 2));
        let order: Vec<u32> = config
            .segments
            .iter()
            .map(|segment| segment.recording_clip)
            .collect();
        assert_eq!(order, vec![1, 0, 2]);

        // Dropping a card back onto its own slot is a no-op...
        assert!(!move_clip(&mut config, 1, 1));
        assert!(!move_clip(&mut config, 1, 2));
        // ...and out-of-range indices do nothing.
        assert!(!move_clip(&mut config, 9, 0));
    }

    #[test]
    fn move_clip_to_the_front_and_the_back() {
        let mut config = timeline(vec![
            segment(0, 0.0, 1.0),
            segment(1, 0.0, 1.0),
            segment(2, 0.0, 1.0),
        ]);
        assert!(move_clip(&mut config, 2, 0));
        let order: Vec<u32> = config
            .segments
            .iter()
            .map(|segment| segment.recording_clip)
            .collect();
        assert_eq!(order, vec![2, 0, 1]);

        assert!(move_clip(&mut config, 0, 3));
        let order: Vec<u32> = config
            .segments
            .iter()
            .map(|segment| segment.recording_clip)
            .collect();
        assert_eq!(order, vec![0, 1, 2]);
    }

    /// `transitionsAfterClipMove` (`ED/clip-transitions.ts:277-306`): a
    /// transition survives only if its two clips stay adjacent.
    #[test]
    fn moving_a_clip_keeps_only_the_transitions_whose_pairs_stay_adjacent() {
        // Order 0-1-2-3 with transitions at 1 (0|1) and 3 (2|3); moving 3 to
        // the front keeps 0|1 (now at index 2) and drops 2|3.
        let transitions = vec![transition(1, 0.5), transition(3, 0.5)];
        let (kept, dropped) = transitions_after_clip_move(4, &transitions, 3, 0);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].segment_index, 2);
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].segment_index, 3);
    }

    #[test]
    fn clip_reorder_remaps_exactly_the_surviving_pairs_for_every_move() {
        for count in 2..=15 {
            let transitions: Vec<_> = (1..count).map(|i| transition(i as u32, i as f64)).collect();
            for from in 0..count {
                for to in 0..count {
                    let mut order: Vec<_> = (0..count).collect();
                    let moved = order.remove(from);
                    order.insert(to, moved);
                    let (kept, dropped) =
                        transitions_after_clip_move(count, &transitions, from, to);
                    let expected: Vec<_> = order
                        .windows(2)
                        .enumerate()
                        .filter(|(_, pair)| pair[0] + 1 == pair[1])
                        .map(|(index, pair)| ((index + 1) as u32, pair[1] as f64))
                        .collect();
                    let actual: Vec<_> =
                        kept.iter().map(|t| (t.segment_index, t.duration)).collect();
                    assert_eq!(actual, expected);
                    assert_eq!(kept.len() + dropped.len(), count - 1);
                }
            }
        }
    }

    fn zoom_at(start: f64, end: f64) -> cap_project::ZoomSegment {
        cap_project::ZoomSegment {
            start,
            end,
            amount: 1.5,
            mode: cap_project::ZoomMode::Auto,
            glide_direction: Default::default(),
            glide_speed: 0.5,
            instant_animation: false,
            in_speed: 1.0,
            out_speed: 1.0,
            instant_in: false,
            instant_out: false,
            separate_transition_speeds: false,
            edge_snap_ratio: 0.25,
        }
    }

    #[test]
    fn clip_reorder_dropping_a_dissolve_preserves_the_voiceover_tail_after_reopen() {
        let mut clips = timeline(vec![segment(0, 0., 4.), segment(1, 0., 4.)]);
        clips.segments[1].volume = Some(0.4);
        clips.transitions = vec![transition(1, 0.5)];
        clips.audio_segments.push(edits::default_audio_segment(
            2.,
            10.,
            0,
            "assets/audio/take.wav".into(),
            "Voiceover".into(),
            Some(8.),
        ));
        let mut project = ProjectConfiguration {
            timeline: Some(clips),
            ..Default::default()
        };
        let mut history = edits::ProjectHistory::new(project.clone());
        let clips = project.timeline.as_mut().unwrap();
        assert_eq!(clips.video_duration(), 7.5);
        assert!(move_clip(clips, 0, 2));
        assert_eq!(clips.duration(), 10.);
        history.record(&project);
        let before = history.undo().unwrap().timeline.as_ref().unwrap();
        assert_eq!(before.video_duration(), 7.5);
        assert_eq!(before.audio_segments[0].end, 10.);
        let dir = tempfile::tempdir().unwrap();
        history.redo().unwrap().write(dir.path()).unwrap();
        let saved = ProjectConfiguration::load(dir.path())
            .unwrap()
            .timeline
            .unwrap();
        assert_eq!(saved.video_duration(), 8.);
        assert_eq!(saved.duration(), 10.);
        let (_, first) = saved.get_segment_time(0.).unwrap();
        assert_eq!((first.recording_clip, first.volume), (1, Some(0.4)));
        assert_eq!(saved.get_segment_time(4.).unwrap().1.recording_clip, 0);
        assert!(saved.get_segment_time(9.).is_none());
        let take = &saved.audio_segments[0];
        assert_eq!((take.start, take.end, take.duration), (2., 10., Some(8.)));
    }

    #[test]
    fn transition_edits_and_multiple_dropped_overlaps_keep_independent_audio_in_place() {
        let mut clips = timeline((0..4).map(|i| segment(i, 0., 4.)).collect());
        clips.audio_segments = serde_json::from_value(serde_json::json!([
            {"start": 0., "end": 4., "path": "before.wav", "duration": 4.},
            {"start": 4., "end": 7., "path": "at-cut.wav", "trimStart": 2., "duration": 5.},
            {"start": 7., "end": 17., "path": "tail.wav", "fadeOut": 0.5, "duration": 10.},
            {"start": 3.5, "end": 14., "track": 1, "path": "overlap.wav", "fadeIn": 0.2},
            {"start": 17., "end": 18., "path": "disabled.wav", "enabled": false}
        ]))
        .unwrap();
        let expected = serde_json::to_value(&clips.audio_segments).unwrap();
        let check = |clips: &TimelineConfiguration| {
            assert_eq!(
                serde_json::to_value(&clips.audio_segments).unwrap(),
                expected
            );
        };
        let kind = cap_project::ClipTransitionType::CrossFade;
        for index in 1..4 {
            assert!(set_clip_transition(&mut clips, index, kind, 0.5));
            check(&clips);
        }
        check(&apply_dragged_transition(&clips, 1, kind, Some(1.)));
        check(&apply_dragged_transition(&clips, 1, kind, None));
        assert!(move_clip(&mut clips, 1, 4));
        assert_eq!(clips.transitions.len(), 1);
        assert_eq!(clips.video_duration(), 15.5);
        check(&clips);
    }

    #[test]
    fn a_transition_drag_grows_from_nothing_and_is_held_to_the_room() {
        let min = cap_project::MIN_CLIP_TRANSITION_DURATION;
        assert_eq!(dragged_transition_duration(0.0, 0.3, 2.0), Some(0.3));
        assert_eq!(dragged_transition_duration(0.5, 0.25, 2.0), Some(0.75));
        assert_eq!(dragged_transition_duration(0.5, 9.0, 2.0), Some(2.0));
        assert_eq!(dragged_transition_duration(0.0, min * 0.6, 2.0), Some(min));
        assert_eq!(dragged_transition_duration(0.0, min * 0.4, 2.0), None);
        assert_eq!(dragged_transition_duration(0.5, -0.49, 2.0), None);
        assert_eq!(dragged_transition_duration(0.5, -3.0, 2.0), None);
        assert_eq!(dragged_transition_duration(0.0, 0.3, min * 0.9), None);
        assert_eq!(dragged_transition_duration(0.0, f64::NAN, 2.0), None);
        assert_eq!(dragged_transition_duration(0.0, 0.3, f64::NAN), None);
    }

    /// The reported bug: after splitting a clip, dragging one half onto the
    /// other did nothing. Both halves come from one recording and sit end to
    /// end in it, which is exactly the pair every other path must accept too.
    #[test]
    fn the_two_halves_of_a_split_clip_take_a_transition() {
        let mut config = timeline(vec![segment(0, 0.0, 10.0)]);
        assert!(edits::split_clip_segment(&mut config, 4.0, None));
        assert_eq!(config.segments.len(), 2);
        assert_eq!(config.segments[0].end, config.segments[1].start);
        assert!(can_add_transition(&config, 1));
        assert!(!can_add_transition(&config, 0));

        let kind = cap_project::ClipTransitionType::PushLeft;
        let dragged = apply_dragged_transition(&config, 1, kind, Some(0.5));
        let transition = dragged.effective_transition(1).unwrap();
        assert_eq!((transition.kind, transition.duration), (kind, 0.5));
        assert_eq!(dragged.duration(), 9.5);
        match dragged.get_frame_mapping(3.75) {
            Some(cap_project::TimelineFrameMapping::Transition {
                outgoing, incoming, ..
            }) => {
                assert_eq!(outgoing.segment_index, 0);
                assert_eq!(incoming.segment_index, 1);
                assert_eq!(outgoing.source_time, 3.75);
                assert_eq!(incoming.source_time, 4.25);
            }
            other => panic!("expected a transition, got {other:?}"),
        }

        // Splitting the incoming half again keeps the transition on its cut.
        assert!(edits::split_clip_segment(&mut config, 7.0, None));
        let mut split_again = apply_dragged_transition(&config, 1, kind, Some(0.5));
        assert!(edits::split_clip_segment(&mut split_again, 7.0, None));
        assert_eq!(split_again.transitions.len(), 1);
        assert_eq!(split_again.transitions[0].segment_index, 1);
        assert!(can_add_transition(&split_again, 2));
    }

    #[test]
    fn clips_from_different_recordings_and_reordered_clips_take_a_transition() {
        let mut config = timeline(vec![
            segment(0, 0.0, 6.0),
            segment(1, 0.0, 6.0),
            segment(2, 2.0, 9.0),
        ]);
        let kind = cap_project::ClipTransitionType::WipeRight;
        for index in [1, 2] {
            assert!(can_add_transition(&config, index));
            let dragged = apply_dragged_transition(&config, index, kind, Some(1.0));
            assert_eq!(dragged.effective_transition(index).unwrap().kind, kind);
        }
        assert!(move_clip(&mut config, 2, 0));
        assert_eq!(config.segments[0].recording_clip, 2);
        for index in [1, 2] {
            assert!(can_add_transition(&config, index));
            let dragged = apply_dragged_transition(&config, index, kind, Some(1.0));
            assert_eq!(dragged.effective_transition(index).unwrap().duration, 1.0);
        }
    }

    /// Every step of a drag starts again from the timeline the drag began
    /// with, so a drag that overshoots and comes back lands exactly where a
    /// single change to its final length would.
    #[test]
    fn a_wandering_transition_drag_lands_like_one_change() {
        let mut base = timeline(vec![segment(0, 0.0, 10.0), segment(1, 0.0, 10.0)]);
        base.zoom_segments = vec![zoom_at(9.8, 11.0), zoom_at(15.0, 18.0)];
        base.scene_segments = vec![cap_project::SceneSegment {
            start: 10.0,
            end: 14.0,
            mode: cap_project::SceneMode::CameraOnly,
            split_layout: None,
            transition_in: 0.3,
            transition_out: 0.3,
        }];
        let kind = cap_project::ClipTransitionType::Zoom;
        let mut live = base.clone();
        for step in [0.2, 1.4, 3.0, 4.5, 0.1, 0.7] {
            live = apply_dragged_transition(&base, 1, kind, Some(step));
        }
        let mut direct = base.clone();
        assert!(set_clip_transition(&mut direct, 1, kind, 0.7));
        let bounds = |config: &TimelineConfiguration| {
            (
                config
                    .zoom_segments
                    .iter()
                    .map(|zoom| (zoom.start, zoom.end))
                    .collect::<Vec<_>>(),
                config
                    .scene_segments
                    .iter()
                    .map(|scene| (scene.start, scene.end))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(bounds(&live), bounds(&direct));
        assert_eq!(live.transitions, direct.transitions);

        // The zoom crossing the cut and the scene starting on the incoming
        // clip stay well formed, and the scene keeps its first frame.
        let (zooms, scenes) = bounds(&live);
        assert!(zooms.iter().all(|(start, end)| end > start));
        assert_eq!(scenes.len(), 1);
        assert!((scenes[0].0 - 9.3).abs() < 1e-9 && (scenes[0].1 - 13.3).abs() < 1e-9);

        // Dragging all the way back removes it and gives everything back.
        let removed = apply_dragged_transition(&live, 1, kind, None);
        assert!(removed.transitions.is_empty());
        let restored = apply_dragged_transition(&base, 1, kind, None);
        assert_eq!(bounds(&restored), bounds(&base));
    }

    #[test]
    fn adding_a_transition_overlaps_the_clips_and_ripples_the_other_tracks() {
        let mut config = timeline(vec![segment(0, 0.0, 10.0), segment(1, 0.0, 10.0)]);
        // A zoom on the second clip, past the boundary at 10s.
        config.zoom_segments = vec![zoom_at(15.0, 18.0)];

        assert!(set_clip_transition(
            &mut config,
            1,
            cap_project::ClipTransitionType::CrossFade,
            0.5
        ));
        let added = config.effective_transition(1).unwrap();
        assert_eq!(added.duration, 0.5);
        assert_eq!(added.kind, cap_project::ClipTransitionType::CrossFade);
        // The second clip now starts half a second earlier, and so does the
        // zoom that sits on it.
        assert_eq!(config.zoom_segments[0].start, 14.5);
        assert_eq!(config.zoom_segments[0].end, 17.5);

        // Lengthening it ripples by the difference only, and the kind changes.
        assert!(set_clip_transition(
            &mut config,
            1,
            cap_project::ClipTransitionType::FadeThroughBlack,
            1.0
        ));
        assert_eq!(config.transitions.len(), 1);
        let changed = config.effective_transition(1).unwrap();
        assert_eq!(changed.duration, 1.0);
        assert_eq!(
            changed.kind,
            cap_project::ClipTransitionType::FadeThroughBlack
        );
        assert_eq!(config.zoom_segments[0].start, 14.0);

        // Removing it puts everything back where it began.
        assert!(drop_clip_transition(&mut config, 1));
        assert!(config.transitions.is_empty());
        assert_eq!(config.zoom_segments[0].start, 15.0);
        assert_eq!(config.zoom_segments[0].end, 18.0);
    }

    #[test]
    fn an_effect_on_the_incoming_clips_first_frame_keeps_its_timing() {
        let mut config = timeline(vec![segment(0, 0.0, 10.0), segment(1, 0.0, 10.0)]);
        config.zoom_segments = vec![zoom_at(10.0, 12.0), zoom_at(8.0, 9.8)];
        let kind = cap_project::ClipTransitionType::CrossFade;
        let zooms = |config: &TimelineConfiguration| {
            config
                .zoom_segments
                .iter()
                .map(|zoom| (zoom.start, zoom.end))
                .collect::<Vec<_>>()
        };

        assert!(set_clip_transition(&mut config, 1, kind, 0.5));
        assert_eq!(zooms(&config), [(9.5, 11.5), (8.0, 9.8)]);
        assert!(set_clip_transition(&mut config, 1, kind, 1.0));
        assert_eq!(zooms(&config), [(9.0, 11.0), (8.0, 9.8)]);
        assert!(set_clip_transition(&mut config, 1, kind, 0.25));
        assert_eq!(zooms(&config), [(9.75, 11.75), (8.0, 9.8)]);
        assert!(drop_clip_transition(&mut config, 1));
        assert_eq!(zooms(&config), [(10.0, 12.0), (8.0, 9.8)]);
    }

    #[test]
    fn an_effect_ending_inside_the_new_overlap_keeps_its_timing() {
        let mut config = timeline(vec![segment(0, 0.0, 10.0), segment(1, 0.0, 10.0)]);
        config.zoom_segments = vec![zoom_at(9.0, 9.8)];
        let kind = cap_project::ClipTransitionType::CrossFade;

        assert!(set_clip_transition(&mut config, 1, kind, 1.0));
        assert_eq!(
            (config.zoom_segments[0].start, config.zoom_segments[0].end),
            (9.0, 9.8)
        );
        assert!(drop_clip_transition(&mut config, 1));
        assert_eq!(
            (config.zoom_segments[0].start, config.zoom_segments[0].end),
            (9.0, 9.8)
        );
    }

    #[test]
    fn a_transition_is_held_to_half_the_shorter_clip() {
        let mut config = timeline(vec![segment(0, 0.0, 10.0), segment(1, 0.0, 3.0)]);
        assert_eq!(max_transition_duration(&config, 1), 1.5);
        assert!(set_clip_transition(
            &mut config,
            1,
            cap_project::ClipTransitionType::CrossFade,
            5.0
        ));
        assert_eq!(config.effective_transition(1).unwrap().duration, 1.5);
        assert!(set_clip_transition(
            &mut config,
            1,
            cap_project::ClipTransitionType::CrossFade,
            0.0
        ));
        assert_eq!(
            config.effective_transition(1).unwrap().duration,
            cap_project::MIN_CLIP_TRANSITION_DURATION
        );
    }

    #[test]
    fn the_first_clip_and_clips_too_short_take_no_transition() {
        let mut config = timeline(vec![segment(0, 0.0, 10.0), segment(1, 0.0, 0.08)]);
        let kind = cap_project::ClipTransitionType::CrossFade;
        assert!(!set_clip_transition(&mut config, 0, kind, 0.5));
        assert!(!set_clip_transition(&mut config, 1, kind, 0.5));
        assert!(!set_clip_transition(&mut config, 2, kind, 0.5));
        assert!(config.transitions.is_empty());
    }

    /// The dropped transition's overlap is given back: every later segment on
    /// the other tracks shifts right by its effective duration
    /// (`ClipsSidebar.tsx:656-683`).
    #[test]
    fn a_dropped_transition_ripples_the_other_tracks() {
        let mut config = timeline(vec![
            segment(0, 0.0, 10.0),
            segment(1, 0.0, 10.0),
            segment(2, 0.0, 10.0),
        ]);
        config.transitions = vec![transition(1, 1.0)];
        config.zoom_segments = vec![cap_project::ZoomSegment {
            start: 15.0,
            end: 18.0,
            amount: 1.5,
            mode: cap_project::ZoomMode::Auto,
            glide_direction: Default::default(),
            glide_speed: 0.5,
            instant_animation: false,
            in_speed: 1.0,
            out_speed: 1.0,
            instant_in: false,
            instant_out: false,
            separate_transition_speeds: false,
            edge_snap_ratio: 0.25,
        }];

        config.style_segments.push(cap_project::StyleSegment {
            start: 15.,
            end: 18.,
            ..Default::default()
        });
        config.image_segments.push(cap_project::ImageSegment {
            start: 15.,
            end: 18.,
            path: "content/images/retained.png".into(),
            ..Default::default()
        });
        config.text_segments = serde_json::from_value(serde_json::json!([{
            "start": 10.0,
            "end": 12.0,
            "track": 0,
            "content": "Hold",
            "layout": "fullscreen"
        }]))
        .unwrap();
        config.keyboard_segments = serde_json::from_value(serde_json::json!([
            {
                "id": "before-boundary",
                "start": 11.0,
                "end": 12.0,
                "displayText": "a",
                "keys": [{ "key": "a", "timeOffset": 500.0 }]
            },
            {
                "id": "spanning-boundary",
                "start": 11.0,
                "end": 13.0,
                "displayText": "bc",
                "keys": [
                    { "key": "b", "timeOffset": 500.0 },
                    { "key": "c", "timeOffset": 1500.0 }
                ]
            }
        ]))
        .unwrap();
        config.camera3d_segments = [(2.0, 4.0), (11.0, 15.0), (15.0, 18.0)]
            .into_iter()
            .map(|(start, end)| {
                serde_json::from_value(serde_json::json!({
                    "start": start,
                    "end": end,
                    "tracks": { "zoom": [
                        { "time": 0.0, "value": 1.0 },
                        { "time": (end - start) / 2.0, "value": 1.5 },
                        { "time": end - start, "value": 2.0 }
                    ] }
                }))
                .unwrap()
            })
            .collect();
        // Moving clip 0 to the end separates the 0|1 pair, dropping the 1s
        // transition whose boundary sat at offset(1) + 1.0 = 10.0.
        assert!(move_clip(&mut config, 0, 3));
        assert!(config.transitions.is_empty());
        assert_eq!(config.zoom_segments[0].start, 16.0);
        assert_eq!(config.zoom_segments[0].end, 19.0);
        assert_eq!(
            (config.style_segments[0].start, config.style_segments[0].end),
            (16., 19.)
        );
        assert_eq!(
            (config.image_segments[0].start, config.image_segments[0].end),
            (16., 19.)
        );
        assert_eq!(
            (
                config.keyboard_segments[0].start,
                config.keyboard_segments[0].end,
                config.keyboard_segments[0].keys[0].time_offset,
            ),
            (11.0, 12.0, 500.0)
        );
        assert_eq!(
            (
                config.keyboard_segments[1].start,
                config.keyboard_segments[1].end,
            ),
            (11.0, 14.0)
        );
        assert_eq!(config.keyboard_segments[1].keys[0].time_offset, 500.0);
        assert_eq!(config.keyboard_segments[1].keys[1].time_offset, 2500.0);
        for (shot, (start, end)) in
            config
                .camera3d_segments
                .iter()
                .zip([(2.0, 4.0), (11.0, 16.0), (16.0, 19.0)])
        {
            assert_eq!((shot.start, shot.end), (start, end));
            for (keyframe, (time, value)) in shot.tracks.zoom.iter().zip([
                (0.0, 1.0),
                ((end - start) / 2.0, 1.5),
                (end - start, 2.0),
            ]) {
                assert!((keyframe.time - time).abs() < 1e-9);
                assert_eq!(keyframe.value, value);
            }
        }
    }

    /// `computeDropIndex` (`:692-703`): the insertion point is after every
    /// card whose midpoint the pointer has passed.
    #[test]
    fn drop_index_follows_the_card_midpoints() {
        let card = |index, top: f32| ClipCardBounds {
            index,
            bounds: Bounds {
                origin: point(px(0.), px(top)),
                size: size(px(100.), px(72.)),
            },
        };
        let cards = vec![card(0, 0.), card(1, 80.), card(2, 160.)];
        assert_eq!(compute_drop_index(px(-10.), &cards), 0);
        assert_eq!(compute_drop_index(px(35.), &cards), 0);
        assert_eq!(compute_drop_index(px(37.), &cards), 1);
        assert_eq!(compute_drop_index(px(120.), &cards), 2);
        assert_eq!(compute_drop_index(px(500.), &cards), 3);
    }

    #[test]
    fn scrolled_drop_targets_keep_the_visible_clips_timeline_indices() {
        let cards = [46, 47, 48].map(|index| ClipCardBounds {
            index,
            bounds: Bounds {
                origin: point(px(0.), px((index - 46) as f32 * 80. - 20.)),
                size: size(px(100.), px(72.)),
            },
        });
        assert_eq!(compute_drop_index(px(0.), &cards), 46);
        assert_eq!(compute_drop_index(px(16.), &cards), 46);
        assert_eq!(compute_drop_index(px(17.), &cards), 47);
        assert_eq!(compute_drop_index(px(96.), &cards), 47);
        assert_eq!(compute_drop_index(px(97.), &cards), 48);
        assert_eq!(compute_drop_index(px(300.), &cards), 49);
        assert_eq!(compute_drop_index(px(0.), &[]), 0);
    }

    #[test]
    fn existing_recording_is_picked_as_a_folder_except_on_macos() {
        assert_eq!(
            existing_recording_picker(true),
            ExistingRecordingPicker::Package
        );
        assert_eq!(
            existing_recording_picker(false),
            ExistingRecordingPicker::Folder
        );
    }

    #[test]
    fn picked_folder_imports_only_when_it_is_a_cap_recording() {
        let target = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let source = target.root.join("source.cap");
        let source_segment = source.join("content/segments/segment-0");
        std::fs::create_dir_all(&source_segment).unwrap();
        std::fs::write(source_segment.join("display.mp4"), MP4_WITHOUT_AUDIO).unwrap();
        std::fs::copy(
            target.project.join("recording-meta.json"),
            source.join("recording-meta.json"),
        )
        .unwrap();

        let plain_folder = target.root.join("Holiday photos");
        std::fs::create_dir(&plain_folder).unwrap();
        let before = target.project_bytes();
        for (picked, expected) in [
            (
                plain_folder.as_path(),
                tr::editor::clips::error::not_a_project(),
            ),
            (
                source_segment.as_path(),
                tr::editor::clips::error::not_a_project(),
            ),
            (
                target.root.as_path(),
                tr::editor::clips::error::not_a_project(),
            ),
            (
                target.project.as_path(),
                tr::editor::clips::error::into_itself(),
            ),
        ] {
            assert_eq!(
                append_cap_project_to_editor(&target.project, picked).unwrap_err(),
                expected,
                "picked {}",
                picked.display()
            );
        }
        assert_eq!(target.project_bytes(), before);

        assert_eq!(
            append_cap_project_to_editor(&target.project, &source).unwrap(),
            1
        );
        let meta = RecordingMeta::load_for_project(&target.project).unwrap();
        let RecordingMetaInner::Studio(studio) = &meta.inner else {
            panic!("target stopped being a studio recording");
        };
        let StudioRecordingMeta::MultipleSegments { inner } = studio.as_ref() else {
            panic!("target is not multi-segment");
        };
        assert_eq!(inner.segments.len(), 2);
        assert!(meta.path(&inner.segments[1].display.path).is_file());
    }

    #[test]
    fn imported_cap_projects_keep_their_own_cursor_shape_rule() {
        fn set_version(project: &Path, version: Option<u32>) {
            let path = project.join("recording-meta.json");
            let mut meta: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let object = meta.as_object_mut().unwrap();
            match version {
                Some(version) => object.insert("cursorShapeVersion".into(), version.into()),
                None => object.remove("cursorShapeVersion"),
            };
            std::fs::write(path, serde_json::to_string(&meta).unwrap()).unwrap();
        }

        for (target_version, source_version) in [
            (None, Some(cap_project::CURSOR_SHAPE_VERSION)),
            (Some(cap_project::CURSOR_SHAPE_VERSION), None),
        ] {
            let target = ImportFixture::new(MP4_WITHOUT_AUDIO);
            let source = target.root.join("source.cap");
            let source_segment = source.join("content/segments/segment-0");
            std::fs::create_dir_all(&source_segment).unwrap();
            std::fs::write(source_segment.join("display.mp4"), MP4_WITHOUT_AUDIO).unwrap();
            std::fs::copy(
                target.project.join("recording-meta.json"),
                source.join("recording-meta.json"),
            )
            .unwrap();
            set_version(&target.project, target_version);
            set_version(&source, source_version);

            append_cap_project_to_editor(&target.project, &source).unwrap();

            let meta = RecordingMeta::load_for_project(&target.project).unwrap();
            let studio = meta.studio_meta().unwrap();
            let StudioRecordingMeta::MultipleSegments { inner } = studio else {
                panic!("target is not multi-segment");
            };
            assert_eq!(
                studio.segment_cursor_shape_version(&inner.segments[0]),
                target_version.unwrap_or(0)
            );
            assert_eq!(
                studio.segment_cursor_shape_version(&inner.segments[1]),
                source_version.unwrap_or(0)
            );
        }
    }

    fn audio_only_source(root: &Path) -> PathBuf {
        let source = root.join("audio.cap");
        let tone = root.join("tone.wav");
        let mut writer = hound::WavWriter::create(
            &tone,
            hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for frame in 0..48_000 {
            let sample =
                (8000.0 * (std::f32::consts::TAU * 440.0 * frame as f32 / 48_000.0).sin()) as i16;
            writer.write_sample(sample).unwrap();
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        cap_export::audio_project::create_audio_only_project(
            &source,
            "Audio",
            &cap_export::audio_project::AudioProjectSources {
                microphone: Some(tone.clone()),
                system_audio: Some(tone),
            },
        )
        .unwrap();
        source
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn audio_only_take_appends_to_silent_video_and_exports_at_the_cut() {
        let target = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let source = audio_only_source(&target.root);
        assert_eq!(
            append_cap_project_to_editor(&target.project, &source).unwrap(),
            1
        );
        std::fs::remove_dir_all(&source).unwrap();
        assert_eq!(clip_order(&target.project), vec![0, 1]);
        let summary = crate::editor_window::preflight(&target.project).unwrap();
        assert!(summary.has_microphone && summary.has_system_audio && summary.has_stereo_mic);
        assert!((summary.duration - 1.5).abs() < 0.05);
        let meta = RecordingMeta::load_for_project(&target.project).unwrap();
        let studio = meta.studio_meta().unwrap();
        assert!(!studio.is_audio_only() && !studio.segment_hides_display(0));
        let StudioRecordingMeta::MultipleSegments { inner } = studio else {
            panic!("expected a multi-segment project");
        };
        let take = &inner.segments[1];
        let decoders = cap_rendering::RecordingSegmentDecoders::new(
            &meta,
            studio,
            cap_rendering::SegmentVideoPaths {
                display: meta.path(&take.display.path),
                camera: None,
            },
            1,
            true,
        )
        .await
        .unwrap();
        let frame = decoders
            .get_frames_initial(0.0, false, true, Default::default())
            .await
            .unwrap();
        assert!(frame.display_placeholder);

        let output = target.root.join("export.wav");
        cap_export::audio::export_audio(
            target.project.clone(),
            None,
            cap_export::audio::AudioExportFormat::Wav,
            output.clone(),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await
        .unwrap();
        let mut reader = hound::WavReader::open(output).unwrap();
        let spec = reader.spec();
        let tenth = spec.sample_rate as usize * spec.channels as usize / 10;
        let samples: Vec<_> = reader.samples::<i16>().map(Result::unwrap).collect();
        assert!(
            samples[..4 * tenth]
                .iter()
                .all(|sample| sample.unsigned_abs() < 10)
        );
        assert!(
            samples[6 * tenth..14 * tenth]
                .iter()
                .any(|sample| sample.unsigned_abs() > 1000)
        );

        let (blank, _) = blank_target(&target.root, false);
        assert_eq!(
            append_cap_project_to_editor(&blank, &target.project).unwrap(),
            2
        );
        let meta = RecordingMeta::load_for_project(&blank).unwrap();
        let studio = meta.studio_meta().unwrap();
        assert!(studio.segment_hides_display(0));
        assert!(!studio.segment_hides_display(1));
        assert!(studio.segment_is_audio_only(2));
    }

    #[test]
    fn audio_only_take_missing_a_track_cannot_replace_the_original_recording() {
        let target = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let source = audio_only_source(&target.root);
        let before = target.project_bytes();
        let meta = RecordingMeta::load_for_project(&source).unwrap();
        let StudioRecordingMeta::MultipleSegments { inner } = meta.studio_meta().unwrap() else {
            panic!("expected a multi-segment project");
        };
        let take = &inner.segments[0];
        let mic = meta.path(&take.mic.as_ref().unwrap().path);
        std::fs::remove_file(&mic).unwrap();
        assert_eq!(
            append_cap_project_to_editor(&target.project, &source).unwrap_err(),
            tr::editor::clips::error::unreadable_audio()
        );
        assert_eq!(target.project_bytes(), before);
        assert!(!target.project.join("content/segments/segment-1").exists());
        assert!(
            meta.path(&take.system_audio.as_ref().unwrap().path)
                .exists()
        );
    }

    #[test]
    fn a_blank_project_is_refused_as_a_clip_source() {
        let target = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let source = target.root.join("blank.cap");
        cap_export::audio_project::create_blank_project(&source, "Blank").unwrap();
        let before = std::fs::read(target.project.join("recording-meta.json")).unwrap();

        let error = append_cap_project_to_editor(&target.project, &source).unwrap_err();

        assert_eq!(error, tr::editor::clips::error::blank_source());
        assert_eq!(
            std::fs::read(target.project.join("recording-meta.json")).unwrap(),
            before,
            "the target project is untouched"
        );
    }

    #[test]
    fn a_blank_project_holding_a_recording_gives_that_recording_as_a_clip() {
        let target = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let (source, _) = blank_target(&target.root, true);
        append_cap_project_to_editor(&source, &target.project).unwrap();
        assert_eq!(clip_order(&source), vec![0, 1]);

        assert_eq!(
            append_cap_project_to_editor(&target.project, &source).unwrap(),
            1
        );

        assert_eq!(clip_order(&target.project), vec![0, 1]);
        let timeline = ProjectConfiguration::load(&target.project)
            .unwrap()
            .timeline
            .unwrap();
        assert!(
            timeline.segments[1].end < cap_export::audio_project::BLANK_PROJECT_CLIP.as_secs_f64(),
            "{}",
            timeline.segments[1].end
        );
        let meta = RecordingMeta::load_for_project(&target.project).unwrap();
        let StudioRecordingMeta::MultipleSegments { inner } = meta.studio_meta().unwrap() else {
            panic!("target is not multi-segment");
        };
        assert_eq!(inner.segments.len(), 2);
    }

    #[test]
    fn a_blank_project_whose_recording_left_its_timeline_gives_no_clip() {
        let target = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let (source, _) = blank_target(&target.root, true);
        append_cap_project_to_editor(&source, &target.project).unwrap();
        let mut config = ProjectConfiguration::load(&source).unwrap();
        config
            .timeline
            .as_mut()
            .unwrap()
            .segments
            .retain(|segment| segment.recording_clip == 0);
        config.write(&source).unwrap();
        assert_eq!(clip_order(&source), vec![0]);
        let before = std::fs::read(target.project.join("recording-meta.json")).unwrap();

        let error = append_cap_project_to_editor(&target.project, &source).unwrap_err();

        assert_eq!(error, tr::editor::clips::error::blank_source());
        assert_eq!(
            std::fs::read(target.project.join("recording-meta.json")).unwrap(),
            before
        );
    }

    #[test]
    fn imported_mp4_clips_are_named_after_the_file() {
        for (file, expected) in [
            ("/videos/Product demo.mp4", Some("Product demo")),
            ("/videos/  take 2 .final.mp4", Some("take 2 .final")),
            ("/videos/   .mp4", None),
            ("/videos/片段.mp4", Some("片段")),
        ] {
            assert_eq!(
                imported_clip_name(Path::new(file)).as_deref(),
                expected,
                "{file}"
            );
        }
    }

    fn late_mic_source(target: &ImportFixture, mic_start: f64, camera: bool) -> PathBuf {
        let source = target.root.join("recordings/source.cap");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(
            source.join("display.mp4"),
            include_bytes!("../tests/data/clip-thumbnail-long-gop.mp4"),
        )
        .unwrap();
        std::fs::write(source.join("mic.m4a"), MP4_WITH_AUDIO).unwrap();
        let mut metadata = serde_json::json!({
            "pretty_name": "Late microphone",
            "segments": [{
                "display": {"path": "display.mp4", "fps": 30, "start_time": 0.0},
                "mic": {"path": "mic.m4a", "start_time": mic_start, "device_id": "mic"}
            }],
            "status": {"status": "Complete"}
        });
        if camera {
            metadata["segments"][0]["camera"] = serde_json::json!({
                "path": "display.mp4", "fps": 30, "start_time": 0.0, "device_id": "camera"
            });
        }
        std::fs::write(source.join("recording-meta.json"), metadata.to_string()).unwrap();
        source
    }

    #[test]
    fn importing_a_late_mic_without_saved_clips_uses_the_source_calibration() {
        let target = ImportFixture::new(MP4_WITH_AUDIO);
        let source = late_mic_source(&target, 1.5, true);
        let mut store = cap_audio::CalibrationStore::new();
        store.update_calibration(&cap_audio::DeviceSyncCalibration {
            camera_id: "camera".into(),
            microphone_id: "mic".into(),
            measured_offset_secs: 0.125,
            confidence: 1.0,
            measurement_count: 1,
        });
        store.save(&target.root).unwrap();
        let mut config = target.config.clone();
        config.clip_alignment_version = 0;
        config.clips.clear();
        config.write(&source).unwrap();

        append_cap_project_to_editor(&target.project, &source).unwrap();

        let imported = ProjectConfiguration::load(&target.project).unwrap();
        assert_eq!(imported.clips[1].offsets.mic, -1.375);
        assert!(imported.clips[1].offsets_auto_calculated);
        assert!(
            ProjectConfiguration::load(&source)
                .unwrap()
                .clips
                .is_empty()
        );
    }

    fn set_missing_camera(source: &Path) {
        let path = source.join("recording-meta.json");
        let mut meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        meta["segments"][0]["camera"]["path"] = "missing.mp4".into();
        meta["segments"][0]["camera"]["start_time"] = 0.5.into();
        std::fs::write(path, meta.to_string()).unwrap();
    }

    #[test]
    fn importing_a_late_mic_keeps_the_edit_when_a_missing_camera_set_the_start() {
        let target = ImportFixture::new(MP4_WITH_AUDIO);
        let source = late_mic_source(&target, 2.0, true);
        set_missing_camera(&source);
        let mut config = target.config.clone();
        config.clip_alignment_version = 0;
        config.markers = vec![cap_project::TimelineMarker::new(0, 0.25)];
        config.write(&source).unwrap();

        append_cap_project_to_editor(&target.project, &source).unwrap();

        let imported = ProjectConfiguration::load(&target.project).unwrap();
        assert_eq!(imported.clips[1].offsets.mic, -2.0);
        let cut = &imported.timeline.as_ref().unwrap().segments[1];
        assert_eq!((cut.start, cut.end), (2.0, 2.5));
        assert_eq!(imported.markers[0].time, 2.25);
    }

    #[test]
    fn importing_a_late_mic_refuses_a_held_tail_that_would_collapse_on_reload() {
        for (mic_start, camera) in [(90.0, false), (60.25, true)] {
            let target = ImportFixture::new(MP4_WITH_AUDIO);
            let source = late_mic_source(&target, mic_start, camera);
            if camera {
                set_missing_camera(&source);
            }
            std::fs::remove_file(source.join("mic.m4a")).unwrap();
            let mut config = target.config.clone();
            config.clip_alignment_version = 0;
            config.timeline = Some(timeline(vec![segment(0, 8.0, 10.0)]));
            config.write(&source).unwrap();
            let before = target.project_bytes();

            let error = append_cap_project_to_editor(&target.project, &source).unwrap_err();

            assert_eq!(error, tr::editor::clips::error::source_unimportable());
            assert_eq!(target.project_bytes(), before);
            assert_eq!(
                std::fs::read_dir(target.project.join("content/segments"))
                    .unwrap()
                    .count(),
                1
            );
        }
    }

    #[test]
    fn importing_a_late_mic_project_keeps_its_edits_before_and_after_first_open() {
        let target = ImportFixture::new(MP4_WITH_AUDIO);
        let source = late_mic_source(&target, 1.5, false);
        let mut config = target.config.clone();
        config.clip_alignment_version = 0;
        config.clips[0].offsets.mic = 0.25;
        config.clips[0].offsets_auto_calculated = false;
        config.timeline = Some(timeline(vec![segment(0, 0.0, 2.0), segment(0, 9.0, 10.0)]));
        config.markers = vec![cap_project::TimelineMarker::new(0, 0.25)];
        let path = source.join("project-config.json");
        let mut legacy = serde_json::to_value(&config).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("clipAlignmentVersion");
        legacy.as_object_mut().unwrap().remove("screenMotionBlur");
        let original = legacy.to_string();
        std::fs::write(&path, &original).unwrap();

        append_cap_project_to_editor(&target.project, &source).unwrap();
        let after_import = std::fs::read_to_string(&path).unwrap();
        let meta = RecordingMeta::load_for_project(&source).unwrap();
        assert!(cap_project::migrate_late_audio_alignment(
            &mut config,
            meta.studio_meta().unwrap(),
            || vec![10.0],
        ));
        config.write(&source).unwrap();
        append_cap_project_to_editor(&target.project, &source).unwrap();

        let imported = ProjectConfiguration::load(&target.project).unwrap();
        let timeline = imported.timeline.unwrap();
        assert_eq!(timeline.segments.len(), 5);
        for (i, pair) in timeline.segments[1..].chunks_exact(2).enumerate() {
            let index = (i + 1) as u32;
            assert_eq!(pair[0].recording_clip, index);
            assert_eq!((pair[0].start, pair[0].end), (1.5, 3.5));
            assert_eq!((pair[1].start, pair[1].end), (10.5, 11.5));
            assert_eq!(imported.markers[i].recording_clip, index);
            assert_eq!(imported.markers[i].time, 1.75);
            assert_eq!(imported.clips[i + 1].offsets.mic, -1.25);
            assert!(!imported.clips[i + 1].offsets_auto_calculated);
        }
        assert_eq!(after_import, original);
    }

    #[test]
    fn imported_cap_projects_keep_their_clip_names() {
        let target = ImportFixture::new(MP4_WITHOUT_AUDIO);
        let source = target.root.join("source.cap");
        let source_segment = source.join("content/segments/segment-0");
        std::fs::create_dir_all(&source_segment).unwrap();
        std::fs::write(source_segment.join("display.mp4"), MP4_WITHOUT_AUDIO).unwrap();
        std::fs::copy(
            target.project.join("recording-meta.json"),
            source.join("recording-meta.json"),
        )
        .unwrap();
        let mut source_config = target.config.clone();
        let mut named = segment(0, 0.0, 0.25);
        named.name = Some("Intro".to_string());
        source_config.timeline = Some(timeline(vec![named, segment(0, 0.25, 0.5)]));
        source_config.write(&source).unwrap();

        assert_eq!(
            append_cap_project_to_editor(&target.project, &source).unwrap(),
            1
        );
        let config = ProjectConfiguration::load(&target.project).unwrap();
        let names: Vec<_> = config
            .timeline
            .unwrap()
            .segments
            .into_iter()
            .map(|segment| (segment.recording_clip, segment.name))
            .collect();
        assert_eq!(
            names,
            [(0, None), (1, Some("Intro".to_string())), (1, None)]
        );
    }

    #[test]
    fn relative_paths_are_validated_before_they_resolve() {
        assert!(normalized_relative("content/segments/segment-0/display.mp4", "video").is_ok());
        assert!(normalized_relative("a\\b\\c.mp4", "video").is_ok_and(|p| p == "a/b/c.mp4"));
        assert!(normalized_relative("", "video").is_err());
        assert!(normalized_relative("/etc/passwd", "video").is_err());
        assert!(normalized_relative("../outside.mp4", "video").is_err());
        assert!(normalized_relative("a/../../outside.mp4", "video").is_err());
        assert!(normalized_relative("C:/windows.mp4", "video").is_err());
    }
}
