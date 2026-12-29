//! Timeline **editing** -- everything E3 deliberately left out: selection,
//! trim, drag, split, create, delete and undo/redo, plus the pure geometry the
//! window's pointer handlers run on.
//!
//! Nothing here touches gpui. It is the model half of E4: given a
//! [`ProjectConfiguration`] and a pointer position it answers "what was hit",
//! "where may this edge go" and "what does the config look like afterwards",
//! which is what makes the maths testable without a window.
//!
//! Three facts about the source shape everything below:
//!
//! * **Every track's segment drag is the same 60 lines.** `createMouseDownDrag`
//!   appears once per track file (`TL/ZoomTrack.tsx:401-513`,
//!   `TL/MaskTrack.tsx:212-303`, and six near-identical siblings) with the same
//!   2px promotion threshold, the same shift/meta selection rules and the same
//!   `projectHistory.pause()` bracket. It is written once here.
//! * **The clip track is not one of them.** Its handles trim in the *recording*
//!   domain scaled by `timescale`, with no promotion threshold and a floor that
//!   grows with the neighbouring transitions (`TL/ClipTrack.tsx:1134-1230,
//!   1283-1372`).
//! * **History is snapshots, not diffs.** `createStoreHistory`
//!   (`ED/context.ts:1913-1961`) hands `createUndoHistory` a memo that
//!   `structuredClone`s the whole project store, so an entry is a whole
//!   `ProjectConfiguration` and a drag is coalesced by *pausing* the recorder
//!   for its duration.

use cap_project::{
    AudioTrackSegment, Camera3DProperties, Camera3DSegment, CaptionTrackSegment,
    ClipSpeedAudioMode, CursorClickEvent, KeyboardTrackSegment, MaskKind, MaskSegment,
    OverlayTrack, ProjectConfiguration, SceneMode, SceneSegment, ShapeSegment, TextSegment,
    TimelineConfiguration, TimelineSegment, VoiceEq, XY, ZoomSegment, mask_effect_contract,
};

use cap_project::auto_zoom::auto_zoom_segments;
pub use cap_project::auto_zoom::generate_zoom_segments_from_clicks;

use crate::editor_timeline::{self, Segment, TrackKind};

// ---------------------------------------------------------------------------
// Selection
// ---------------------------------------------------------------------------

/// `editorState.timeline.selection` (`ED/context.ts:1441-1452`).
///
/// The source's union has ten arms; nine are `{ type, indices: number[] }` --
/// one per track -- and the tenth is `{ type: "transition", index }`. Only the
/// nine are modelled: a clip transition has no drawn affordance in this rev
/// (see the README's deviation), so nothing can select one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub track: TrackKind,
    /// Config indices, in the order the source builds them -- **not** sorted.
    /// `Cmd+click` appends, and shift-range anchors on `indices.at(-1)`.
    pub indices: Vec<usize>,
}

impl Selection {
    pub fn single(track: TrackKind, index: usize) -> Self {
        Self {
            track,
            indices: vec![index],
        }
    }

    pub fn contains(&self, track: TrackKind, index: usize) -> bool {
        self.track == track && self.indices.contains(&index)
    }
}

/// The selection half of every track's `finish()` -- `selectClip`
/// (`TL/ClipTrack.tsx:570-600`) and the eight copies of it inside
/// `createMouseDownDrag` (`TL/ZoomTrack.tsx:426-477`).
///
/// * **shift** extends from the *last* index in the current selection to the
///   clicked one, inclusive, but only when the current selection is already on
///   this track.
/// * **cmd/ctrl** toggles the clicked index in and out; emptying the list
///   clears the selection entirely. Against a *different* track's selection it
///   starts a fresh single selection.
/// * anything else selects just the clicked segment.
///
/// The multi-select modifier is `metaKey` on macOS and `ctrlKey` elsewhere in
/// the clip track (`:572-573`) and `e.ctrlKey || e.metaKey` in the other eight
/// (`ZoomTrack.tsx:428`); on macOS the two agree, so one rule serves both.
pub fn click_selection(
    current: Option<&Selection>,
    track: TrackKind,
    index: usize,
    shift: bool,
    multi: bool,
) -> Option<Selection> {
    let same_track = current.filter(|selection| selection.track == track);

    if shift && let Some(selection) = same_track {
        let last = selection.indices.last().copied().unwrap_or(index);
        let (start, end) = (last.min(index), last.max(index));
        return Some(Selection {
            track,
            indices: (start..=end).collect(),
        });
    }

    if multi {
        let Some(selection) = same_track else {
            return Some(Selection::single(track, index));
        };
        let mut indices = selection.indices.clone();
        if let Some(position) = indices.iter().position(|value| *value == index) {
            indices.remove(position);
        } else {
            indices.push(index);
        }
        return (!indices.is_empty()).then_some(Selection { track, indices });
    }

    Some(Selection::single(track, index))
}

/// `Cmd/Ctrl+A` (`TL/index.tsx:1019-1045`): expand the current selection to
/// every segment on the same track. Does nothing without a selection, and
/// nothing when that track has no segments.
pub fn select_all_on_track(current: Option<&Selection>, count: usize) -> Option<Selection> {
    let selection = current?;
    if count == 0 {
        return None;
    }
    Some(Selection {
        track: selection.track,
        indices: (0..count).collect(),
    })
}

// ---------------------------------------------------------------------------
// Undo / redo
// ---------------------------------------------------------------------------

/// `options.limit ?? 100` inside `createUndoHistory`
/// (`@solid-primitives/history/dist/index.js`).
const HISTORY_LIMIT: usize = 100;

/// `createStoreHistory` (`ED/context.ts:1913-1961`) over `createUndoHistory`.
///
/// The source's history is a list of *whole store snapshots*: the tracked memo
/// `structuredClone`s `unwrap(state)` on every change and returns a closure
/// that reconciles it back. `count` is how far back the cursor has walked, so
/// `canUndo` is "more than one entry behind the cursor" and a fresh change
/// truncates the redo tail. All of that is transcribed literally; the entries
/// are `ProjectConfiguration`s rather than closures because there is only one
/// store here.
#[derive(Debug, Clone)]
pub struct ProjectHistory {
    entries: Vec<ProjectConfiguration>,
    /// `history().count` -- steps walked back from the newest entry.
    count: usize,
    /// `pauseCount` (`:1917`). A drag brackets itself with `pause`/`resume` so
    /// its sixty intermediate states become one entry.
    paused: u32,
    /// Whether anything was actually written while paused. The source pushes an
    /// entry on *every* resume because the memo re-runs when `pauseCount`
    /// changes -- so a click that never moved leaves a duplicate snapshot on
    /// the stack, and the first undo after one appears to do nothing. That is a
    /// wart, not a contract; see the README deviation.
    dirty: bool,
    /// Entries ever recorded. `entries.len()` stops growing at the limit.
    recorded: usize,
    /// Whether the newest entry went straight onto the one recorded before
    /// it, rather than onto an older one after an undo.
    newest_follows: bool,
}

impl ProjectHistory {
    pub fn new(initial: ProjectConfiguration) -> Self {
        Self {
            entries: vec![initial],
            count: 0,
            paused: 0,
            dirty: false,
            recorded: 1,
            newest_follows: false,
        }
    }

    /// One store change. Truncates the redo tail (`newLength = list.length -
    /// count`), pushes, and keeps at most [`HISTORY_LIMIT`] entries.
    pub fn record(&mut self, config: &ProjectConfiguration) {
        if self.paused > 0 {
            self.dirty = true;
            return;
        }
        let new_length = self.entries.len() - self.count;
        self.entries.truncate(new_length);
        if self.entries.len() >= HISTORY_LIMIT {
            let excess = self.entries.len() - HISTORY_LIMIT + 1;
            self.entries.drain(0..excess);
        }
        self.entries.push(config.clone());
        self.newest_follows = self.count == 0;
        self.count = 0;
        self.recorded += 1;
    }

    /// Applies `change` to every entry, for a result that belongs to the
    /// whole history rather than being a step in it.
    pub fn amend_all(&mut self, mut change: impl FnMut(&mut ProjectConfiguration)) {
        for entry in &mut self.entries {
            change(entry);
        }
    }

    #[cfg(test)]
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// A gesture such as a slider drag holds history until it ends.
    pub fn is_paused(&self) -> bool {
        self.paused > 0
    }

    /// Folds the newest entry into the one before it, so a single undo goes
    /// back past both. Only when nothing has been undone, so redo is never
    /// touched.
    pub fn fold_into_previous(&mut self) {
        if self.count == 0 && self.entries.len() >= 3 {
            let previous = self.entries.len() - 2;
            self.entries.remove(previous);
        }
    }

    /// A mark for the newest entry, for [`Self::fold_step_after`].
    pub fn step(&self) -> usize {
        self.recorded
    }

    /// Folds the newest entry into the one before it when it is the one
    /// entry recorded since `step` was taken, and went straight onto the
    /// entry `step` marks. Returns whether it folded.
    pub fn fold_step_after(&mut self, step: usize) -> bool {
        if self.recorded != step + 1 || !self.newest_follows {
            return false;
        }
        let entries = self.entries.len();
        self.fold_into_previous();
        let folded = self.entries.len() < entries;
        if folded {
            self.newest_follows = false;
        }
        folded
    }

    /// `projectHistory.pause()`.
    pub fn pause(&mut self) {
        self.paused += 1;
    }

    /// The closure `pause()` returns. Records the state the drag ended on, as
    /// one entry.
    pub fn resume(&mut self, config: &ProjectConfiguration) {
        self.paused = self.paused.saturating_sub(1);
        if self.paused == 0 && std::mem::take(&mut self.dirty) {
            let current = &self.entries[self.entries.len() - self.count - 1];
            if serializes_equal(current, config) {
                return;
            }
            self.record(config);
        }
    }

    pub fn removed_takes(
        &self,
        timeline: &cap_project::TimelineConfiguration,
    ) -> Vec<cap_project::TimelineSegment> {
        let mut seen: std::collections::HashSet<u32> = timeline
            .segments
            .iter()
            .map(|segment| segment.recording_clip)
            .collect();
        let mut found = Vec::new();
        let current = self.entries.len() - self.count;
        for entry in self.entries[..current].iter().rev() {
            let Some(past) = entry.timeline.as_ref() else {
                continue;
            };
            for segment in &past.segments {
                if seen.insert(segment.recording_clip) {
                    found.push(segment.clone());
                }
            }
        }
        found
    }

    /// `canUndo = list.length - count > 1`.
    pub fn can_undo(&self) -> bool {
        self.entries.len() - self.count > 1
    }

    /// `canRedo = count > 0`.
    pub fn can_redo(&self) -> bool {
        self.count > 0
    }

    /// A paused gesture changes the project before it records an entry, so
    /// `can_undo` alone reads a drag in progress as untouched.
    pub fn is_untouched(&self) -> bool {
        self.entries.len() == 1 && self.paused == 0 && !self.dirty
    }

    /// `move(1)`: step the cursor back one and hand back the state there.
    pub fn undo(&mut self) -> Option<&ProjectConfiguration> {
        if !self.can_undo() {
            return None;
        }
        self.count += 1;
        self.entries.get(self.entries.len() - self.count - 1)
    }

    /// `move(-1)`.
    pub fn redo(&mut self) -> Option<&ProjectConfiguration> {
        if !self.can_redo() {
            return None;
        }
        self.count -= 1;
        self.entries.get(self.entries.len() - self.count - 1)
    }

    pub fn current(&self) -> &ProjectConfiguration {
        &self.entries[self.entries.len() - self.count - 1]
    }

    #[cfg(test)]
    fn depth(&self) -> usize {
        self.entries.len()
    }
}

/// Compares the JSON the two configs save as, stopping at the first differing
/// byte. Building two `serde_json::Value` trees instead took ~14 ms on every
/// drag release in a captioned 20 minute project.
fn serializes_equal(before: &ProjectConfiguration, after: &ProjectConfiguration) -> bool {
    struct Unmatched<'a>(&'a [u8]);

    impl std::io::Write for Unmatched<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let rest = self
                .0
                .strip_prefix(bytes)
                .ok_or(std::io::ErrorKind::InvalidData)?;
            self.0 = rest;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let Ok(before) = serde_json::to_vec(before) else {
        return false;
    };
    let mut unmatched = Unmatched(&before);
    serde_json::to_writer(&mut unmatched, after).is_ok() && unmatched.0.is_empty()
}

// ---------------------------------------------------------------------------
// Hit testing
// ---------------------------------------------------------------------------

/// `SegmentHandle`'s hit box: `w-5` with `-translate-x-1/2` (start) or
/// `translate-x-1/2` (end), i.e. 20px straddling the edge, 10 each side
/// (`TL/Track.tsx:236-258`).
pub const HANDLE_HIT_PX: f64 = 10.;

pub(crate) fn clip_handle_reach(width: f64) -> f64 {
    (width * 0.25)
        .max((width - 8.) / 2.)
        .clamp(0., HANDLE_HIT_PX)
}

/// What the pointer landed on in a track row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    /// A trim handle. `start` distinguishes the two.
    Handle { index: usize, start: bool },
    /// The segment's own body -- a move on most tracks, a selection everywhere.
    Body { index: usize },
    /// Bare track. The zoom track creates a segment here; every other track
    /// lets the press fall through to the timeline container.
    Empty,
}

/// Which segment (and which part of it) is under `x`, where `x` is pixels from
/// the **content column's** left edge.
///
/// The source resolves this by DOM stacking, where a later sibling's handle
/// covers the whole 20px zone at a shared boundary -- which means the right
/// clip's *start* handle owns even the pixels inside the left clip's box, and
/// grabbing "the left clip's end" actually trims the right clip. Deliberate
/// deviation: a press *inside* a segment's own box belongs to that segment's
/// nearest handle; a neighbour's handle only reaches across empty space.
pub fn hit_test(
    segments: &[Segment],
    lane: u32,
    x: f64,
    position: f64,
    secs_per_pixel: f64,
) -> Hit {
    let edges = |segment: &Segment| {
        (
            (segment.start - position) / secs_per_pixel,
            (segment.end - position) / secs_per_pixel,
        )
    };

    // Pass 1: handles clipped to their own box. Later segments win ties at a
    // shared edge, matching the paint order.
    for (index, segment) in segments.iter().enumerate().rev() {
        if segment.lane != lane {
            continue;
        }
        let (left, right) = edges(segment);
        if x < left || x > right {
            continue;
        }
        let from_start = x - left;
        let from_end = right - x;
        let clip = matches!(segment.detail, editor_timeline::SegmentDetail::Clip { .. });
        let reach = if clip {
            clip_handle_reach(right - left)
        } else {
            HANDLE_HIT_PX
        };
        let start_hit = from_start <= reach;
        let end_hit = from_end <= reach;
        if start_hit && (!end_hit || from_start <= from_end) {
            return Hit::Handle { index, start: true };
        }
        if end_hit {
            return Hit::Handle {
                index,
                start: false,
            };
        }
        if clip {
            return Hit::Body { index };
        }
        break;
    }

    // Pass 2: the overhanging halves, for grabs from just outside the box.
    for (index, segment) in segments.iter().enumerate().rev() {
        if segment.lane != lane {
            continue;
        }
        let (left, right) = edges(segment);
        if (x - left).abs() <= HANDLE_HIT_PX {
            return Hit::Handle { index, start: true };
        }
        if (x - right).abs() <= HANDLE_HIT_PX {
            return Hit::Handle {
                index,
                start: false,
            };
        }
    }

    for (index, segment) in segments.iter().enumerate().rev() {
        if segment.lane != lane {
            continue;
        }
        let (left, right) = edges(segment);
        if x >= left && x <= right {
            return Hit::Body { index };
        }
    }
    Hit::Empty
}

// ---------------------------------------------------------------------------
// Minimum durations
// ---------------------------------------------------------------------------

/// The per-track trim floor, `max(secondsFloor, secsPerPixel * pixelFloor)`.
///
/// | track | seconds | pixels | source |
/// |---|---|---|---|
/// | clip | 1 | 100 | `TL/ClipTrack.tsx:55, 1141-1152` (× `timescale`, plus the transition term) |
/// | zoom | 1 | 40 | `TL/ZoomTrack.tsx:35, 606-609` |
/// | scene | 1 | 80 | `TL/SceneTrack.tsx:33, 454-457` |
/// | 3d | 1 | 40 | `TL/ThreeDTrack.tsx:38, 568-571` |
/// | text | 1 | 80 | `TL/TextTrack.tsx:25-26, 49` |
/// | mask | 1 | 80 | `TL/MaskTrack.tsx:24-25, 47` |
/// | audio | 0.5 | 60 | `TL/AudioTrack.tsx:24, 230` + `ED/audio.ts:24` |
/// | caption | 0.5 | 40 | `TL/CaptionsTrack.tsx:20-21, 41` |
/// | keyboard | 0.3 | 30 | `TL/KeyboardTrack.tsx:20-21, 39` |
pub fn min_segment_duration(kind: TrackKind, secs_per_pixel: f64) -> f64 {
    let (seconds, pixels): (f64, f64) = match kind {
        TrackKind::Clip => (1., 100.),
        TrackKind::Zoom => (1., 40.),
        TrackKind::Scene => (1., 80.),
        TrackKind::ThreeD => (1., 40.),
        TrackKind::Text | TrackKind::Style | TrackKind::Image => (1., 80.),
        TrackKind::Mask => (1., 80.),
        TrackKind::Shape => (0.5, 40.),
        TrackKind::Audio => (0.5, 60.),
        TrackKind::Caption => (0.5, 40.),
        TrackKind::Keyboard => (0.3, 30.),
    };
    seconds.max(secs_per_pixel * pixels)
}

/// The split floor for a non-clip track: `if (time < N || remaining < N)
/// return;` in each `split*Segment` action (`ED/context.ts:601-1072`).
pub fn min_split_duration(kind: TrackKind) -> f64 {
    match kind {
        TrackKind::Audio | TrackKind::Caption | TrackKind::Shape => 0.5,
        TrackKind::Keyboard => 0.3,
        _ => 1.,
    }
}

// ---------------------------------------------------------------------------
// Drag bounds
// ---------------------------------------------------------------------------

/// The clamp a live drag runs each pointer move through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragBounds {
    pub min: f64,
    pub max: f64,
}

impl DragBounds {
    pub fn clamp(&self, value: f64) -> f64 {
        value.max(self.min).min(self.max.max(self.min))
    }
}

/// The lane neighbours of a segment: the end of the one before it and the start
/// of the one after it, in *time* order within its own lane
/// (`neighborBounds`, `TL/MaskTrack.tsx:75-84`).
///
/// The single-lane tracks express this as array-index neighbours instead
/// (`zoomSegments[i - 1]` / `[i + 1]`, `TL/ZoomTrack.tsx:660-664`) or as a
/// backwards search for the nearest segment ending at or before this one's
/// start (`:615-622`). Every one of those agrees with this while the array is
/// sorted by start, which every mutation here keeps it.
fn neighbours(segments: &[Segment], lane: u32, index: usize, total: f64) -> (f64, f64) {
    let target = &segments[index];
    let mut previous_end: f64 = 0.;
    let mut next_start: f64 = total;
    for (other_index, other) in segments.iter().enumerate() {
        if other_index == index || other.lane != lane {
            continue;
        }
        if other.end <= target.start {
            previous_end = previous_end.max(other.end);
        } else if other.start >= target.end {
            next_start = next_start.min(other.start);
        }
    }
    (previous_end, next_start)
}

/// Where a double-clicked zoom or scene handle runs to (`fillStart` /
/// `fillEnd`, `TL/ZoomTrack.tsx:359-407`, `TL/SceneTrack.tsx:228-262`): the
/// neighbouring segment on its lane, or the timeline's edge. A neighbour
/// that already touches the edge leaves it where it is.
pub fn fill_gap_edge(
    segments: &[Segment],
    lane: u32,
    index: usize,
    start: bool,
    total: f64,
) -> f64 {
    let (previous_end, next_start) = neighbours(segments, lane, index, total);
    let segment = &segments[index];
    if start {
        previous_end.min(segment.start)
    } else {
        next_start.max(segment.end)
    }
}

/// Which fade a double-click on an audio segment resets
/// (`FadeControl`'s `onDblClick`, `TL/AudioTrack.tsx:582-593`): `Some(true)`
/// inside the fade-in shade, `Some(false)` inside the fade-out one, the
/// nearer edge where they overlap. `min_span` keeps a short fade hittable.
pub fn fade_reset_at(
    start: f64,
    end: f64,
    fade_in: f64,
    fade_out: f64,
    time: f64,
    min_span: f64,
) -> Option<bool> {
    let duration = (end - start).max(0.);
    let fade_in_end = start + fade_in.max(min_span).min(duration);
    let fade_out_start = end - fade_out.max(min_span).min(duration);
    let in_fade_in = fade_in > 0. && time >= start && time <= fade_in_end;
    let in_fade_out = fade_out > 0. && time <= end && time >= fade_out_start;
    match (in_fade_in, in_fade_out) {
        (true, true) => Some(time - start <= end - time),
        (true, false) => Some(true),
        (false, true) => Some(false),
        (false, false) => None,
    }
}

/// `SegmentHandle position="start"`'s setup (`TL/MaskTrack.tsx:404-419`):
/// `minValue = prevEnd`, `maxValue = max(minValue, min(end - minDuration,
/// nextStart - minDuration))`.
pub fn trim_start_bounds(
    segments: &[Segment],
    lane: u32,
    index: usize,
    min_duration: f64,
    total: f64,
) -> DragBounds {
    let (previous_end, next_start) = neighbours(segments, lane, index, total);
    let min = previous_end;
    let max = min.max((segments[index].end - min_duration).min(next_start - min_duration));
    DragBounds { min, max }
}

/// `SegmentHandle position="end"`'s setup (`TL/MaskTrack.tsx:499-508`):
pub fn trim_end_bounds(
    segments: &[Segment],
    lane: u32,
    index: usize,
    min_duration: f64,
    total: f64,
) -> DragBounds {
    let (_, next_start) = neighbours(segments, lane, index, total);
    let max = next_start.max(segments[index].end);
    let min = (segments[index].start + min_duration)
        .min(segments[index].end)
        .min(max);
    DragBounds { min, max }
}

pub fn audio_trim_start_bounds(segment: &AudioTrackSegment, bounds: DragBounds) -> DragBounds {
    let min = bounds.min.max(segment.start - segment.trim_start);
    DragBounds {
        min,
        max: bounds.max.max(segment.start).max(min),
    }
}

pub fn audio_trim_end_bounds(segment: &AudioTrackSegment, bounds: DragBounds) -> DragBounds {
    let min = bounds.min.min(segment.end);
    let max = segment
        .duration
        .filter(|duration| *duration > 0.)
        .map_or(bounds.max, |duration| {
            bounds
                .max
                .min(segment.start + duration - segment.trim_start)
        });
    DragBounds {
        min,
        max: max.max(min),
    }
}

/// A start handle kept inside `window` (a tied caption's clip piece, see
/// `transcription::tied_caption_window`): it stops at the window's start,
/// as an audio segment's stops at its file's.
pub fn window_trim_start_bounds((window_start, _): (f64, f64), bounds: DragBounds) -> DragBounds {
    let min = bounds.min.max(window_start);
    DragBounds {
        min,
        max: bounds.max.max(min),
    }
}

/// An end handle kept inside `window`: it stops at the window's end.
pub fn window_trim_end_bounds((_, window_end): (f64, f64), bounds: DragBounds) -> DragBounds {
    let max = bounds.max.min(window_end);
    DragBounds {
        min: bounds.min.min(max),
        max,
    }
}

/// A move (bounds on the delta) of the segment at `start..end` kept inside
/// `window`: it slides up to either of the window's edges.
pub fn window_move_bounds(
    (window_start, window_end): (f64, f64),
    (start, end): (f64, f64),
    bounds: DragBounds,
) -> DragBounds {
    let min = bounds.min.max(window_start - start);
    DragBounds {
        min,
        max: bounds.max.min(window_end - end).max(min),
    }
}

/// `SegmentContent`'s setup (`TL/MaskTrack.tsx:449-458`): the whole segment
/// slides, clamped so it cannot pass either neighbour. Expressed as bounds on
/// the *delta* rather than on the start, which is how the source clamps it.
pub fn move_bounds(segments: &[Segment], lane: u32, index: usize, total: f64) -> DragBounds {
    let (previous_end, next_start) = neighbours(segments, lane, index, total);
    let segment = &segments[index];
    DragBounds {
        min: previous_end - segment.start,
        max: next_start - segment.end,
    }
}

// ---------------------------------------------------------------------------
// The generic track segment
// ---------------------------------------------------------------------------

/// The three fields every non-clip track segment has, plus how it splits.
///
/// Eight structs implement it and the generic mutators below are written once
/// against it, which is the Rust spelling of the eight near-identical track
/// components.
pub trait TrackSegmentOps: Clone {
    fn start(&self) -> f64;
    fn end(&self) -> f64;
    fn set_start(&mut self, value: f64);
    fn set_end(&mut self, value: f64);
    fn trim_start_to(&mut self, value: f64) {
        self.set_start(value);
    }
    fn lane(&self) -> u32 {
        0
    }

    /// The right-hand half of a split: `{...segment, start: segment.start +
    /// time, end: segment.end}`.
    fn split_tail(&self, at: f64) -> Self {
        let mut tail = self.clone();
        tail.trim_start_to(self.start() + at);
        tail
    }

    /// Anything the left-hand half needs beyond its new `end`.
    fn split_head(&mut self) {}
}

macro_rules! impl_track_segment {
    ($type:ty $(, lane: $lane:ident)?) => {
        impl TrackSegmentOps for $type {
            fn start(&self) -> f64 { self.start }
            fn end(&self) -> f64 { self.end }
            fn set_start(&mut self, value: f64) { self.start = value; }
            fn set_end(&mut self, value: f64) { self.end = value; }
            $(fn lane(&self) -> u32 { self.$lane })?
        }
    };
}

impl_track_segment!(ZoomSegment);
impl_track_segment!(SceneSegment);
/// The 3D shot is the one segment whose *contents* are timed: its pose tracks
/// hold keyframes measured from the shot's own start, so an edge that moves
/// without them leaves a lengthened shot finishing its move early and a
/// shortened one cutting it off. Every edge write refits the motion, the same
/// way the clip-speed ripple already rescales it.
impl TrackSegmentOps for Camera3DSegment {
    fn start(&self) -> f64 {
        self.start
    }
    fn end(&self) -> f64 {
        self.end
    }
    fn set_start(&mut self, value: f64) {
        self.start = value;
        fit_camera3d_motion(self);
    }
    fn set_end(&mut self, value: f64) {
        self.end = value;
        fit_camera3d_motion(self);
    }
}

/// Rescale a shot's keyframe times so its move spans exactly the shot.
///
/// The span is measured rather than remembered, which makes this idempotent:
/// a shot already fitted is left untouched, so a move (two edge writes that
/// cancel out) cannot creep.
pub fn fit_camera3d_motion(segment: &mut Camera3DSegment) {
    let duration = segment.end - segment.start;
    if !duration.is_finite() || duration <= 0.0 {
        return;
    }
    let mut span = 0.0_f64;
    for track in segment.tracks.all_tracks_mut() {
        for keyframe in track.iter() {
            if keyframe.time.is_finite() {
                span = span.max(keyframe.time);
            }
        }
    }
    if span <= 0.0 || (span - duration).abs() <= 1e-9 {
        return;
    }
    let scale = duration / span;
    for track in segment.tracks.all_tracks_mut() {
        for keyframe in track.iter_mut() {
            keyframe.time *= scale;
        }
    }
}

impl TrackSegmentOps for MaskSegment {
    fn start(&self) -> f64 {
        self.start
    }
    fn end(&self) -> f64 {
        self.end
    }
    fn set_start(&mut self, value: f64) {
        self.start = value;
    }
    fn set_end(&mut self, value: f64) {
        self.end = value;
    }
    fn trim_start_to(&mut self, value: f64) {
        let shift = self.start - value;
        // Off-segment keys still anchor interpolation at the trimmed edges.
        for time in self
            .keyframes
            .position
            .iter_mut()
            .chain(&mut self.keyframes.size)
            .map(|key| &mut key.time)
            .chain(self.keyframes.intensity.iter_mut().map(|key| &mut key.time))
        {
            *time += shift;
        }
        self.start = value;
    }
    fn lane(&self) -> u32 {
        self.track
    }
}
impl_track_segment!(TextSegment, lane: track);
impl_track_segment!(ShapeSegment, lane: track);
impl_track_segment!(cap_project::StyleSegment, lane: track);
impl_track_segment!(cap_project::ImageSegment, lane: track);

impl TrackSegmentOps for CaptionTrackSegment {
    fn start(&self) -> f64 {
        self.start
    }
    fn end(&self) -> f64 {
        self.end
    }
    fn set_start(&mut self, value: f64) {
        self.start = value;
    }
    fn set_end(&mut self, value: f64) {
        self.end = value;
    }
    /// `id: \`cap-split-${Date.now()}-${random}\`` (`ED/context.ts:1023`).
    fn split_tail(&self, at: f64) -> Self {
        let mut tail = self.clone();
        tail.start = self.start + at;
        tail.id = split_id("cap");
        tail
    }
}

impl TrackSegmentOps for KeyboardTrackSegment {
    fn trim_start_to(&mut self, value: f64) {
        let shift = (self.start - value) * 1000.0;
        for key in &mut self.keys {
            key.time_offset += shift;
        }
        self.start = value;
    }
    fn start(&self) -> f64 {
        self.start
    }
    fn end(&self) -> f64 {
        self.end
    }
    fn set_start(&mut self, value: f64) {
        self.start = value;
    }
    fn set_end(&mut self, value: f64) {
        self.end = value;
    }
    fn split_tail(&self, at: f64) -> Self {
        let mut tail = self.clone();
        tail.start = self.start + at;
        tail.id = keyboard_split_id(self);
        tail
    }
}

impl TrackSegmentOps for AudioTrackSegment {
    fn trim_start_to(&mut self, value: f64) {
        self.trim_start = (self.trim_start + (value - self.start)).max(0.);
        self.start = value;
    }
    fn start(&self) -> f64 {
        self.start
    }
    fn end(&self) -> f64 {
        self.end
    }
    fn set_start(&mut self, value: f64) {
        self.start = value;
    }
    fn set_end(&mut self, value: f64) {
        self.end = value;
    }
    fn lane(&self) -> u32 {
        self.track
    }
    /// The split moves the source offset with the cut and hard-cuts the new
    /// boundary: "fades belong to the outer edges of the original clip"
    /// (`ED/context.ts:855-862`).
    fn split_tail(&self, at: f64) -> Self {
        let mut tail = self.clone();
        tail.start = self.start + at;
        tail.trim_start = self.trim_start + at;
        tail.fade_in = 0.;
        tail
    }
    fn split_head(&mut self) {
        self.fade_out = 0.;
    }
}

/// `${prefix}-split-${Date.now()}-${Math.random().toString(36).slice(2)}`.
/// Regenerating keys from the recording replaces every `kb-edit` segment, so
/// a piece of a key added by hand keeps `kb-manual` to survive it.
fn keyboard_split_id(segment: &KeyboardTrackSegment) -> String {
    split_id(if cap_project::is_manual_keyboard_segment(segment) {
        "kb-manual"
    } else {
        "kb-edit"
    })
}

fn split_id(prefix: &str) -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis())
        .unwrap_or_default();
    format!("{prefix}-split-{millis}-{:x}", uuid_like())
}

/// A short random tail. `Math.random().toString(36).slice(2)` has no exact
/// equivalent and none is needed -- the value only has to be unique.
fn uuid_like() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// `sortTrackSegments` (`ED/timelineTracks.ts:13-21`): by lane, then start,
/// then end. Run after every mutation that can move a segment, exactly where
/// the source runs it.
fn sort_track<T: TrackSegmentOps>(segments: &mut [T]) {
    segments.sort_by(|a, b| {
        a.lane()
            .cmp(&b.lane())
            .then(a.start().total_cmp(&b.start()))
            .then(a.end().total_cmp(&b.end()))
    });
}

/// `normalizeTrackSegments` (`:23-33`): sort, then renumber the lanes so they
/// are dense from zero. Only the three multi-lane tracks' deletes call it.
fn normalize_track<T: TrackSegmentOps>(segments: &mut [T], set_lane: impl Fn(&mut T, u32)) {
    sort_track(segments);
    let mut mapping: Vec<u32> = Vec::new();
    for segment in segments.iter_mut() {
        let lane = segment.lane();
        let next = mapping
            .iter()
            .position(|value| *value == lane)
            .unwrap_or_else(|| {
                mapping.push(lane);
                mapping.len() - 1
            });
        set_lane(segment, next as u32);
    }
    sort_track(segments);
}

/// `[...new Set(indices)].filter(in bounds).sort(descending)` -- the guard
/// every `delete*Segments` action opens with (`ED/context.ts:625-637`).
fn descending_indices(indices: &[usize], length: usize) -> Vec<usize> {
    let mut sorted: Vec<usize> = indices
        .iter()
        .copied()
        .filter(|index| *index < length)
        .collect();
    sorted.sort_unstable();
    sorted.dedup();
    sorted.reverse();
    sorted
}

fn delete_indices<T>(segments: &mut Vec<T>, indices: &[usize]) -> bool {
    if let &[index] = indices {
        if index >= segments.len() {
            return false;
        }
        segments.remove(index);
        return true;
    }

    let sorted = descending_indices(indices, segments.len());
    if sorted.is_empty() {
        return false;
    }
    if sorted.len() == 1 {
        segments.remove(sorted[0]);
        return true;
    }
    let first = sorted[sorted.len() - 1];
    let last = sorted[0];
    if last - first == sorted.len() - 1 {
        if last == segments.len() - 1 {
            segments.truncate(first);
        } else {
            segments.drain(first..=last).for_each(drop);
        }
        return true;
    }
    if sorted.len() == 2 && last == segments.len() - 1 {
        segments.truncate(last);
        segments.remove(first);
        return true;
    }

    let mut sorted = sorted.into_iter().rev();
    let mut next = sorted.next();
    let mut index = first;
    segments
        .extract_if(first..=last, |_| {
            let delete = next == Some(index);
            if delete {
                next = sorted.next();
            }
            index += 1;
            delete
        })
        .for_each(drop);
    true
}

/// `split*Segment(index, time)` for the seven tracks whose split is a plain
/// splice. `time` is seconds from the segment's own start.
fn split_at<T: TrackSegmentOps>(segments: &mut Vec<T>, index: usize, at: f64, min: f64) -> bool {
    let Some(segment) = segments.get(index) else {
        return false;
    };
    let duration = segment.end() - segment.start();
    if at < min || duration - at < min {
        return false;
    }
    let tail = segment.split_tail(at);
    let boundary = segment.start() + at;
    segments.insert(index + 1, tail);
    let head = &mut segments[index];
    head.set_end(boundary);
    head.split_head();
    true
}

// ---------------------------------------------------------------------------
// Track dispatch
// ---------------------------------------------------------------------------

/// Run `body` against whichever `Vec<_>` the track kind names.
///
/// The clip track is deliberately absent: its segments live in the recording
/// domain and every operation on them is special-cased below.
macro_rules! with_track {
    ($timeline:expr, $kind:expr, |$segments:ident| $body:expr) => {
        match $kind {
            TrackKind::Zoom => {
                let $segments = &mut $timeline.zoom_segments;
                $body
            }
            TrackKind::Scene => {
                let $segments = &mut $timeline.scene_segments;
                $body
            }
            TrackKind::ThreeD => {
                let $segments = &mut $timeline.camera3d_segments;
                $body
            }
            TrackKind::Style => {
                let $segments = &mut $timeline.style_segments;
                $body
            }
            TrackKind::Image => {
                let $segments = &mut $timeline.image_segments;
                $body
            }
            TrackKind::Text => {
                let $segments = &mut $timeline.text_segments;
                $body
            }
            TrackKind::Mask => {
                let $segments = &mut $timeline.mask_segments;
                $body
            }
            TrackKind::Shape => {
                let $segments = &mut $timeline.shape_segments;
                $body
            }
            TrackKind::Audio => {
                let $segments = &mut $timeline.audio_segments;
                $body
            }
            TrackKind::Caption => {
                let $segments = &mut $timeline.caption_segments;
                $body
            }
            TrackKind::Keyboard => {
                let $segments = &mut $timeline.keyboard_segments;
                $body
            }
            TrackKind::Clip => Default::default(),
        }
    };
}

/// How many segments a track carries -- `Cmd+A`'s `segmentCount`
/// (`TL/index.tsx:1029-1039`).
pub fn segment_count(timeline: &TimelineConfiguration, kind: TrackKind) -> usize {
    match kind {
        TrackKind::Clip => timeline.segments.len(),
        TrackKind::Zoom => timeline.zoom_segments.len(),
        TrackKind::Scene => timeline.scene_segments.len(),
        TrackKind::ThreeD => timeline.camera3d_segments.len(),
        TrackKind::Style => timeline.style_segments.len(),
        TrackKind::Image => timeline.image_segments.len(),
        TrackKind::Text => timeline.text_segments.len(),
        TrackKind::Mask => timeline.mask_segments.len(),
        TrackKind::Shape => timeline.shape_segments.len(),
        TrackKind::Audio => timeline.audio_segments.len(),
        TrackKind::Caption => timeline.caption_segments.len(),
        TrackKind::Keyboard => timeline.keyboard_segments.len(),
    }
}

/// Move one segment's start edge (a start-handle drag).
pub fn set_segment_start(
    timeline: &mut TimelineConfiguration,
    kind: TrackKind,
    index: usize,
    start: f64,
) -> bool {
    with_track!(timeline, kind, |segments| {
        let Some(segment) = segments.get_mut(index) else {
            return false;
        };
        // A write of the value already there is not a change. Solid's store
        // setters compare before they notify, so a drag pinned against its
        // clamp neither re-renders nor lands on the undo stack there either.
        if segment.start() == start {
            return false;
        }
        segment.trim_start_to(start);
        // Lane reorders keep these lists in their own order, so a sort here
        // would move the segment a running drag still writes by index.
        if !matches!(kind, TrackKind::Style | TrackKind::Image | TrackKind::Audio) {
            sort_track(segments);
        }
        true
    })
}

/// Move one segment's end edge (an end-handle drag).
pub fn set_segment_end(
    timeline: &mut TimelineConfiguration,
    kind: TrackKind,
    index: usize,
    end: f64,
) -> bool {
    with_track!(timeline, kind, |segments| {
        let Some(segment) = segments.get_mut(index) else {
            return false;
        };
        if segment.end() == end {
            return false;
        }
        segment.set_end(end);
        // Lane reorders keep these lists in their own order, so a sort here
        // would move the segment a running drag still writes by index.
        if !matches!(kind, TrackKind::Style | TrackKind::Image | TrackKind::Audio) {
            sort_track(segments);
        }
        true
    })
}

/// Slide a whole segment. The source writes both fields in one `setProject`
/// and does **not** re-sort (`TL/ZoomTrack.tsx:686-689`,
/// `TL/MaskTrack.tsx:466-478` -- the mask does sort), because the move clamp
/// already forbids passing a neighbour.
pub fn move_segment(
    timeline: &mut TimelineConfiguration,
    kind: TrackKind,
    index: usize,
    start: f64,
    end: f64,
) -> bool {
    with_track!(timeline, kind, |segments| {
        let Some(segment) = segments.get_mut(index) else {
            return false;
        };
        if segment.start() == start && segment.end() == end {
            return false;
        }
        segment.set_start(start);
        segment.set_end(end);
        true
    })
}

/// `delete*Segments(indices)` for the eight non-clip tracks. Style and audio
/// renormalise their lanes afterwards; the others do not
/// (`ED/context.ts:781-799` vs `:623-639`).
pub fn delete_segments(
    timeline: &mut TimelineConfiguration,
    kind: TrackKind,
    indices: &[usize],
) -> bool {
    match kind {
        TrackKind::Image => delete_indices(&mut timeline.image_segments, indices),
        TrackKind::Style => {
            let deleted = delete_indices(&mut timeline.style_segments, indices);
            normalize_track(&mut timeline.style_segments, |segment, lane| {
                segment.track = lane
            });
            deleted
        }
        TrackKind::Mask => delete_indices(&mut timeline.mask_segments, indices),
        TrackKind::Shape => delete_indices(&mut timeline.shape_segments, indices),
        TrackKind::Text => delete_indices(&mut timeline.text_segments, indices),
        TrackKind::Audio => {
            let deleted = delete_indices(&mut timeline.audio_segments, indices);
            normalize_track(&mut timeline.audio_segments, |segment, lane| {
                segment.track = lane
            });
            deleted
        }
        // `deleteSceneSegment` takes a single index and splices it
        // (`ED/context.ts:1074-1087`); the Delete binding walks the selection
        // in reverse order to call it (`TL/index.tsx:1000-1007`), which is the
        // same thing this does.
        TrackKind::Clip => delete_clip_segments(timeline, indices),
        _ => with_track!(timeline, kind, |segments| delete_indices(segments, indices)),
    }
}

/// `deleteTrackLane` (`TL/index.tsx:146-157`): drop every segment on the lane
/// and renumber the lanes above it down by one.
pub fn delete_track_lane(timeline: &mut TimelineConfiguration, kind: TrackKind, lane: u32) -> bool {
    fn apply<T: TrackSegmentOps>(
        segments: &mut Vec<T>,
        lane: u32,
        get: impl Fn(&T) -> u32,
        set: impl Fn(&mut T, u32),
    ) -> bool {
        let before = segments.len();
        segments.retain(|segment| get(segment) != lane);
        let mut changed = segments.len() != before;
        for segment in segments.iter_mut() {
            let track = get(segment);
            if track > lane {
                set(segment, track - 1);
                changed = true;
            }
        }
        changed
    }
    match kind {
        TrackKind::Style => apply(
            &mut timeline.style_segments,
            lane,
            |segment| segment.track,
            |segment, value| segment.track = value,
        ),
        TrackKind::Image => apply(
            &mut timeline.image_segments,
            lane,
            |segment| segment.track,
            |segment, value| segment.track = value,
        ),
        TrackKind::Text => apply(
            &mut timeline.text_segments,
            lane,
            |segment| segment.track,
            |segment, value| segment.track = value,
        ),
        TrackKind::Mask => apply(
            &mut timeline.mask_segments,
            lane,
            |segment| segment.track,
            |segment, value| segment.track = value,
        ),
        TrackKind::Shape => apply(
            &mut timeline.shape_segments,
            lane,
            |segment| segment.track,
            |segment, value| segment.track = value,
        ),
        TrackKind::Audio => apply(
            &mut timeline.audio_segments,
            lane,
            |segment| segment.track,
            |segment, value| segment.track = value,
        ),
        _ => false,
    }
}

pub fn delete_track_lane_and_order(
    project: &mut ProjectConfiguration,
    available: &[OverlayTrack],
    kind: TrackKind,
    lane: u32,
) -> bool {
    let next_order = kind.overlay_track(lane).map(|deleted| {
        project
            .resolved_overlay_order(available)
            .into_iter()
            .filter(|track| *track != deleted)
            .map(|mut track| {
                if track.kind == deleted.kind && track.track > deleted.track {
                    track.track -= 1;
                }
                track
            })
            .collect::<Vec<_>>()
    });
    let timeline_changed = project
        .timeline
        .as_mut()
        .is_some_and(|timeline| delete_track_lane(timeline, kind, lane));
    let order_changed = next_order.is_some_and(|order| {
        if project.overlay_order() == order.as_slice() {
            false
        } else {
            project.set_overlay_order(order);
            true
        }
    });
    timeline_changed || order_changed
}

pub fn reorder_overlay_track(
    project: &mut ProjectConfiguration,
    available: &[OverlayTrack],
    from: OverlayTrack,
    target_index: usize,
) -> bool {
    let mut order = project.resolved_overlay_order(available);
    let Some(from_index) = order.iter().position(|track| *track == from) else {
        return false;
    };
    let moved = order.remove(from_index);
    let target_index = target_index.min(order.len());
    order.insert(target_index, moved);
    if order == project.resolved_overlay_order(available) {
        return false;
    }
    project.set_overlay_order(order);
    true
}

pub fn reorder_track_lane(
    timeline: &mut TimelineConfiguration,
    kind: TrackKind,
    from: u32,
    to: u32,
) -> bool {
    if from == to {
        return false;
    }

    fn apply<T: TrackSegmentOps>(
        segments: &mut [T],
        from: u32,
        to: u32,
        set: impl Fn(&mut T, u32),
    ) -> bool {
        let mut changed = false;
        for segment in segments {
            let lane = segment.lane();
            let next = if lane == from {
                to
            } else if from < to && lane > from && lane <= to {
                lane - 1
            } else if from > to && lane >= to && lane < from {
                lane + 1
            } else {
                lane
            };
            if next != lane {
                set(segment, next);
                changed = true;
            }
        }
        changed
    }

    match kind {
        TrackKind::Style => apply(&mut timeline.style_segments, from, to, |segment, lane| {
            segment.track = lane
        }),
        TrackKind::Audio => apply(&mut timeline.audio_segments, from, to, |segment, lane| {
            segment.track = lane
        }),
        _ => false,
    }
}

/// `deleteClipSegment` (`ED/context.ts:581-600`), including the guard that
/// makes it the one track a selection cannot empty: **the last clip cannot be
/// deleted**. The Delete binding sorts descending and deletes one at a time
/// (`TL/index.tsx:993-1000`), so the guard is re-checked per clip and a
/// "select all + delete" leaves exactly one behind.
pub fn delete_clip_segments(timeline: &mut TimelineConfiguration, indices: &[usize]) -> bool {
    let mut deleted = false;
    for index in descending_indices(indices, timeline.segments.len()) {
        if timeline.segments.len() < 2 {
            break;
        }
        let offsets = editor_timeline::clip_timeline_offsets(timeline);
        let Some(segment) = timeline.segments.get(index) else {
            continue;
        };
        let clip_start = offsets.get(index).copied().unwrap_or(0.0);
        let incoming_transition = timeline
            .effective_transition(index)
            .map_or(0.0, |transition| transition.duration);
        let outgoing_transition = timeline
            .effective_transition(index + 1)
            .map_or(0.0, |transition| transition.duration);
        let cut_start = clip_start + incoming_transition;
        let cut_end = clip_start + segment.duration() - outgoing_transition;
        let holds = timeline.hold_windows();
        let output_cut_start = effective_to_output_end(&holds, cut_start);
        let output_cut_end = effective_to_output_end(&holds, cut_end);
        let duration_before = clip_timeline_duration(timeline);

        timeline.segments.remove(index);
        // `transitionsAfterClipDelete` (`ED/clip-transitions.ts:259-275`): the
        // transitions on both sides of the deleted clip go, and everything
        // after it shifts down one.
        timeline.transitions.retain(|transition| {
            let at = transition.segment_index as usize;
            at != index && at != index + 1
        });
        for transition in timeline.transitions.iter_mut() {
            if transition.segment_index as usize > index {
                transition.segment_index -= 1;
            }
        }
        let gapless_shift = (duration_before - clip_timeline_duration(timeline)).max(0.0);
        let held_shift = (output_cut_end - output_cut_start - (cut_end - cut_start)).max(0.0);
        ripple_delete_output_tracks(
            timeline,
            output_cut_start,
            output_cut_end,
            gapless_shift + held_shift,
        );
        deleted = true;
    }
    deleted
}

pub(crate) fn effective_to_output_end(holds: &[(f64, f64)], effective: f64) -> f64 {
    let mut output = effective;
    for (start, finish) in holds {
        if output > *start {
            output += finish - start;
        } else {
            break;
        }
    }
    output
}

pub(crate) fn effective_to_output(holds: &[(f64, f64)], effective: f64) -> f64 {
    let mut output = effective;
    for (start, finish) in holds {
        if output >= *start {
            output += finish - start;
        } else {
            break;
        }
    }
    output
}

fn ripple_delete_track<T: TrackSegmentOps>(
    segments: &mut Vec<T>,
    cut_start: f64,
    cut_end: f64,
    shift: f64,
) {
    segments.retain_mut(|segment| {
        let Some((start, end)) =
            ripple_deleted_bounds(segment.start(), segment.end(), cut_start, cut_end, shift)
        else {
            return false;
        };
        segment.set_start(start);
        segment.set_end(end);
        true
    });
}

fn ripple_deleted_bounds(
    start: f64,
    end: f64,
    cut_start: f64,
    cut_end: f64,
    shift: f64,
) -> Option<(f64, f64)> {
    let (start, end) = if end <= cut_start {
        (start, end)
    } else if start >= cut_start && end <= cut_end {
        return None;
    } else if start >= cut_end {
        (start - shift, end - shift)
    } else if start < cut_start && end > cut_end {
        (start, end - shift)
    } else if start < cut_start {
        (start, cut_start)
    } else {
        let start = cut_end - shift;
        (start, (end - shift).max(start))
    };
    (end > start).then_some((start, end))
}

fn ripple_relative_keyframes<T>(
    keyframes: &mut Vec<T>,
    old_start: f64,
    new_start: f64,
    cut_start: f64,
    cut_end: f64,
    shift: f64,
    time: impl for<'a> Fn(&'a mut T) -> &'a mut f64,
) {
    keyframes.retain_mut(|keyframe| {
        let value = time(keyframe);
        let absolute = old_start + *value;
        if absolute >= cut_start && absolute < cut_end {
            return false;
        }
        let mapped = if absolute >= cut_end {
            absolute - shift
        } else {
            absolute
        };
        *value = mapped - new_start;
        true
    });
}

fn ripple_delete_mask_track(
    segments: &mut Vec<MaskSegment>,
    cut_start: f64,
    cut_end: f64,
    shift: f64,
) {
    segments.retain_mut(|segment| {
        if segment.end <= cut_start {
            return true;
        }
        if segment.start >= cut_end {
            segment.start -= shift;
            segment.end -= shift;
            return true;
        }
        let old_start = segment.start;
        let Some((new_start, new_end)) =
            ripple_deleted_bounds(old_start, segment.end, cut_start, cut_end, shift)
        else {
            return false;
        };
        ripple_relative_keyframes(
            &mut segment.keyframes.position,
            old_start,
            new_start,
            cut_start,
            cut_end,
            shift,
            |keyframe| &mut keyframe.time,
        );
        ripple_relative_keyframes(
            &mut segment.keyframes.size,
            old_start,
            new_start,
            cut_start,
            cut_end,
            shift,
            |keyframe| &mut keyframe.time,
        );
        ripple_relative_keyframes(
            &mut segment.keyframes.intensity,
            old_start,
            new_start,
            cut_start,
            cut_end,
            shift,
            |keyframe| &mut keyframe.time,
        );
        segment.start = new_start;
        segment.end = new_end;
        true
    });
}

fn ripple_delete_camera3d_track(
    segments: &mut Vec<Camera3DSegment>,
    cut_start: f64,
    cut_end: f64,
    shift: f64,
) {
    segments.retain_mut(|segment| {
        let old_start = segment.start;
        let old_end = segment.end;
        if old_end <= cut_start {
            return true;
        }
        if old_start >= cut_end {
            segment.start -= shift;
            segment.end -= shift;
            return true;
        }
        if old_start >= cut_start && old_end <= cut_end {
            return false;
        }
        let Some((new_start, new_end)) =
            ripple_deleted_bounds(old_start, old_end, cut_start, cut_end, shift)
        else {
            return false;
        };
        let retains_left = old_start < cut_start;
        let retains_right = old_end > cut_end;
        let ripple = Camera3DRipple {
            old_start,
            new_start,
            cut_start,
            cut_end,
            shift,
            retains_left,
            retains_right,
        };
        for track in segment.tracks.all_tracks_mut() {
            ripple_camera3d_keyframes(track, ripple);
        }
        if retains_left && !retains_right {
            segment.transition_out = 0.0;
        } else if !retains_left && retains_right {
            segment.transition_in = 0.0;
        }
        segment.start = new_start;
        segment.end = new_end;
        true
    });
}

#[derive(Clone, Copy)]
struct Camera3DRipple {
    old_start: f64,
    new_start: f64,
    cut_start: f64,
    cut_end: f64,
    shift: f64,
    retains_left: bool,
    retains_right: bool,
}

fn ripple_camera3d_keyframes(
    keyframes: &mut Vec<cap_project::Camera3DKeyframe>,
    ripple: Camera3DRipple,
) {
    if keyframes.is_empty() {
        return;
    }
    let mut old = std::mem::take(keyframes);
    old.sort_by(|left, right| left.time.total_cmp(&right.time));
    let cut_start_local = ripple.cut_start - ripple.old_start;
    let cut_end_local = ripple.cut_end - ripple.old_start;
    let boundary = |time: f64, left: bool| {
        let previous = old.iter().rev().find(|keyframe| keyframe.time <= time);
        let next = old.iter().find(|keyframe| keyframe.time >= time);
        cap_project::Camera3DKeyframe {
            time,
            value: cap_rendering::camera3d::sample_track(0.0, &old, time),
            out_easing: if left {
                None
            } else {
                previous.and_then(|keyframe| keyframe.out_easing)
            },
            in_easing: if left {
                next.and_then(|keyframe| keyframe.in_easing)
            } else {
                None
            },
        }
    };

    keyframes.extend(
        old.iter()
            .filter(|keyframe| ripple.old_start + keyframe.time < ripple.cut_start)
            .cloned(),
    );
    if ripple.retains_left {
        let mut keyframe = boundary(cut_start_local, true);
        keyframe.time = ripple.cut_start - ripple.new_start;
        keyframes.push(keyframe);
    }
    if ripple.retains_right {
        let mut keyframe = boundary(cut_end_local, false);
        keyframe.time = ripple.cut_end - ripple.shift - ripple.new_start;
        keyframes.push(keyframe);
    }
    keyframes.extend(
        old.into_iter()
            .filter(|keyframe| ripple.old_start + keyframe.time > ripple.cut_end)
            .map(|mut keyframe| {
                keyframe.time = ripple.old_start + keyframe.time - ripple.shift - ripple.new_start;
                keyframe
            }),
    );
    keyframes.sort_by(|left, right| left.time.total_cmp(&right.time));
}

fn ripple_delete_audio_track(
    segments: &mut Vec<AudioTrackSegment>,
    cut_start: f64,
    cut_end: f64,
    shift: f64,
) {
    let mut next = Vec::with_capacity(segments.len());
    for mut segment in std::mem::take(segments) {
        if segment.end <= cut_start {
            next.push(segment);
        } else if segment.start >= cut_start && segment.end <= cut_end {
            continue;
        } else if segment.start >= cut_end {
            segment.start -= shift;
            segment.end -= shift;
            next.push(segment);
        } else if segment.start < cut_start && segment.end > cut_end {
            let mut tail = segment.clone();
            let old_start = tail.start;
            segment.end = cut_start;
            segment.fade_out = 0.0;
            tail.start = cut_end - shift;
            tail.end -= shift;
            tail.trim_start += cut_end - old_start;
            tail.fade_in = 0.0;
            next.push(segment);
            if tail.end > tail.start {
                next.push(tail);
            }
        } else if segment.start < cut_start {
            segment.end = cut_start;
            segment.fade_out = 0.0;
            next.push(segment);
        } else {
            let old_start = segment.start;
            segment.start = cut_end - shift;
            segment.end = (segment.end - shift).max(segment.start);
            segment.trim_start += cut_end - old_start;
            segment.fade_in = 0.0;
            if segment.end > segment.start {
                next.push(segment);
            }
        }
    }
    *segments = next;
}

fn ripple_delete_output_tracks(
    timeline: &mut TimelineConfiguration,
    cut_start: f64,
    cut_end: f64,
    shift: f64,
) {
    ripple_delete_track(&mut timeline.style_segments, cut_start, cut_end, shift);
    ripple_delete_track(&mut timeline.image_segments, cut_start, cut_end, shift);
    ripple_delete_track(&mut timeline.zoom_segments, cut_start, cut_end, shift);
    ripple_delete_track(&mut timeline.scene_segments, cut_start, cut_end, shift);
    ripple_delete_camera3d_track(&mut timeline.camera3d_segments, cut_start, cut_end, shift);
    ripple_delete_mask_track(&mut timeline.mask_segments, cut_start, cut_end, shift);
    ripple_delete_track(&mut timeline.text_segments, cut_start, cut_end, shift);
    ripple_delete_track(&mut timeline.shape_segments, cut_start, cut_end, shift);
    ripple_delete_track(&mut timeline.caption_segments, cut_start, cut_end, shift);
    timeline
        .keyboard_segments
        .retain_mut(|segment| segment.ripple_delete(cut_start, cut_end, shift));
    ripple_delete_audio_track(&mut timeline.audio_segments, cut_start, cut_end, shift);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeCut {
    Applied,
    Empty,
    Transition,
    Hold,
    LastClip,
}

/// A clip piece shorter than one 60 fps frame is not worth keeping: a cut that
/// would leave one takes it too, so playback never seeks into a sliver.
pub const MIN_CLIP_PIECE: f64 = 1.0 / 60.0;

pub fn cut_clip_range(
    timeline: &mut TimelineConfiguration,
    index: usize,
    local_start: f64,
    local_end: f64,
) -> RangeCut {
    let Some(segment) = timeline.segments.get(index) else {
        return RangeCut::Empty;
    };
    let duration = segment.duration();
    if !(local_start.is_finite() && local_end.is_finite() && duration.is_finite()) {
        return RangeCut::Empty;
    }
    let mut local_start = local_start.clamp(0.0, duration);
    let mut local_end = local_end.clamp(0.0, duration);
    if local_end - local_start < 1e-4 {
        return RangeCut::Empty;
    }
    if local_start < MIN_CLIP_PIECE {
        local_start = 0.0;
    }
    if duration - local_end < MIN_CLIP_PIECE {
        local_end = duration;
    }
    let incoming = timeline
        .effective_transition(index)
        .map_or(0.0, |transition| transition.duration);
    let outgoing = timeline
        .effective_transition(index + 1)
        .map_or(0.0, |transition| transition.duration);
    if (incoming > 0.0 && local_start < incoming * 2.0)
        || (outgoing > 0.0 && duration - local_end < outgoing * 2.0)
    {
        return RangeCut::Transition;
    }
    let whole = local_start == 0.0 && local_end == duration;
    if whole && timeline.segments.len() < 2 {
        return RangeCut::LastClip;
    }

    let clip_start = editor_timeline::clip_timeline_offsets(timeline)
        .get(index)
        .copied()
        .unwrap_or(0.0);
    let holds = timeline.hold_windows();
    let output_start = effective_to_output_end(&holds, clip_start + local_start);
    let output_end = effective_to_output(&holds, clip_start + local_end).max(output_start);
    if holds
        .iter()
        .any(|(start, end)| *start < output_end - 1e-9 && *end > output_start + 1e-9)
    {
        return RangeCut::Hold;
    }

    let duration_before = clip_timeline_duration(timeline);
    let segment = &mut timeline.segments[index];
    let source_start = segment.start + local_start * segment.timescale;
    let source_end = segment.start + local_end * segment.timescale;
    if whole {
        timeline.segments.remove(index);
        timeline.transitions.retain(|transition| {
            let at = transition.segment_index as usize;
            at != index && at != index + 1
        });
        for transition in timeline.transitions.iter_mut() {
            if transition.segment_index as usize > index {
                transition.segment_index -= 1;
            }
        }
    } else if local_start == 0.0 {
        segment.start = source_end;
    } else if local_end == duration {
        segment.end = source_start;
    } else {
        let mut tail = segment.clone();
        tail.start = source_end;
        segment.end = source_start;
        timeline.segments.insert(index + 1, tail);
        for transition in timeline.transitions.iter_mut() {
            if transition.segment_index as usize > index {
                transition.segment_index += 1;
            }
        }
    }
    let shift = (duration_before - clip_timeline_duration(timeline)).max(0.0);
    ripple_delete_output_tracks(timeline, output_start, output_end, shift);
    RangeCut::Applied
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputRangeCut {
    Applied(usize),
    Empty,
    Refused(RangeCut),
}

pub fn cut_output_range(
    timeline: &mut TimelineConfiguration,
    start: f64,
    end: f64,
) -> OutputRangeCut {
    if !(start.is_finite() && end.is_finite()) {
        return OutputRangeCut::Empty;
    }
    let (start, end) = (start.min(end).max(0.0), start.max(end).max(0.0));
    let holds = timeline.hold_windows();
    let effective_start = start - held_time_before(&holds, start);
    let effective_end = end - held_time_before(&holds, end);
    if effective_end - effective_start < 1e-4 {
        return OutputRangeCut::Empty;
    }
    let total = clip_timeline_duration(timeline);
    if effective_start <= MIN_CLIP_PIECE && effective_end >= total - MIN_CLIP_PIECE {
        return OutputRangeCut::Refused(RangeCut::LastClip);
    }

    // Last clip first, so the offsets of the clips still to come never move.
    let mut draft = timeline.clone();
    let offsets = editor_timeline::clip_timeline_offsets(&draft);
    let mut applied = 0;
    for index in (0..draft.segments.len()).rev() {
        let offset = offsets.get(index).copied().unwrap_or(0.0);
        let duration = draft.segments[index].duration();
        let lo = effective_start.max(offset);
        let hi = effective_end.min(offset + duration);
        if hi - lo < 1e-6 {
            continue;
        }
        match cut_clip_range(&mut draft, index, lo - offset, hi - offset) {
            RangeCut::Applied => applied += 1,
            RangeCut::Empty => {}
            refused => return OutputRangeCut::Refused(refused),
        }
    }
    if applied == 0 {
        return OutputRangeCut::Empty;
    }
    *timeline = draft;
    OutputRangeCut::Applied(applied)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrimSide {
    Start,
    End,
}

impl TrimSide {
    pub fn can_trim(self, kind: TrackKind, start: f64, end: f64, at: f64) -> bool {
        let kept = match self {
            Self::Start => end - at,
            Self::End => at - start,
        };
        start < at && at < end && kept >= min_split_duration(kind)
    }
}

pub fn trim_camera3d_to_playhead(
    timeline: &mut TimelineConfiguration,
    index: usize,
    playhead: f64,
    side: TrimSide,
) -> bool {
    let Some(segment) = timeline.camera3d_segments.get_mut(index) else {
        return false;
    };
    if !side.can_trim(TrackKind::ThreeD, segment.start, segment.end, playhead) {
        return false;
    }
    let old_start = segment.start;
    let (cut_start, cut_end) = match side {
        TrimSide::Start => {
            segment.start = playhead;
            (old_start, playhead)
        }
        TrimSide::End => {
            let old_end = segment.end;
            segment.end = playhead;
            (playhead, old_end)
        }
    };
    let ripple = Camera3DRipple {
        old_start,
        new_start: segment.start,
        cut_start,
        cut_end,
        shift: 0.,
        retains_left: side == TrimSide::End,
        retains_right: side == TrimSide::Start,
    };
    for track in segment.tracks.all_tracks_mut() {
        ripple_camera3d_keyframes(track, ripple);
    }
    segment.properties = crate::editor_panels::start_pose(segment);
    true
}

/// Needs a frame of room on both sides: a playhead parked at the very end of
/// the timeline otherwise "trims" a sliver of a few milliseconds.
pub fn clip_at_output(timeline: &TimelineConfiguration, output_time: f64) -> Option<(usize, f64)> {
    let holds = timeline.hold_windows();
    let time = output_time - held_time_before(&holds, output_time);
    let offsets = editor_timeline::clip_timeline_offsets(timeline);
    timeline
        .segments
        .iter()
        .enumerate()
        .find_map(|(index, segment)| {
            let offset = offsets.get(index).copied().unwrap_or(0.0);
            let local = time - offset;
            (local >= MIN_CLIP_PIECE && local <= segment.duration() - MIN_CLIP_PIECE)
                .then_some((index, local))
        })
}

pub fn trim_clip_to_playhead(
    timeline: &mut TimelineConfiguration,
    output_time: f64,
    side: TrimSide,
) -> (RangeCut, Option<f64>) {
    let Some((index, local)) = clip_at_output(timeline, output_time) else {
        return (RangeCut::Empty, None);
    };
    let duration = timeline.segments[index].duration();
    let offset = editor_timeline::clip_timeline_offsets(timeline)
        .get(index)
        .copied()
        .unwrap_or(0.0);
    let holds = timeline.hold_windows();
    let landing = effective_to_output(&holds, offset);
    let outcome = match side {
        TrimSide::Start => cut_clip_range(timeline, index, 0.0, local),
        TrimSide::End => cut_clip_range(timeline, index, local, duration),
    };
    let playhead = (outcome == RangeCut::Applied && side == TrimSide::Start).then_some(landing);
    (outcome, playhead)
}

pub fn ripple_insert_output_tracks(
    timeline: &mut TimelineConfiguration,
    boundary: f64,
    shift: f64,
) {
    use crate::editor_clips::{ripple_keyboard_track, ripple_track};
    ripple_track(&mut timeline.style_segments, boundary, shift);
    ripple_track(&mut timeline.image_segments, boundary, shift);
    ripple_track(&mut timeline.zoom_segments, boundary, shift);
    ripple_track(&mut timeline.scene_segments, boundary, shift);
    ripple_track(&mut timeline.text_segments, boundary, shift);
    ripple_track(&mut timeline.shape_segments, boundary, shift);
    ripple_track(&mut timeline.caption_segments, boundary, shift);
    ripple_keyboard_track(&mut timeline.keyboard_segments, boundary, shift);
    ripple_track(&mut timeline.audio_segments, boundary, shift);
    for segment in &mut timeline.mask_segments {
        if segment.start >= boundary {
            segment.start += shift;
            segment.end += shift;
        } else if segment.end > boundary {
            let local = boundary - segment.start;
            for time in segment
                .keyframes
                .position
                .iter_mut()
                .map(|key| &mut key.time)
                .chain(segment.keyframes.size.iter_mut().map(|key| &mut key.time))
                .chain(
                    segment
                        .keyframes
                        .intensity
                        .iter_mut()
                        .map(|key| &mut key.time),
                )
            {
                if *time >= local {
                    *time += shift;
                }
            }
            segment.end += shift;
        }
    }
    for segment in &mut timeline.camera3d_segments {
        if segment.start >= boundary {
            segment.start += shift;
            segment.end += shift;
        } else if segment.end > boundary {
            let local = boundary - segment.start;
            for track in segment.tracks.all_tracks_mut() {
                for keyframe in track.iter_mut() {
                    if keyframe.time >= local {
                        keyframe.time += shift;
                    }
                }
            }
            segment.end += shift;
        }
    }
}

pub fn carry_keyboard_with_clips(
    before: &TimelineConfiguration,
    timeline: &mut TimelineConfiguration,
    new_index: impl Fn(usize) -> usize,
) {
    let old_offsets = editor_timeline::clip_timeline_offsets(before);
    let new_offsets = editor_timeline::clip_timeline_offsets(timeline);
    let old_holds = before.hold_windows();
    let new_holds = timeline.hold_windows();
    let clips = &timeline.segments;
    let old_end = |index: usize| {
        effective_to_output(
            &old_holds,
            old_offsets[index] + before.segments[index].duration(),
        )
    };
    let new_end = |index: usize| {
        effective_to_output(&new_holds, new_offsets[index] + clips[index].duration())
    };
    let locate = |output: f64| -> Option<(Option<usize>, f64)> {
        let held = old_holds
            .iter()
            .find(|(start, end)| output >= *start && output < *end)
            .map(|(start, _)| output - start);
        let effective = output
            - old_holds
                .iter()
                .map(|(start, end)| (output - start).clamp(0.0, end - start))
                .sum::<f64>();
        let mut owners = before
            .segments
            .iter()
            .zip(&old_offsets)
            .enumerate()
            .rev()
            .filter(|(_, (clip, offset))| match held {
                Some(_) => **offset <= effective && effective <= **offset + clip.duration(),
                None => **offset <= effective && effective < **offset + clip.duration(),
            })
            .peekable();
        if owners.peek().is_none() {
            return Some((None, output));
        }
        owners.find_map(|(index, (clip, offset))| {
            let source = clip.start + (effective - offset) * clip.timescale;
            let target = new_index(index);
            let clip = clips.get(target)?;
            let moved = new_offsets[target] + (source - clip.start) / clip.timescale;
            let carried = match held {
                Some(into) => (clip.start <= source && source <= clip.end).then(|| {
                    let frame = effective_to_output_end(&new_holds, moved);
                    let still_held = new_holds
                        .iter()
                        .any(|(start, _)| (start - frame).abs() < 1e-9);
                    if still_held { frame + into } else { frame }
                }),
                None => (clip.start..clip.end)
                    .contains(&source)
                    .then(|| effective_to_output(&new_holds, moved)),
            }?;
            Some((Some(index), carried))
        })
    };
    let carry = |output: f64| locate(output).map(|(_, carried)| carried);
    let torn_apart = |first: usize, second: usize| {
        let gap = new_index(second) as isize - new_index(first) as isize;
        let old_gap = second as isize - first as isize;
        gap != old_gap && !(0..=old_gap).contains(&gap)
    };
    timeline.keyboard_segments = std::mem::take(&mut timeline.keyboard_segments)
        .into_iter()
        .flat_map(|segment| {
            let owned: Vec<(f64, usize)> = segment
                .keys
                .iter()
                .map(|key| segment.start + key.time_offset / 1000.0)
                .filter_map(|time| Some((time, locate(time)?.0?)))
                .collect();
            let cuts: Vec<f64> = owned
                .windows(2)
                .filter(|pair| torn_apart(pair[0].1, pair[1].1))
                .map(|pair| {
                    let ((first, owner), (second, _)) = (pair[0], pair[1]);
                    let clip_end = old_end(owner);
                    if first < clip_end && clip_end <= second {
                        clip_end
                    } else {
                        second
                    }
                })
                .collect();
            let mut pieces = Vec::with_capacity(cuts.len() + 1);
            let mut rest = segment;
            for cut in cuts {
                if let Some((head, tail)) = split_keyboard_segment(&rest, cut) {
                    pieces.push(head);
                    rest = tail;
                }
            }
            pieces.push(rest);
            pieces
        })
        .collect();
    timeline.keyboard_segments.retain_mut(|segment| {
        let times: Vec<f64> = if segment.keys.is_empty() {
            vec![segment.start]
        } else {
            segment
                .keys
                .iter()
                .map(|key| segment.start + key.time_offset / 1000.0)
                .collect()
        };
        let located: Vec<Option<(Option<usize>, f64)>> =
            times.iter().map(|time| locate(*time)).collect();
        let carried: Vec<Option<f64>> = located
            .iter()
            .map(|located| located.map(|(_, carried)| carried))
            .collect();
        let Some((first, moved)) = times
            .iter()
            .zip(&carried)
            .find_map(|(time, carried)| carried.map(|carried| (*time, carried)))
        else {
            return false;
        };
        let (last, last_moved) = times
            .iter()
            .zip(&carried)
            .rev()
            .find_map(|(time, carried)| carried.map(|carried| (*time, carried)))
            .unwrap_or((first, moved));
        if !segment.relabel_kept(|i, _| carried[i].is_some()) {
            return false;
        }
        let lead = first - segment.start;
        let lead_survives =
            carry(segment.start).is_some_and(|start| (moved - lead - start).abs() < 1e-6);
        let start = if lead_survives { moved - lead } else { moved };
        let mut end = segment.end + last_moved - last;
        if let Some(owner) = located
            .iter()
            .rev()
            .flatten()
            .next()
            .and_then(|(owner, _)| *owner)
        {
            let target = new_index(owner);
            let successor = |index: usize, count: usize| (index + 1 < count).then_some(index + 1);
            let same_neighbor = successor(owner, before.segments.len()).map(&new_index)
                == successor(target, clips.len());
            if segment.end <= old_end(owner) + 1e-9 || !same_neighbor {
                end = end.min(new_end(target));
            }
        }
        segment.end = end.max(start);
        segment.start = start;
        let mut carried = carried.into_iter();
        segment
            .keys
            .retain_mut(|key| match carried.next().flatten() {
                Some(time) => {
                    key.time_offset = ((time - start) * 1000.0).max(0.0);
                    true
                }
                None => false,
            });
        true
    });
}

const KEYBOARD_CONTINUATION: &str = "-continued";

pub fn keyboard_follow_holds(
    before: &TimelineConfiguration,
    timeline: &mut TimelineConfiguration,
) -> bool {
    let old_holds = before.hold_windows();
    let new_holds = timeline.hold_windows();
    let same_clips = before.segments.len() == timeline.segments.len()
        && before
            .segments
            .iter()
            .zip(&timeline.segments)
            .all(|(old, new)| {
                old.recording_clip == new.recording_clip
                    && old.start == new.start
                    && old.end == new.end
                    && old.timescale == new.timescale
            })
        && before.transitions == timeline.transitions;
    if !same_clips || old_holds == new_holds {
        return false;
    }
    let segments = &mut timeline.keyboard_segments;
    rejoin_keyboard_across_holds(segments, &old_holds);
    for segment in segments.iter_mut() {
        let end = retime_through_holds(&old_holds, &new_holds, segment.end, true);
        segment.remap_times(|time| retime_through_holds(&old_holds, &new_holds, time, false));
        segment.end = end.max(segment.start);
    }
    cut_keyboard_around_holds(segments, &new_holds);
    true
}

fn retime_through_holds(old: &[(f64, f64)], new: &[(f64, f64)], time: f64, end: bool) -> f64 {
    let effective = time - held_time_before(old, time);
    let frame = effective_to_output_end(new, effective);
    let held_for = old
        .iter()
        .find(|(start, finish)| {
            if end {
                *start < time && time <= *finish
            } else {
                *start <= time && time < *finish
            }
        })
        .map(|(start, _)| time - start);
    let still_held = new.iter().find(|(start, _)| (start - frame).abs() < 1e-9);
    match (held_for, still_held) {
        (Some(held_for), Some((start, finish))) => start + held_for.min(finish - start),
        _ if end => frame,
        _ => effective_to_output(new, effective),
    }
}

fn rejoin_keyboard_across_holds(segments: &mut Vec<KeyboardTrackSegment>, holds: &[(f64, f64)]) {
    let effective = |time: f64| time - held_time_before(holds, time);
    sort_track(segments);
    for index in (0..segments.len()).rev() {
        let right = &segments[index];
        let Some(parent) = right.id.strip_suffix(KEYBOARD_CONTINUATION) else {
            continue;
        };
        let resumes_at = effective(right.start);
        let Some(left) = segments[..index].iter().position(|left| {
            left.id == parent
                && (effective(left.end) - resumes_at).abs() < 1e-6
                && continues_unedited(left, right)
        }) else {
            continue;
        };
        let right = segments.remove(index);
        segments[left].join(right);
    }
    for orphan in segments
        .iter_mut()
        .filter(|segment| segment.id.ends_with(KEYBOARD_CONTINUATION))
    {
        orphan.id = keyboard_split_id(orphan);
    }
}

fn continues_unedited(left: &KeyboardTrackSegment, right: &KeyboardTrackSegment) -> bool {
    (!right.keys.is_empty() || right.display_text == left.display_text)
        && left.fade_duration_override == right.fade_duration_override
        && left.position_override == right.position_override
        && left.color_override == right.color_override
        && left.background_color_override == right.background_color_override
        && left.font_size_override == right.font_size_override
        && left.uppercase_override == right.uppercase_override
}

fn cut_keyboard_around_holds(segments: &mut Vec<KeyboardTrackSegment>, holds: &[(f64, f64)]) {
    let mut pieces = Vec::with_capacity(segments.len());
    for mut rest in segments.drain(..) {
        for &(hold_start, hold_end) in holds {
            if rest.start < hold_start && hold_end < rest.end {
                let (left, right) = cut_keyboard_at_hold(rest, hold_start, hold_end);
                pieces.extend(left);
                rest = right;
            }
        }
        pieces.push(rest);
    }
    sort_track(&mut pieces);
    *segments = pieces;
}

fn cut_keyboard_at_hold(
    segment: KeyboardTrackSegment,
    hold_start: f64,
    hold_end: f64,
) -> (Option<KeyboardTrackSegment>, KeyboardTrackSegment) {
    let typed_before = segment
        .keys
        .iter()
        .filter(|key| segment.start + key.time_offset / 1000.0 < hold_start)
        .count();
    let (left, mut right) = if typed_before == segment.keys.len() {
        let mut left = segment.clone();
        left.end = hold_start;
        let mut continuation = segment;
        continuation.keys.clear();
        (left, continuation)
    } else if typed_before == 0 {
        return (None, segment);
    } else {
        match segment.split_at(hold_start) {
            Some(halves) => halves,
            None => return (None, segment),
        }
    };
    let resume = right
        .keys
        .iter()
        .map(|key| right.start + key.time_offset / 1000.0)
        .fold(hold_end, f64::min);
    right.trim_start_to(resume);
    right.id = format!("{}{KEYBOARD_CONTINUATION}", left.id);
    (Some(left), right)
}

/// The seven plain splits. 3D is **not** among them: `splitCamera3DSegment`
/// rebuilds both halves' pose tracks around the pose the segment held at the
/// cut (`ED/context.ts:640-676`), which needs the keyframe evaluator; see the
/// README deviation.
pub fn split_segment(
    timeline: &mut TimelineConfiguration,
    kind: TrackKind,
    index: usize,
    at: f64,
) -> bool {
    if kind == TrackKind::ThreeD || kind == TrackKind::Clip {
        return false;
    }
    let min = min_split_duration(kind);
    if kind == TrackKind::Keyboard {
        let Some(segment) = timeline.keyboard_segments.get(index) else {
            return false;
        };
        let duration = segment.end - segment.start;
        if at < min || duration - at < min {
            return false;
        }
        let Some((head, tail)) = split_keyboard_segment(segment, segment.start + at) else {
            return false;
        };
        timeline.keyboard_segments[index] = head;
        timeline.keyboard_segments.insert(index + 1, tail);
        return true;
    }
    with_track!(timeline, kind, |segments| split_at(
        segments, index, at, min
    ))
}

fn split_keyboard_segment(
    segment: &KeyboardTrackSegment,
    at: f64,
) -> Option<(KeyboardTrackSegment, KeyboardTrackSegment)> {
    let (head, mut tail) = segment.split_at(at)?;
    tail.id = keyboard_split_id(&head);
    Some((head, tail))
}

fn split_keyboard_at_clip_cut(segments: &mut Vec<KeyboardTrackSegment>, at: f64) {
    let tails: Vec<_> = segments
        .iter_mut()
        .filter(|segment| !segment.keys.is_empty())
        .filter_map(|segment| {
            let (head, tail) = split_keyboard_segment(segment, at)?;
            *segment = head;
            Some(tail)
        })
        .collect();
    if !tails.is_empty() {
        segments.extend(tails);
        sort_track(segments);
    }
}

// ---------------------------------------------------------------------------
// Creating a zoom segment
// ---------------------------------------------------------------------------

/// `createSegment` (`TL/ZoomTrack.tsx:202-239`): insert after every segment
/// that starts before this one, with the default amount and `mode: "auto"`.
/// Returns the index it landed at.
pub fn insert_zoom_segment(
    timeline: &mut TimelineConfiguration,
    start: f64,
    end: f64,
    amount: f64,
) -> usize {
    let mut index = 0;
    for (position, segment) in timeline.zoom_segments.iter().enumerate() {
        if segment.start < start {
            index = position + 1;
        }
    }
    timeline.zoom_segments.insert(
        index,
        ZoomSegment {
            start,
            end,
            amount,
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
        },
    );
    index
}

pub const MIN_AUDIO_SEGMENT_DURATION: f64 = 0.5;

pub fn free_lane<T: TrackSegmentOps>(segments: &[T], start: f64, end: f64) -> u32 {
    let used = used_lane_count(segments);
    (0..used)
        .find(|lane| {
            !segments.iter().any(|segment| {
                segment.lane() == *lane && segment.start() < end && start < segment.end()
            })
        })
        .unwrap_or(used)
}

pub fn used_lane_count<T: TrackSegmentOps>(segments: &[T]) -> u32 {
    segments
        .iter()
        .map(|segment| segment.lane() + 1)
        .max()
        .unwrap_or(0)
}

pub fn place_segment_at_time<T: TrackSegmentOps>(
    segments: &[T],
    time: f64,
    length: f64,
    total: f64,
) -> Option<(f64, f64)> {
    if !time.is_finite() || !length.is_finite() || length <= 0.0 {
        return None;
    }
    let mut gap_start: f64 = 0.0;
    let mut gap_end = f64::INFINITY;
    for segment in segments {
        if segment.start() <= time && time < segment.end() {
            return None;
        }
        if segment.end() <= time {
            gap_start = gap_start.max(segment.end());
        } else {
            gap_end = gap_end.min(segment.start());
        }
    }
    if gap_end - gap_start < length {
        return None;
    }
    let desired = if time >= total {
        time
    } else {
        time - length / 2.0
    };
    let start = desired.clamp(gap_start, (gap_end - length).max(gap_start));
    Some((start, start + length))
}

pub fn default_text_segment(start: f64, end: f64, track: u32) -> TextSegment {
    TextSegment {
        start,
        end,
        track,
        enabled: true,
        content: "Text".to_string(),
        center: XY::new(0.5, 0.5),
        size: XY::new(0.1, 0.055),
        font_family: "sans-serif".to_string(),
        font_size: 48.0,
        font_weight: 700.0,
        italic: false,
        color: "#ffffff".to_string(),
        background_color: None,
        background_style: Default::default(),
        uppercase: false,
        stroke_width: 0.0,
        stroke_color: "#000000".to_string(),
        gradient_color: None,
        glow: 0.0,
        fade_duration: 0.15,
        align: Default::default(),
        letter_spacing: 0.0,
        line_height: 1.2,
        opacity: 1.0,
        shadow: 0.0,
        animation_in: Default::default(),
        animation_out: Default::default(),
        animation_in_duration: 0.15,
        animation_out_duration: 0.15,
        layout: Default::default(),
        layout_transition: 0.5,
    }
}

pub fn default_mask_segment(start: f64, end: f64, track: u32) -> MaskSegment {
    let contract = mask_effect_contract();
    MaskSegment {
        start,
        end,
        track,
        enabled: true,
        mask_type: MaskKind::Sensitive,
        center: XY::new(0.5, 0.5),
        size: XY::new(0.35, 0.35),
        feather: 0.1,
        opacity: 1.0,
        pixelation: contract.default_amount,
        darkness: 0.5,
        fade_duration: 0.0,
        keyframes: Default::default(),
    }
}

pub fn default_audio_segment(
    start: f64,
    end: f64,
    track: u32,
    path: String,
    name: String,
    duration: Option<f64>,
) -> AudioTrackSegment {
    AudioTrackSegment {
        start,
        end,
        track,
        path,
        name: Some(name),
        enabled: true,
        trim_start: 0.0,
        volume_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        duration,
    }
}

fn sort_lane_segments<T: TrackSegmentOps>(segments: &mut [T]) {
    segments.sort_by(|a, b| {
        a.lane()
            .cmp(&b.lane())
            .then(a.start().total_cmp(&b.start()))
            .then(a.end().total_cmp(&b.end()))
    });
}

pub fn insert_text_segment(timeline: &mut TimelineConfiguration, segment: TextSegment) -> usize {
    let start = segment.start;
    let track = segment.track;
    timeline.text_segments.push(segment);
    sort_lane_segments(&mut timeline.text_segments);
    timeline
        .text_segments
        .iter()
        .rposition(|item| item.start == start && item.track == track)
        .unwrap_or(timeline.text_segments.len().saturating_sub(1))
}

pub fn insert_mask_segment(timeline: &mut TimelineConfiguration, segment: MaskSegment) -> usize {
    let start = segment.start;
    let track = segment.track;
    timeline.mask_segments.push(segment);
    sort_lane_segments(&mut timeline.mask_segments);
    timeline
        .mask_segments
        .iter()
        .rposition(|item| item.start == start && item.track == track)
        .unwrap_or(timeline.mask_segments.len().saturating_sub(1))
}

pub fn insert_shape_segment(timeline: &mut TimelineConfiguration, segment: ShapeSegment) -> usize {
    let start = segment.start;
    let track = segment.track;
    timeline.shape_segments.push(segment);
    sort_lane_segments(&mut timeline.shape_segments);
    timeline
        .shape_segments
        .iter()
        .rposition(|item| item.start == start && item.track == track)
        .unwrap_or(timeline.shape_segments.len().saturating_sub(1))
}

pub fn insert_audio_segment(
    timeline: &mut TimelineConfiguration,
    segment: AudioTrackSegment,
) -> usize {
    let start = segment.start;
    let track = segment.track;
    let path = segment.path.clone();
    timeline.audio_segments.push(segment);
    sort_lane_segments(&mut timeline.audio_segments);
    timeline
        .audio_segments
        .iter()
        .rposition(|item| item.start == start && item.track == track && item.path == path)
        .unwrap_or(timeline.audio_segments.len().saturating_sub(1))
}

pub fn default_camera3d_segment(start: f64, end: f64) -> Camera3DSegment {
    Camera3DSegment {
        start,
        end,
        enabled: true,
        properties: Camera3DProperties::default(),
        blur: cap_project::Camera3DBlur {
            mode: cap_project::Camera3DBlurMode::None,
            strength: 0.,
            falloff: 0.,
            focus_x: 0.37,
            focus_y: 0.5,
            focus_size: 0.5,
            angle: 0.,
            dir_position: 0.5,
            bokeh: false,
        },
        tracks: Default::default(),
        transition_in: 0.,
        transition_out: 0.,
    }
}

pub fn default_scene_segment(start: f64, end: f64) -> SceneSegment {
    SceneSegment {
        start,
        end,
        mode: SceneMode::CameraOnly,
        split_layout: None,
        transition_in: 0.3,
        transition_out: 0.3,
    }
}

pub fn insert_camera3d_segment(
    timeline: &mut TimelineConfiguration,
    segment: Camera3DSegment,
) -> usize {
    let start = segment.start;
    let mut index = 0;
    for (position, existing) in timeline.camera3d_segments.iter().enumerate() {
        if existing.start < start {
            index = position + 1;
        }
    }
    timeline.camera3d_segments.insert(index, segment);
    index
}

pub fn insert_scene_segment(timeline: &mut TimelineConfiguration, segment: SceneSegment) -> usize {
    let start = segment.start;
    let mut index = timeline.scene_segments.len();
    for (position, existing) in timeline.scene_segments.iter().enumerate().rev() {
        if existing.start > start {
            index = position;
        }
    }
    timeline.scene_segments.insert(index, segment);
    index
}

pub const NEW_CAPTION_LENGTH: f64 = 2.0;

pub const MIN_ADDED_CAPTION: f64 = 0.25;

/// Adds a caption with no word timings over `output`, in edited-timeline
/// seconds, to the source-time captions, and switches captions on. Returns
/// its index in `captions.segments`.
///
/// It is written in recording time like every other caption, so it stays on
/// its moment as clips are trimmed, cut or moved. It ends where its clip does:
/// past that point the recording jumps, and the caption would land on footage
/// it was never placed over. `None` when the clip leaves less than
/// [`MIN_ADDED_CAPTION`] of room, as inside a fullscreen text hold, or when
/// legacy captions cannot be moved to recording time yet.
pub fn add_caption_segment(
    project: &mut ProjectConfiguration,
    output: std::ops::Range<f64>,
    id: String,
    text: &str,
    recording_durations: &[f64],
) -> Option<usize> {
    let timeline = project.timeline.as_ref()?;
    let holds = timeline.hold_windows();
    if holds
        .iter()
        .any(|(start, end)| output.start >= *start && output.start < *end)
    {
        return None;
    }
    let effective = |time: f64| time - held_time_before(&holds, time);
    let (start, end) = (effective(output.start), effective(output.end));
    let mappings = crate::transcript::model::build_mappings(timeline, recording_durations);
    let mapping = mappings
        [..mappings.partition_point(|mapping| mapping.effective_start <= start + 1e-9)]
        .last()?;
    let start = start.max(mapping.effective_start);
    let end = end.min(mapping.effective_end());
    if !start.is_finite() || !end.is_finite() || end - start < MIN_ADDED_CAPTION {
        return None;
    }
    let source = |time: f64| {
        (mapping.source_start + (time - mapping.effective_start) * mapping.timescale) as f32
    };
    let (source_start, source_end) = (source(start), source(end));
    let recording_clip = cap_project::held_tail_clip(
        mapping.recording_clip,
        f64::from(source_end),
        recording_durations,
    );
    if project
        .captions
        .as_ref()
        .is_some_and(|captions| !captions.source_timed)
    {
        cap_project::synchronize_captions(project, recording_durations);
    }
    let captions = project
        .captions
        .get_or_insert_with(|| cap_project::CaptionsData {
            source_timed: true,
            ..Default::default()
        });
    if !captions.source_timed {
        return None;
    }
    captions.settings.enabled = true;
    let index = captions
        .segments
        .partition_point(|segment| segment.start <= source_start);
    captions.segments.insert(
        index,
        cap_project::CaptionSegment {
            id,
            start: source_start,
            end: source_end,
            text: text.to_string(),
            words: Vec::new(),
            recording_clip,
        },
    );
    Some(index)
}

pub fn find_placement<T: TrackSegmentOps>(
    segments: &[T],
    time: f64,
    length: f64,
    total: f64,
) -> Option<(f64, f64)> {
    if length <= 0.0 || total <= 0.0 {
        return None;
    }
    let mut sorted: Vec<&T> = segments.iter().collect();
    sorted.sort_by(|a, b| a.start().total_cmp(&b.start()));

    let mut gaps = Vec::new();
    let mut cursor = 0.0;
    for segment in &sorted {
        if segment.start() - cursor >= length {
            gaps.push((cursor, segment.start()));
        }
        cursor = cursor.max(segment.end());
    }
    if total - cursor >= length {
        gaps.push((cursor, total));
    }
    if gaps.is_empty() {
        return None;
    }

    let max_start = (total - length).max(0.0);
    let desired = (time - length / 2.0).clamp(0.0, max_start);
    let containing = gaps
        .iter()
        .copied()
        .find(|(start, end)| desired >= *start && desired + length <= *end)
        .or_else(|| {
            gaps.iter()
                .copied()
                .find(|(start, _)| *start >= desired)
                .or_else(|| gaps.last().copied())
        })?;
    let start = desired.clamp(containing.0, containing.1 - length);
    Some((start, start + length))
}

pub fn ensure_timeline(project: &mut ProjectConfiguration, clip_display_durations: &[f64]) -> bool {
    if project.timeline.is_some() {
        return true;
    }
    if clip_display_durations.is_empty() {
        return false;
    }
    project.timeline = Some(TimelineConfiguration {
        segments: clip_display_durations
            .iter()
            .enumerate()
            .map(|(index, duration)| TimelineSegment {
                recording_clip: index as u32,
                timescale: 1.0,
                start: 0.0,
                end: *duration,
                name: None,
                speed_audio_mode: None,
                hide_cursor: None,
                voice_eq: None,
                volume: None,
            })
            .collect(),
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
    true
}

// ---------------------------------------------------------------------------
// The clip track
// ---------------------------------------------------------------------------

/// `minRecordedDuration` (`TL/ClipTrack.tsx:1141-1152`), identical on both
/// handles, in the **recording** domain so the pixel and transition terms are
/// scaled by `timescale`. Deliberate deviation from the source's
/// `max(1s, 100px)`: at fit-to-window zoom the 100px term alone forbids
/// trimming below several seconds, and Cap's own Clips feature emits
/// sub-second segments -- so the floor here is a tenth of a second plus a
/// 20px grabbability floor (a 20px box is still fully covered by its
/// handles). The transition term is a correctness constraint -- a crossfade
/// needs twice its duration of material -- and stays.
pub fn clip_min_recorded_duration(
    timeline: &TimelineConfiguration,
    index: usize,
    secs_per_pixel: f64,
) -> f64 {
    let Some(segment) = timeline.segments.get(index) else {
        return 0.1;
    };
    let transition = |at: usize| {
        timeline
            .effective_transition(at)
            .map_or(0., |transition| transition.duration)
    };
    let neighbouring = transition(index).max(transition(index + 1));
    0.1f64
        .max(secs_per_pixel * 20. * segment.timescale)
        .max(neighbouring * 2. * segment.timescale)
}

fn clip_available_source_duration(
    timeline: &TimelineConfiguration,
    index: usize,
    clip_display_durations: &[f64],
    recording_duration: f64,
) -> f64 {
    let used: f64 = timeline
        .segments
        .iter()
        .enumerate()
        .filter(|(other, _)| *other != index)
        .map(|(_, segment)| {
            let media_end = clip_display_durations
                .get(segment.recording_clip as usize)
                .copied()
                .unwrap_or(f64::INFINITY);
            (segment.end.min(media_end) - segment.start).max(0.)
        })
        .sum();
    (recording_duration - used).max(0.)
}

/// The clip start handle's clamp (`TL/ClipTrack.tsx:1186-1196`).
///
/// `clip_display_durations[recording_clip]` is
/// `editorInstance.recordings.segments[seg.recordingSegment].display.duration`.
pub fn clip_trim_start(
    timeline: &TimelineConfiguration,
    index: usize,
    new_start: f64,
    secs_per_pixel: f64,
    clip_display_durations: &[f64],
    recording_duration: f64,
) -> Option<f64> {
    let segment = timeline.segments.get(index)?;
    let min_recorded = clip_min_recorded_duration(timeline, index, secs_per_pixel);
    let max_segment = clip_display_durations
        .get(segment.recording_clip as usize)
        .copied()
        .unwrap_or(f64::INFINITY);
    let available =
        clip_available_source_duration(timeline, index, clip_display_durations, recording_duration);
    let max_duration = max_segment.min(available);
    // A clip whose end already runs past its media (a late-audio clip moved
    // by `cap_project::migrate_late_audio_alignment`) holds its last frame
    // there; that tail is not recorded material, so the start may still open
    // back to the clip's beginning.
    let recorded_end = segment.end.min(max_segment);

    // `prevSegmentIsSameClip ? prevSegment.end : 0` -- a clip split in two may
    // not be trimmed back over its own left-hand half. That floor only means
    // anything when the neighbour really is the left-hand half, i.e. ends at
    // or before this clip's start. Duplicated and auto-generated clips
    // *overlap* their neighbours' source ranges, which puts the floor above
    // the clip's own start and clamps the handle into a window it was never
    // in -- the handle teleports and cannot reduce the clip (the Tauri clamp
    // at `TL/ClipTrack.tsx:1191` shares this flaw on such projects).
    let previous_floor = index
        .checked_sub(1)
        .and_then(|previous| timeline.segments.get(previous))
        .filter(|previous| previous.recording_clip == segment.recording_clip)
        .filter(|previous| previous.end <= segment.start)
        .map_or(0., |previous| previous.end);

    // A clip already below the minimum duration must not be *grown* by its
    // own clamp -- without this, pressing the start handle of a sub-minimum
    // clip teleports its start leftwards to make up the difference.
    let ceiling = (segment.end - min_recorded).max(segment.start);
    Some(
        new_start
            .max(previous_floor)
            .max((recorded_end - max_duration).min(segment.start))
            .min(ceiling),
    )
}

/// The clip end handle's clamp (`TL/ClipTrack.tsx:1319-1334`).
pub fn clip_trim_end(
    timeline: &TimelineConfiguration,
    index: usize,
    new_end: f64,
    secs_per_pixel: f64,
    clip_display_durations: &[f64],
    recording_duration: f64,
) -> Option<f64> {
    let segment = timeline.segments.get(index)?;
    let min_recorded = clip_min_recorded_duration(timeline, index, secs_per_pixel);
    let max_segment = clip_display_durations
        .get(segment.recording_clip as usize)
        .copied()
        .unwrap_or(f64::INFINITY);
    let available =
        clip_available_source_duration(timeline, index, clip_display_durations, recording_duration);

    // Mirror of the start handle's floor: the next clip's start is only a
    // ceiling when that clip really is the right-hand half of a split,
    // starting at or after this clip's end.
    let next_ceiling = timeline
        .segments
        .get(index + 1)
        .filter(|next| next.recording_clip == segment.recording_clip)
        .filter(|next| next.start >= segment.end)
        // A saved end past the media (see `clip_trim_start`) stays reachable,
        // so a small drag does not snap the held tail away.
        .map_or(max_segment.max(segment.end), |next| next.start);

    // Mirror of the start handle's growth guard for sub-minimum clips.
    let floor = (segment.start + min_recorded).min(segment.end);
    Some(
        new_end
            .min((segment.start + available).max(segment.end))
            .min(next_ceiling)
            .max(floor),
    )
}

// ---------------------------------------------------------------------------
// Auto zoom
// ---------------------------------------------------------------------------

pub fn settle_pending_auto_zoom(
    project: &mut ProjectConfiguration,
    clicks_by_clip: &[Vec<CursorClickEvent>],
    edited: bool,
    enabled: bool,
    zoom_amount: f64,
) -> bool {
    if !project.auto_zoom_pending {
        return false;
    }
    project.auto_zoom_pending = false;
    let version = project.auto_zoom_version;
    let Some(timeline) = project.timeline.as_mut() else {
        return false;
    };
    if edited || !enabled || !timeline.zoom_segments.is_empty() {
        return false;
    }
    let segments =
        generate_zoom_segments_for_timeline(clicks_by_clip, timeline, zoom_amount, version);
    if segments.is_empty() {
        return false;
    }
    timeline.zoom_segments = segments;
    true
}

pub fn generate_zoom_segments_for_timeline(
    clicks_by_clip: &[Vec<CursorClickEvent>],
    timeline: &TimelineConfiguration,
    zoom_amount: f64,
    auto_zoom_version: u32,
) -> Vec<ZoomSegment> {
    let ordered_clicks: Vec<_> = clicks_by_clip
        .iter()
        .map(|clicks| {
            let mut ordered: Vec<_> = clicks
                .iter()
                .filter(|click| click.time_ms.is_finite())
                .collect();
            ordered.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
            ordered
        })
        .collect();
    let holds = timeline.hold_windows();
    let offsets = crate::editor_timeline::clip_timeline_offsets(timeline);
    let mut mapped = Vec::new();
    for (segment, offset) in timeline.segments.iter().zip(offsets) {
        if !segment.start.is_finite()
            || !segment.end.is_finite()
            || !segment.timescale.is_finite()
            || segment.timescale <= 0.0
            || segment.end <= segment.start
        {
            continue;
        }
        let Some(clicks) = ordered_clicks.get(segment.recording_clip as usize) else {
            continue;
        };
        let start = clicks.partition_point(|click| click.time_ms / 1000.0 < segment.start);
        let end = clicks.partition_point(|click| click.time_ms / 1000.0 < segment.end);
        for click in &clicks[start..end] {
            let source_time = click.time_ms / 1000.0;
            let effective = offset + (source_time - segment.start) / segment.timescale;
            let mut click = (**click).clone();
            click.time_ms = effective_to_output(&holds, effective) * 1000.0;
            mapped.push(click);
        }
    }
    // Crossfades overlap neighbouring clips, so clip order is not output
    // order. Version 1 joins ranges in the order it is given them; version 0
    // sorts on its own and is left exactly as it was.
    if auto_zoom_version >= cap_project::auto_zoom::AUTO_ZOOM_VERSION {
        mapped.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
    }
    auto_zoom_segments(
        auto_zoom_version,
        mapped,
        timeline.video_duration(),
        zoom_amount,
    )
}

/// `splitClipSegment(time, index)` (`ED/context.ts:512-580`).
///
/// `output_time` is in the *held* output domain the clip boxes are drawn in;
/// the first thing the action does is subtract the holds before it, which puts
/// it back in the gapless recording-flow domain the offsets live in.
pub fn split_clip_segment(
    timeline: &mut TimelineConfiguration,
    output_time: f64,
    requested_index: Option<usize>,
) -> bool {
    let holds = timeline.hold_windows();
    let time = output_time - held_time_before(&holds, output_time);
    let offsets = crate::editor_timeline::clip_timeline_offsets(timeline);

    let mut index = requested_index.filter(|index| *index < timeline.segments.len());
    if index.is_none() {
        for (position, segment) in timeline.segments.iter().enumerate() {
            let duration = segment.duration();
            let offset = offsets.get(position).copied().unwrap_or(0.);
            if time >= offset && time <= offset + duration {
                index = Some(position);
            }
        }
    }
    let Some(index) = index else { return false };

    let segment = timeline.segments[index].clone();
    let local_time = time - offsets.get(index).copied().unwrap_or(0.);
    let duration = segment.duration();
    if local_time <= 0. || local_time >= duration {
        return false;
    }

    let incoming = timeline
        .effective_transition(index)
        .map_or(0., |transition| transition.duration);
    let outgoing = timeline
        .effective_transition(index + 1)
        .map_or(0., |transition| transition.duration);
    if local_time < incoming * 2. || duration - local_time < outgoing * 2. {
        return false;
    }

    let boundary = segment.start + local_time * segment.timescale;
    let mut tail = segment.clone();
    tail.start = boundary;
    timeline.segments.insert(index + 1, tail);
    timeline.segments[index].end = boundary;
    split_keyboard_at_clip_cut(&mut timeline.keyboard_segments, output_time);

    // `transitionsAfterClipSplit` -- everything after the split point shifts
    // up by one, and the split boundary itself is a hard cut.
    for transition in timeline.transitions.iter_mut() {
        if transition.segment_index as usize > index {
            transition.segment_index += 1;
        }
    }
    true
}

/// `heldTimeBefore` (`ED/timeline-holds.ts`): how much held time an output
/// timestamp sits past. Rust's own copy is private, so it is transcribed the
/// same way `effective_to_output` was in E3.
pub fn held_time_before(holds: &[(f64, f64)], output_time: f64) -> f64 {
    let mut held = 0.;
    for (start, end) in holds {
        if output_time >= *end {
            held += end - start;
        } else if output_time > *start {
            held += output_time - start;
            break;
        } else {
            break;
        }
    }
    held
}

// ---------------------------------------------------------------------------
// Split snapping
// ---------------------------------------------------------------------------

/// `SPLIT_SNAP_PX` / `SPLIT_EDGE_EPSILON` (`TL/split-snapping.ts:9-10`).
pub const SPLIT_SNAP_PX: f64 = 7.;
pub const SPLIT_EDGE_EPSILON: f64 = 0.05;

/// `splitTimeAt(e)` (`TL/ClipTrack.tsx:666-682`): the raw pointer time, or the
/// snapped one. **Alt disables snapping entirely** -- `if (e.altKey) return {
/// time: raw, snapped: null }` -- which is the escape hatch for cutting
/// somewhere a boundary would otherwise pull the cut away from.
#[allow(clippy::too_many_arguments)]
pub fn split_time_at(
    raw: f64,
    clip_start: f64,
    clip_end: f64,
    radius: f64,
    timeline: &TimelineConfiguration,
    playhead: f64,
    alt: bool,
) -> (f64, bool) {
    if alt {
        return (raw, false);
    }
    snap_split_time(raw, clip_start, clip_end, radius, timeline, playhead)
}

/// `snapSplitTime` (`TL/split-snapping.ts:28-66`), verbatim.
///
/// Candidates are the playhead and every segment boundary on the eight
/// non-clip tracks, rejected outside `[clipStart + eps, clipEnd - eps]` (a cut
/// that close to an edge would leave a sliver) and outside `radius`. Ties go to
/// the earlier time. Alt skips the whole thing -- the caller's job
/// (`TL/ClipTrack.tsx:670-682`).
pub fn snap_split_time(
    raw: f64,
    clip_start: f64,
    clip_end: f64,
    radius: f64,
    timeline: &TimelineConfiguration,
    playhead: f64,
) -> (f64, bool) {
    let min = clip_start + SPLIT_EDGE_EPSILON;
    let max = clip_end - SPLIT_EDGE_EPSILON;
    let mut best: Option<f64> = None;
    let mut best_distance = f64::INFINITY;

    let mut consider = |candidate: f64| {
        if candidate < min || candidate > max {
            return;
        }
        let distance = (candidate - raw).abs();
        if distance > radius {
            return;
        }
        if distance < best_distance
            || (distance == best_distance && best.is_some_and(|current| candidate < current))
        {
            best_distance = distance;
            best = Some(candidate);
        }
    };

    consider(playhead);
    // `BOUNDARY_TRACKS` in the source's own order.
    for (start, end) in timeline
        .zoom_segments
        .iter()
        .map(|segment| (segment.start, segment.end))
        .chain(
            timeline
                .scene_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .chain(
            timeline
                .camera3d_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .chain(
            timeline
                .text_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .chain(
            timeline
                .mask_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .chain(
            timeline
                .shape_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .chain(
            timeline
                .caption_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .chain(
            timeline
                .keyboard_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .chain(
            timeline
                .audio_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .chain(
            timeline
                .style_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .chain(
            timeline
                .image_segments
                .iter()
                .map(|segment| (segment.start, segment.end)),
        )
        .collect::<Vec<_>>()
    {
        consider(start);
        consider(end);
    }

    match best {
        Some(time) => (time, true),
        None => (raw, false),
    }
}

pub fn clip_timeline_duration(timeline: &TimelineConfiguration) -> f64 {
    if timeline.segments.is_empty() {
        return 0.0;
    }
    let offsets = editor_timeline::clip_timeline_offsets(timeline);
    offsets[offsets.len() - 1] + timeline.segments[timeline.segments.len() - 1].duration()
}

fn timeline_shift_after_clip_duration_change(
    time: f64,
    old_current_start: f64,
    new_current_start: f64,
    old_stable_start: f64,
    old_next_boundary: f64,
    new_next_boundary: f64,
) -> f64 {
    if time < old_current_start {
        return 0.0;
    }
    if time < old_stable_start {
        let incoming_duration = old_stable_start - old_current_start;
        if incoming_duration <= f64::EPSILON {
            return 0.0;
        }
        return ((new_current_start - old_current_start) * (old_stable_start - time))
            / incoming_duration;
    }
    let full_shift = new_next_boundary - old_next_boundary;
    if time >= old_next_boundary {
        return full_shift;
    }
    if time <= old_stable_start {
        return 0.0;
    }
    let affected_duration = old_next_boundary - old_stable_start;
    if affected_duration <= f64::EPSILON {
        return full_shift;
    }
    (full_shift * (time - old_stable_start)) / affected_duration
}

fn scale_keyframe_times(tracks: &mut cap_project::Camera3DTracks, scale: f64) {
    for track in tracks.all_tracks_mut() {
        for keyframe in track.iter_mut() {
            keyframe.time *= scale;
        }
    }
}

fn normalize_clip_transitions(timeline: &mut TimelineConfiguration) {
    let count = timeline.segments.len();
    let mut next = Vec::new();
    for index in 1..count {
        if let Some(transition) = timeline.effective_transition(index) {
            next.push(transition);
        }
    }
    timeline.transitions = next;
}

/// Adds a key wherever an animated interval crosses a bend in a piecewise
/// time remap, valued as the renderer's linear interpolation had it, so
/// retiming the keys leaves the animation on its original path.
fn split_keyframes_at<K>(
    keys: &mut Vec<K>,
    bends: &[f64],
    time: fn(&K) -> f64,
    lerp: impl Fn(&K, &K, f64) -> K,
) {
    keys.sort_by(|a, b| time(a).total_cmp(&time(b)));
    for &bend in bends {
        let next = keys.partition_point(|key| time(key) <= bend);
        if next == 0 || next == keys.len() || time(&keys[next - 1]) == bend {
            continue;
        }
        let (prev, following) = (&keys[next - 1], &keys[next]);
        let t = (bend - time(prev)) / (time(following) - time(prev));
        let key = lerp(prev, following, t);
        keys.insert(next, key);
    }
}

fn lerp_vector_keyframe(
    prev: &cap_project::MaskVectorKeyframe,
    next: &cap_project::MaskVectorKeyframe,
    t: f64,
) -> cap_project::MaskVectorKeyframe {
    cap_project::MaskVectorKeyframe {
        time: prev.time + (next.time - prev.time) * t,
        x: prev.x + (next.x - prev.x) * t,
        y: prev.y + (next.y - prev.y) * t,
    }
}

pub fn set_clip_segment_timescale(
    timeline: &mut TimelineConfiguration,
    index: usize,
    timescale: f64,
) -> bool {
    if !(0.25..=8.0).contains(&timescale) || !timescale.is_finite() {
        return false;
    }
    let Some(segment) = timeline.segments.get(index) else {
        return false;
    };
    if (segment.timescale - timescale).abs() < f64::EPSILON {
        return false;
    }

    let old_duration = clip_timeline_duration(timeline);
    let old_offsets = editor_timeline::clip_timeline_offsets(timeline);
    let holds = timeline.hold_windows();
    let incoming_duration = timeline
        .effective_transition(index)
        .map_or(0.0, |transition| transition.duration);

    timeline.segments[index].timescale = timescale;
    normalize_clip_transitions(timeline);

    let new_duration = clip_timeline_duration(timeline);
    let new_offsets = editor_timeline::clip_timeline_offsets(timeline);
    let absolute_start = old_offsets[index] + incoming_duration;
    let old_next_boundary = old_offsets.get(index + 1).copied().unwrap_or(old_duration);
    let new_next_boundary = new_offsets.get(index + 1).copied().unwrap_or(new_duration);

    let effective = |time: f64| time - held_time_before(&holds, time);
    let shift = |time: f64| {
        timeline_shift_after_clip_duration_change(
            effective(time),
            old_offsets[index],
            new_offsets[index],
            absolute_start,
            old_next_boundary,
            new_next_boundary,
        )
    };

    for segment in &mut timeline.style_segments {
        segment.start += shift(segment.start);
        segment.end += shift(segment.end);
    }
    for segment in &mut timeline.image_segments {
        segment.start += shift(segment.start);
        segment.end += shift(segment.end);
    }
    for segment in &mut timeline.zoom_segments {
        segment.start += shift(segment.start);
        segment.end += shift(segment.end);
    }
    for segment in &mut timeline.scene_segments {
        segment.start += shift(segment.start);
        segment.end += shift(segment.end);
    }
    // Track times include fullscreen-title holds, during which the clip clock
    // stands still, so the remap also bends at every hold edge it spans.
    let retimed = old_offsets[index]..=old_next_boundary;
    let bends: Vec<f64> = [old_offsets[index], absolute_start, old_next_boundary]
        .map(|bend| effective_to_output(&holds, bend))
        .into_iter()
        .chain(
            holds
                .iter()
                .flat_map(|&(start, end)| [start, end])
                .filter(|&edge| retimed.contains(&effective(edge))),
        )
        .collect();
    for segment in &mut timeline.mask_segments {
        let old_start = segment.start;
        let start_shift = shift(old_start);
        segment.start += start_shift;
        segment.end += shift(segment.end);
        let keyframes = &mut segment.keyframes;
        let relative_bends: Vec<f64> = bends.iter().map(|bend| bend - old_start).collect();
        split_keyframes_at(
            &mut keyframes.position,
            &relative_bends,
            |key| key.time,
            lerp_vector_keyframe,
        );
        split_keyframes_at(
            &mut keyframes.size,
            &relative_bends,
            |key| key.time,
            lerp_vector_keyframe,
        );
        split_keyframes_at(
            &mut keyframes.intensity,
            &relative_bends,
            |key| key.time,
            |prev, next, t| cap_project::MaskScalarKeyframe {
                time: prev.time + (next.time - prev.time) * t,
                value: prev.value + (next.value - prev.value) * t,
            },
        );
        for time in keyframes
            .position
            .iter_mut()
            .chain(&mut keyframes.size)
            .map(|key| &mut key.time)
            .chain(keyframes.intensity.iter_mut().map(|key| &mut key.time))
        {
            *time += shift(old_start + *time) - start_shift;
        }
    }
    for segment in &mut timeline.text_segments {
        segment.start += shift(segment.start);
        segment.end += shift(segment.end);
    }
    for segment in &mut timeline.shape_segments {
        segment.start += shift(segment.start);
        segment.end += shift(segment.end);
    }
    for segment in &mut timeline.caption_segments {
        segment.start += shift(segment.start);
        segment.end += shift(segment.end);
    }
    for segment in &mut timeline.keyboard_segments {
        segment.remap_times(|time| time + shift(time));
    }
    for segment in &mut timeline.camera3d_segments {
        let previous_duration = segment.end - segment.start;
        segment.start += shift(segment.start);
        segment.end += shift(segment.end);
        let next_duration = segment.end - segment.start;
        if previous_duration > 0.0 && (next_duration - previous_duration).abs() > f64::EPSILON {
            scale_keyframe_times(&mut segment.tracks, next_duration / previous_duration);
        }
    }
    true
}

pub fn clip_is_muted(segment: &TimelineSegment) -> bool {
    segment.speed_audio_muted()
}

pub fn set_clip_volume(timeline: &mut TimelineConfiguration, index: usize, volume: f64) -> bool {
    if !volume.is_finite() {
        return false;
    }
    let Some(segment) = timeline.segments.get_mut(index) else {
        return false;
    };
    let volume = volume.clamp(0.0, 2.0);
    if segment.volume() == volume {
        return false;
    }
    segment.volume = (volume != 1.0).then_some(volume);
    true
}

pub fn set_clip_voice_eq(
    timeline: &mut TimelineConfiguration,
    indices: &[usize],
    voice_eq: Option<VoiceEq>,
) -> bool {
    let voice_eq = voice_eq.map(|voice_eq| voice_eq.sanitized());
    let mut changed = false;
    for index in indices {
        if let Some(segment) = timeline.segments.get_mut(*index)
            && segment.voice_eq != voice_eq
        {
            segment.voice_eq = voice_eq;
            changed = true;
        }
    }
    changed
}

pub fn set_clip_muted(timeline: &mut TimelineConfiguration, index: usize, muted: bool) -> bool {
    let Some(segment) = timeline.segments.get_mut(index) else {
        return false;
    };
    let next = if muted {
        Some(ClipSpeedAudioMode::Mute)
    } else if (segment.timescale - 1.0).abs() < f64::EPSILON {
        None
    } else {
        Some(ClipSpeedAudioMode::MaintainPitch)
    };
    if segment.speed_audio_mode == next {
        return false;
    }
    segment.speed_audio_mode = next;
    true
}

pub fn set_clip_segment_speed_audio_mode(
    timeline: &mut TimelineConfiguration,
    index: usize,
    mode: ClipSpeedAudioMode,
) -> bool {
    let Some(segment) = timeline.segments.get_mut(index) else {
        return false;
    };
    if segment.speed_audio_mode == Some(mode) {
        return false;
    }
    segment.speed_audio_mode = Some(mode);
    true
}

/// `setClipSegmentHideCursor` (`ED/context.ts`): the flag is stored only when
/// set, so an untouched clip serialises exactly as before.
pub fn set_clip_hide_cursor(
    timeline: &mut TimelineConfiguration,
    index: usize,
    hidden: bool,
) -> bool {
    let Some(segment) = timeline.segments.get_mut(index) else {
        return false;
    };
    if segment.hides_cursor() == hidden {
        return false;
    }
    segment.hide_cursor = hidden.then_some(true);
    true
}

/// `setClipSegmentName`: the trimmed name, or none when empty.
pub fn set_clip_name(timeline: &mut TimelineConfiguration, index: usize, name: &str) -> bool {
    let Some(segment) = timeline.segments.get_mut(index) else {
        return false;
    };
    let trimmed = name.trim();
    let next = (!trimmed.is_empty()).then(|| trimmed.to_string());
    if segment.name == next {
        return false;
    }
    segment.name = next;
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipMergeDirection {
    Previous,
    Next,
}

/// Why two neighbouring clips cannot be merged (`clipMergeBlocker`,
/// `ED/clip-merge.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipMergeBlocker {
    Edge,
    DifferentRecording,
    Gap,
    Speed,
}

impl ClipMergeBlocker {
    pub fn hint(self) -> &'static str {
        match self {
            Self::Edge => crate::i18n::tr::editor::window::clip_menu::merge_blocker::edge(),
            Self::DifferentRecording => {
                crate::i18n::tr::editor::window::clip_menu::merge_blocker::different_recording()
            }
            Self::Gap => crate::i18n::tr::editor::window::clip_menu::merge_blocker::gap(),
            Self::Speed => crate::i18n::tr::editor::window::clip_menu::merge_blocker::speed(),
        }
    }
}

const CLIP_MERGE_CONTIGUOUS_EPSILON: f64 = 1e-6;

pub fn clip_merge_kept_index(index: usize, direction: ClipMergeDirection) -> Option<usize> {
    match direction {
        ClipMergeDirection::Next => Some(index),
        ClipMergeDirection::Previous => index.checked_sub(1),
    }
}

pub fn clip_merge_blocker(
    segments: &[TimelineSegment],
    index: usize,
    direction: ClipMergeDirection,
) -> Option<ClipMergeBlocker> {
    let Some(kept) = clip_merge_kept_index(index, direction) else {
        return Some(ClipMergeBlocker::Edge);
    };
    let (Some(left), Some(right)) = (segments.get(kept), segments.get(kept + 1)) else {
        return Some(ClipMergeBlocker::Edge);
    };
    if left.recording_clip != right.recording_clip {
        return Some(ClipMergeBlocker::DifferentRecording);
    }
    if (left.end - right.start).abs() > CLIP_MERGE_CONTIGUOUS_EPSILON {
        return Some(ClipMergeBlocker::Gap);
    }
    if left.timescale != right.timescale {
        return Some(ClipMergeBlocker::Speed);
    }
    None
}

/// `mergeClipSegment` (`ED/context.ts`): the clip at `index` and its
/// neighbour become one clip spanning both, keeping the acted-on clip's
/// settings and whichever custom name exists. Any transition on the merged
/// boundary goes first (rippling the other tracks for the overlap it gave
/// back), so the merge itself is duration-neutral. Returns the merged clip's
/// index.
pub fn merge_clip_segments(
    timeline: &mut TimelineConfiguration,
    index: usize,
    direction: ClipMergeDirection,
) -> Option<usize> {
    if clip_merge_blocker(&timeline.segments, index, direction).is_some() {
        return None;
    }
    let kept = clip_merge_kept_index(index, direction)?;
    crate::editor_clips::drop_clip_transition(timeline, kept + 1);

    let settings = timeline.segments[index].clone();
    let right = timeline.segments.remove(kept + 1);
    let left = &mut timeline.segments[kept];
    let custom_name = |name: &Option<String>| {
        name.as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    };
    left.name = custom_name(&settings.name)
        .or_else(|| custom_name(&left.name))
        .or_else(|| custom_name(&right.name));
    left.end = right.end;
    left.speed_audio_mode = settings.speed_audio_mode;
    left.volume = settings.volume;
    left.hide_cursor = settings.hide_cursor;
    left.voice_eq = settings.voice_eq;

    // `transitionsAfterClipMerge`: the merged boundary's transition is gone,
    // everything past it shifts down one.
    timeline
        .transitions
        .retain(|transition| transition.segment_index as usize != kept + 1);
    for transition in timeline.transitions.iter_mut() {
        if transition.segment_index as usize > kept + 1 {
            transition.segment_index -= 1;
        }
    }
    Some(kept)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::editor_timeline::{SegmentDetail, TimelineModel};

    const OVERLAPPING_SEGMENT_END: f64 = 314.0 / 100.0;

    fn config(json: serde_json::Value) -> ProjectConfiguration {
        serde_json::from_value(json).expect("fixture parses")
    }

    fn zoom_fixture() -> ProjectConfiguration {
        config(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 30.0 }],
                "zoomSegments": [
                    { "start": 2.0, "end": 5.0, "amount": 1.5, "mode": "auto" },
                    { "start": 20.0, "end": 24.0, "amount": 2.0, "mode": "auto" }
                ]
            }
        }))
    }

    fn segments(model: &TimelineModel, kind: TrackKind) -> Vec<Segment> {
        match kind {
            TrackKind::Zoom => model.zoom.clone(),
            TrackKind::Clip => model.clips.clone(),
            TrackKind::Mask => model.mask.clone(),
            _ => Vec::new(),
        }
    }

    // -- Range cuts and trim to playhead ------------------------------------

    fn two_clips() -> TimelineConfiguration {
        config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 10.0, "end": 20.0 }
                ],
                "zoomSegments": [
                    { "start": 15.0, "end": 18.0, "amount": 1.5, "mode": "auto" }
                ]
            }
        }))
        .timeline
        .expect("timeline")
    }

    fn clip_edges(timeline: &TimelineConfiguration) -> Vec<(f64, f64)> {
        timeline
            .segments
            .iter()
            .map(|segment| (segment.start, segment.end))
            .collect()
    }

    #[test]
    fn a_range_across_two_clips_cuts_both_and_closes_the_gap() {
        let mut timeline = two_clips();
        assert_eq!(
            cut_output_range(&mut timeline, 5.0, 15.0),
            OutputRangeCut::Applied(2)
        );
        assert_eq!(clip_edges(&timeline), vec![(0.0, 5.0), (15.0, 20.0)]);
        assert!((clip_timeline_duration(&timeline) - 10.0).abs() < 1e-9);
        let zoom = &timeline.zoom_segments[0];
        assert!((zoom.start - 5.0).abs() < 1e-9, "{}", zoom.start);
        assert!((zoom.end - 8.0).abs() < 1e-9, "{}", zoom.end);
    }

    #[test]
    fn a_range_given_backwards_cuts_the_same() {
        let mut forwards = two_clips();
        let mut backwards = two_clips();
        cut_output_range(&mut forwards, 5.0, 15.0);
        cut_output_range(&mut backwards, 15.0, 5.0);
        assert_eq!(clip_edges(&forwards), clip_edges(&backwards));
    }

    #[test]
    fn a_range_over_everything_or_nothing_changes_nothing() {
        let mut timeline = two_clips();
        assert_eq!(
            cut_output_range(&mut timeline, 0.0, 20.0),
            OutputRangeCut::Refused(RangeCut::LastClip)
        );
        assert_eq!(
            cut_output_range(&mut timeline, 25.0, 30.0),
            OutputRangeCut::Empty
        );
        assert_eq!(
            cut_output_range(&mut timeline, 3.0, 3.0),
            OutputRangeCut::Empty
        );
        assert_eq!(clip_edges(&timeline), clip_edges(&two_clips()));
    }

    #[test]
    fn a_range_over_one_whole_clip_removes_it() {
        let mut timeline = two_clips();
        assert_eq!(
            cut_output_range(&mut timeline, 10.0, 20.0),
            OutputRangeCut::Applied(1)
        );
        assert_eq!(clip_edges(&timeline), vec![(0.0, 10.0)]);
    }

    #[test]
    fn trim_start_to_playhead_removes_the_head_and_lands_on_the_cut() {
        let mut timeline = two_clips();
        let (outcome, playhead) = trim_clip_to_playhead(&mut timeline, 13.0, TrimSide::Start);
        assert_eq!(outcome, RangeCut::Applied);
        assert_eq!(playhead, Some(10.0));
        assert_eq!(clip_edges(&timeline), vec![(0.0, 10.0), (13.0, 20.0)]);
    }

    #[test]
    fn trim_end_to_playhead_removes_the_tail_and_keeps_the_playhead() {
        let mut timeline = two_clips();
        let (outcome, playhead) = trim_clip_to_playhead(&mut timeline, 4.0, TrimSide::End);
        assert_eq!(outcome, RangeCut::Applied);
        assert_eq!(playhead, None);
        assert_eq!(clip_edges(&timeline), vec![(0.0, 4.0), (10.0, 20.0)]);
    }

    #[test]
    fn trim_to_playhead_on_a_clip_edge_does_nothing() {
        let mut timeline = two_clips();
        for time in [0.0, 10.0, 20.0, 25.0, 19.998, 10.001] {
            let (outcome, _) = trim_clip_to_playhead(&mut timeline, time, TrimSide::Start);
            assert_eq!(outcome, RangeCut::Empty, "{time}");
        }
        assert_eq!(clip_edges(&timeline), clip_edges(&two_clips()));
    }

    // -- Selection ----------------------------------------------------------

    #[test]
    fn a_plain_click_selects_one_segment() {
        let selection = click_selection(None, TrackKind::Zoom, 3, false, false);
        assert_eq!(selection, Some(Selection::single(TrackKind::Zoom, 3)));
    }

    #[test]
    fn cmd_click_toggles_and_an_emptied_selection_clears() {
        let base = Selection {
            track: TrackKind::Zoom,
            indices: vec![1, 2],
        };
        // Adding appends, keeping click order.
        let added = click_selection(Some(&base), TrackKind::Zoom, 5, false, true).unwrap();
        assert_eq!(added.indices, vec![1, 2, 5]);
        // Removing an already-selected index drops it.
        let removed = click_selection(Some(&added), TrackKind::Zoom, 2, false, true).unwrap();
        assert_eq!(removed.indices, vec![1, 5]);
        // Emptying it clears the selection entirely.
        let single = Selection::single(TrackKind::Zoom, 4);
        assert_eq!(
            click_selection(Some(&single), TrackKind::Zoom, 4, false, true),
            None
        );
        // Against another track's selection it starts fresh.
        let other = Selection::single(TrackKind::Text, 0);
        assert_eq!(
            click_selection(Some(&other), TrackKind::Zoom, 1, false, true),
            Some(Selection::single(TrackKind::Zoom, 1))
        );
    }

    #[test]
    fn shift_click_extends_from_the_last_selected_index() {
        let base = Selection {
            track: TrackKind::Clip,
            indices: vec![4, 1],
        };
        // The anchor is `indices.at(-1)` -- 1, not 4.
        let range = click_selection(Some(&base), TrackKind::Clip, 3, true, false).unwrap();
        assert_eq!(range.indices, vec![1, 2, 3]);
        // Backwards works the same way.
        let back = click_selection(Some(&range), TrackKind::Clip, 0, true, false).unwrap();
        assert_eq!(back.indices, vec![0, 1, 2, 3]);
        // Shift with no selection on this track is a plain click.
        assert_eq!(
            click_selection(None, TrackKind::Clip, 2, true, false),
            Some(Selection::single(TrackKind::Clip, 2))
        );
    }

    #[test]
    fn select_all_expands_to_the_tracks_segment_count() {
        let selection = Selection::single(TrackKind::Zoom, 1);
        assert_eq!(
            select_all_on_track(Some(&selection), 3).unwrap().indices,
            vec![0, 1, 2]
        );
        assert_eq!(select_all_on_track(None, 3), None);
        assert_eq!(select_all_on_track(Some(&selection), 0), None);
    }

    // -- History ------------------------------------------------------------

    fn with_zoom_count(count: usize) -> ProjectConfiguration {
        let mut config = zoom_fixture();
        let timeline = config.timeline.as_mut().unwrap();
        timeline.zoom_segments.clear();
        for index in 0..count {
            insert_zoom_segment(timeline, index as f64 * 2., index as f64 * 2. + 1., 1.5);
        }
        config
    }

    fn zoom_len(config: &ProjectConfiguration) -> usize {
        config
            .timeline
            .as_ref()
            .map_or(0, |timeline| timeline.zoom_segments.len())
    }

    #[test]
    fn history_counts_a_gesture_in_progress_as_an_edit() {
        let mut history = ProjectHistory::new(with_zoom_count(0));
        assert!(history.is_untouched());
        history.pause();
        assert!(!history.is_untouched());
        history.record(&with_zoom_count(1));
        assert!(!history.is_untouched());
        history.resume(&with_zoom_count(1));
        assert!(!history.is_untouched());
        assert!(history.can_undo());

        let mut clicked = ProjectHistory::new(with_zoom_count(0));
        clicked.pause();
        clicked.resume(&with_zoom_count(0));
        assert!(clicked.is_untouched());
    }

    /// A folded step undoes in one go; nothing folds once something has been
    /// undone, so redo stays intact.
    #[test]
    fn history_folds_a_step_into_the_one_before() {
        let mut history = ProjectHistory::new(with_zoom_count(0));
        history.record(&with_zoom_count(1));
        history.record(&with_zoom_count(2));
        assert_eq!(history.entry_count(), 3);
        history.fold_into_previous();
        assert_eq!(history.entry_count(), 2);
        assert_eq!(zoom_len(history.undo().unwrap()), 0);
        assert!(!history.can_undo());

        let mut undone = ProjectHistory::new(with_zoom_count(0));
        undone.record(&with_zoom_count(1));
        undone.record(&with_zoom_count(2));
        undone.undo();
        undone.fold_into_previous();
        assert_eq!(undone.entry_count(), 3);
        assert!(undone.can_redo());
    }

    #[test]
    fn history_reports_a_gesture_holding_it() {
        let mut history = ProjectHistory::new(with_zoom_count(0));
        assert!(!history.is_paused());
        history.pause();
        assert!(history.is_paused());
        history.resume(&with_zoom_count(1));
        assert!(!history.is_paused());
    }

    #[test]
    fn history_walks_back_and_forward_through_snapshots() {
        let mut history = ProjectHistory::new(with_zoom_count(0));
        assert!(!history.can_undo(), "one entry is nothing to undo");
        assert!(!history.can_redo());

        history.record(&with_zoom_count(1));
        history.record(&with_zoom_count(2));
        assert!(history.can_undo());

        assert_eq!(zoom_len(history.undo().unwrap()), 1);
        assert_eq!(zoom_len(history.undo().unwrap()), 0);
        assert!(!history.can_undo(), "the initial state is the floor");
        assert_eq!(zoom_len(history.redo().unwrap()), 1);
        assert_eq!(zoom_len(history.redo().unwrap()), 2);
        assert!(!history.can_redo());
    }

    #[test]
    fn a_new_change_truncates_the_redo_tail() {
        let mut history = ProjectHistory::new(with_zoom_count(0));
        history.record(&with_zoom_count(1));
        history.record(&with_zoom_count(2));
        history.undo();
        assert!(history.can_redo());
        history.record(&with_zoom_count(7));
        assert!(!history.can_redo(), "the 2-segment future is gone");
        assert_eq!(zoom_len(history.undo().unwrap()), 1);
    }

    /// The coalescing contract: a paused bracket that wrote something is one
    /// entry, and a paused bracket that wrote nothing is none.
    #[test]
    fn a_paused_drag_records_exactly_one_entry() {
        let mut history = ProjectHistory::new(with_zoom_count(0));
        history.pause();
        for count in 1..=20 {
            history.record(&with_zoom_count(count));
        }
        assert_eq!(history.depth(), 1, "nothing lands while paused");
        history.resume(&with_zoom_count(20));
        assert_eq!(history.depth(), 2, "the whole drag is one entry");
        assert_eq!(zoom_len(history.undo().unwrap()), 0);

        // A bracket that wrote nothing -- a click that selected and never
        // moved -- leaves the stack alone.
        let mut clean = ProjectHistory::new(with_zoom_count(0));
        clean.pause();
        clean.resume(&with_zoom_count(0));
        assert_eq!(clean.depth(), 1);
        assert!(!clean.can_undo());
    }

    #[test]
    fn a_drag_returning_to_its_start_keeps_undo_and_redo_unchanged() {
        let initial = ProjectConfiguration::default();
        let mut moved = initial.clone();
        moved.background.padding += 1.0;
        let mut future = initial.clone();
        future.background.padding += 2.0;
        let mut history = ProjectHistory::new(initial.clone());
        history.pause();
        history.record(&moved);
        history.record(&initial);
        history.resume(&initial);
        assert_eq!(history.depth(), 1);
        assert!(!history.can_undo());

        history.record(&future);
        history.undo();
        history.pause();
        history.record(&moved);
        history.record(&initial);
        history.resume(&initial);
        assert!(history.can_redo());
        assert_eq!(
            history.redo().unwrap().background.padding,
            future.background.padding
        );
    }

    /// The keys regenerated after a keyboard setting change join that
    /// change's undo step, however long the history already is. Asked a
    /// second time, the steps before it are left alone.
    #[test]
    fn a_step_folds_into_the_one_before_with_the_history_full() {
        for filled in [0, HISTORY_LIMIT + 5] {
            let mut history = ProjectHistory::new(with_zoom_count(0));
            for count in 0..filled {
                history.record(&with_zoom_count(count % 5));
            }
            history.record(&with_zoom_count(7));
            history.record(&with_zoom_count(8));
            let step = history.step();
            history.record(&with_zoom_count(9));
            assert_eq!(history.step(), step + 1, "{filled}");
            assert!(history.fold_step_after(step), "{filled}");
            assert_eq!(zoom_len(history.undo().unwrap()), 7, "{filled}");
            history.redo();
            assert!(!history.fold_step_after(step), "{filled}");
        }
    }

    /// A step folds only into the one it was recorded straight onto: not
    /// once that one was undone, and not with another edit in between.
    /// Undone and redone, that one is the newest again and the step folds.
    #[test]
    fn a_step_recorded_onto_another_entry_stays_its_own() {
        for filled in [0, HISTORY_LIMIT + 5] {
            let mut undone = ProjectHistory::new(with_zoom_count(0));
            for count in 0..filled {
                undone.record(&with_zoom_count(count % 5));
            }
            undone.record(&with_zoom_count(7));
            undone.record(&with_zoom_count(8));
            let step = undone.step();
            undone.undo();
            undone.record(&with_zoom_count(9));
            assert!(!undone.fold_step_after(step), "{filled}");
            assert_eq!(zoom_len(undone.undo().unwrap()), 7, "{filled}");

            let mut edited = ProjectHistory::new(with_zoom_count(0));
            for count in 0..filled {
                edited.record(&with_zoom_count(count % 5));
            }
            edited.record(&with_zoom_count(7));
            edited.record(&with_zoom_count(8));
            let step = edited.step();
            edited.record(&with_zoom_count(6));
            edited.record(&with_zoom_count(9));
            assert!(!edited.fold_step_after(step), "{filled}");
            assert_eq!(zoom_len(edited.undo().unwrap()), 6, "{filled}");

            let mut redone = ProjectHistory::new(with_zoom_count(0));
            for count in 0..filled {
                redone.record(&with_zoom_count(count % 5));
            }
            redone.record(&with_zoom_count(7));
            redone.record(&with_zoom_count(8));
            let step = redone.step();
            redone.undo();
            redone.redo();
            redone.record(&with_zoom_count(9));
            assert!(redone.fold_step_after(step), "{filled}");
            assert_eq!(zoom_len(redone.undo().unwrap()), 7, "{filled}");
        }
    }

    #[test]
    fn the_stack_is_capped_at_a_hundred_entries() {
        let mut history = ProjectHistory::new(with_zoom_count(0));
        for count in 0..200 {
            history.record(&with_zoom_count(count % 5));
        }
        assert_eq!(history.depth(), HISTORY_LIMIT);
    }

    /// A 20 minute recording cut into 30 clips, with 40 zooms and 400
    /// eight-word captions.
    fn long_captioned_project() -> ProjectConfiguration {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": (0..30).map(|index| serde_json::json!({
                    "timescale": 1.0, "start": index as f64 * 40.0, "end": index as f64 * 40.0 + 38.0
                })).collect::<Vec<_>>(),
                "zoomSegments": (0..40).map(|index| serde_json::json!({
                    "start": index as f64 * 28.0, "end": index as f64 * 28.0 + 3.0, "amount": 1.5, "mode": "auto"
                })).collect::<Vec<_>>()
            }
        }));
        let segments = (0..400)
            .map(|index| {
                let start = index as f32 * 3.0;
                cap_project::CaptionSegment {
                    id: format!("caption-{index}"),
                    start,
                    end: start + 2.8,
                    text: "the quick brown fox jumps over the dog".into(),
                    words: (0..8)
                        .map(|word| cap_project::CaptionWord {
                            text: "word".into(),
                            start: start + word as f32 * 0.35,
                            end: start + word as f32 * 0.35 + 0.3,
                        })
                        .collect(),
                    recording_clip: None,
                }
            })
            .collect();
        project.captions = Some(cap_project::CaptionsData {
            segments,
            source_timed: true,
            ..Default::default()
        });
        cap_project::synchronize_captions(&mut project, &[1200.0]);
        project
    }

    fn resume_after_drag(initial: &ProjectConfiguration, end: &ProjectConfiguration) -> usize {
        let mut history = ProjectHistory::new(initial.clone());
        history.pause();
        history.record(end);
        history.resume(end);
        history.depth()
    }

    #[test]
    fn a_drag_records_a_change_in_the_last_serialized_field() {
        let initial = long_captioned_project();
        let mut changed = initial.clone();
        changed.text_anim_version += 1;
        assert_eq!(resume_after_drag(&initial, &changed), 2);
        assert_eq!(resume_after_drag(&initial, &initial), 1);
    }

    #[test]
    #[ignore = "benchmark: cargo test --release -p cap-desktop-gpui --bin cap-gpui history_resume_benchmark -- --ignored --nocapture"]
    fn history_resume_benchmark() {
        let initial = long_captioned_project();
        let mut padding = initial.clone();
        padding.background.padding += 1.0;
        let mut caption = initial.clone();
        caption.timeline.as_mut().unwrap().caption_segments[200].text = "edited".into();
        for (label, end) in [
            ("padding", &padding),
            ("caption", &caption),
            ("unchanged", &initial),
        ] {
            let mut samples = (0..50)
                .map(|_| {
                    let mut history = ProjectHistory::new(initial.clone());
                    history.pause();
                    history.record(end);
                    let start = std::time::Instant::now();
                    history.resume(end);
                    start.elapsed()
                })
                .collect::<Vec<_>>();
            samples.sort();
            println!("{label}: median {:?}", samples[samples.len() / 2]);
        }
    }

    // -- Hit testing --------------------------------------------------------

    #[test]
    fn the_handles_reach_ten_pixels_either_side_of_an_edge() {
        let model = TimelineModel::build(&zoom_fixture(), false, false);
        let zoom = segments(&model, TrackKind::Zoom);
        // 30s over 1000px: 0.03 s/px, so the first segment spans 66.7..166.7.
        let spp = 0.03;
        let at = |x: f64| hit_test(&zoom, 0, x, 0., spp);

        assert_eq!(
            at(2.0 / spp),
            Hit::Handle {
                index: 0,
                start: true
            }
        );
        assert_eq!(
            at(2.0 / spp + 9.),
            Hit::Handle {
                index: 0,
                start: true
            },
            "inside the segment but inside the handle too"
        );
        assert_eq!(at(2.0 / spp + 11.), Hit::Body { index: 0 });
        assert_eq!(
            at(5.0 / spp - 3.),
            Hit::Handle {
                index: 0,
                start: false
            }
        );
        assert_eq!(
            at(5.0 / spp + 8.),
            Hit::Handle {
                index: 0,
                start: false
            },
            "the end handle overhangs into the gap"
        );
        assert_eq!(at(12.0 / spp), Hit::Empty);
        assert_eq!(at(21.0 / spp), Hit::Body { index: 1 });
    }

    /// Two segments that share an edge -- which every pair of adjacent clips
    /// does -- have two handles stacked on the same 20 pixels. The DOM (and so
    /// the shipping app) gives the whole zone to the later segment's start
    /// handle, which makes the earlier clip's end unreachable and turns "trim
    /// the left clip" into "grow the right clip". Here the zone is split at
    /// the boundary instead: each side belongs to the segment whose box the
    /// pointer is actually in, and only the exact shared edge keeps the
    /// paint-order tiebreak.
    #[test]
    fn a_shared_edge_splits_between_both_segments_handles() {
        let clip = |start: f64, end: f64| Segment {
            start,
            end,
            lane: 0,
            detail: SegmentDetail::Clip {
                name: "Clip".into(),
                source_start: 0.,
                source_duration: end - start,
                timescale: 1.,
                muted: false,
                cursor_hidden: false,
                voice_eq: false,
                volume: 1.,
                recording_clip: 0,
                holds: Arc::from(&[][..]),
                transition_in: None,
            },
        };
        let clips = [clip(0., 10.), clip(10., 18.)];
        // 0.0125 s/px, so the shared edge at 10s is x = 800.
        assert_eq!(
            hit_test(&clips, 0, 800., 0., 0.0125),
            Hit::Handle {
                index: 1,
                start: true
            }
        );
        // Eight pixels inside clip 0 is clip 0's own end handle.
        assert_eq!(
            hit_test(&clips, 0, 792., 0., 0.0125),
            Hit::Handle {
                index: 0,
                start: false
            }
        );
        // Eight pixels inside clip 1 is clip 1's start handle.
        assert_eq!(
            hit_test(&clips, 0, 808., 0., 0.0125),
            Hit::Handle {
                index: 1,
                start: true
            }
        );
        // Past the handle's reach, clip 0's body takes over again.
        assert_eq!(
            hit_test(&clips, 0, 780., 0., 0.0125),
            Hit::Body { index: 0 }
        );
    }

    #[test]
    fn hit_testing_ignores_other_lanes() {
        let masks = vec![
            Segment {
                start: 0.,
                end: 5.,
                lane: 0,
                detail: SegmentDetail::Mask { label: "Sensitive" },
            },
            Segment {
                start: 0.,
                end: 5.,
                lane: 1,
                detail: SegmentDetail::Mask { label: "Highlight" },
            },
        ];
        assert_eq!(hit_test(&masks, 1, 100., 0., 0.01), Hit::Body { index: 1 });
        assert_eq!(hit_test(&masks, 0, 100., 0., 0.01), Hit::Body { index: 0 });
        assert_eq!(hit_test(&masks, 2, 100., 0., 0.01), Hit::Empty);
    }

    // -- Trim ---------------------------------------------------------------

    #[test]
    fn the_trim_floor_is_the_larger_of_the_two_per_track_minimums() {
        // Zoomed out: 0.05 s/px, so 40px is 2s and the pixel floor wins.
        assert_eq!(min_segment_duration(TrackKind::Zoom, 0.05), 2.);
        // Zoomed in: 0.01 s/px puts 40px at 0.4s, so the 1s floor wins.
        assert_eq!(min_segment_duration(TrackKind::Zoom, 0.01), 1.);
        assert_eq!(min_segment_duration(TrackKind::Keyboard, 0.001), 0.3);
        assert_eq!(min_segment_duration(TrackKind::Audio, 0.001), 0.5);
        assert_eq!(min_segment_duration(TrackKind::Mask, 0.05), 4.);
    }

    #[test]
    fn a_double_clicked_handle_fills_the_gap_to_its_neighbour() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 30.0 }],
                "zoomSegments": [
                    { "start": 2.0, "end": 5.0, "amount": 1.5, "mode": "auto" },
                    { "start": 20.0, "end": 24.0, "amount": 2.0, "mode": "auto" }
                ],
                "sceneSegments": [
                    { "start": 8.0, "end": 12.0, "mode": "cameraOnly" },
                    { "start": 15.0, "end": 18.0, "mode": "hideCamera" }
                ]
            }
        }));
        for (kind, expected) in [
            (TrackKind::Zoom, [(0., 20.), (5., 30.)]),
            (TrackKind::Scene, [(0., 15.), (12., 30.)]),
        ] {
            let model = TimelineModel::build(&project, false, false);
            let track = match kind {
                TrackKind::Zoom => model.zoom.clone(),
                _ => model.scene.clone(),
            };
            for (index, (start, end)) in expected.into_iter().enumerate() {
                assert_eq!(
                    fill_gap_edge(&track, 0, index, true, 30.),
                    start,
                    "{kind:?}"
                );
                assert_eq!(fill_gap_edge(&track, 0, index, false, 30.), end, "{kind:?}");
            }
        }

        // Filled, the two zooms touch, and a second double-click on either
        // shared edge goes nowhere instead of jumping over the neighbour.
        let timeline = project.timeline.as_mut().unwrap();
        assert!(set_segment_end(timeline, TrackKind::Zoom, 0, 20.));
        assert!(!set_segment_end(timeline, TrackKind::Zoom, 0, 20.));
        let model = TimelineModel::build(&project, false, false);
        assert_eq!(fill_gap_edge(&model.zoom, 0, 0, false, 30.), 20.);
        assert_eq!(fill_gap_edge(&model.zoom, 0, 1, true, 30.), 20.);
    }

    #[test]
    fn a_double_click_inside_a_fade_resets_that_fade() {
        let at = |time: f64| fade_reset_at(10., 20., 2., 1., time, 0.1);
        assert_eq!(at(10.), Some(true));
        assert_eq!(at(11.9), Some(true));
        assert_eq!(at(15.), None);
        assert_eq!(at(19.2), Some(false));
        assert_eq!(at(20.), Some(false));
        assert_eq!(at(21.), None);
        assert_eq!(fade_reset_at(10., 20., 0., 0., 10., 5.), None);
        assert_eq!(fade_reset_at(10., 20., 0.01, 0., 10.4, 0.5), Some(true));
        assert_eq!(fade_reset_at(10., 20., 10., 10., 12., 0.1), Some(true));
        assert_eq!(fade_reset_at(10., 20., 10., 10., 18., 0.1), Some(false));
    }

    #[test]
    fn trim_bounds_stop_at_the_neighbours_and_the_floor() {
        let model = TimelineModel::build(&zoom_fixture(), false, false);
        let zoom = segments(&model, TrackKind::Zoom);
        let min = min_segment_duration(TrackKind::Zoom, 0.01);
        assert_eq!(min, 1.);

        // Segment 1 (20..24): its start may go back to 5 (segment 0's end) and
        // forward to 23 (its own end less the floor).
        let start = trim_start_bounds(&zoom, 0, 1, min, 30.);
        assert_eq!(start, DragBounds { min: 5., max: 23. });
        assert_eq!(start.clamp(2.), 5.);
        assert_eq!(start.clamp(99.), 23.);

        // Its end may go from 21 (start + floor) to 30 (the timeline's end).
        let end = trim_end_bounds(&zoom, 0, 1, min, 30.);
        assert_eq!(end, DragBounds { min: 21., max: 30. });

        // Segment 0's end stops at segment 1's start.
        assert_eq!(
            trim_end_bounds(&zoom, 0, 0, min, 30.),
            DragBounds { min: 3., max: 20. }
        );

        // A move slides between the two neighbours, in *delta* terms: the
        // first segment (2..5) may go 2s left and 15s right.
        assert_eq!(
            move_bounds(&zoom, 0, 0, 30.),
            DragBounds { min: -2., max: 15. }
        );
    }

    /// A floor bigger than the gap must not invert the clamp: `maxValue` is
    /// `max(minValue, ...)` in the source for exactly this reason.
    #[test]
    fn a_floor_wider_than_the_segment_pins_rather_than_inverting() {
        let model = TimelineModel::build(&zoom_fixture(), false, false);
        let zoom = segments(&model, TrackKind::Zoom);
        // 0.2 s/px puts the 40px floor at 8s -- wider than the 3s segment.
        let min = min_segment_duration(TrackKind::Zoom, 0.2);
        assert_eq!(min, 8.);
        let bounds = trim_start_bounds(&zoom, 0, 0, min, 30.);
        assert_eq!(bounds.min, 0.);
        assert_eq!(bounds.max, 0., "pinned, not inverted");
        assert_eq!(bounds.clamp(4.), 0.);
    }

    #[test]
    fn zoom_end_resize_cannot_cross_a_neighbour_when_zoomed_out() {
        let mut project = zoom_fixture();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.zoom_segments[1].start = 6.;
        let model = TimelineModel::build(&project, false, false);
        let zoom = segments(&model, TrackKind::Zoom);
        let floor = min_segment_duration(TrackKind::Zoom, 0.2);
        let bounds = trim_end_bounds(&zoom, 0, 0, floor, 30.);

        assert_eq!(bounds, DragBounds { min: 5., max: 6. });
        let timeline = project.timeline.as_mut().unwrap();
        set_segment_end(timeline, TrackKind::Zoom, 0, bounds.clamp(4.));
        assert_eq!(timeline.zoom_segments[0].end, 5.);
        for requested_end in [5.5, 12.] {
            set_segment_end(timeline, TrackKind::Zoom, 0, bounds.clamp(requested_end));
            assert!(timeline.zoom_segments[0].end <= timeline.zoom_segments[1].start);
        }
    }

    #[test]
    fn zoom_end_resize_cannot_cross_the_timeline_end_when_zoomed_out() {
        let mut project = zoom_fixture();
        let model = TimelineModel::build(&project, false, false);
        let zoom = segments(&model, TrackKind::Zoom);
        let floor = min_segment_duration(TrackKind::Zoom, 0.5);
        let bounds = trim_end_bounds(&zoom, 0, 1, floor, 30.);

        assert_eq!(bounds, DragBounds { min: 24., max: 30. });
        let timeline = project.timeline.as_mut().unwrap();
        for requested_end in [23., 28., 40.] {
            set_segment_end(timeline, TrackKind::Zoom, 1, bounds.clamp(requested_end));
            assert!(timeline.zoom_segments[1].end <= timeline.duration());
        }
    }

    #[test]
    fn zoom_end_resize_preserves_a_range_left_beyond_a_shortened_timeline() {
        let mut project = zoom_fixture();
        project.timeline.as_mut().unwrap().segments[0].end = 10.;
        let model = TimelineModel::build(&project, false, false);
        let zoom = segments(&model, TrackKind::Zoom);
        let floor = min_segment_duration(TrackKind::Zoom, 0.2);
        let bounds = trim_end_bounds(&zoom, 0, 1, floor, 10.);

        for requested_end in [8., 22., 30.] {
            let end = bounds.clamp(requested_end);
            assert!(end >= zoom[1].start);
            assert!(end <= zoom[1].end);
        }
    }

    // -- Clip trim ----------------------------------------------------------

    fn two_clip_config() -> ProjectConfiguration {
        config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 8.0 }
                ],
                "zoomSegments": []
            }
        }))
    }

    #[test]
    fn the_clip_floor_carries_the_pixel_width_and_the_timescale() {
        let config = two_clip_config();
        let timeline = config.timeline.as_ref().unwrap();
        // 0.001 s/px: 20px is 0.02s, so the 0.1s floor wins.
        assert_eq!(clip_min_recorded_duration(timeline, 0, 0.001), 0.1);
        // 0.05 s/px: 20px is 1s.
        assert_eq!(clip_min_recorded_duration(timeline, 0, 0.05), 1.);

        // A transition doubles into the floor, and both terms scale with the
        // clip's own timescale.
        let mut fast = two_clip_config();
        let timeline = fast.timeline.as_mut().unwrap();
        timeline.segments[1].timescale = 2.0;
        timeline.transitions = vec![cap_project::ClipTransition {
            segment_index: 1,
            kind: cap_project::ClipTransitionType::CrossFade,
            duration: 0.6,
        }];
        let timeline = fast.timeline.as_ref().unwrap();
        assert_eq!(clip_min_recorded_duration(timeline, 1, 0.001), 2.4);
    }

    // A late-audio clip moved onto the new segment clock by
    // `migrate_late_audio_alignment` keeps its edited footage by running 4 s
    // past its 10 s media, holding the last frame. Its handles keep that tail
    // and can still open the clip back to the footage before its start.
    #[test]
    fn clip_trim_keeps_a_migrated_held_tail() {
        let mut timeline: TimelineConfiguration = serde_json::from_value(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "start": 4.0, "end": 14.0, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }))
        .unwrap();
        let (displays, recording, spp) = ([10.0], 10.0, 0.001);
        assert_eq!(
            clip_trim_end(&timeline, 0, 13.9, spp, &displays, recording),
            Some(13.9)
        );
        assert_eq!(
            clip_trim_end(&timeline, 0, 20.0, spp, &displays, recording),
            Some(14.0)
        );
        assert_eq!(
            clip_trim_start(&timeline, 0, 0.0, spp, &displays, recording),
            Some(0.0)
        );
        assert_eq!(
            clip_trim_start(&timeline, 0, 2.5, spp, &displays, recording),
            Some(2.5)
        );
        timeline.segments[0].start =
            clip_trim_start(&timeline, 0, 0.0, spp, &displays, recording).unwrap();
        assert_eq!(
            clip_trim_end(&timeline, 0, 13.9, spp, &displays, recording),
            Some(13.9)
        );
    }

    #[test]
    fn clip_trim_clamps_to_the_recording_and_the_floor() {
        let config = two_clip_config();
        let timeline = config.timeline.as_ref().unwrap();
        let displays = [12.0, 9.0];
        let recording = 21.0;
        let spp = 0.05; // floor = 20px * 0.05 = 1s

        // Trimming clip 0's start forwards by 3s is allowed.
        assert_eq!(
            clip_trim_start(timeline, 0, 3.0, spp, &displays, recording),
            Some(3.0)
        );
        // Past `end - floor` it pins at 9.
        assert_eq!(
            clip_trim_start(timeline, 0, 9.8, spp, &displays, recording),
            Some(9.0)
        );
        // Before zero it pins at zero.
        assert_eq!(
            clip_trim_start(timeline, 0, -4.0, spp, &displays, recording),
            Some(0.0)
        );
        // Clip 0's end may grow to the display track's own 12s.
        assert_eq!(
            clip_trim_end(timeline, 0, 30.0, spp, &displays, recording),
            Some(12.0)
        );
        // And may not shrink below `start + floor`.
        assert_eq!(
            clip_trim_end(timeline, 0, 0.1, spp, &displays, recording),
            Some(1.0)
        );
        // Zoomed in, the floor drops to the 0.1s minimum.
        assert_eq!(
            clip_trim_end(timeline, 0, 0.02, 0.001, &displays, recording),
            Some(0.1)
        );
    }

    #[test]
    fn clip_trim_is_independent_of_other_clips_playback_speeds() {
        for timescale in [0.25, 0.5, 1.0, 2.0, 8.0] {
            let project = config(serde_json::json!({
                "timeline": {
                    "segments": [
                        { "recordingSegment": 0, "timescale": timescale, "start": 0.0, "end": 10.0 },
                        { "recordingSegment": 0, "timescale": 1.0, "start": 10.0, "end": 20.0 }
                    ],
                    "zoomSegments": []
                }
            }));
            let timeline = project.timeline.as_ref().unwrap();
            assert_eq!(
                (
                    clip_trim_start(timeline, 1, 12.0, 0.05, &[20.0], 20.0),
                    clip_trim_end(timeline, 1, 18.0, 0.05, &[20.0], 20.0),
                ),
                (Some(12.0), Some(18.0)),
                "previous clip at {timescale}x"
            );
            assert_eq!(
                (
                    clip_trim_start(timeline, 1, 0.0, 0.05, &[20.0], 20.0),
                    clip_trim_end(timeline, 1, 30.0, 0.05, &[20.0], 20.0),
                ),
                (Some(10.0), Some(20.0)),
                "source bounds with previous clip at {timescale}x"
            );
        }
    }

    #[test]
    fn clip_trim_caps_extensions_at_the_remaining_source_budget() {
        for timescale in [0.25, 0.5, 1.0, 2.0, 8.0] {
            let project = config(serde_json::json!({
                "timeline": {
                    "segments": [
                        { "recordingSegment": 0, "timescale": timescale, "start": 5.0, "end": 10.0 },
                        { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 13.0 }
                    ],
                    "zoomSegments": []
                }
            }));
            let timeline = project.timeline.as_ref().unwrap();
            assert_eq!(
                clip_trim_start(timeline, 0, 0.0, 0.001, &[20.0], 20.0),
                Some(3.0),
                "start at {timescale}x"
            );
            assert_eq!(
                clip_trim_end(timeline, 0, 20.0, 0.001, &[20.0], 20.0),
                Some(12.0),
                "end at {timescale}x"
            );
        }
    }

    /// Clips whose source ranges *overlap* their same-clip neighbours --
    /// duplicates, auto-generated cuts -- must still trim. The shape is a
    /// real six-clip recording whose non-last clips were locked: clip 0 is
    /// 2.54..3.14 but clip 1 starts at 2.14, so the old floor (previous end,
    /// 3.14) sat above clip 1's own ceiling (end - the 1s minimum, 2.29) and
    /// every drag landed on the same pinned value.
    #[test]
    fn overlapping_same_clip_neighbours_do_not_lock_the_trim() {
        let overlapping = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 2.54, "end": OVERLAPPING_SEGMENT_END },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 2.14, "end": 3.29 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 3.29, "end": 6.68 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 5.83, "end": 6.98 }
                ],
                "zoomSegments": []
            }
        }));
        let timeline = overlapping.timeline.as_ref().unwrap();
        let displays = [47.71];
        let recording = 47.71;
        let spp = 0.05; // floor = 20px * 0.05 = 1s

        // Clip 1's start reduces freely inside its own window; the old clamp
        // pinned any drag at 2.29.
        assert_eq!(
            clip_trim_start(timeline, 1, 2.2, spp, &displays, recording),
            Some(2.2)
        );
        // And still stops at its own 1s floor.
        assert_eq!(
            clip_trim_start(timeline, 1, 3.0, spp, &displays, recording),
            Some(2.29)
        );
        // Clip 2's end grows past clip 3's (overlapping) start; the old
        // ceiling refused anything above 5.83.
        assert_eq!(
            clip_trim_end(timeline, 2, 7.5, spp, &displays, recording),
            Some(7.5)
        );
        assert_eq!(
            clip_trim_end(timeline, 2, 5.0, spp, &displays, recording),
            Some(5.0)
        );

        // The split-halves contract is untouched: abutting neighbours still
        // floor and ceiling each other.
        let split = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 5.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 5.0, "end": 9.0 }
                ],
                "zoomSegments": []
            }
        }));
        let timeline = split.timeline.as_ref().unwrap();
        assert_eq!(
            clip_trim_start(timeline, 1, 3.0, spp, &displays, recording),
            Some(5.0)
        );
        assert_eq!(
            clip_trim_end(timeline, 0, 7.0, spp, &displays, recording),
            Some(5.0)
        );
    }

    /// A clip already shorter than the 1s minimum must not be *grown* by its
    /// own clamp: clip 0 above is 0.6s, and the old floor (`start + 1s`)
    /// jumped its end to 3.54 on any handle press.
    #[test]
    fn sub_minimum_clips_hold_their_edges_instead_of_growing() {
        let overlapping = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 2.54, "end": OVERLAPPING_SEGMENT_END },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 2.14, "end": 3.29 }
                ],
                "zoomSegments": []
            }
        }));
        let timeline = overlapping.timeline.as_ref().unwrap();
        let displays = [47.71];
        let recording = 47.71;
        let spp = 0.05; // floor = 1s, above the clip's own 0.6s

        assert_eq!(
            clip_trim_end(timeline, 0, 2.6, spp, &displays, recording),
            Some(OVERLAPPING_SEGMENT_END)
        );
        assert_eq!(
            clip_trim_start(timeline, 0, 3.0, spp, &displays, recording),
            Some(2.54)
        );
        // Growth away from the minimum still works on both edges.
        assert_eq!(
            clip_trim_end(timeline, 0, 4.0, spp, &displays, recording),
            Some(4.0)
        );
        assert_eq!(
            clip_trim_start(timeline, 0, 1.0, spp, &displays, recording),
            Some(1.0)
        );
    }

    // -- Auto zoom ----------------------------------------------------------

    fn click(time_ms: f64) -> CursorClickEvent {
        CursorClickEvent {
            active_modifiers: Vec::new(),
            cursor_num: 0,
            cursor_id: String::new(),
            time_ms,
            down: true,
        }
    }

    /// Two clicks a second apart merge into one segment, a distant one stands
    /// alone, and a click inside the trailing second is dropped -- the same
    /// cases `src-tauri/src/recording.rs` pins on its own copy.
    #[test]
    fn clicks_pad_merge_and_clamp_into_zoom_segments() {
        let segments = generate_zoom_segments_from_clicks(
            vec![click(1_000.), click(2_000.), click(10_000.), click(19_500.)],
            20.0,
            2.0,
        );
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].start, 0.7);
        assert_eq!(segments[0].end, 4.5);
        assert_eq!(segments[0].amount, 2.0);
        assert_eq!(segments[1].start, 9.7);
        assert_eq!(segments[1].end, 12.5);
    }

    #[test]
    fn no_clicks_or_no_duration_generate_no_zoom_segments() {
        assert!(generate_zoom_segments_from_clicks(Vec::new(), 20.0, 2.0).is_empty());
        assert!(generate_zoom_segments_from_clicks(vec![click(1_000.)], 0.0, 2.0).is_empty());
    }

    #[test]
    fn auto_zoom_tracks_trimmed_retimed_repeated_and_reordered_takes() {
        let project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 1, "timescale": 2.0, "start": 10.0, "end": 30.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 10.0, "end": 30.0 }
                ],
                "zoomSegments": []
            }
        }));
        let timeline = project.timeline.as_ref().unwrap();
        let zooms = generate_zoom_segments_for_timeline(
            &[
                vec![click(4000.0)],
                vec![click(2000.0), click(14000.0), click(30000.0)],
            ],
            timeline,
            2.0,
            0,
        );
        let bounds: Vec<_> = zooms.iter().map(|zoom| (zoom.start, zoom.end)).collect();
        assert_eq!(bounds, vec![(1.7, 4.5), (13.7, 16.5), (23.7, 26.5)]);
    }

    #[test]
    fn auto_zoom_offsets_each_take_in_an_unedited_recording() {
        let project = two_clip_config();
        let zooms = generate_zoom_segments_for_timeline(
            &[vec![click(2000.0)], vec![click(4000.0)]],
            project.timeline.as_ref().unwrap(),
            2.0,
            0,
        );
        assert_eq!(zooms.len(), 2);
        assert_eq!((zooms[1].start, zooms[1].end), (13.7, 16.5));
    }

    #[test]
    fn auto_zoom_accounts_for_transitions_and_fullscreen_holds() {
        let project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 8.0 }
                ],
                "transitions": [{ "segmentIndex": 1, "type": "cross-fade", "duration": 2.0 }],
                "textSegments": [
                    { "start": 3.0, "end": 6.0, "content": "first", "layout": "fullscreen" },
                    { "start": 15.0, "end": 17.0, "content": "second", "layout": "fullscreen" }
                ],
                "zoomSegments": []
            }
        }));
        let timeline = project.timeline.as_ref().unwrap();
        let zooms = generate_zoom_segments_for_timeline(
            &[vec![click(3000.0)], vec![click(4000.0)]],
            timeline,
            2.0,
            0,
        );
        let bounds: Vec<_> = zooms.iter().map(|zoom| (zoom.start, zoom.end)).collect();
        assert_eq!(bounds, vec![(5.7, 8.5), (16.7, 19.5)]);
    }

    #[test]
    fn auto_zoom_uses_edited_duration_and_ignores_removed_clicks() {
        let project = config(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 2.0, "start": 10.0, "end": 30.0 }],
                "zoomSegments": []
            }
        }));
        let zooms = generate_zoom_segments_for_timeline(
            &[vec![
                click(f64::NAN),
                click(26000.0),
                click(2000.0),
                click(29000.0),
                click(f64::INFINITY),
                click(30000.0),
            ]],
            project.timeline.as_ref().unwrap(),
            2.0,
            0,
        );
        assert_eq!(zooms.len(), 1);
        assert_eq!((zooms[0].start, zooms[0].end), (7.7, 9.2));
    }

    #[test]
    fn auto_zoom_preserves_single_take_behavior_across_a_split() {
        let mut project = two_clip_config();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments.truncate(1);
        let clicks = vec![click(0.0), click(4000.0), click(5000.0), click(9500.0)];
        let expected = generate_zoom_segments_from_clicks(clicks.clone(), 10.0, 2.5);
        let bounds = |zooms: Vec<ZoomSegment>| {
            zooms
                .into_iter()
                .map(|zoom| (zoom.start, zoom.end, zoom.amount))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            bounds(generate_zoom_segments_for_timeline(
                std::slice::from_ref(&clicks),
                timeline,
                2.5,
                0
            )),
            bounds(expected.clone())
        );
        assert!(split_clip_segment(timeline, 5.0, Some(0)));
        assert_eq!(
            bounds(generate_zoom_segments_for_timeline(
                &[clicks],
                timeline,
                2.5,
                0
            )),
            bounds(expected)
        );
    }

    fn v1_bounds(zooms: Vec<ZoomSegment>) -> Vec<(f64, f64)> {
        zooms
            .into_iter()
            .map(|zoom| ((zoom.start * 1000.0).round(), (zoom.end * 1000.0).round()))
            .collect()
    }

    #[test]
    fn newer_rules_follow_output_time_across_a_crossfade() {
        let project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 8.0 }
                ],
                "transitions": [{ "segmentIndex": 1, "type": "cross-fade", "duration": 2.0 }],
                "zoomSegments": []
            }
        }));
        let timeline = project.timeline.as_ref().unwrap();
        let version = cap_project::auto_zoom::AUTO_ZOOM_VERSION;
        let zooms = generate_zoom_segments_for_timeline(
            &[vec![click(9900.0)], vec![click(100.0)]],
            timeline,
            2.0,
            version,
        );
        assert_eq!(v1_bounds(zooms), vec![(7800.0, 12400.0)]);
        let earlier = generate_zoom_segments_for_timeline(
            &[vec![click(9900.0)], vec![click(100.0)]],
            timeline,
            2.0,
            0,
        );
        assert_eq!(
            earlier
                .iter()
                .map(|zoom| (zoom.start, zoom.end))
                .collect::<Vec<_>>(),
            vec![(7.8, 12.4)]
        );
    }

    #[test]
    fn newer_rules_follow_output_time_across_reordered_and_repeated_takes() {
        let project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 1, "timescale": 2.0, "start": 10.0, "end": 30.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 10.0, "end": 30.0 }
                ],
                "transitions": [{ "segmentIndex": 2, "type": "cross-fade", "duration": 1.0 }],
                "zoomSegments": []
            }
        }));
        let timeline = project.timeline.as_ref().unwrap();
        let clicks = [
            vec![click(4000.0), click(9800.0)],
            vec![click(2000.0), click(14000.0), click(10200.0)],
        ];
        let version = cap_project::auto_zoom::AUTO_ZOOM_VERSION;
        let zooms = v1_bounds(generate_zoom_segments_for_timeline(
            &clicks, timeline, 2.0, version,
        ));
        assert!(
            zooms.windows(2).all(|pair| pair[0].1 < pair[1].0),
            "{zooms:?}"
        );
        assert_eq!(
            zooms,
            v1_bounds(generate_zoom_segments_for_timeline(
                &clicks, timeline, 2.0, 0
            ))
        );
    }

    #[test]
    fn newer_rules_keep_a_single_take_the_same_across_a_split() {
        let mut project = two_clip_config();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments.truncate(1);
        let version = cap_project::auto_zoom::AUTO_ZOOM_VERSION;
        let clicks = vec![click(0.0), click(4000.0), click(5000.0), click(9500.0)];
        let whole = v1_bounds(generate_zoom_segments_for_timeline(
            std::slice::from_ref(&clicks),
            timeline,
            2.0,
            version,
        ));
        assert!(split_clip_segment(timeline, 5.0, Some(0)));
        assert_eq!(
            v1_bounds(generate_zoom_segments_for_timeline(
                &[clicks],
                timeline,
                2.0,
                version
            )),
            whole
        );
        assert_eq!(whole, vec![(1.0, 7500.0)]);
    }

    #[test]
    fn new_projects_generate_through_the_timeline_with_the_newer_rules() {
        let project = two_clip_config();
        let timeline = project.timeline.as_ref().unwrap();
        let clicks = [
            vec![click(2000.0), click(9400.0)],
            vec![click(1000.0), click(4000.0)],
        ];
        let offset = timeline.segments[0].duration() * 1000.0;
        let flattened: Vec<_> = [2000.0, 9400.0, offset + 1000.0, offset + 4000.0]
            .into_iter()
            .map(click)
            .collect();
        let bounds = |zooms: Vec<ZoomSegment>| {
            zooms
                .into_iter()
                .map(|zoom| (zoom.start, zoom.end, zoom.amount))
                .collect::<Vec<_>>()
        };
        let generated = bounds(generate_zoom_segments_for_timeline(
            &clicks,
            timeline,
            2.0,
            cap_project::auto_zoom::AUTO_ZOOM_VERSION,
        ));
        assert_eq!(
            generated,
            bounds(cap_project::auto_zoom::generate_auto_zoom_segments(
                &flattened,
                timeline.duration(),
                2.0
            ))
        );
        assert_eq!(generated, vec![(1.7, 4.5, 2.0), (9.1, 16.5, 2.0)]);
    }

    fn fresh_recording() -> ProjectConfiguration {
        ProjectConfiguration {
            timeline: two_clip_config().timeline,
            ..ProjectConfiguration::for_new_project()
        }
    }

    fn fresh_clicks() -> [Vec<CursorClickEvent>; 2] {
        [
            vec![click(2000.0), click(2080.0), click(9400.0)],
            vec![click(1000.0), click(4000.0)],
        ]
    }

    #[test]
    fn a_fresh_recording_opens_with_the_newer_rules_zooms() {
        let mut project = fresh_recording();
        let clicks = fresh_clicks();
        assert!(project.auto_zoom_pending);
        assert!(settle_pending_auto_zoom(
            &mut project,
            &clicks,
            false,
            true,
            2.0
        ));
        assert!(!project.auto_zoom_pending);
        let timeline = project.timeline.as_ref().unwrap();
        let offset = timeline.segments[0].duration() * 1000.0;
        let flattened: Vec<_> = [2000.0, 2080.0, 9400.0, offset + 1000.0, offset + 4000.0]
            .into_iter()
            .map(click)
            .collect();
        let expected = cap_project::auto_zoom::generate_auto_zoom_segments(
            &flattened,
            timeline.duration(),
            2.0,
        );
        assert_eq!(timeline.zoom_segments, expected);
        assert_eq!(
            v1_bounds(timeline.zoom_segments.clone()),
            vec![(1700.0, 4580.0), (9100.0, 16500.0)]
        );
        assert!(timeline.zoom_segments.iter().all(|zoom| zoom.amount == 2.0));
    }

    #[test]
    fn reopening_a_fresh_recording_never_regenerates() {
        let mut project = fresh_recording();
        let clicks = fresh_clicks();
        assert!(settle_pending_auto_zoom(
            &mut project,
            &clicks,
            false,
            true,
            2.0
        ));
        project.timeline.as_mut().unwrap().zoom_segments.clear();
        let saved = serde_json::to_value(&project).unwrap();
        assert!(saved.get("autoZoomPending").is_none());
        let mut reopened: ProjectConfiguration = serde_json::from_value(saved).unwrap();
        assert!(!settle_pending_auto_zoom(
            &mut reopened,
            &clicks,
            false,
            true,
            2.0
        ));
        assert!(reopened.timeline.unwrap().zoom_segments.is_empty());
    }

    #[test]
    fn an_edited_recording_or_one_with_zooms_keeps_its_own() {
        let mut edited = fresh_recording();
        assert!(!settle_pending_auto_zoom(
            &mut edited,
            &fresh_clicks(),
            true,
            true,
            2.0
        ));
        assert!(!edited.auto_zoom_pending);
        assert!(edited.timeline.unwrap().zoom_segments.is_empty());

        let mut zoomed = fresh_recording();
        let drawn = generate_zoom_segments_for_timeline(
            &[vec![click(5000.0)], vec![]],
            zoomed.timeline.as_ref().unwrap(),
            3.0,
            cap_project::auto_zoom::AUTO_ZOOM_VERSION,
        );
        zoomed.timeline.as_mut().unwrap().zoom_segments = drawn.clone();
        assert!(!settle_pending_auto_zoom(
            &mut zoomed,
            &fresh_clicks(),
            false,
            true,
            2.0
        ));
        assert!(!zoomed.auto_zoom_pending);
        assert_eq!(zoomed.timeline.unwrap().zoom_segments, drawn);
    }

    #[test]
    fn saved_projects_are_never_touched() {
        let mut saved = two_clip_config();
        let before = serde_json::to_value(&saved).unwrap();
        assert!(!saved.auto_zoom_pending);
        assert!(!settle_pending_auto_zoom(
            &mut saved,
            &fresh_clicks(),
            false,
            true,
            2.0
        ));
        assert_eq!(serde_json::to_value(&saved).unwrap(), before);
    }

    #[test]
    fn with_auto_zoom_off_a_fresh_recording_opens_without_zooms() {
        let mut project = fresh_recording();
        assert!(!settle_pending_auto_zoom(
            &mut project,
            &fresh_clicks(),
            false,
            false,
            2.0
        ));
        assert!(!project.auto_zoom_pending);
        assert!(project.timeline.unwrap().zoom_segments.is_empty());
    }

    #[test]
    fn a_recording_without_clicks_opens_without_zooms() {
        let mut project = fresh_recording();
        assert!(!settle_pending_auto_zoom(
            &mut project,
            &[vec![], vec![]],
            false,
            true,
            2.0
        ));
        assert!(!project.auto_zoom_pending);
        assert!(project.timeline.unwrap().zoom_segments.is_empty());
    }

    // -- Split --------------------------------------------------------------

    #[test]
    fn splitting_a_clip_produces_two_segments_at_the_cut() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(split_clip_segment(timeline, 4.0, None));
        assert_eq!(timeline.segments.len(), 3);
        assert_eq!(
            (timeline.segments[0].start, timeline.segments[0].end),
            (0., 4.)
        );
        assert_eq!(
            (timeline.segments[1].start, timeline.segments[1].end),
            (4., 10.)
        );
        assert_eq!(timeline.segments[1].recording_clip, 0);
        // The second recording clip is untouched.
        assert_eq!(
            (timeline.segments[2].start, timeline.segments[2].end),
            (0., 8.)
        );
    }

    #[test]
    fn trimming_keyboard_start_preserves_keypress_times() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [],
                "zoomSegments": [],
                "keyboardSegments": [{
                    "id": "typed", "start": 2.0, "end": 6.0, "displayText": "ab",
                    "keys": [
                        { "key": "a", "timeOffset": 0.0 },
                        { "key": "b", "timeOffset": 2000.0 }
                    ]
                }]
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();
        let original = serde_json::to_value(&timeline.keyboard_segments[0]).unwrap();
        for start in [3.0, 1.0, 2.0] {
            assert!(set_segment_start(timeline, TrackKind::Keyboard, 0, start));
            let segment = &timeline.keyboard_segments[0];
            assert_eq!(segment.start + segment.keys[0].time_offset / 1000.0, 2.0);
            assert_eq!(segment.start + segment.keys[1].time_offset / 1000.0, 4.0);
            assert_eq!(segment.end, 6.0);
            assert_eq!(segment.display_text, "ab");
        }
        assert_eq!(
            serde_json::to_value(&timeline.keyboard_segments[0]).unwrap(),
            original
        );
        assert!(!set_segment_start(timeline, TrackKind::Keyboard, 0, 2.0));
        assert!(move_segment(timeline, TrackKind::Keyboard, 0, 5.0, 9.0));
        let segment = &timeline.keyboard_segments[0];
        assert_eq!(segment.keys[0].time_offset, 0.0);
        assert_eq!(segment.keys[1].time_offset, 2000.0);
    }

    #[test]
    fn splitting_a_keyboard_segment_partitions_and_rebases_keys() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }],
                "zoomSegments": [],
                "keyboardSegments": [{
                    "id": "typed",
                    "start": 0.0,
                    "end": 4.0,
                    "displayText": "ab",
                    "keys": [
                        { "key": "a", "timeOffset": 500.0 },
                        { "key": "b", "timeOffset": 2500.0 }
                    ]
                }]
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();

        assert!(split_segment(timeline, TrackKind::Keyboard, 0, 2.0));
        assert_eq!(timeline.keyboard_segments.len(), 2);
        let left = &timeline.keyboard_segments[0];
        let right = &timeline.keyboard_segments[1];
        assert_eq!(
            (left.start, left.end, left.display_text.as_str()),
            (0.0, 2.0, "a")
        );
        assert_eq!(
            (right.start, right.end, right.display_text.as_str()),
            (2.0, 4.0, "b")
        );
        assert_eq!(left.keys[0].time_offset, 500.0);
        assert_eq!(right.keys[0].time_offset, 500.0);
        assert!(!cap_project::is_manual_keyboard_segment(right));
        assert_ne!(left.id, right.id);
        assert!(right.id.starts_with("kb-edit-split-"));

        // Half of a key added by hand stays one added by hand, so it keeps
        // its sounds and survives regenerating from the recording.
        let manual = &mut timeline.keyboard_segments[1];
        manual.id = "kb-manual-0".into();
        manual.display_text = "hi".into();
        manual.keys = cap_project::manual_key_presses("hi");
        manual.keys[1].time_offset = 1500.0;
        assert!(split_segment(timeline, TrackKind::Keyboard, 1, 1.0));
        assert!(cap_project::is_manual_keyboard_segment(
            &timeline.keyboard_segments[2]
        ));
    }

    #[test]
    fn a_split_on_a_boundary_is_refused() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(
            !split_clip_segment(timeline, 0.0, None),
            "at the very start"
        );
        assert!(
            !split_clip_segment(timeline, 10.0, Some(0)),
            "at its own end"
        );
        assert_eq!(timeline.segments.len(), 2);
    }

    /// A fullscreen text segment pauses the clock, so a click at 12s of output
    /// time is 9s of recording time when a 3s hold sits at 8..11.
    #[test]
    fn a_clip_split_converts_out_of_held_output_time() {
        let mut config = config(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 20.0 }],
                "zoomSegments": [],
                "textSegments": [
                    { "start": 8.0, "end": 11.0, "track": 0, "content": "x", "layout": "fullscreen" }
                ]
            }
        }));
        let timeline = config.timeline.as_mut().unwrap();
        assert_eq!(held_time_before(&timeline.hold_windows(), 12.0), 3.0);
        assert!(split_clip_segment(timeline, 12.0, Some(0)));
        assert_eq!(timeline.segments[0].end, 9.0);
        assert_eq!(timeline.segments[1].start, 9.0);
    }

    #[test]
    fn a_timescaled_clip_splits_in_the_recording_domain() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        timeline.segments[0].timescale = 2.0;
        // The clip plays 0..10 of recording in 5s of output; cutting at 2s of
        // output is 4s into the recording.
        assert!(split_clip_segment(timeline, 2.0, Some(0)));
        assert_eq!(timeline.segments[0].end, 4.0);
        assert_eq!(timeline.segments[1].start, 4.0);
        assert_eq!(timeline.segments[1].timescale, 2.0);
    }

    #[test]
    fn a_zoom_split_needs_a_second_either_side() {
        let mut config = zoom_fixture();
        let timeline = config.timeline.as_mut().unwrap();
        // The first segment is 3s long; a cut 0.5s in leaves too little.
        assert!(!split_segment(timeline, TrackKind::Zoom, 0, 0.5));
        assert!(!split_segment(timeline, TrackKind::Zoom, 0, 2.5));
        assert!(split_segment(timeline, TrackKind::Zoom, 0, 1.5));
        assert_eq!(timeline.zoom_segments.len(), 3);
        assert_eq!(timeline.zoom_segments[0].end, 3.5);
        assert_eq!(timeline.zoom_segments[1].start, 3.5);
        assert_eq!(timeline.zoom_segments[1].end, 5.0);
        // 3D's split needs the pose evaluator and is not reproduced.
        assert!(!split_segment(timeline, TrackKind::ThreeD, 0, 1.5));
    }

    #[test]
    fn audio_trim_handles_stop_at_the_source_and_neighbours() {
        let mut project = zoom_fixture();
        let timeline = project.timeline.as_mut().unwrap();
        let mut audio =
            default_audio_segment(5., 9., 0, "music.wav".into(), "Music".into(), Some(8.));
        audio.trim_start = 2.;
        timeline.audio_segments.push(audio.clone());
        let model = TimelineModel::build(&project, false, false);
        let start = trim_start_bounds(&model.audio, 0, 0, 0.5, 30.);
        let end = trim_end_bounds(&model.audio, 0, 0, 0.5, 30.);
        assert_eq!(audio_trim_start_bounds(&audio, start).clamp(0.), 3.);
        assert_eq!(audio_trim_start_bounds(&audio, start).clamp(30.), 8.5);
        assert_eq!(audio_trim_end_bounds(&audio, end).clamp(30.), 11.);
        assert_eq!(audio_trim_end_bounds(&audio, end).clamp(0.), 5.5);

        audio.trim_start = 0.;
        assert_eq!(audio_trim_start_bounds(&audio, start).clamp(0.), 5.);
        for duration in [None, Some(0.)] {
            audio.duration = duration;
            assert_eq!(audio_trim_end_bounds(&audio, end).clamp(40.), 30.);
        }
        audio.duration = Some(8.);
        audio.trim_start = 2.;
        project.timeline.as_mut().unwrap().audio_segments = vec![
            default_audio_segment(1., 4., 0, "before.wav".into(), "Before".into(), Some(3.)),
            audio.clone(),
            default_audio_segment(10., 12., 0, "after.wav".into(), "After".into(), Some(2.)),
        ];
        let model = TimelineModel::build(&project, false, false);
        let start = trim_start_bounds(&model.audio, 0, 1, 0.5, 30.);
        let end = trim_end_bounds(&model.audio, 0, 1, 0.5, 30.);
        assert_eq!(audio_trim_start_bounds(&audio, start).clamp(0.), 4.);
        assert_eq!(audio_trim_end_bounds(&audio, end).clamp(30.), 10.);
    }

    #[test]
    fn audio_trim_floor_never_expands_a_short_source() {
        let mut project = zoom_fixture();
        let audio =
            default_audio_segment(5., 5.25, 0, "short.wav".into(), "Short".into(), Some(0.25));
        project
            .timeline
            .as_mut()
            .unwrap()
            .audio_segments
            .push(audio.clone());
        let model = TimelineModel::build(&project, false, false);
        let min = min_segment_duration(TrackKind::Audio, 0.1);
        let start =
            audio_trim_start_bounds(&audio, trim_start_bounds(&model.audio, 0, 0, min, 30.));
        let end = audio_trim_end_bounds(&audio, trim_end_bounds(&model.audio, 0, 0, min, 30.));
        assert_eq!(start, DragBounds { min: 5., max: 5. });
        assert_eq!(
            end,
            DragBounds {
                min: 5.25,
                max: 5.25
            }
        );
    }

    #[test]
    fn audio_start_trim_preserves_the_source_at_retained_output_times() {
        let mut project = zoom_fixture();
        let mut audio =
            default_audio_segment(2., 8., 0, "music.wav".into(), "Music".into(), Some(10.));
        audio.trim_start = 1.;
        project
            .timeline
            .as_mut()
            .unwrap()
            .audio_segments
            .push(audio);
        let source = (0..10)
            .flat_map(|second| {
                std::iter::repeat_n(
                    (second + 1) as f32 / 16.,
                    cap_audio::AudioData::SAMPLE_RATE as usize * 2,
                )
            })
            .collect();
        let music = cap_editor::MusicTracks::from([(
            "music.wav".into(),
            Arc::from([Arc::new(cap_audio::AudioData::from_samples(source, 2))]),
        )]);
        let sample_at = |project: &ProjectConfiguration, time| {
            let mut renderer = cap_editor::AudioRenderer::new(Vec::new()).with_music(music.clone());
            renderer.set_playhead(time, project);
            renderer.render_frame_raw(1, project).unwrap().1
        };
        let retained = sample_at(&project, 5.);
        assert_eq!(retained, vec![5. / 16.; 2]);
        for start in [3., 4., 3.5, 1., 3.5] {
            assert!(set_segment_start(
                project.timeline.as_mut().unwrap(),
                TrackKind::Audio,
                0,
                start,
            ));
            assert_eq!(sample_at(&project, 5.), retained);
        }
        assert_eq!(
            project.timeline.as_ref().unwrap().audio_segments[0].trim_start,
            2.5
        );
    }

    #[test]
    fn an_audio_split_moves_the_source_offset_and_hard_cuts_the_seam() {
        let mut config = config(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 30.0 }],
                "zoomSegments": [],
                "audioSegments": [{
                    "start": 2.0, "end": 12.0, "track": 0, "path": "/tmp/a.mp3",
                    "trimStart": 1.0, "fadeIn": 0.4, "fadeOut": 0.6
                }]
            }
        }));
        let timeline = config.timeline.as_mut().unwrap();
        assert!(split_segment(timeline, TrackKind::Audio, 0, 4.0));
        let head = &timeline.audio_segments[0];
        let tail = &timeline.audio_segments[1];
        assert_eq!((head.start, head.end), (2., 6.));
        assert_eq!(head.fade_in, 0.4, "the outer fade survives");
        assert_eq!(head.fade_out, 0.0, "the seam is a hard cut");
        assert_eq!((tail.start, tail.end), (6., 12.));
        assert_eq!(tail.trim_start, 5.0, "the source offset moves with the cut");
        assert_eq!(tail.fade_in, 0.0);
        assert_eq!(tail.fade_out, 0.6);
    }

    fn animated_mask() -> MaskSegment {
        let mut mask = default_mask_segment(2.0, 10.0, 1);
        mask.keyframes = serde_json::from_value(serde_json::json!({
            "position": [
                { "time": 0.0, "x": 0.2, "y": 0.3 },
                { "time": 4.0, "x": 0.5, "y": 0.6 },
                { "time": 8.0, "x": 0.8, "y": 0.9 }
            ],
            "size": [
                { "time": 0.0, "x": 0.2, "y": 0.3 },
                { "time": 4.0, "x": 0.4, "y": 0.5 },
                { "time": 8.0, "x": 0.6, "y": 0.7 }
            ],
            "intensity": [
                { "time": 0.0, "value": 0.2 },
                { "time": 4.0, "value": 0.5 },
                { "time": 8.0, "value": 0.8 }
            ]
        }))
        .unwrap();
        mask
    }

    fn mask_keyframe_times(mask: &MaskSegment) -> Vec<f64> {
        mask.keyframes
            .position
            .iter()
            .chain(&mask.keyframes.size)
            .map(|key| key.time)
            .chain(mask.keyframes.intensity.iter().map(|key| key.time))
            .collect()
    }

    #[test]
    fn mask_keyframes_keep_their_absolute_times_after_a_split() {
        let mut project = zoom_fixture();
        let timeline = project.timeline.as_mut().unwrap();
        let original = animated_mask();
        timeline.mask_segments.push(original.clone());

        assert!(split_segment(timeline, TrackKind::Mask, 0, 3.0));

        let head = &timeline.mask_segments[0];
        let tail = &timeline.mask_segments[1];
        assert_eq!((head.start, head.end), (2.0, 5.0));
        assert_eq!((tail.start, tail.end), (5.0, 10.0));
        assert_eq!(head.track, 1);
        assert_eq!(tail.track, 1);
        assert_eq!(
            serde_json::to_value(&head.keyframes).unwrap(),
            serde_json::to_value(&original.keyframes).unwrap()
        );
        assert_eq!(mask_keyframe_times(tail), [-3.0, 1.0, 5.0].repeat(3));
    }

    #[test]
    fn mask_keyframes_keep_their_absolute_times_when_trimming_the_start() {
        let mut project = zoom_fixture();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.mask_segments.push(animated_mask());

        for start in [5.0, 7.0, 1.0, 2.0] {
            assert!(set_segment_start(timeline, TrackKind::Mask, 0, start));
            let mask = &timeline.mask_segments[0];
            let absolute_times = mask_keyframe_times(mask)
                .into_iter()
                .map(|time| mask.start + time)
                .collect::<Vec<_>>();
            assert_eq!(absolute_times, [2.0, 6.0, 10.0].repeat(3));
        }
        assert!(!set_segment_start(timeline, TrackKind::Mask, 0, 2.0));
        assert!(move_segment(timeline, TrackKind::Mask, 0, 4.0, 12.0));
        assert!(set_segment_end(timeline, TrackKind::Mask, 0, 11.0));
        assert_eq!(
            serde_json::to_value(&timeline.mask_segments[0].keyframes).unwrap(),
            serde_json::to_value(&animated_mask().keyframes).unwrap()
        );
    }

    #[test]
    fn mask_keyframes_outside_the_segment_survive_an_unrelated_ripple_delete() {
        for (cut_start, cut_end, expected_bounds) in
            [(0.0, 3.0, (2.0, 6.0)), (12.0, 14.0, (5.0, 9.0))]
        {
            let mut mask = animated_mask();
            mask.start = 5.0;
            mask.end = 9.0;
            mask.keyframes.position[0].time = -3.0;
            mask.keyframes.size[0].time = -3.0;
            mask.keyframes.intensity[0].time = -3.0;
            let original = serde_json::to_value(&mask.keyframes).unwrap();
            let mut project = zoom_fixture();
            let timeline = project.timeline.as_mut().unwrap();
            timeline.mask_segments.push(mask);

            ripple_delete_output_tracks(timeline, cut_start, cut_end, cut_end - cut_start);

            assert_eq!(
                serde_json::to_value(&timeline.mask_segments[0].keyframes).unwrap(),
                original
            );
            let mask = &timeline.mask_segments[0];
            assert_eq!((mask.start, mask.end), expected_bounds);
        }
    }

    #[test]
    fn mask_keyframes_before_an_overlapping_ripple_delete_keep_their_times() {
        let mut project = zoom_fixture();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.mask_segments.push(animated_mask());
        assert!(set_segment_start(timeline, TrackKind::Mask, 0, 5.0));

        ripple_delete_output_tracks(timeline, 8.0, 9.0, 1.0);

        let mask = &timeline.mask_segments[0];
        assert_eq!((mask.start, mask.end), (5.0, 9.0));
        assert_eq!(mask_keyframe_times(mask), [-3.0, 1.0, 4.0].repeat(3));
    }

    // -- Split snapping -----------------------------------------------------

    #[test]
    fn a_split_snaps_to_the_nearest_boundary_inside_the_radius() {
        let config = zoom_fixture();
        let timeline = config.timeline.as_ref().unwrap();
        let radius = SPLIT_SNAP_PX * 0.01; // 0.07s

        // 5.02 is 0.02 from the first zoom segment's end.
        let (time, snapped) = snap_split_time(5.02, 0., 30., radius, timeline, 0.);
        assert!(snapped);
        assert_eq!(time, 5.0);

        // 5.2 is outside the radius, so nothing snaps.
        let (time, snapped) = snap_split_time(5.2, 0., 30., radius, timeline, 0.);
        assert!(!snapped);
        assert_eq!(time, 5.2);

        // The playhead is a candidate too.
        let (time, snapped) = snap_split_time(12.03, 0., 30., radius, timeline, 12.0);
        assert!(snapped);
        assert_eq!(time, 12.0);
    }

    /// Alt is the escape hatch: the same pointer position that snapped above
    /// stays exactly where it is.
    #[test]
    fn alt_disables_split_snapping() {
        let config = zoom_fixture();
        let timeline = config.timeline.as_ref().unwrap();
        let radius = SPLIT_SNAP_PX * 0.01;
        assert_eq!(
            split_time_at(5.02, 0., 30., radius, timeline, 0., false),
            (5.0, true)
        );
        assert_eq!(
            split_time_at(5.02, 0., 30., radius, timeline, 0., true),
            (5.02, false)
        );
    }

    /// `SPLIT_EDGE_EPSILON`: a candidate within 0.05s of the hovered clip's own
    /// edges is rejected -- snapping there would cut off a sliver.
    #[test]
    fn the_edge_epsilon_rejects_a_boundary_on_the_clips_own_edge() {
        let config = zoom_fixture();
        let timeline = config.timeline.as_ref().unwrap();
        let radius = 1.0;
        // The clip runs 2..20, and a zoom boundary sits exactly on 2.
        let (time, snapped) = snap_split_time(2.02, 2., 20., radius, timeline, -1.);
        assert!(!snapped, "2.0 is inside the epsilon of the clip's start");
        assert_eq!(time, 2.02);
        // 0.05 past it is fair game.
        let (time, snapped) = snap_split_time(2.02, 1.9, 20., radius, timeline, -1.);
        assert!(snapped);
        assert_eq!(time, 2.0);
    }

    // -- Delete -------------------------------------------------------------

    #[test]
    fn selections_preserve_survivors_and_report_changes() {
        for length in 0..=8 {
            for mask in 0..(1 << length) {
                let source: Vec<usize> = (0..length).collect();
                let selected: Vec<usize> = (0..length)
                    .rev()
                    .filter(|index| mask & (1 << index) != 0)
                    .collect();
                let expected: Vec<usize> = source
                    .iter()
                    .copied()
                    .filter(|index| !selected.contains(index))
                    .collect();
                let indices: Vec<usize> = selected
                    .iter()
                    .copied()
                    .chain(selected.iter().copied())
                    .chain([length, usize::MAX])
                    .collect();
                for indices in [&selected[..], &indices[..]] {
                    let mut actual = source.clone();
                    assert_eq!(delete_indices(&mut actual, indices), !selected.is_empty());
                    assert_eq!(actual, expected);
                }
            }
        }
    }

    #[test]
    fn non_copy_values_are_dropped_exactly_once() {
        use std::{cell::RefCell, rc::Rc};

        struct Tracked {
            index: usize,
            drops: Rc<RefCell<Vec<usize>>>,
        }

        impl Drop for Tracked {
            fn drop(&mut self) {
                self.drops.borrow_mut()[self.index] += 1;
            }
        }

        for indices in [
            &[4, 1, 4, usize::MAX][..],
            &[1, 3][..],
            &[2][..],
            &[2, 2][..],
            &[0, 1, 2, 3, 4][..],
        ] {
            let drops = Rc::new(RefCell::new(vec![0; 5]));
            let mut values: Vec<Tracked> = (0..5)
                .map(|index| Tracked {
                    index,
                    drops: drops.clone(),
                })
                .collect();
            assert!(delete_indices(&mut values, indices));
            assert_eq!(
                *drops.borrow(),
                (0..5)
                    .map(|index| usize::from(indices.contains(&index)))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                values.iter().map(|value| value.index).collect::<Vec<_>>(),
                (0..5)
                    .filter(|index| !indices.contains(index))
                    .collect::<Vec<_>>()
            );
            drop(values);
            assert_eq!(*drops.borrow(), vec![1; 5]);
        }
    }

    #[test]
    fn deleting_several_indices_removes_exactly_them() {
        let mut config = with_zoom_count(5);
        let timeline = config.timeline.as_mut().unwrap();
        let starts = |timeline: &TimelineConfiguration| {
            timeline
                .zoom_segments
                .iter()
                .map(|segment| segment.start)
                .collect::<Vec<_>>()
        };
        // Out of order, duplicated and out of bounds -- all normalised.
        assert!(delete_segments(timeline, TrackKind::Zoom, &[3, 1, 1, 99]));
        assert_eq!(starts(timeline), vec![0., 4., 8.]);
        assert!(!delete_segments(timeline, TrackKind::Zoom, &[42]));
    }

    #[test]
    fn the_last_clip_cannot_be_deleted() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(delete_segments(timeline, TrackKind::Clip, &[0]));
        assert_eq!(timeline.segments.len(), 1);
        assert!(!delete_segments(timeline, TrackKind::Clip, &[0]));
        assert_eq!(timeline.segments.len(), 1, "the guard holds");

        // Selecting both and deleting leaves one behind, not zero.
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(delete_segments(timeline, TrackKind::Clip, &[0, 1]));
        assert_eq!(timeline.segments.len(), 1);
    }

    #[test]
    fn deleting_a_clip_removes_its_hold_and_ripples_keyboard_keys() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 5.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 1.0 },
                    { "recordingSegment": 2, "timescale": 1.0, "start": 0.0, "end": 4.0 }
                ],
                "zoomSegments": [{ "start": 8.0, "end": 9.0, "amount": 1.5, "mode": "auto" }],
                "textSegments": [{
                    "start": 5.25,
                    "end": 6.25,
                    "track": 0,
                    "enabled": true,
                    "layout": "fullscreen",
                    "content": "Hold"
                }],
                "keyboardSegments": [{
                    "id": "typed",
                    "start": 4.5,
                    "end": 8.5,
                    "displayText": "abc",
                    "keys": [
                        { "key": "a", "timeOffset": 0.0 },
                        { "key": "b", "timeOffset": 1000.0 },
                        { "key": "c", "timeOffset": 3500.0 }
                    ]
                }]
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();

        assert!(delete_clip_segments(timeline, &[1]));
        assert_eq!(timeline.segments.len(), 2);
        assert!(timeline.text_segments.is_empty());
        assert_eq!(
            (
                timeline.zoom_segments[0].start,
                timeline.zoom_segments[0].end
            ),
            (6.0, 7.0)
        );
        let keyboard = &timeline.keyboard_segments[0];
        assert_eq!((keyboard.start, keyboard.end), (4.5, 6.5));
        assert_eq!(keyboard.display_text, "ac");
        assert_eq!(keyboard.keys.len(), 2);
        assert_eq!(keyboard.keys[0].time_offset, 0.0);
        assert_eq!(keyboard.keys[1].time_offset, 1500.0);
    }

    fn trimmed_keyboard(
        timescale: f64,
        index: usize,
        source: (f64, f64),
    ) -> Vec<(String, f64, Vec<f64>)> {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": timescale, "start": 0.0, "end": 10.0 * timescale },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 30.0, "end": 40.0 }
                ],
                "zoomSegments": [],
                "keyboardSegments": [
                    {
                        "id": "early", "start": 2.0, "end": 3.0,
                        "displayText": "a", "keys": [{ "key": "a", "timeOffset": 0.0 }]
                    },
                    {
                        "id": "typed", "start": 10.2, "end": 12.0, "displayText": "xy",
                        "keys": [
                            { "key": "x", "timeOffset": 0.0 },
                            { "key": "y", "timeOffset": 1500.0 }
                        ]
                    },
                    {
                        "id": "late", "start": 15.0, "end": 16.0,
                        "displayText": "b", "keys": [{ "key": "b", "timeOffset": 0.0 }]
                    }
                ]
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();
        let before = timeline.clone();
        timeline.segments[index].start = source.0;
        timeline.segments[index].end = source.1;
        carry_keyboard_with_clips(&before, timeline, |index| index);
        timeline
            .keyboard_segments
            .iter()
            .map(|segment| {
                (
                    segment.display_text.clone(),
                    segment.start,
                    segment
                        .keys
                        .iter()
                        .map(|key| segment.start + key.time_offset / 1000.0)
                        .collect(),
                )
            })
            .collect()
    }

    fn assert_keyboard(actual: Vec<(String, f64, Vec<f64>)>, expected: &[(&str, f64, &[f64])]) {
        assert_eq!(actual.len(), expected.len(), "{actual:?}");
        for ((text, start, keys), (want_text, want_start, want_keys)) in actual.iter().zip(expected)
        {
            assert_eq!(text, want_text);
            assert!((start - want_start).abs() < 1e-9, "{actual:?}");
            assert_eq!(keys.len(), want_keys.len());
            for (key, want) in keys.iter().zip(*want_keys) {
                assert!((key - want).abs() < 1e-9, "{actual:?}");
            }
        }
    }

    #[test]
    fn trimming_before_a_crossfade_keeps_the_next_clips_keypresses() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 20.0, "end": 30.0 }
                ],
                "transitions": [{ "segmentIndex": 1, "type": "cross-fade", "duration": 1.0 }],
                "zoomSegments": [],
                "keyboardSegments": [
                    {
                        "id": "cut", "start": 8.5, "end": 8.8,
                        "displayText": "a", "keys": [{ "key": "a", "timeOffset": 0.0 }]
                    },
                    {
                        "id": "overlap", "start": 9.5, "end": 10.5,
                        "displayText": "k", "keys": [{ "key": "k", "timeOffset": 0.0 }]
                    },
                    {
                        "id": "late", "start": 15.0, "end": 16.0,
                        "displayText": "b", "keys": [{ "key": "b", "timeOffset": 0.0 }]
                    }
                ]
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();
        let before = timeline.clone();
        timeline.segments[0].end = 8.0;
        carry_keyboard_with_clips(&before, timeline, |index| index);
        let starts: Vec<_> = timeline
            .keyboard_segments
            .iter()
            .map(|segment| (segment.id.as_str(), segment.start))
            .collect();
        assert_eq!(starts, vec![("overlap", 7.5), ("late", 13.0)]);
    }

    #[test]
    fn trimming_maps_keypresses_through_fullscreen_holds() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 20.0, "end": 30.0 }
                ],
                "zoomSegments": [],
                "textSegments": [{
                    "start": 5.0, "end": 7.0, "track": 0,
                    "content": "Hold", "layout": "fullscreen"
                }],
                "keyboardSegments": [
                    {
                        "id": "after-hold", "start": 7.5, "end": 8.0,
                        "displayText": "a", "keys": [{ "key": "a", "timeOffset": 0.0 }]
                    },
                    {
                        "id": "next-clip", "start": 15.0, "end": 16.0,
                        "displayText": "b", "keys": [{ "key": "b", "timeOffset": 0.0 }]
                    }
                ]
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();
        let before = timeline.clone();
        timeline.segments[0].start = 2.0;
        carry_keyboard_with_clips(&before, timeline, |index| index);
        let starts: Vec<_> = timeline
            .keyboard_segments
            .iter()
            .map(|segment| (segment.id.as_str(), segment.start))
            .collect();
        assert_eq!(starts, vec![("after-hold", 3.5), ("next-clip", 13.0)]);
    }

    fn trim_two_clips(
        keyboard: serde_json::Value,
        trim: impl FnOnce(&mut TimelineConfiguration),
    ) -> TimelineConfiguration {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 20.0, "end": 30.0 }
                ],
                "zoomSegments": [],
                "keyboardSegments": keyboard
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();
        let before = timeline.clone();
        trim(timeline);
        carry_keyboard_with_clips(&before, timeline, |index| index);
        timeline.clone()
    }

    #[test]
    fn trimming_keeps_a_segment_typed_across_a_clip_boundary_whole() {
        let timeline = trim_two_clips(
            serde_json::json!([{
                "id": "across", "start": 9.5, "end": 11.0, "displayText": "ab",
                "keys": [
                    { "key": "a", "timeOffset": 0.0 },
                    { "key": "b", "timeOffset": 1000.0 }
                ]
            }]),
            |timeline| timeline.segments[0].start = 1.0,
        );
        assert_spans(&timeline, &[("ab", 8.5, 10.0, &[8.5, 9.5])]);
        assert_eq!(timeline.keyboard_segments[0].id, "across");
    }

    #[test]
    fn trimming_a_clip_end_stops_its_text_at_the_new_end() {
        let dropped = trim_two_clips(
            serde_json::json!([{
                "id": "typed", "start": 8.0, "end": 9.5, "displayText": "ab",
                "keys": [
                    { "key": "a", "timeOffset": 0.0 },
                    { "key": "b", "timeOffset": 1000.0 }
                ]
            }]),
            |timeline| timeline.segments[0].end = 8.5,
        );
        assert_spans(&dropped, &[("a", 8.0, 8.5, &[8.0])]);
        let lingering = trim_two_clips(
            serde_json::json!([{
                "id": "typed", "start": 8.0, "end": 9.5,
                "displayText": "a", "keys": [{ "key": "a", "timeOffset": 0.0 }]
            }]),
            |timeline| timeline.segments[0].end = 8.5,
        );
        assert_spans(&lingering, &[("a", 8.0, 8.5, &[8.0])]);
    }

    #[test]
    fn trimming_keeps_text_that_already_ran_into_the_next_clip() {
        let timeline = trim_two_clips(
            serde_json::json!([{
                "id": "typed", "start": 9.5, "end": 10.8,
                "displayText": "a", "keys": [{ "key": "a", "timeOffset": 0.0 }]
            }]),
            |timeline| timeline.segments[0].start = 1.0,
        );
        assert_spans(&timeline, &[("a", 8.5, 9.8, &[8.5])]);
    }

    #[test]
    fn trimming_away_some_presses_of_a_shortcut_keeps_its_label() {
        let timeline = trim_two_clips(
            serde_json::json!([{
                "id": "shortcut", "start": 7.0, "end": 9.5, "displayText": "⌘C",
                "keys": [
                    { "key": "Meta", "timeOffset": 0.0 },
                    { "key": "C", "timeOffset": 0.0 },
                    { "key": "Meta", "timeOffset": 1000.0 },
                    { "key": "C", "timeOffset": 1000.0 },
                    { "key": "Meta", "timeOffset": 2000.0 },
                    { "key": "C", "timeOffset": 2000.0 }
                ]
            }]),
            |timeline| timeline.segments[0].end = 8.5,
        );
        assert_spans(&timeline, &[("⌘C", 7.0, 8.5, &[7.0, 7.0, 8.0, 8.0])]);
    }

    fn hold_project(text: serde_json::Value) -> ProjectConfiguration {
        config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 0, "timescale": 1.0, "start": 20.0, "end": 30.0 }
                ],
                "zoomSegments": [],
                "textSegments": text,
                "keyboardSegments": [
                    {
                        "id": "kb-edit-0-kb-1", "start": 2.0, "end": 3.0,
                        "displayText": "a", "keys": [{ "key": "a", "timeOffset": 0.0 }]
                    },
                    {
                        "id": "kb-edit-0-kb-2", "start": 4.5, "end": 7.0, "displayText": "xy",
                        "keys": [
                            { "key": "x", "timeOffset": 0.0 },
                            { "key": "y", "timeOffset": 1500.0 }
                        ]
                    },
                    {
                        "id": "kb-edit-0-kb-3", "start": 8.0, "end": 9.0,
                        "displayText": "b", "keys": [{ "key": "b", "timeOffset": 0.0 }]
                    }
                ]
            }
        }))
    }

    fn keyboard_spans(timeline: &TimelineConfiguration) -> Vec<(String, f64, f64, Vec<f64>)> {
        timeline
            .keyboard_segments
            .iter()
            .map(|segment| {
                (
                    segment.display_text.clone(),
                    segment.start,
                    segment.end,
                    segment
                        .keys
                        .iter()
                        .map(|key| segment.start + key.time_offset / 1000.0)
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn a_new_fullscreen_hold_pushes_keypresses_past_it_and_splits_the_one_it_lands_in() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        let before = timeline.clone();
        timeline.text_segments = serde_json::from_value(serde_json::json!([{
            "start": 5.0, "end": 7.0, "track": 0,
            "content": "Hold", "layout": "fullscreen"
        }]))
        .unwrap();
        assert!(keyboard_follow_holds(&before, timeline));
        assert_eq!(
            keyboard_spans(timeline),
            vec![
                ("a".into(), 2.0, 3.0, vec![2.0]),
                ("x".into(), 4.5, 5.0, vec![4.5]),
                ("y".into(), 7.0, 9.0, vec![8.0]),
                ("b".into(), 10.0, 11.0, vec![10.0]),
            ]
        );
        assert!(
            timeline
                .keyboard_segments
                .iter()
                .all(|segment| segment.id.starts_with("kb-edit-"))
        );
    }

    #[test]
    fn removing_a_fullscreen_hold_pulls_keypresses_back() {
        let mut project = hold_project(serde_json::json!([{
            "start": 8.5, "end": 10.5, "track": 0,
            "content": "Hold", "layout": "fullscreen"
        }]));
        let timeline = project.timeline.as_mut().unwrap();
        timeline.keyboard_segments[2].start = 10.5;
        timeline.keyboard_segments[2].end = 11.5;
        let before = timeline.clone();
        timeline.text_segments[0].layout = cap_project::TextLayout::Overlay;
        assert!(keyboard_follow_holds(&before, timeline));
        assert_eq!(
            keyboard_spans(timeline)[2],
            ("b".into(), 8.5, 9.5, vec![8.5])
        );
        let before = timeline.clone();
        assert!(!keyboard_follow_holds(&before, timeline));
    }

    fn place_cards(timeline: &mut TimelineConfiguration, cards: &[(f64, f64)]) -> bool {
        let before = timeline.clone();
        timeline.text_segments = cards
            .iter()
            .map(|(start, end)| {
                serde_json::from_value(serde_json::json!({
                    "start": start, "end": end, "track": 0,
                    "content": "Hold", "layout": "fullscreen"
                }))
                .unwrap()
            })
            .collect();
        keyboard_follow_holds(&before, timeline)
    }

    fn assert_spans(timeline: &TimelineConfiguration, expected: &[(&str, f64, f64, &[f64])]) {
        let actual = keyboard_spans(timeline);
        assert_eq!(actual.len(), expected.len(), "{actual:?}");
        for ((text, start, end, keys), (want_text, want_start, want_end, want_keys)) in
            actual.iter().zip(expected)
        {
            assert_eq!(text, want_text, "{actual:?}");
            assert!((start - want_start).abs() < 1e-9, "{actual:?}");
            assert!((end - want_end).abs() < 1e-9, "{actual:?}");
            assert_eq!(keys.len(), want_keys.len(), "{actual:?}");
            for (key, want) in keys.iter().zip(*want_keys) {
                assert!((key - want).abs() < 1e-9, "{actual:?}");
            }
        }
    }

    fn keyboard_json(timeline: &TimelineConfiguration) -> serde_json::Value {
        serde_json::to_value(&timeline.keyboard_segments).unwrap()
    }

    #[test]
    fn moving_a_card_inside_a_typed_segment_heals_the_previous_cut() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        let original = keyboard_json(timeline);

        assert!(place_cards(timeline, &[(5.0, 6.0)]));
        assert_spans(
            timeline,
            &[
                ("a", 2.0, 3.0, &[2.0]),
                ("x", 4.5, 5.0, &[4.5]),
                ("y", 6.0, 8.0, &[7.0]),
                ("b", 9.0, 10.0, &[9.0]),
            ],
        );

        assert!(place_cards(timeline, &[(5.5, 6.5)]));
        assert_spans(
            timeline,
            &[
                ("a", 2.0, 3.0, &[2.0]),
                ("x", 4.5, 5.5, &[4.5]),
                ("y", 6.5, 8.0, &[7.0]),
                ("b", 9.0, 10.0, &[9.0]),
            ],
        );
        assert_eq!(timeline.keyboard_segments[1].id, "kb-edit-0-kb-2");
        assert_eq!(timeline.keyboard_segments[2].id, "kb-edit-0-kb-2-continued");

        let settled = keyboard_json(timeline);
        for _ in 0..3 {
            assert!(place_cards(timeline, &[(5.0, 6.0)]));
            assert!(place_cards(timeline, &[(5.0, 5.5)]));
            assert!(place_cards(timeline, &[(5.5, 6.5)]));
        }
        assert_eq!(keyboard_json(timeline), settled);

        assert!(place_cards(timeline, &[]));
        assert_eq!(keyboard_json(timeline), original);
    }

    #[test]
    fn removing_a_card_between_presses_of_a_shortcut_keeps_one_label() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        timeline.keyboard_segments = serde_json::from_value(serde_json::json!([{
            "id": "kb-edit-0-kb-1", "start": 4.0, "end": 8.5, "displayText": "⌘C",
            "keys": [
                { "key": "Meta", "timeOffset": 0.0 },
                { "key": "C", "timeOffset": 0.0 },
                { "key": "Meta", "timeOffset": 4000.0 },
                { "key": "C", "timeOffset": 4000.0 }
            ]
        }]))
        .unwrap();
        let original = keyboard_json(timeline);

        assert!(place_cards(timeline, &[(6.0, 7.0)]));
        assert_spans(
            timeline,
            &[("⌘C", 4.0, 6.0, &[4.0, 4.0]), ("⌘C", 7.0, 9.5, &[9.0, 9.0])],
        );

        assert!(place_cards(timeline, &[]));
        assert_eq!(keyboard_json(timeline), original);
    }

    #[test]
    fn a_card_in_a_linger_or_an_extended_end_continues_it_after_the_card() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        timeline.keyboard_segments[2].end = 9.8;
        let original = keyboard_json(timeline);

        assert!(place_cards(timeline, &[(2.4, 3.4), (10.5, 11.0)]));
        assert_spans(
            timeline,
            &[
                ("a", 2.0, 2.4, &[2.0]),
                ("a", 3.4, 4.0, &[]),
                ("xy", 5.5, 8.0, &[5.5, 7.0]),
                ("b", 9.0, 10.5, &[9.0]),
                ("b", 11.0, 11.3, &[]),
            ],
        );

        assert!(place_cards(timeline, &[]));
        assert_eq!(keyboard_json(timeline), original);
    }

    #[test]
    fn overlapping_segments_cut_by_one_card_each_heal_to_their_own_original() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        timeline.keyboard_segments = serde_json::from_value(serde_json::json!([
            {
                "id": "kb-edit-0-uv", "start": 6.2, "end": 7.4, "displayText": "uv",
                "keys": [{ "key": "u", "timeOffset": 0.0 }, { "key": "v", "timeOffset": 900.0 }]
            },
            {
                "id": "kb-edit-0-wx", "start": 6.9, "end": 7.7, "displayText": "wx",
                "keys": [{ "key": "w", "timeOffset": 0.0 }, { "key": "x", "timeOffset": 300.0 }]
            }
        ]))
        .unwrap();

        assert!(place_cards(timeline, &[(7.0, 8.0)]));
        assert_spans(
            timeline,
            &[
                ("u", 6.2, 7.0, &[6.2]),
                ("w", 6.9, 7.0, &[6.9]),
                ("v", 8.0, 8.4, &[8.1]),
                ("x", 8.0, 8.7, &[8.2]),
            ],
        );

        assert!(place_cards(timeline, &[]));
        assert_spans(
            timeline,
            &[("uv", 6.2, 7.4, &[6.2, 7.1]), ("wx", 6.9, 7.7, &[6.9, 7.2])],
        );
        let ids: Vec<_> = timeline
            .keyboard_segments
            .iter()
            .map(|segment| segment.id.as_str())
            .collect();
        assert_eq!(ids, ["kb-edit-0-uv", "kb-edit-0-wx"]);
    }

    #[test]
    fn a_continuation_the_user_moved_stays_its_own_segment() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        assert!(place_cards(timeline, &[(5.0, 6.0)]));
        let moved = &mut timeline.keyboard_segments[2];
        moved.start += 0.5;
        moved.end += 0.5;

        assert!(place_cards(timeline, &[]));
        assert_spans(
            timeline,
            &[
                ("a", 2.0, 3.0, &[2.0]),
                ("x", 4.5, 5.0, &[4.5]),
                ("y", 5.5, 7.5, &[6.5]),
                ("b", 8.0, 9.0, &[8.0]),
            ],
        );

        assert!(place_cards(timeline, &[(4.6, 4.8)]));
        let ids: std::collections::HashSet<_> = timeline
            .keyboard_segments
            .iter()
            .map(|segment| segment.id.as_str())
            .collect();
        assert_eq!(ids.len(), timeline.keyboard_segments.len());
        assert!(ids.contains("kb-edit-0-kb-2-continued"));
    }

    #[test]
    fn a_card_inside_a_segments_lead_keeps_the_lead() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        let lead = &mut timeline.keyboard_segments[1];
        lead.start = 4.0;
        lead.keys[0].time_offset = 2000.0;
        lead.keys[1].time_offset = 2500.0;
        let original = keyboard_json(timeline);

        assert!(place_cards(timeline, &[(5.0, 7.0)]));
        assert_spans(
            timeline,
            &[
                ("a", 2.0, 3.0, &[2.0]),
                ("xy", 4.0, 9.0, &[8.0, 8.5]),
                ("b", 10.0, 11.0, &[10.0]),
            ],
        );

        assert!(place_cards(timeline, &[(4.5, 5.5)]));
        assert!(place_cards(timeline, &[]));
        assert_eq!(keyboard_json(timeline), original);
    }

    #[test]
    fn an_edited_continuation_is_not_rejoined() {
        let edits: [fn(&mut KeyboardTrackSegment); 2] = [
            |segment| segment.display_text = "edited".into(),
            |segment| segment.color_override = Some("#ff0000".into()),
        ];
        for edit in edits {
            let mut project = hold_project(serde_json::json!([]));
            let timeline = project.timeline.as_mut().unwrap();
            assert!(place_cards(timeline, &[(6.5, 7.5)]));
            let continuation = timeline
                .keyboard_segments
                .iter_mut()
                .find(|segment| segment.id == "kb-edit-0-kb-2-continued")
                .unwrap();
            assert!(continuation.keys.is_empty());
            edit(continuation);
            let edited = continuation.clone();

            assert!(place_cards(timeline, &[]));
            assert_eq!(timeline.keyboard_segments.len(), 4);
            assert!(timeline.keyboard_segments.iter().any(|segment| {
                segment.display_text == edited.display_text
                    && segment.color_override == edited.color_override
                    && segment.keys.is_empty()
            }));
        }
    }

    #[test]
    fn an_orphaned_continuation_of_a_hand_added_key_stays_hand_added() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        timeline.keyboard_segments[1].id = "kb-manual-0".into();
        assert!(place_cards(timeline, &[(5.0, 6.0)]));
        let continuation = timeline
            .keyboard_segments
            .iter_mut()
            .find(|segment| segment.id == "kb-manual-0-continued")
            .unwrap();
        continuation.color_override = Some("#ff0000".into());

        assert!(place_cards(timeline, &[]));
        let orphan = timeline
            .keyboard_segments
            .iter()
            .find(|segment| segment.color_override.is_some())
            .unwrap();
        assert!(cap_project::is_manual_keyboard_segment(orphan));
        assert_ne!(orphan.id, "kb-manual-0");
    }

    #[test]
    fn a_piece_the_user_trimmed_is_not_rejoined() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        assert!(place_cards(timeline, &[(5.0, 6.0)]));
        timeline.keyboard_segments[1].end = 4.9;

        assert!(place_cards(timeline, &[]));
        assert_spans(
            timeline,
            &[
                ("a", 2.0, 3.0, &[2.0]),
                ("x", 4.5, 4.9, &[4.5]),
                ("y", 5.0, 7.0, &[6.0]),
                ("b", 8.0, 9.0, &[8.0]),
            ],
        );
    }

    #[test]
    fn a_segment_inside_a_card_stays_put_when_another_card_changes() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        assert!(place_cards(timeline, &[(5.0, 6.0)]));
        timeline.keyboard_segments = serde_json::from_value(serde_json::json!([{
            "id": "kb-edit-on-card", "start": 5.2, "end": 5.8,
            "displayText": "k", "keys": [{ "key": "k", "timeOffset": 0.0 }]
        }]))
        .unwrap();

        assert!(place_cards(timeline, &[(5.0, 6.0), (8.5, 9.0)]));
        assert_spans(timeline, &[("k", 5.2, 5.8, &[5.2])]);
        assert!(place_cards(timeline, &[(5.0, 6.0)]));
        assert_spans(timeline, &[("k", 5.2, 5.8, &[5.2])]);
    }

    #[test]
    fn a_segment_cut_by_two_cards_heals_one_cut_at_a_time() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        timeline.keyboard_segments = serde_json::from_value(serde_json::json!([{
            "id": "kb-edit-abc", "start": 1.0, "end": 4.0, "displayText": "abc",
            "keys": [
                { "key": "a", "timeOffset": 0.0 },
                { "key": "b", "timeOffset": 1000.0 },
                { "key": "c", "timeOffset": 2000.0 }
            ]
        }]))
        .unwrap();

        assert!(place_cards(timeline, &[(1.5, 2.0), (3.0, 3.5)]));
        assert_spans(
            timeline,
            &[
                ("a", 1.0, 1.5, &[1.0]),
                ("b", 2.0, 3.0, &[2.5]),
                ("c", 3.5, 5.0, &[4.0]),
            ],
        );
        let ids: Vec<_> = timeline
            .keyboard_segments
            .iter()
            .map(|segment| segment.id.as_str())
            .collect();
        assert_eq!(
            ids,
            [
                "kb-edit-abc",
                "kb-edit-abc-continued",
                "kb-edit-abc-continued-continued"
            ]
        );

        assert!(place_cards(timeline, &[(2.5, 3.0)]));
        assert_spans(
            timeline,
            &[("ab", 1.0, 2.5, &[1.0, 2.0]), ("c", 3.0, 4.5, &[3.5])],
        );
        assert_eq!(timeline.keyboard_segments[1].id, "kb-edit-abc-continued");

        assert!(place_cards(timeline, &[]));
        assert_spans(timeline, &[("abc", 1.0, 4.0, &[1.0, 2.0, 3.0])]);
        assert_eq!(timeline.keyboard_segments[0].id, "kb-edit-abc");
    }
    #[test]
    fn splitting_a_clip_splits_the_keyboard_segment_typed_across_the_cut() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        assert!(split_clip_segment(timeline, 5.0, None));
        assert!(split_clip_segment(timeline, 8.5, None));
        assert_spans(
            timeline,
            &[
                ("a", 2.0, 3.0, &[2.0]),
                ("x", 4.5, 5.0, &[4.5]),
                ("y", 5.0, 7.0, &[6.0]),
                ("b", 8.0, 9.0, &[8.0]),
            ],
        );
        assert_eq!(timeline.keyboard_segments[1].id, "kb-edit-0-kb-2");
        assert!(
            timeline.keyboard_segments[2]
                .id
                .starts_with("kb-edit-split-")
        );
    }

    #[test]
    fn a_clip_cut_after_a_card_splits_the_keyboard_segment_in_held_output_time() {
        let mut project = hold_project(serde_json::json!([]));
        let timeline = project.timeline.as_mut().unwrap();
        assert!(place_cards(timeline, &[(1.0, 2.0)]));
        assert!(split_clip_segment(timeline, 6.0, None));
        assert_spans(
            timeline,
            &[
                ("a", 3.0, 4.0, &[3.0]),
                ("x", 5.5, 6.0, &[5.5]),
                ("y", 6.0, 8.0, &[7.0]),
                ("b", 9.0, 10.0, &[9.0]),
            ],
        );
    }

    #[test]
    fn shrinking_a_clip_end_pulls_later_keypresses_back() {
        assert_keyboard(
            trimmed_keyboard(1.0, 0, (0.0, 8.0)),
            &[
                ("a", 2.0, &[2.0]),
                ("xy", 8.2, &[8.2, 9.7]),
                ("b", 13.0, &[13.0]),
            ],
        );
    }

    #[test]
    fn shrinking_a_clip_start_drops_the_keypresses_it_cut() {
        assert_keyboard(
            trimmed_keyboard(1.0, 1, (31.0, 40.0)),
            &[
                ("a", 2.0, &[2.0]),
                ("y", 10.7, &[10.7]),
                ("b", 14.0, &[14.0]),
            ],
        );
    }

    #[test]
    fn growing_a_clip_pushes_later_keypresses_out() {
        assert_keyboard(
            trimmed_keyboard(1.0, 1, (28.0, 40.0)),
            &[
                ("a", 2.0, &[2.0]),
                ("xy", 12.2, &[12.2, 13.7]),
                ("b", 17.0, &[17.0]),
            ],
        );
        assert_keyboard(
            trimmed_keyboard(1.0, 0, (0.0, 12.0)),
            &[
                ("a", 2.0, &[2.0]),
                ("xy", 12.2, &[12.2, 13.7]),
                ("b", 17.0, &[17.0]),
            ],
        );
    }

    #[test]
    fn clip_trims_move_keypresses_in_output_time_for_retimed_clips() {
        assert_keyboard(
            trimmed_keyboard(2.0, 0, (0.0, 16.0)),
            &[
                ("a", 2.0, &[2.0]),
                ("xy", 8.2, &[8.2, 9.7]),
                ("b", 13.0, &[13.0]),
            ],
        );
    }

    #[test]
    fn deleting_a_clip_preserves_transition_overlaps_and_boundary_holds() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 2, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "transitions": [
                    { "segmentIndex": 1, "type": "cross-fade", "duration": 1.0 },
                    { "segmentIndex": 2, "type": "cross-fade", "duration": 1.0 }
                ],
                "zoomSegments": [],
                "textSegments": [
                    { "start": 10.0, "end": 12.0, "track": 0, "content": "removed", "layout": "fullscreen" },
                    { "start": 20.0, "end": 22.0, "track": 0, "content": "retained", "layout": "fullscreen" }
                ],
                "keyboardSegments": [
                    {
                        "id": "left-overlap", "start": 9.0, "end": 10.0,
                        "displayText": "a", "keys": [{ "key": "a", "timeOffset": 500.0 }]
                    },
                    {
                        "id": "right-overlap", "start": 20.0, "end": 21.0,
                        "displayText": "b", "keys": [{ "key": "b", "timeOffset": 500.0 }]
                    }
                ],
                "audioSegments": [{
                    "start": 15.0, "end": 23.0, "track": 0, "path": "/tmp/a.mp3",
                    "trimStart": 4.0
                }]
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();

        assert!(delete_clip_segments(timeline, &[1]));

        assert!(timeline.transitions.is_empty());
        assert_eq!(timeline.text_segments.len(), 1);
        assert_eq!(
            (
                timeline.text_segments[0].start,
                timeline.text_segments[0].end
            ),
            (10.0, 12.0)
        );
        assert_eq!(
            (
                timeline.keyboard_segments[0].start,
                timeline.keyboard_segments[0].end,
                timeline.keyboard_segments[0].keys[0].time_offset,
            ),
            (9.0, 10.0, 500.0)
        );
        assert_eq!(
            (
                timeline.keyboard_segments[1].start,
                timeline.keyboard_segments[1].end,
                timeline.keyboard_segments[1].keys[0].time_offset,
            ),
            (10.0, 11.0, 500.0)
        );
        let audio = &timeline.audio_segments[0];
        assert_eq!(
            (audio.start, audio.end, audio.trim_start),
            (10.0, 13.0, 9.0)
        );
    }

    #[test]
    fn output_ripple_preserves_audio_and_keyframe_payload_alignment() {
        let mut project = two_clip_config();
        let timeline = project.timeline.as_mut().unwrap();
        let mut mask = default_mask_segment(5.5, 9.0, 0);
        mask.keyframes.position = vec![
            cap_project::MaskVectorKeyframe {
                time: 0.25,
                x: 0.2,
                y: 0.3,
            },
            cap_project::MaskVectorKeyframe {
                time: 2.5,
                x: 0.7,
                y: 0.8,
            },
        ];
        timeline.mask_segments.push(mask);
        let mut removed_camera = default_camera3d_segment(5.2, 6.2);
        removed_camera
            .tracks
            .tilt_x
            .push(cap_project::Camera3DKeyframe {
                time: 0.5,
                value: 1.0,
                out_easing: None,
                in_easing: None,
            });
        let mut retained_camera = default_camera3d_segment(8.0, 12.0);
        retained_camera
            .tracks
            .tilt_x
            .push(cap_project::Camera3DKeyframe {
                time: 2.0,
                value: 2.0,
                out_easing: None,
                in_easing: None,
            });
        timeline.camera3d_segments = vec![removed_camera, retained_camera];
        let mut audio = default_audio_segment(
            5.5,
            9.0,
            0,
            "content/audio/test.wav".into(),
            "Test".into(),
            Some(12.0),
        );
        audio.trim_start = 10.0;
        timeline.audio_segments.push(audio);

        ripple_delete_output_tracks(timeline, 5.0, 7.0, 2.0);

        let mask = &timeline.mask_segments[0];
        assert_eq!((mask.start, mask.end), (5.0, 7.0));
        assert_eq!(mask.keyframes.position.len(), 1);
        assert_eq!(mask.keyframes.position[0].time, 1.0);
        assert_eq!(timeline.camera3d_segments.len(), 1);
        let camera = &timeline.camera3d_segments[0];
        assert_eq!((camera.start, camera.end), (6.0, 10.0));
        assert_eq!(camera.tracks.tilt_x[0].time, 2.0);
        let audio = &timeline.audio_segments[0];
        assert_eq!((audio.start, audio.end), (5.0, 7.0));
        assert_eq!(audio.trim_start, 11.5);
    }

    #[test]
    fn trimming_a_3d_shot_refits_its_move_to_the_new_length() {
        let mut timeline: TimelineConfiguration =
            serde_json::from_value(serde_json::json!({ "segments": [], "zoomSegments": [] }))
                .unwrap();
        timeline
            .camera3d_segments
            .push(crate::editor_panels::new_camera3d_shot(2.0, 6.0));
        let span = |timeline: &TimelineConfiguration| {
            timeline.camera3d_segments[0]
                .tracks
                .pan_x
                .last()
                .map(|keyframe| keyframe.time)
                .unwrap()
        };
        assert!((span(&timeline) - 4.0).abs() < 1e-9);

        // Lengthening the shot lengthens the move with it.
        assert!(set_segment_end(&mut timeline, TrackKind::ThreeD, 0, 12.0));
        assert!((span(&timeline) - 10.0).abs() < 1e-9);

        // And so does dragging the start edge.
        assert!(set_segment_start(&mut timeline, TrackKind::ThreeD, 0, 4.0));
        assert!((span(&timeline) - 8.0).abs() < 1e-9);

        // Sliding the whole shot leaves the move alone.
        assert!(move_segment(&mut timeline, TrackKind::ThreeD, 0, 6.0, 14.0));
        assert!((span(&timeline) - 8.0).abs() < 1e-9);

        // Refitting a shot that already fits is a no-op.
        let before = timeline.camera3d_segments[0].tracks.pan_x.clone();
        fit_camera3d_motion(&mut timeline.camera3d_segments[0]);
        assert_eq!(
            before
                .iter()
                .map(|keyframe| keyframe.time)
                .collect::<Vec<_>>(),
            timeline.camera3d_segments[0]
                .tracks
                .pan_x
                .iter()
                .map(|keyframe| keyframe.time)
                .collect::<Vec<_>>()
        );

        // The poses at the two ends are untouched by any of it.
        let shot = &timeline.camera3d_segments[0];
        assert_eq!(
            crate::editor_panels::match_camera3d_look(shot).map(|look| look.id),
            Some("glide-across")
        );
    }

    #[test]
    fn camera3d_ripple_drops_cut_keys_and_preserves_both_boundary_poses() {
        let mut camera = default_camera3d_segment(0.0, 10.0);
        camera.tracks.tilt_x = [2.0, 5.0, 8.0]
            .into_iter()
            .map(|time| cap_project::Camera3DKeyframe {
                time,
                value: time,
                out_easing: Some([0.0, 0.0]),
                in_easing: Some([1.0, 1.0]),
            })
            .collect();
        let old_track = camera.tracks.tilt_x.clone();
        let mut segments = vec![camera];

        ripple_delete_camera3d_track(&mut segments, 3.0, 6.0, 3.0);

        let camera = &segments[0];
        assert_eq!((camera.start, camera.end), (0.0, 7.0));
        let track = &camera.tracks.tilt_x;
        assert_eq!(
            track
                .iter()
                .map(|keyframe| (keyframe.time, keyframe.value))
                .collect::<Vec<_>>(),
            vec![(2.0, 2.0), (3.0, 3.0), (3.0, 6.0), (5.0, 8.0)]
        );
        assert_eq!(track[1].in_easing, Some([1.0, 1.0]));
        assert_eq!(track[1].out_easing, None);
        assert_eq!(track[2].in_easing, None);
        assert_eq!(track[2].out_easing, Some([0.0, 0.0]));
        assert_eq!(
            cap_rendering::camera3d::sample_track(0.0, track, 2.5),
            cap_rendering::camera3d::sample_track(0.0, &old_track, 2.5)
        );
        let after_join = cap_rendering::camera3d::sample_track(0.0, track, 3.001);
        let before_cut = cap_rendering::camera3d::sample_track(0.0, &old_track, 6.001);
        assert!((after_join - before_cut).abs() < 1e-9);
    }

    #[test]
    fn ripple_right_tails_start_at_the_mapped_cut_end() {
        assert_eq!(
            ripple_deleted_bounds(4.0, 8.0, 3.0, 6.0, 2.0),
            Some((4.0, 6.0))
        );
        let mut audio = vec![default_audio_segment(
            4.0,
            8.0,
            0,
            "content/audio/test.wav".into(),
            "Test".into(),
            Some(10.0),
        )];
        audio[0].trim_start = 1.0;

        ripple_delete_audio_track(&mut audio, 3.0, 6.0, 2.0);

        assert_eq!((audio[0].start, audio[0].end), (4.0, 6.0));
        assert_eq!(audio[0].trim_start, 3.0);
    }

    #[test]
    fn deleting_a_masks_only_lane_renumbers_the_lanes_above_it() {
        let mut config = config(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 30.0 }],
                "zoomSegments": [],
                "maskSegments": [
                    { "start": 1.0, "end": 2.0, "track": 0, "maskType": "sensitive",
                      "center": {"x": 0.5, "y": 0.5}, "size": {"x": 0.2, "y": 0.2} },
                    { "start": 3.0, "end": 4.0, "track": 1, "maskType": "highlight",
                      "center": {"x": 0.5, "y": 0.5}, "size": {"x": 0.2, "y": 0.2} }
                ]
            }
        }));
        let timeline = config.timeline.as_mut().unwrap();
        assert!(delete_track_lane(timeline, TrackKind::Mask, 0));
        assert_eq!(timeline.mask_segments.len(), 1);
        assert_eq!(
            timeline.mask_segments[0].track, 0,
            "lane 1 becomes lane 0 -- normalizeTrackSegments"
        );
    }

    // -- Creating a zoom segment --------------------------------------------

    #[test]
    fn a_new_zoom_segment_lands_in_time_order() {
        let mut config = zoom_fixture();
        let timeline = config.timeline.as_mut().unwrap();
        let index = insert_zoom_segment(timeline, 10., 11.5, 1.5);
        assert_eq!(index, 1);
        assert_eq!(timeline.zoom_segments[1].start, 10.);
        assert_eq!(timeline.zoom_segments[1].amount, 1.5);
        assert!(matches!(
            timeline.zoom_segments[1].mode,
            cap_project::ZoomMode::Auto
        ));
        // Before everything.
        assert_eq!(insert_zoom_segment(timeline, 0.5, 1.5, 2.0), 0);
        // After everything.
        assert_eq!(insert_zoom_segment(timeline, 28., 29., 2.0), 4);
    }

    // -- Sorting ------------------------------------------------------------

    #[test]
    fn a_trim_keeps_the_track_sorted() {
        let mut config = zoom_fixture();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(set_segment_start(timeline, TrackKind::Zoom, 1, 6.));
        assert_eq!(timeline.zoom_segments[1].start, 6.);
        assert!(set_segment_end(timeline, TrackKind::Zoom, 0, 4.));
        assert_eq!(timeline.zoom_segments[0].end, 4.);
        assert!(move_segment(timeline, TrackKind::Zoom, 0, 8., 11.));
        assert_eq!(
            (
                timeline.zoom_segments[0].start,
                timeline.zoom_segments[0].end
            ),
            (8., 11.)
        );
    }

    #[test]
    fn place_segment_at_time_fits_the_gap_around_the_playhead() {
        let existing = [default_text_segment(2.0, 4.0, 0)];
        let placed = place_segment_at_time(&existing, 6.0, 2.0, 10.0).unwrap();
        assert!((placed.0 - 5.0).abs() < 1e-9);
        assert!((placed.1 - 7.0).abs() < 1e-9);
        assert!(place_segment_at_time(&existing, 3.0, 1.0, 10.0).is_none());
        assert_eq!(
            place_segment_at_time(&existing, 6.0, 8.0, 10.0),
            Some((4., 12.))
        );
        assert_eq!(
            place_segment_at_time(&existing, 10.0, 3.0, 10.0),
            Some((10., 13.))
        );
        assert_eq!(
            place_segment_at_time(&existing, 12.0, 3.0, 10.0),
            Some((12., 15.))
        );
        assert!(place_segment_at_time(&existing, 1.0, 3.0, 10.0).is_none());
    }

    #[test]
    fn speed_change_shift_reaches_the_outgoing_transition() {
        assert_eq!(
            timeline_shift_after_clip_duration_change(8.0, 0.0, 0.0, 0.0, 8.0, 3.0),
            -5.0
        );
    }

    #[test]
    fn speed_change_shift_uses_the_full_shift_when_boundaries_share() {
        assert_eq!(
            timeline_shift_after_clip_duration_change(4.0, 3.0, 3.0, 4.0, 4.0, 6.0),
            2.0
        );
    }

    #[test]
    fn setting_clip_timescale_ripples_later_tracks() {
        let mut project = zoom_fixture();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.keyboard_segments = serde_json::from_value(serde_json::json!([{
            "id": "typed",
            "start": 2.0,
            "end": 8.0,
            "displayText": "ab",
            "keys": [
                { "key": "a", "timeOffset": 1000.0 },
                { "key": "b", "timeOffset": 5000.0 }
            ]
        }]))
        .unwrap();
        assert!(set_clip_segment_timescale(timeline, 0, 2.0));
        assert_eq!(timeline.segments[0].timescale, 2.0);
        assert!((timeline.zoom_segments[0].start - 1.0).abs() < 1e-9);
        assert!((timeline.zoom_segments[0].end - 2.5).abs() < 1e-9);
        assert!((timeline.zoom_segments[1].start - 10.0).abs() < 1e-9);
        let keyboard = &timeline.keyboard_segments[0];
        assert_eq!((keyboard.start, keyboard.end), (1.0, 4.0));
        assert_eq!(keyboard.keys[0].time_offset, 500.0);
        assert_eq!(keyboard.keys[1].time_offset, 2500.0);
        assert!(!set_clip_segment_timescale(timeline, 0, 2.0));
    }

    #[test]
    fn clip_speed_changes_keep_imported_audio_at_its_original_rate_after_reopen() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [{"recordingSegment": 0, "timescale": 1., "start": 0., "end": 8.}],
                "zoomSegments": [{"start": 2., "end": 4., "amount": 1.5, "mode": "auto"}],
                "audioSegments": [
                    {"start": 2., "end": 10., "path": "assets/audio/take.wav",
                     "trimStart": 1.25, "duration": 9.25, "fadeOut": 0.25},
                    {"start": 10., "end": 11., "path": "assets/audio/outro.wav", "duration": 1.}
                ]
            }
        }));
        let audio =
            serde_json::to_value(&project.timeline.as_ref().unwrap().audio_segments).unwrap();
        let dir = tempfile::tempdir().unwrap();
        for (speed, video_end, project_end) in [(0.5, 16., 16.), (2., 4., 11.), (1., 8., 11.)] {
            let timeline = project.timeline.as_mut().unwrap();
            assert!(set_clip_segment_timescale(timeline, 0, speed));
            project.write(dir.path()).unwrap();
            project = ProjectConfiguration::load(dir.path()).unwrap();
            let timeline = project.timeline.as_ref().unwrap();
            assert_eq!(timeline.video_duration(), video_end);
            assert_eq!(timeline.duration(), project_end);
            assert_eq!(timeline.get_segment_time(1.).unwrap().0, speed);
            assert_eq!(timeline.zoom_segments[0].start, 2. / speed);
            assert_eq!(
                serde_json::to_value(&timeline.audio_segments).unwrap(),
                audio
            );
        }
    }

    #[test]
    fn clip_speed_changes_ripple_tracks_past_fullscreen_holds() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "zoomSegments": [
                    { "start": 11.0, "end": 12.0, "amount": 1.5, "mode": "auto" },
                    { "start": 20.0, "end": 21.0, "amount": 1.5, "mode": "auto" }
                ],
                "textSegments": [
                    { "start": 0.0, "end": 3.0, "track": 0, "content": "intro", "layout": "fullscreen" },
                    { "start": 23.0, "end": 25.0, "track": 0, "content": "outro", "layout": "fullscreen" }
                ],
                "maskSegments": [{
                    "start": 11.0, "end": 17.0, "maskType": "sensitive",
                    "center": { "x": 0.5, "y": 0.5 }, "size": { "x": 0.2, "y": 0.2 },
                    "keyframes": { "intensity": [
                        { "time": 0.0, "value": 0.0 },
                        { "time": 6.0, "value": 1.0 }
                    ] }
                }]
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();

        assert!(set_clip_segment_timescale(timeline, 1, 2.0));

        let zooms: Vec<_> = timeline
            .zoom_segments
            .iter()
            .map(|segment| (segment.start, segment.end))
            .collect();
        assert_eq!(zooms, [(11.0, 12.0), (16.5, 17.0)]);
        let texts: Vec<_> = timeline
            .text_segments
            .iter()
            .map(|segment| (segment.start, segment.end))
            .collect();
        assert_eq!(texts, [(0.0, 3.0), (18.0, 20.0)]);
        let mask = &timeline.mask_segments[0];
        assert_eq!((mask.start, mask.end), (11.0, 15.0));
        let intensity: Vec<_> = mask
            .keyframes
            .intensity
            .iter()
            .map(|key| (key.time, key.value))
            .collect();
        assert_eq!(intensity, [(0.0, 0.0), (2.0, 1.0 / 3.0), (4.0, 1.0)]);
    }

    #[test]
    fn clip_speed_changes_split_mask_keyframes_at_hold_edges() {
        let mut project = config(serde_json::json!({
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 },
                    { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "zoomSegments": [],
                "textSegments": [
                    { "start": 14.0, "end": 16.0, "track": 0, "content": "title", "layout": "fullscreen" }
                ],
                "maskSegments": [{
                    "start": 12.0, "end": 20.0, "maskType": "sensitive",
                    "center": { "x": 0.5, "y": 0.5 }, "size": { "x": 0.2, "y": 0.2 },
                    "keyframes": { "intensity": [
                        { "time": 0.0, "value": 0.0 },
                        { "time": 8.0, "value": 1.0 }
                    ] }
                }]
            }
        }));
        let timeline = project.timeline.as_mut().unwrap();

        assert!(set_clip_segment_timescale(timeline, 1, 2.0));

        let text = &timeline.text_segments[0];
        assert_eq!((text.start, text.end), (12.0, 14.0));
        let mask = &timeline.mask_segments[0];
        assert_eq!((mask.start, mask.end), (11.0, 16.0));
        let intensity: Vec<_> = mask
            .keyframes
            .intensity
            .iter()
            .map(|key| (key.time, key.value))
            .collect();
        assert_eq!(intensity, [(0.0, 0.0), (1.0, 0.25), (3.0, 0.5), (5.0, 1.0)]);
    }

    #[test]
    fn clip_speed_changes_remap_mask_keyframes_in_absolute_time() {
        for (timescale, expected) in [
            (
                0.5,
                [
                    (2.0, 14.0, [2.0, 6.0, 10.0], None),
                    (16.0, 24.0, [2.0, 5.0, 7.0], Some(4.0)),
                    (21.0, 27.0, [1.0, 3.0, 5.0], None),
                ],
            ),
            (
                2.0,
                [
                    (0.5, 3.5, [0.5, 1.5, 2.5], None),
                    (4.0, 9.0, [0.5, 2.0, 4.0], Some(1.0)),
                    (6.0, 12.0, [1.0, 3.0, 5.0], None),
                ],
            ),
        ] {
            let mut project = two_clip_config();
            let timeline = project.timeline.as_mut().unwrap();
            for (start, end) in [(1.0, 7.0), (8.0, 14.0), (11.0, 17.0)] {
                let mut mask = default_mask_segment(start, end, 0);
                mask.keyframes = serde_json::from_value(serde_json::json!({
                    "position": [
                        { "time": 1.0, "x": 0.2, "y": 0.3 },
                        { "time": 3.0, "x": 0.5, "y": 0.6 },
                        { "time": 5.0, "x": 0.8, "y": 0.9 }
                    ],
                    "size": [{ "time": 3.0, "x": 0.3, "y": 0.4 }],
                    "intensity": [{ "time": 5.0, "value": 0.7 }]
                }))
                .unwrap();
                timeline.mask_segments.push(mask);
            }
            let original = project.clone();
            let mut history = ProjectHistory::new(original.clone());
            assert!(set_clip_segment_timescale(
                project.timeline.as_mut().unwrap(),
                0,
                timescale
            ));
            for ((before, after), (start, end, times, boundary_key)) in original
                .timeline
                .as_ref()
                .unwrap()
                .mask_segments
                .iter()
                .zip(&project.timeline.as_ref().unwrap().mask_segments)
                .zip(expected)
            {
                let mut expected = before.clone();
                expected.start = start;
                expected.end = end;
                for (key, time) in expected.keyframes.position.iter_mut().zip(times) {
                    key.time = time;
                }
                expected.keyframes.size[0].time = times[1];
                expected.keyframes.intensity[0].time = times[2];
                if let Some(time) = boundary_key {
                    expected.keyframes.position.insert(
                        1,
                        cap_project::MaskVectorKeyframe {
                            time,
                            x: 0.2 + (0.5 - 0.2) * 0.5,
                            y: 0.3 + (0.6 - 0.3) * 0.5,
                        },
                    );
                }
                assert_eq!(
                    serde_json::to_value(after).unwrap(),
                    serde_json::to_value(&expected).unwrap(),
                    "mask starting at {} at speed {timescale}",
                    before.start
                );
            }
            history.record(&project);
            assert_eq!(
                serde_json::to_value(history.undo().unwrap()).unwrap(),
                serde_json::to_value(&original).unwrap()
            );
            assert_eq!(
                serde_json::to_value(history.redo().unwrap()).unwrap(),
                serde_json::to_value(&project).unwrap()
            );
        }
    }

    #[test]
    fn hide_cursor_flag_is_stored_only_when_set() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(!set_clip_hide_cursor(timeline, 0, false));
        assert!(set_clip_hide_cursor(timeline, 0, true));
        assert_eq!(timeline.segments[0].hide_cursor, Some(true));
        assert!(!set_clip_hide_cursor(timeline, 0, true));
        assert!(set_clip_hide_cursor(timeline, 0, false));
        assert_eq!(timeline.segments[0].hide_cursor, None);
        assert!(!set_clip_hide_cursor(timeline, 9, true));
    }

    #[test]
    fn clip_name_is_trimmed_and_cleared_when_empty() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(set_clip_name(timeline, 0, "  Intro "));
        assert_eq!(timeline.segments[0].name.as_deref(), Some("Intro"));
        assert!(!set_clip_name(timeline, 0, "Intro"));
        assert!(set_clip_name(timeline, 0, "   "));
        assert_eq!(timeline.segments[0].name, None);
    }

    #[test]
    fn merge_blockers_match_the_source() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert_eq!(
            clip_merge_blocker(&timeline.segments, 0, ClipMergeDirection::Previous),
            Some(ClipMergeBlocker::Edge)
        );
        assert_eq!(
            clip_merge_blocker(&timeline.segments, 1, ClipMergeDirection::Next),
            Some(ClipMergeBlocker::Edge)
        );
        assert_eq!(
            clip_merge_blocker(&timeline.segments, 0, ClipMergeDirection::Next),
            Some(ClipMergeBlocker::DifferentRecording)
        );
        assert!(split_clip_segment(timeline, 4.0, Some(0)));
        assert_eq!(
            clip_merge_blocker(&timeline.segments, 0, ClipMergeDirection::Next),
            None
        );
        assert_eq!(
            clip_merge_blocker(&timeline.segments, 1, ClipMergeDirection::Previous),
            None
        );
        timeline.segments[1].timescale = 2.0;
        assert_eq!(
            clip_merge_blocker(&timeline.segments, 0, ClipMergeDirection::Next),
            Some(ClipMergeBlocker::Speed)
        );
        timeline.segments[1].timescale = 1.0;
        timeline.segments[1].start = 5.0;
        assert_eq!(
            clip_merge_blocker(&timeline.segments, 0, ClipMergeDirection::Next),
            Some(ClipMergeBlocker::Gap)
        );
    }

    #[test]
    fn merging_split_halves_restores_one_clip_with_the_acted_on_settings() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(split_clip_segment(timeline, 4.0, Some(0)));
        assert_eq!(timeline.segments.len(), 3);
        assert!(set_clip_hide_cursor(timeline, 1, true));
        assert!(set_clip_volume(timeline, 1, 0.5));
        assert!(set_clip_name(timeline, 0, "Intro"));
        timeline.transitions = vec![cap_project::ClipTransition {
            segment_index: 2,
            kind: cap_project::ClipTransitionType::CrossFade,
            duration: 0.5,
        }];

        assert_eq!(
            merge_clip_segments(timeline, 1, ClipMergeDirection::Previous),
            Some(0)
        );
        assert_eq!(timeline.segments.len(), 2);
        let merged = &timeline.segments[0];
        assert_eq!((merged.start, merged.end), (0.0, 10.0));
        assert_eq!(merged.hide_cursor, Some(true));
        assert_eq!(merged.volume, Some(0.5));
        assert_eq!(merged.name.as_deref(), Some("Intro"));
        assert_eq!(timeline.transitions.len(), 1);
        assert_eq!(timeline.transitions[0].segment_index, 1);
        assert_eq!(
            merge_clip_segments(timeline, 0, ClipMergeDirection::Next),
            None
        );
    }

    #[test]
    fn merging_across_a_transition_gives_the_overlap_back_to_later_tracks() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(split_clip_segment(timeline, 4.0, Some(0)));
        timeline.transitions = vec![cap_project::ClipTransition {
            segment_index: 1,
            kind: cap_project::ClipTransitionType::CrossFade,
            duration: 1.0,
        }];
        timeline.zoom_segments = vec![cap_project::ZoomSegment {
            start: 12.0,
            end: 14.0,
            amount: 1.5,
            mode: cap_project::ZoomMode::Auto,
            glide_direction: Default::default(),
            glide_speed: 1.0,
            instant_animation: false,
            in_speed: 1.0,
            out_speed: 1.0,
            instant_in: false,
            instant_out: false,
            separate_transition_speeds: false,
            edge_snap_ratio: 0.0,
        }];
        timeline.camera3d_segments = serde_json::from_value(serde_json::json!([
            {
                "start": 12.0, "end": 14.0,
                "tracks": { "zoom": [
                    { "time": 0.0, "value": 1.0 },
                    { "time": 2.0, "value": 1.5 }
                ] }
            }
        ]))
        .unwrap();
        let before = clip_timeline_duration(timeline);
        assert_eq!(
            merge_clip_segments(timeline, 0, ClipMergeDirection::Next),
            Some(0)
        );
        assert!((clip_timeline_duration(timeline) - (before + 1.0)).abs() < 1e-9);
        assert!(timeline.transitions.is_empty());
        assert!((timeline.zoom_segments[0].start - 13.0).abs() < 1e-9);
        assert!((timeline.zoom_segments[0].end - 15.0).abs() < 1e-9);
        let shot = &timeline.camera3d_segments[0];
        assert_eq!((shot.start, shot.end), (13.0, 15.0));
        assert_eq!(shot.tracks.zoom[0].time, 0.0);
        assert_eq!(shot.tracks.zoom[1].time, 2.0);
        assert_eq!(shot.tracks.zoom[1].value, 1.5);
    }

    #[test]
    fn clip_volume_survives_split_mute_and_unmute() {
        let mut config = two_clip_config();
        let timeline = config.timeline.as_mut().unwrap();
        assert!(set_clip_volume(timeline, 0, 0.35));
        assert!(split_clip_segment(timeline, 4.0, None));
        assert_eq!(timeline.segments[0].volume(), 0.35);
        assert_eq!(timeline.segments[1].volume(), 0.35);
        assert_eq!(timeline.segments[2].volume(), 1.0);
        assert!(set_clip_muted(timeline, 1, true));
        assert!(set_clip_volume(timeline, 1, 0.5));
        assert!(set_clip_muted(timeline, 1, false));
        assert_eq!(timeline.segments[1].volume(), 0.5);
        assert_eq!(timeline.segments[0].volume(), 0.35);
        assert!(!set_clip_volume(timeline, 1, f64::NAN));
        assert!(!set_clip_volume(timeline, 99, 0.5));
        assert!(set_clip_volume(timeline, 1, 3.0));
        assert_eq!(timeline.segments[1].volume(), 2.0);
        assert!(set_clip_volume(timeline, 1, 1.0));
        assert_eq!(timeline.segments[1].volume, None);
    }

    #[test]
    fn muting_a_1x_clip_sets_speed_audio_mode() {
        let mut project = zoom_fixture();
        let timeline = project.timeline.as_mut().unwrap();
        assert!(!clip_is_muted(&timeline.segments[0]));
        assert!(set_clip_muted(timeline, 0, true));
        assert!(clip_is_muted(&timeline.segments[0]));
        assert_eq!(
            timeline.segments[0].speed_audio_mode,
            Some(ClipSpeedAudioMode::Mute)
        );
        assert!(set_clip_muted(timeline, 0, false));
        assert!(!clip_is_muted(&timeline.segments[0]));
        assert_eq!(timeline.segments[0].speed_audio_mode, None);
    }

    #[test]
    fn setting_clip_speed_audio_mode_writes_the_segment() {
        let mut project = zoom_fixture();
        let timeline = project.timeline.as_mut().unwrap();
        assert!(set_clip_segment_speed_audio_mode(
            timeline,
            0,
            ClipSpeedAudioMode::MaintainPitch
        ));
        assert_eq!(
            timeline.segments[0].speed_audio_mode,
            Some(ClipSpeedAudioMode::MaintainPitch)
        );
        assert!(!set_clip_segment_speed_audio_mode(
            timeline,
            0,
            ClipSpeedAudioMode::MaintainPitch
        ));
    }
}

pub fn insert_style_segment(
    timeline: &mut TimelineConfiguration,
    segment: cap_project::StyleSegment,
) -> usize {
    let start = segment.start;
    let track = segment.track;
    timeline.style_segments.push(segment);
    sort_lane_segments(&mut timeline.style_segments);
    timeline
        .style_segments
        .iter()
        .rposition(|item| item.start == start && item.track == track)
        .unwrap_or(0)
}

pub fn insert_image_segment(
    timeline: &mut TimelineConfiguration,
    segment: cap_project::ImageSegment,
) -> usize {
    let start = segment.start;
    let track = segment.track;
    timeline.image_segments.push(segment);
    sort_lane_segments(&mut timeline.image_segments);
    timeline
        .image_segments
        .iter()
        .rposition(|item| item.start == start && item.track == track)
        .unwrap_or(0)
}

#[cfg(test)]
mod style_image_tests {
    use super::*;

    fn project() -> ProjectConfiguration {
        serde_json::from_value(serde_json::json!({"timeline": {"zoomSegments":[],
            "segments": [{"start":0,"end":20,"timescale":1}],
            "styleSegments": [{"start":2,"end":8,"track":0,"name":"First"}, {"start":1,"end":6,"track":1,"name":"Second"}],
            "imageSegments": [{"start":2,"end":8,"track":0,"path":"content/images/retained.png","rotation":35,"flipX":true}]
        }})).unwrap()
    }

    #[test]
    fn style_image_edit_split_delete_and_history_preserve_assets_and_overrides() {
        let mut project = project();
        let mut history = ProjectHistory::new(project.clone());
        history.pause();
        for kind in [TrackKind::Style, TrackKind::Image] {
            let timeline = project.timeline.as_mut().unwrap();
            assert!(move_segment(timeline, kind, 0, 3., 9.));
            assert!(set_segment_start(timeline, kind, 0, 4.));
            assert!(set_segment_end(timeline, kind, 0, 10.));
            history.record(&project);
        }
        history.resume(&project);
        assert_eq!(history.depth(), 2);
        assert_eq!(
            history
                .undo()
                .unwrap()
                .timeline
                .as_ref()
                .unwrap()
                .image_segments[0]
                .start,
            2.
        );
        project = history.redo().unwrap().clone();
        let timeline = project.timeline.as_mut().unwrap();
        for kind in [TrackKind::Style, TrackKind::Image] {
            assert!(split_segment(timeline, kind, 0, 3.));
            assert!(!split_segment(timeline, kind, 0, 0.1));
        }
        assert_eq!(timeline.style_segments[1].end, 10.);
        assert_eq!(timeline.style_segments[2].name, "Second");
        assert!(timeline.style_segments[0].overrides.background.is_none());
        assert_eq!(
            timeline.image_segments[1].path,
            "content/images/retained.png"
        );
        assert_eq!(timeline.image_segments[1].rotation, 35.);
        assert!(timeline.image_segments[1].flip_x);
        history.record(&project);
        assert!(delete_segments(
            project.timeline.as_mut().unwrap(),
            TrackKind::Image,
            &[0, 1]
        ));
        history.record(&project);
        let restored = history.undo().unwrap().timeline.as_ref().unwrap();
        assert_eq!(restored.image_segments.len(), 2);
        assert_eq!(
            restored.image_segments[0].path,
            "content/images/retained.png"
        );
    }

    #[test]
    fn style_image_trim_keeps_unsorted_loaded_indices_and_delete_normalizes_lanes() {
        let mut project = project();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.style_segments.swap(0, 1);
        assert!(set_segment_start(timeline, TrackKind::Style, 0, 1.5));
        assert_eq!(timeline.style_segments[0].name, "Second");
        assert!(delete_track_lane(timeline, TrackKind::Style, 0));
        assert_eq!(timeline.style_segments[0].track, 0);
        assert_eq!(timeline.style_segments[0].name, "Second");
    }

    #[test]
    fn lane_reorder_moves_segments_without_changing_config_indices() {
        let mut project = project();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.style_segments.push(cap_project::StyleSegment {
            start: 0.,
            end: 10.,
            track: 2,
            ..Default::default()
        });
        let names = timeline
            .style_segments
            .iter()
            .map(|segment| segment.name.clone())
            .collect::<Vec<_>>();

        assert!(reorder_track_lane(timeline, TrackKind::Style, 2, 0));
        assert_eq!(
            timeline
                .style_segments
                .iter()
                .map(|segment| segment.track)
                .collect::<Vec<_>>(),
            vec![1, 2, 0]
        );
        assert_eq!(
            timeline
                .style_segments
                .iter()
                .map(|segment| segment.name.clone())
                .collect::<Vec<_>>(),
            names
        );
    }

    #[test]
    fn trimming_audio_after_a_lane_reorder_keeps_the_dragged_segment_at_its_index() {
        let mut project = project();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.audio_segments = vec![
            default_audio_segment(0., 4., 0, "a.wav".into(), "A".into(), Some(10.)),
            default_audio_segment(0., 4., 1, "b.wav".into(), "B".into(), Some(10.)),
        ];

        assert!(reorder_track_lane(timeline, TrackKind::Audio, 1, 0));
        assert!(set_segment_end(timeline, TrackKind::Audio, 0, 3.));
        assert!(set_segment_end(timeline, TrackKind::Audio, 0, 2.));
        assert!(set_segment_start(timeline, TrackKind::Audio, 0, 1.));

        let a = &timeline.audio_segments[0];
        assert_eq!((a.path.as_str(), a.start, a.end), ("a.wav", 1., 2.));
        let b = &timeline.audio_segments[1];
        assert_eq!((b.path.as_str(), b.start, b.end), ("b.wav", 0., 4.));
    }

    #[test]
    fn lane_reorder_from_empty_lane_still_reports_sibling_shift() {
        let mut project = project();
        let timeline = project.timeline.as_mut().unwrap();

        assert!(reorder_track_lane(timeline, TrackKind::Style, 2, 0));
        assert_eq!(
            timeline
                .style_segments
                .iter()
                .map(|segment| segment.track)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn visual_segment_delete_preserves_lane_identity() {
        let mut project = project();
        let timeline = project.timeline.as_mut().unwrap();
        let mut second = timeline.image_segments[0].clone();
        second.track = 2;
        timeline.image_segments.push(second);
        assert!(delete_segments(timeline, TrackKind::Image, &[0]));
        assert_eq!(timeline.image_segments[0].track, 2);
    }

    fn shape_project() -> ProjectConfiguration {
        serde_json::from_value(serde_json::json!({"timeline": {"zoomSegments":[],
            "segments": [{"start":0,"end":20,"timescale":1}],
            "textSegments": [{"start":0,"end":2}],
            "shapeSegments": [
                {"start":2,"end":8,"track":0,"kind":"arrow","from":{"x":0.1,"y":0.2},"to":{"x":0.3,"y":0.4}},
                {"start":4,"end":6,"track":1,"kind":"badge","number":3}
            ]
        }})).unwrap()
    }

    #[test]
    fn shape_segments_split_move_trim_and_delete_like_overlays() {
        let mut project = shape_project();
        let timeline = project.timeline.as_mut().unwrap();
        assert_eq!(segment_count(timeline, TrackKind::Shape), 2);
        assert!(split_segment(timeline, TrackKind::Shape, 0, 3.));
        assert_eq!(timeline.shape_segments.len(), 3);
        let (head, tail) = (&timeline.shape_segments[0], &timeline.shape_segments[1]);
        assert_eq!(
            (head.start, head.end, tail.start, tail.end),
            (2., 5., 5., 8.)
        );
        assert_eq!(head.from, tail.from);
        assert_eq!(head.kind, cap_project::ShapeKind::Arrow);
        assert!(!split_segment(timeline, TrackKind::Shape, 0, 0.2));
        assert!(move_segment(timeline, TrackKind::Shape, 2, 10., 12.));
        assert!(set_segment_end(timeline, TrackKind::Shape, 2, 14.));
        assert_eq!(timeline.shape_segments[2].end, 14.);
        assert!(delete_segments(timeline, TrackKind::Shape, &[0, 1]));
        assert_eq!(timeline.shape_segments.len(), 1);
        assert_eq!(timeline.shape_segments[0].number, 3);
        assert_eq!(min_segment_duration(TrackKind::Shape, 0.001), 0.5);
    }

    #[test]
    fn ripple_deletes_carry_and_trim_shapes() {
        let mut project = shape_project();
        let timeline = project.timeline.as_mut().unwrap();
        ripple_delete_output_tracks(timeline, 3., 5., 2.);
        let arrow = &timeline.shape_segments[0];
        assert_eq!((arrow.start, arrow.end), (2., 6.));
        let badge = &timeline.shape_segments[1];
        assert_eq!((badge.start, badge.end), (3., 4.));
        ripple_delete_output_tracks(timeline, 0., 20., 20.);
        assert!(timeline.shape_segments.is_empty());
    }

    #[test]
    fn shape_lanes_delete_and_renumber() {
        let mut project = shape_project();
        let timeline = project.timeline.as_mut().unwrap();
        assert!(delete_track_lane(timeline, TrackKind::Shape, 0));
        assert_eq!(timeline.shape_segments.len(), 1);
        assert_eq!(timeline.shape_segments[0].track, 0);
        assert_eq!(used_lane_count(&timeline.shape_segments), 1);
    }

    #[test]
    fn inserting_shapes_keeps_lane_order_and_reports_the_index() {
        let mut project = shape_project();
        let timeline = project.timeline.as_mut().unwrap();
        let shape = cap_project::ShapeSegment {
            start: 0.5,
            end: 1.5,
            ..Default::default()
        };
        assert_eq!(insert_shape_segment(timeline, shape.clone()), 0);
        assert_eq!(timeline.shape_segments[0], shape);
        assert_eq!(timeline.shape_segments[2].track, 1);
    }

    #[test]
    fn reordering_a_shape_track_keeps_the_legacy_order_parseable() {
        let mut project = shape_project();
        let text = cap_project::OverlayTrack {
            kind: cap_project::OverlayTrackKind::Text,
            track: 0,
        };
        let shape = cap_project::OverlayTrack {
            kind: cap_project::OverlayTrackKind::Shape,
            track: 0,
        };
        let top_shape = cap_project::OverlayTrack {
            kind: cap_project::OverlayTrackKind::Shape,
            track: 1,
        };
        let available = [text, top_shape, shape];
        assert!(reorder_overlay_track(&mut project, &available, shape, 0));
        assert_eq!(project.overlay_order(), [shape, text, top_shape]);
        assert_eq!(project.overlay_order, [text]);
        assert!(delete_track_lane_and_order(
            &mut project,
            &available,
            TrackKind::Shape,
            0,
        ));
        let renumbered = cap_project::OverlayTrack {
            kind: cap_project::OverlayTrackKind::Shape,
            track: 0,
        };
        assert_eq!(project.overlay_order(), [text, renumbered]);
        assert_eq!(project.overlay_order, [text]);
    }

    #[test]
    fn overlay_reorder_and_lane_delete_update_only_saved_order() {
        let mut project = project();
        let text = cap_project::OverlayTrack {
            kind: cap_project::OverlayTrackKind::Text,
            track: 0,
        };
        let image = cap_project::OverlayTrack {
            kind: cap_project::OverlayTrackKind::Image,
            track: 2,
        };
        let mask = cap_project::OverlayTrack {
            kind: cap_project::OverlayTrackKind::Mask,
            track: 0,
        };
        let available = [text, image, mask];
        project.timeline.as_mut().unwrap().image_segments[0].track = 2;

        assert!(reorder_overlay_track(&mut project, &available, image, 0));
        assert_eq!(project.overlay_order, [image, text, mask]);
        assert!(delete_track_lane_and_order(
            &mut project,
            &available,
            TrackKind::Image,
            1,
        ));
        assert_eq!(
            project.timeline.as_ref().unwrap().image_segments[0].track,
            1
        );
        assert_eq!(
            project.overlay_order,
            [
                cap_project::OverlayTrack {
                    kind: cap_project::OverlayTrackKind::Image,
                    track: 1,
                },
                text,
                mask
            ]
        );
    }

    #[test]
    fn style_image_speed_ripple_and_serialization_keep_both_tracks() {
        let mut project = project();
        let timeline = project.timeline.as_mut().unwrap();
        assert!(set_clip_segment_timescale(timeline, 0, 2.));
        assert_eq!(
            (
                timeline.style_segments[0].start,
                timeline.style_segments[0].end
            ),
            (1., 4.)
        );
        assert_eq!(
            (
                timeline.image_segments[0].start,
                timeline.image_segments[0].end
            ),
            (1., 4.)
        );
        let json = serde_json::to_value(&project).unwrap();
        assert!(json["timeline"]["styleSegments"][0]["overrides"]["cameraOnlyPadding"].is_null());
        assert_eq!(json["timeline"]["imageSegments"][0]["lockAspect"], true);
        let restored: ProjectConfiguration = serde_json::from_value(json).unwrap();
        assert_eq!(
            restored.timeline.unwrap().image_segments[0].path,
            "content/images/retained.png"
        );
    }
}

pub(crate) fn replace_image_asset(
    project: &mut ProjectConfiguration,
    index: usize,
    fingerprint: &str,
    path: String,
    name: String,
) -> bool {
    let Some(segment) = project
        .timeline
        .as_mut()
        .and_then(|timeline| timeline.image_segments.get_mut(index))
    else {
        return false;
    };
    if serde_json::to_string(segment).ok().as_deref() != Some(fingerprint) {
        return false;
    }
    segment.path = path;
    segment.name = name;
    true
}

#[cfg(test)]
mod style_image_replacement_tests {
    use super::*;
    #[test]
    fn style_image_replace_preserves_geometry_and_history_rejects_stale_target() {
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({"timeline":{"zoomSegments":[],"segments":[],"imageSegments":[{"start":2,"end":8,"track":3,"path":"content/images/old.png","name":"Old","center":{"x":0.3,"y":0.7},"size":{"x":0.2,"y":0.4},"rotation":35,"flipX":true,"opacity":0.6}]}})).unwrap();
        let before = serde_json::to_value(&project).unwrap();
        let mut history = ProjectHistory::new(project.clone());
        let fingerprint =
            serde_json::to_string(&project.timeline.as_ref().unwrap().image_segments[0]).unwrap();
        assert!(replace_image_asset(
            &mut project,
            0,
            &fingerprint,
            "content/images/new.gif".into(),
            "New".into()
        ));
        history.record(&project);
        let mut expected = before.clone();
        expected["timeline"]["imageSegments"][0]["path"] = "content/images/new.gif".into();
        expected["timeline"]["imageSegments"][0]["name"] = "New".into();
        assert_eq!(serde_json::to_value(&project).unwrap(), expected);
        assert!(!replace_image_asset(
            &mut project,
            0,
            &fingerprint,
            "stale.png".into(),
            "Stale".into()
        ));
        assert_eq!(
            serde_json::to_value(history.undo().unwrap()).unwrap(),
            before
        );
        assert_eq!(
            serde_json::to_value(history.redo().unwrap()).unwrap(),
            expected
        );
    }
}

#[cfg(test)]
mod add_caption_tests {
    use super::*;

    fn project(timeline: serde_json::Value) -> ProjectConfiguration {
        serde_json::from_value(serde_json::json!({ "timeline": timeline })).unwrap()
    }

    fn add(project: &mut ProjectConfiguration, output: std::ops::Range<f64>) -> Option<usize> {
        add_caption_segment(project, output, "caption-test".into(), "Hello", &[10.0])
    }

    fn source(project: &ProjectConfiguration) -> Vec<(String, f32, f32)> {
        project
            .captions
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .map(|segment| (segment.text.clone(), segment.start, segment.end))
            .collect()
    }

    fn track(project: &mut ProjectConfiguration) -> Vec<(String, f64, f64)> {
        cap_project::synchronize_captions(project, &[10.0]);
        project
            .timeline
            .as_ref()
            .unwrap()
            .caption_segments
            .iter()
            .map(|segment| (segment.text.clone(), segment.start, segment.end))
            .collect()
    }

    // A migrated late-audio clip trimmed to 4..14 of its 10 s media (a held
    // tail from 10 s), then another 10 s clip. A caption typed over the held
    // tail is tied to its clip, so it shows there and not on the next clip,
    // whose own stretch of the source clock it shares.
    #[test]
    fn a_caption_over_a_held_tail_stays_on_its_clip() {
        let mut project = project(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "start": 4.0, "end": 14.0, "timescale": 1.0 },
                { "recordingSegment": 1, "start": 0.0, "end": 10.0, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }));
        let durations = [10.0, 10.0];
        let add = |project: &mut ProjectConfiguration, output, id: &str| {
            add_caption_segment(project, output, id.into(), "Hello", &durations)
        };
        add(&mut project, 8.0..9.0, "caption-tail").unwrap();
        add(&mut project, 1.0..2.0, "caption-media").unwrap();
        let ties: Vec<_> = project
            .captions
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .map(|segment| (segment.id.as_str(), segment.start, segment.recording_clip))
            .collect();
        assert_eq!(
            ties,
            [
                ("caption-media", 5.0, None),
                ("caption-tail", 12.0, Some(0))
            ]
        );
        cap_project::synchronize_captions(&mut project, &durations);
        let track: Vec<_> = project
            .timeline
            .as_ref()
            .unwrap()
            .caption_segments
            .iter()
            .map(|segment| (segment.start, segment.end))
            .collect();
        assert_eq!(track, [(1.0, 2.0), (8.0, 9.0)]);
    }

    #[test]
    fn a_caption_with_no_transcript_turns_captions_on_in_recording_time() {
        let mut project = project(serde_json::json!({
            "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0 }],
            "zoomSegments": []
        }));
        assert_eq!(add(&mut project, 1.0..3.0), Some(0));
        let captions = project.captions.as_ref().unwrap();
        assert!(captions.settings.enabled && captions.source_timed);
        assert!(captions.segments[0].words.is_empty());
        assert_eq!(captions.segments[0].id, "caption-test");
        assert_eq!(track(&mut project), [("Hello".to_string(), 1.0, 3.0)]);
    }

    #[test]
    fn a_caption_follows_clip_speed_and_stops_at_its_clip_edge() {
        let mut project = project(serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 4.0, "timescale": 2.0 },
                { "start": 6.0, "end": 10.0, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }));
        assert_eq!(add(&mut project, 0.5..1.5), Some(0));
        assert_eq!(add(&mut project, 1.5..3.5), Some(1));
        assert_eq!(add(&mut project, 4.0..6.0), Some(2));
        assert_eq!(
            source(&project),
            [
                ("Hello".to_string(), 1.0, 3.0),
                ("Hello".to_string(), 3.0, 4.0),
                ("Hello".to_string(), 8.0, 10.0),
            ]
        );
        assert_eq!(
            track(&mut project),
            [
                ("Hello".to_string(), 0.5, 1.5),
                ("Hello".to_string(), 1.5, 2.0),
                ("Hello".to_string(), 4.0, 6.0),
            ]
        );
        assert_eq!(add(&mut project, 1.9..3.0), None);
    }

    #[test]
    fn a_caption_under_a_fullscreen_hold_is_refused() {
        let mut project = project(serde_json::json!({
            "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0 }],
            "zoomSegments": [],
            "textSegments": [{ "start": 2.0, "end": 4.0, "layout": "fullscreen" }]
        }));
        assert_eq!(add(&mut project, 2.5..3.5), None);
        assert_eq!(add(&mut project, 3.0..5.0), None);
        assert_eq!(add(&mut project, 2.0..4.5), None);
        assert!(project.captions.is_none());
        assert_eq!(add(&mut project, 4.0..6.0), Some(0));
        assert_eq!(source(&project), [("Hello".to_string(), 2.0, 4.0)]);
        assert_eq!(track(&mut project), [("Hello".to_string(), 4.0, 6.0)]);
    }

    #[test]
    fn a_caption_inside_a_later_cut_leaves_with_it_and_comes_back_on_restore() {
        let mut project = project(serde_json::json!({
            "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0 }],
            "zoomSegments": []
        }));
        assert_eq!(add(&mut project, 4.0..5.0), Some(0));
        let uncut = project.clone();
        let timeline = project.timeline.as_mut().unwrap();
        crate::transcript::cuts::apply_source_cuts(timeline, &[10.0], &[3.5..5.5]);
        assert!(track(&mut project).is_empty());
        assert_eq!(source(&project), [("Hello".to_string(), 4.0, 5.0)]);
        let mut restored = uncut;
        assert_eq!(track(&mut restored), [("Hello".to_string(), 4.0, 5.0)]);
    }

    #[test]
    fn legacy_output_time_captions_move_to_recording_time_first() {
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    { "start": 0.0, "end": 4.0, "timescale": 1.0 },
                    { "start": 6.0, "end": 10.0, "timescale": 1.0 }
                ],
                "zoomSegments": []
            },
            "captions": {
                "segments": [{ "id": "segment-0", "start": 5.0, "end": 6.0, "text": "old" }],
                "settings": {}
            }
        }))
        .unwrap();
        assert_eq!(add(&mut project, 1.0..2.0), Some(0));
        assert_eq!(
            source(&project),
            [
                ("Hello".to_string(), 1.0, 2.0),
                ("old".to_string(), 7.0, 8.0),
            ]
        );
    }
}
