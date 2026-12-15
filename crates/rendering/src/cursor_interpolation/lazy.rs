use std::sync::{Arc, Mutex, OnceLock};

use cap_project::{ClickSpringConfig, CursorEvents};

use super::source::{CompactClick, IdTable, MoveAccess, Source};
use super::trailing::TrailingEngine;
use super::{
    ANCHOR_ACCEPTED_ERROR_RATIO, ANCHOR_LEAD_DECAY_PER_MS, ANCHOR_NOMINAL_DISPLAY,
    ANCHOR_PRESS_AIM_BLEND_MS, ANCHOR_SPEED_LEVELS, AnchorGroup, AnchorKind,
    CLICK_LOOKAHEAD_TARGET_MS, CLICK_SPRING_WINDOW_MS, Coord, CursorAnchors, CursorEventOrder,
    CursorSpringPresets, DECIMATE_FPS, DECIMATE_MIN_DIST_UV, IDLE_GAP_THRESHOLD_MS,
    InterpolatedCursorPosition, LEAD_SMOOTHING, SHAKE_DETECTION_WINDOW_MS, SHAKE_THRESHOLD_UV,
    SIMULATION_STEP_MS, SPRING_SETTLE_TIMEOUT_MS, SpringProfile, VisibleCursorSpan, group_anchors,
    spring_lag_ms,
};
use crate::{
    XY,
    spring_mass_damper::{SpringMassDamperSimulation, SpringMassDamperSimulationConfig},
};

pub(super) const CHUNK_SAMPLES: usize = 15;

#[derive(Clone)]
pub(super) struct TimedSample {
    pub time: f32,
    pub position: [f32; 2],
    pub velocity: [f32; 2],
    pub id: u32,
}

pub(super) trait VirtualSampler {
    fn sample(&mut self, index: usize) -> Option<TimedSample>;
    fn last(&mut self) -> Option<TimedSample>;
    fn id_string(&self, id: u32) -> String;
    fn max_index_bound(&self) -> usize;
}

#[derive(Clone)]
pub(super) struct Chunk {
    pub start_index: usize,
    pub time_base: f64,
    samples: Box<[[f32; 4]]>,
    id_runs: Box<[(u16, u32)]>,
}

impl Chunk {
    pub(super) fn sample(&self, local: usize) -> [f32; 4] {
        self.samples[local]
    }

    pub(super) fn sample_count(&self) -> usize {
        self.samples.len()
    }

    pub(super) fn id_at(&self, local: usize) -> u32 {
        let local = local as u16;
        let mut found = self.id_runs[0].1;
        for &(offset, id) in &self.id_runs[1..] {
            if local < offset {
                break;
            }
            found = id;
        }
        found
    }
}

pub(super) struct ChunkBuilder {
    start_index: usize,
    time_base: f64,
    samples: Vec<[f32; 4]>,
    id_runs: Vec<(u16, u32)>,
}

impl ChunkBuilder {
    pub(super) fn new(start_index: usize, time_base: f64) -> Self {
        Self {
            start_index,
            time_base,
            samples: Vec::with_capacity(CHUNK_SAMPLES),
            id_runs: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, sample: [f32; 4], id: u32) {
        let offset = self.samples.len() as u16;
        if self
            .id_runs
            .last()
            .is_none_or(|&(_, previous)| previous != id)
        {
            self.id_runs.push((offset, id));
        }
        self.samples.push(sample);
    }

    pub(super) fn finish(self) -> Chunk {
        Chunk {
            start_index: self.start_index,
            time_base: self.time_base,
            samples: self.samples.into_boxed_slice(),
            id_runs: self.id_runs.into_boxed_slice(),
        }
    }
}

fn result_for_single(sample: TimedSample, cursor_id: String) -> InterpolatedCursorPosition {
    InterpolatedCursorPosition {
        position: Coord::new(XY::new(
            sample.position[0] as f64,
            sample.position[1] as f64,
        )),
        velocity: XY::new(sample.velocity[0], sample.velocity[1]),
        cursor_id,
    }
}

pub(super) fn interpolate_virtual(
    sampler: &mut dyn VirtualSampler,
    query_ms: f64,
) -> Option<InterpolatedCursorPosition> {
    let query = query_ms as f32;
    let first = sampler.sample(0)?;
    if query <= first.time {
        let id = sampler.id_string(first.id);
        return Some(result_for_single(first, id));
    }
    let Some(second) = sampler.sample(1) else {
        let id = sampler.id_string(first.id);
        return Some(result_for_single(first, id));
    };
    let step = second.time - first.time;
    let raw_idx = ((query - first.time) / step) as usize;
    if raw_idx < sampler.max_index_bound()
        && let Some(a) = sampler.sample(raw_idx)
        && let Some(b) = sampler.sample(raw_idx + 1)
        && a.time <= query
        && query < b.time
    {
        return Some(interpolate_pair(query, a, b, &mut *sampler));
    }
    let hi = sampler.max_index_bound();
    let mut low = 0usize;
    let mut high = hi;
    while low < high {
        let mid = low + (high - low) / 2;
        let predicate = sampler
            .sample(mid)
            .is_some_and(|sample| sample.time <= query);
        if predicate {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    let end = low;
    if end > 0
        && let Some(a) = sampler.sample(end - 1)
        && let Some(b) = sampler.sample(end)
        && a.time <= query
        && query < b.time
    {
        return Some(interpolate_pair(query, a, b, &mut *sampler));
    }
    sampler.last().map(|sample| {
        let id = sampler.id_string(sample.id);
        result_for_single(sample, id)
    })
}

fn interpolate_pair(
    query: f32,
    a: TimedSample,
    b: TimedSample,
    sampler: &mut dyn VirtualSampler,
) -> InterpolatedCursorPosition {
    let dt = b.time - a.time;
    let t = if dt.abs() < 1e-6 {
        0.0
    } else {
        ((query - a.time) / dt).clamp(0.0, 1.0)
    };
    let inv = 1.0 - t;
    InterpolatedCursorPosition {
        position: Coord::new(XY::new(
            (a.position[0] * inv + b.position[0] * t) as f64,
            (a.position[1] * inv + b.position[1] * t) as f64,
        )),
        velocity: XY::new(
            a.velocity[0] * inv + b.velocity[0] * t,
            a.velocity[1] * inv + b.velocity[1] * t,
        ),
        cursor_id: sampler.id_string(a.id),
    }
}

#[derive(Clone, Default)]
struct ClickCursor {
    next_click_index: usize,
    primary_button_down: bool,
}

impl ClickCursor {
    fn advance_to(&mut self, clicks: &[CompactClick], time_ms: f64) {
        while let Some(click) = clicks.get(self.next_click_index)
            && click.time_ms <= time_ms
        {
            if click.cursor_num <= 1 {
                self.primary_button_down = click.down;
            }
            self.next_click_index += 1;
        }
    }

    fn profile(&self, clicks: &[CompactClick], time_ms: f64) -> SpringProfile {
        if !self.primary_button_down
            && next_press_within(
                &clicks[self.next_click_index..],
                time_ms,
                CLICK_SPRING_WINDOW_MS,
            )
            .is_some()
        {
            SpringProfile::Snappy
        } else {
            SpringProfile::Default
        }
    }

    fn anticipated_press(&self, clicks: &[CompactClick], time_ms: f64) -> Option<f64> {
        if self.primary_button_down {
            return None;
        }
        next_press_within(clicks, time_ms, CLICK_LOOKAHEAD_TARGET_MS)
    }
}

fn next_press_within(clicks: &[CompactClick], time_ms: f64, window_ms: f64) -> Option<f64> {
    let idx = clicks.partition_point(|click| click.time_ms <= time_ms);
    clicks[idx..]
        .iter()
        .take_while(|click| click.time_ms - time_ms <= window_ms)
        .find(|click| click.down)
        .map(|click| click.time_ms)
}

#[derive(Clone)]
struct MoveColumns {
    t: Vec<f64>,
    x: Vec<f64>,
    y: Vec<f64>,
    id: Vec<u32>,
    id_strings: Vec<String>,
}

impl MoveColumns {
    fn new() -> Self {
        Self {
            t: Vec::new(),
            x: Vec::new(),
            y: Vec::new(),
            id: Vec::new(),
            id_strings: Vec::new(),
        }
    }

    fn intern_id(&mut self, id: &str) -> u32 {
        if let Some(index) = self.id_strings.iter().position(|existing| existing == id) {
            return index as u32;
        }
        let index = self.id_strings.len() as u32;
        self.id_strings.push(id.to_owned());
        index
    }

    fn from_source(source: &Source) -> Self {
        let len = source.move_len();
        let mut moves = Self::new();
        moves.t.reserve(len);
        moves.x.reserve(len);
        moves.y.reserve(len);
        moves.id.reserve(len);
        for index in 0..len {
            let id = moves.intern_id(source.move_cursor_id(index));
            moves.t.push(source.move_time(index));
            moves.x.push(source.move_x(index));
            moves.y.push(source.move_y(index));
            moves.id.push(id);
        }
        moves
    }

    fn len(&self) -> usize {
        self.t.len()
    }

    #[inline]
    fn id_str(&self, index: usize) -> &str {
        &self.id_strings[self.id[index] as usize]
    }

    fn push_row(&mut self, other: &MoveColumns, index: usize) {
        self.t.push(other.t[index]);
        self.x.push(other.x[index]);
        self.y.push(other.y[index]);
        self.id.push(other.id[index]);
    }

    fn from_rows(other: &MoveColumns, rows: &[usize]) -> Self {
        let mut moves = Self::new();
        moves.id_strings = other.id_strings.clone();
        moves.t.reserve(rows.len());
        moves.x.reserve(rows.len());
        moves.y.reserve(rows.len());
        moves.id.reserve(rows.len());
        for &index in rows {
            moves.push_row(other, index);
        }
        moves
    }

    fn slice(&self, start: usize, end: usize) -> Self {
        let mut moves = Self::new();
        moves.id_strings = self.id_strings.clone();
        moves.t.extend_from_slice(&self.t[start..end]);
        moves.x.extend_from_slice(&self.x[start..end]);
        moves.y.extend_from_slice(&self.y[start..end]);
        moves.id.extend_from_slice(&self.id[start..end]);
        moves
    }

    fn extend_from(&mut self, other: &MoveColumns) {
        self.t.extend_from_slice(&other.t);
        self.x.extend_from_slice(&other.x);
        self.y.extend_from_slice(&other.y);
        self.id.extend_from_slice(&other.id);
    }

    fn is_sorted_by_time(&self) -> bool {
        self.t.windows(2).all(|pair| pair[0] <= pair[1])
    }
}

fn clicks_from_source(source: &Source) -> Vec<CompactClick> {
    (0..source.click_len())
        .map(|index| source.click_at(index))
        .collect()
}

fn filter_cursor_shake_cols(moves: &MoveColumns) -> MoveColumns {
    if moves.len() < 3 {
        return moves.slice(0, moves.len());
    }
    let mut rows = Vec::with_capacity(moves.len());
    rows.push(0usize);
    let mut i = 1usize;
    while i < moves.len() - 1 {
        let prev_index = *rows.last().unwrap();
        let curr = i;
        let next = i + 1;
        if moves.id[curr] != moves.id[prev_index] || moves.id[curr] != moves.id[next] {
            rows.push(curr);
            i += 1;
            continue;
        }
        let time_window = moves.t[next] - moves.t[prev_index];
        if time_window > SHAKE_DETECTION_WINDOW_MS {
            rows.push(curr);
            i += 1;
            continue;
        }
        let dir_to_curr = (
            moves.x[curr] - moves.x[prev_index],
            moves.y[curr] - moves.y[prev_index],
        );
        let dir_to_next = (moves.x[next] - moves.x[curr], moves.y[next] - moves.y[curr]);
        let dot = dir_to_curr.0 * dir_to_next.0 + dir_to_curr.1 * dir_to_next.1;
        let is_reversal = dot < 0.0;
        let displacement_curr = (dir_to_curr.0.powi(2) + dir_to_curr.1.powi(2)).sqrt();
        let displacement_next = (dir_to_next.0.powi(2) + dir_to_next.1.powi(2)).sqrt();
        let is_small_movement =
            displacement_curr < SHAKE_THRESHOLD_UV && displacement_next < SHAKE_THRESHOLD_UV;
        if is_reversal && is_small_movement {
            i += 1;
            continue;
        }
        rows.push(curr);
        i += 1;
    }
    if moves.len() > 1 {
        rows.push(moves.len() - 1);
    }
    MoveColumns::from_rows(moves, &rows)
}

fn decimate_cursor_moves_cols(moves: &MoveColumns) -> MoveColumns {
    if moves.len() < 2 {
        return moves.slice(0, moves.len());
    }
    let frame_ms = (1000.0 / DECIMATE_FPS).floor();
    let mut rows = Vec::with_capacity(moves.len());
    rows.push(0usize);
    for i in 1..moves.len() {
        let last_kept = *rows.last().unwrap();
        if moves.id[i] != moves.id[last_kept] {
            rows.push(i);
            continue;
        }
        if i + 1 >= moves.len() {
            rows.push(i);
            break;
        }
        let next = i + 1;
        let quick_succ = moves.t[next] - moves.t[last_kept] < frame_ms;
        let dx = moves.x[i] - moves.x[last_kept];
        let dy = moves.y[i] - moves.y[last_kept];
        let small = (dx * dx + dy * dy).sqrt() < DECIMATE_MIN_DIST_UV;
        if quick_succ || small {
            continue;
        }
        rows.push(i);
    }
    MoveColumns::from_rows(moves, &rows)
}

fn primary_drags_clicks(clicks: &[CompactClick]) -> Vec<(f64, f64)> {
    let mut sorted: Vec<(f64, bool)> = clicks
        .iter()
        .filter(|click| click.cursor_num <= 1)
        .map(|click| (click.time_ms, click.down))
        .collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut drags = Vec::new();
    let mut drag_start = None;
    for (time_ms, down) in sorted {
        match (down, drag_start) {
            (true, None) => drag_start = Some(time_ms),
            (false, Some(start)) => {
                drags.push((start, time_ms));
                drag_start = None;
            }
            _ => {}
        }
    }
    if let Some(start) = drag_start {
        drags.push((start, f64::INFINITY));
    }
    drags
}

fn drag_at(drags: &[(f64, f64)], time_ms: f64) -> Option<usize> {
    let next = drags.partition_point(|&(start, _)| start < time_ms);
    next.checked_sub(1)
        .filter(|&index| time_ms < drags[index].1)
}

fn keep_drag_samples_cols(moves: &MoveColumns, clicks: &[CompactClick]) -> Option<MoveColumns> {
    let drags = primary_drags_clicks(clicks);
    if !(0..moves.len()).any(|index| drag_at(&drags, moves.t[index]).is_some()) {
        return None;
    }
    let mut kept = MoveColumns::new();
    kept.id_strings = moves.id_strings.clone();
    let mut start = 0usize;
    while start < moves.len() {
        let inside = drag_at(&drags, moves.t[start]).is_some();
        let end = moves.t[start..]
            .iter()
            .position(|&time_ms| drag_at(&drags, time_ms).is_some() != inside)
            .map_or(moves.len(), |offset| start + offset);
        let run = moves.slice(start, end);
        if inside {
            kept.extend_from(&run);
        } else {
            let filtered = filter_cursor_shake_cols(&run);
            let decimated = decimate_cursor_moves_cols(&filtered);
            kept.extend_from(&decimated);
        }
        start = end;
    }
    Some(kept)
}

fn fill_drag_gaps_cols(moves: MoveColumns, clicks: &[CompactClick]) -> MoveColumns {
    const MIN_SPEED_RATIO: f64 = 0.5;
    let drags = primary_drags_clicks(clicks);
    let speed = |from_t: f64, from_x: f64, from_y: f64, to_t: f64, to_x: f64, to_y: f64| {
        let dt = to_t - from_t;
        (((to_x - from_x).hypot(to_y - from_y)) / dt).max(0.0)
    };
    let missed_samples = |index: usize| -> bool {
        if index == 0 || index + 1 >= moves.len() {
            return false;
        }
        let previous = (moves.t[index - 1], moves.x[index - 1], moves.y[index - 1]);
        let from = (moves.t[index], moves.x[index], moves.y[index]);
        let to = (moves.t[index + 1], moves.x[index + 1], moves.y[index + 1]);
        let drag = drag_at(&drags, from.0);
        let lead_in = from.0 - previous.0;
        let drag_same =
            drag.is_some() && drag_at(&drags, previous.0) == drag && drag_at(&drags, to.0) == drag;
        drag_same
            && to.0 - from.0 > IDLE_GAP_THRESHOLD_MS
            && lead_in > 0.0
            && lead_in <= IDLE_GAP_THRESHOLD_MS
            && speed(from.0, from.1, from.2, to.0, to.1, to.2)
                >= MIN_SPEED_RATIO
                    * speed(previous.0, previous.1, previous.2, from.0, from.1, from.2)
            && speed(previous.0, previous.1, previous.2, from.0, from.1, from.2) > 0.0
    };
    if !(0..moves.len()).any(missed_samples) {
        return moves;
    }
    let mut filled = MoveColumns::new();
    filled.id_strings = moves.id_strings.clone();
    for index in 0..moves.len() {
        let (from_t, from_x, from_y) = (moves.t[index], moves.x[index], moves.y[index]);
        let from_id = moves.id[index];
        filled.t.push(from_t);
        filled.x.push(from_x);
        filled.y.push(from_y);
        filled.id.push(from_id);
        if missed_samples(index) {
            let to = (moves.t[index + 1], moves.x[index + 1], moves.y[index + 1]);
            let gap = to.0 - from_t;
            let steps = (gap / SIMULATION_STEP_MS).ceil() as usize;
            for step in 1..steps {
                let u = step as f64 / steps as f64;
                filled.t.push(from_t + gap * u);
                filled.x.push(from_x + (to.1 - from_x) * u);
                filled.y.push(from_y + (to.2 - from_y) * u);
                filled.id.push(from_id);
            }
        }
    }
    filled
}

fn interaction_anchors_cols(
    source: &Source,
    start_ms: f64,
    end_ms: f64,
) -> Vec<super::InteractionAnchor> {
    let clicks = clicks_from_source(source);
    let mut anchors = Vec::new();
    let mut push = |time_ms: f64, kind: AnchorKind| {
        if time_ms.is_finite() && time_ms >= start_ms && time_ms <= end_ms {
            anchors.push(super::InteractionAnchor {
                time_ms,
                tolerance: kind.tolerance(),
                kind,
            });
        }
    };
    for click in &clicks {
        push(click.time_ms, AnchorKind::Click);
    }
    let drags = primary_drags_clicks(&clicks);
    let mut drag_index = 0usize;
    let mut previous_id: Option<usize> = None;
    for index in 0..source.move_len() {
        let event_time = source.move_time(index);
        if let Some(previous) = previous_id
            && source.move_cursor_id(previous) != source.move_cursor_id(index)
        {
            push(event_time, AnchorKind::CursorImage);
        }
        previous_id = Some(index);
        while drags
            .get(drag_index)
            .is_some_and(|&(_, end)| end <= event_time)
        {
            drag_index += 1;
        }
        if drags
            .get(drag_index)
            .is_some_and(|&(start, _)| start < event_time)
        {
            push(event_time, AnchorKind::Drag);
        }
    }
    anchors.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
    anchors
}

fn position_at_time_hinted_cols(moves: &MoveColumns, time_ms: f64, hint: &mut usize) -> (f64, f64) {
    while *hint > 0 && moves.t[*hint] > time_ms {
        *hint -= 1;
    }
    while *hint + 1 < moves.len() && moves.t[*hint + 1] <= time_ms {
        *hint += 1;
    }
    let m = (moves.t[*hint], moves.x[*hint], moves.y[*hint]);
    if *hint + 1 < moves.len() {
        let next = (moves.t[*hint + 1], moves.x[*hint + 1], moves.y[*hint + 1]);
        if time_ms >= m.0 && time_ms < next.0 {
            let dt = next.0 - m.0;
            if dt > IDLE_GAP_THRESHOLD_MS {
                return (m.1, m.2);
            }
            if dt > 1e-9 {
                let u = (time_ms - m.0) / dt;
                return (m.1 + (next.1 - m.1) * u, m.2 + (next.2 - m.2) * u);
            }
        }
    }
    (m.1, m.2)
}

fn cursor_id_at_time_cols(moves: &MoveColumns, _time_ms: f64, hint: usize) -> &str {
    if hint < moves.len() {
        return moves.id_str(hint);
    }
    moves.id_str(moves.len() - 1)
}

fn position_at_time_cols(moves: &MoveColumns, time_ms: f64, moves_are_ordered: bool) -> (f64, f64) {
    let len = moves.len();
    if len == 0 {
        return (0.0, 0.0);
    }
    if time_ms <= moves.t[0] {
        return (moves.x[0], moves.y[0]);
    }
    if time_ms >= moves.t[len - 1] {
        return (moves.x[len - 1], moves.y[len - 1]);
    }
    let window = if moves_are_ordered && !time_ms.is_nan() {
        let end = moves.t.partition_point(|time| *time <= time_ms);
        end.checked_sub(1)
            .and_then(|start| (end < len).then_some((start, end)))
    } else {
        (0..len - 1)
            .find(|&index| time_ms >= moves.t[index] && time_ms < moves.t[index + 1])
            .map(|index| (index, index + 1))
    };
    window
        .and_then(|(a, b)| {
            if time_ms >= moves.t[a] && time_ms < moves.t[b] {
                let dt = moves.t[b] - moves.t[a];
                if dt > IDLE_GAP_THRESHOLD_MS {
                    return Some((moves.x[a], moves.y[a]));
                }
                let u = if dt.abs() < 1e-9 {
                    0.0
                } else {
                    (time_ms - moves.t[a]) / dt
                };
                Some((
                    moves.x[a] + (moves.x[b] - moves.x[a]) * u,
                    moves.y[a] + (moves.y[b] - moves.y[a]) * u,
                ))
            } else {
                None
            }
        })
        .unwrap_or_else(|| (moves.x[len - 1], moves.y[len - 1]))
}

fn raw_interpolate_moves<M: MoveAccess + ?Sized>(
    moves: &M,
    time_ms: f64,
    moves_are_ordered: bool,
) -> Option<InterpolatedCursorPosition> {
    let len = moves.move_len();
    if len == 0 {
        return None;
    }
    if moves.move_time(0) > time_ms {
        if moves.move_visibility_break(0) {
            return None;
        }
        return Some(InterpolatedCursorPosition {
            position: Coord::new(XY::new(moves.move_x(0), moves.move_y(0))),
            velocity: XY::new(0.0, 0.0),
            cursor_id: moves.move_id(0).to_owned(),
        });
    }
    let last = len - 1;
    if moves.move_time(last) <= time_ms {
        if moves.move_visibility_break(last) {
            return None;
        }
        return Some(InterpolatedCursorPosition {
            position: Coord::new(XY::new(moves.move_x(last), moves.move_y(last))),
            velocity: XY::new(0.0, 0.0),
            cursor_id: moves.move_id(last).to_owned(),
        });
    }
    let (c_index, next_index) = if moves_are_ordered {
        let mut low = 0usize;
        let mut high = len;
        while low < high {
            let mid = low + (high - low) / 2;
            if moves.move_time(mid) <= time_ms {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let end = low;
        let start = end.checked_sub(1)?;
        if end >= len {
            return None;
        }
        (start, end)
    } else {
        let found = (0..len - 1).find(|&index| {
            time_ms >= moves.move_time(index) && time_ms < moves.move_time(index + 1)
        })?;
        (found, found + 1)
    };
    if moves.move_visibility_break(c_index) {
        return None;
    }
    let next = next_index;
    let velocity = if moves.move_visibility_break(next) {
        XY::new(0.0, 0.0)
    } else {
        let delta_ms = (moves.move_time(next) - moves.move_time(c_index)) as f32;
        let dt = (delta_ms / 1000.0).max(0.000_1);
        XY::new(
            ((moves.move_x(next) - moves.move_x(c_index)) as f32) / dt,
            ((moves.move_y(next) - moves.move_y(c_index)) as f32) / dt,
        )
    };
    Some(InterpolatedCursorPosition {
        position: Coord::new(XY::new(moves.move_x(c_index), moves.move_y(c_index))),
        velocity,
        cursor_id: moves.move_id(c_index).to_owned(),
    })
}

pub(super) fn raw_interpolate_source(
    source: &Source,
    time_ms: f64,
    moves_are_ordered: bool,
) -> Option<InterpolatedCursorPosition> {
    match source {
        Source::Full(cursor) => {
            raw_interpolate_moves(&cursor.moves[..], time_ms, moves_are_ordered)
        }
        Source::Compact(cursor) => raw_interpolate_moves(&**cursor, time_ms, moves_are_ordered),
    }
}

#[derive(Clone)]
struct SmoothedCheckpoint {
    sim: SpringMassDamperSimulation,
    context: ClickCursor,
    lead_ms: f64,
    target_hint: usize,
    cid_hint: usize,
    t_ms: f64,
}

struct SmoothedPrepared {
    moves: MoveColumns,
    clicks: Vec<CompactClick>,
    presets: CursorSpringPresets,
    moves_are_ordered: bool,
    end_time_ms: f64,
    settle_deadline: f64,
    start_pos: XY<f32>,
    start_id: String,
}

struct SmoothedEngine {
    prepared: SmoothedPrepared,
    ids: IdTable,
    chunks: Vec<Option<Arc<Chunk>>>,
    checkpoints: Vec<Option<SmoothedCheckpoint>>,
    ended_chunk: Option<usize>,
    ended_count: Option<usize>,
    max_index_bound: usize,
}

impl SmoothedEngine {
    fn new(
        source: Source,
        smoothing_config: SpringMassDamperSimulationConfig,
        click_spring: Option<ClickSpringConfig>,
    ) -> Self {
        let all = MoveColumns::from_source(&source);
        let filtered = filter_cursor_shake_cols(&all);
        let moves = decimate_cursor_moves_cols(&filtered);
        let clicks = clicks_from_source(&source);
        let presets = CursorSpringPresets::new(smoothing_config, click_spring);
        let moves_are_ordered = !clicks.is_empty() && moves.is_sorted_by_time();
        let end_time_ms = moves.t[moves.len() - 1];
        let settle_deadline = end_time_ms + SPRING_SETTLE_TIMEOUT_MS;
        let start_pos = XY::new(moves.x[0] as f32, moves.y[0] as f32);
        let start_id = moves.id_str(0).to_owned();
        let mut sim = SpringMassDamperSimulation::new(smoothing_config);
        sim.set_position(start_pos);
        sim.set_velocity(XY::new(0.0, 0.0));
        sim.set_target_position(start_pos);
        let lead_ms = spring_lag_ms(&smoothing_config);
        let max_index_bound = ((settle_deadline / SIMULATION_STEP_MS).ceil().max(0.0) as usize) + 4;
        let prepared = SmoothedPrepared {
            moves,
            clicks,
            presets,
            moves_are_ordered,
            end_time_ms,
            settle_deadline,
            start_pos,
            start_id,
        };
        Self {
            prepared,
            ids: IdTable::new(),
            chunks: Vec::new(),
            checkpoints: vec![Some(SmoothedCheckpoint {
                sim,
                context: ClickCursor::default(),
                lead_ms,
                target_hint: 0,
                cid_hint: 0,
                t_ms: SIMULATION_STEP_MS,
            })],
            ended_chunk: None,
            ended_count: None,
            max_index_bound,
        }
    }

    fn simulate_chunk(
        &mut self,
        k: usize,
        cp: SmoothedCheckpoint,
        collect: bool,
    ) -> (Option<Arc<Chunk>>, SmoothedCheckpoint, bool, usize) {
        let start_index = k * CHUNK_SAMPLES;
        let mut state = cp;
        let time_base = if start_index == 0 { 0.0 } else { state.t_ms };
        let mut builder = collect.then(|| ChunkBuilder::new(start_index, time_base));
        let mut produced = 0usize;
        let mut ended = false;
        for local in 0..CHUNK_SAMPLES {
            let event_index = start_index + local;
            if event_index == 0 {
                if let Some(builder) = builder.as_mut() {
                    let id = self.ids.intern(&self.prepared.start_id);
                    builder.push(
                        [
                            self.prepared.start_pos.x,
                            self.prepared.start_pos.y,
                            0.0,
                            0.0,
                        ],
                        id,
                    );
                }
                produced += 1;
                continue;
            }
            if state.t_ms > self.prepared.settle_deadline {
                ended = true;
                break;
            }
            let t_ms = state.t_ms;
            let clamped = t_ms.min(self.prepared.end_time_ms);
            state.context.advance_to(&self.prepared.clicks, t_ms);
            let config = self
                .prepared
                .presets
                .config(state.context.profile(&self.prepared.clicks, t_ms));
            state.sim.set_config(config);
            state.lead_ms += (spring_lag_ms(&config) - state.lead_ms) * LEAD_SMOOTHING;
            let lead_t = (clamped + state.lead_ms).min(self.prepared.end_time_ms);
            let (cx, cy) =
                position_at_time_hinted_cols(&self.prepared.moves, lead_t, &mut state.target_hint);
            let _ =
                position_at_time_hinted_cols(&self.prepared.moves, clamped, &mut state.cid_hint);
            let id_str = cursor_id_at_time_cols(&self.prepared.moves, clamped, state.cid_hint);
            let target = if let Some(click_time) =
                state.context.anticipated_press(&self.prepared.clicks, t_ms)
            {
                let (tx, ty) = position_at_time_cols(
                    &self.prepared.moves,
                    click_time.min(self.prepared.end_time_ms),
                    self.prepared.moves_are_ordered,
                );
                XY::new(tx as f32, ty as f32)
            } else {
                XY::new(cx as f32, cy as f32)
            };
            state.sim.set_target_position(target);
            state.sim.run(SIMULATION_STEP_MS as f32);
            if let Some(builder) = builder.as_mut() {
                let id = self.ids.intern(id_str);
                builder.push(
                    [
                        state.sim.position.x,
                        state.sim.position.y,
                        state.sim.velocity.x,
                        state.sim.velocity.y,
                    ],
                    id,
                );
            }
            produced += 1;
            if t_ms >= self.prepared.end_time_ms && state.sim.is_at_rest() {
                ended = true;
                break;
            }
            state.t_ms += SIMULATION_STEP_MS;
        }
        let chunk = builder.map(|builder| Arc::new(builder.finish()));
        (chunk, state, ended, produced)
    }

    fn materialize_chunk(&mut self, k: usize) -> Option<Arc<Chunk>> {
        if let Some(chunk) = self.chunks.get(k).and_then(Option::as_ref) {
            return Some(Arc::clone(chunk));
        }
        if let Some(ended_chunk) = self.ended_chunk
            && k > ended_chunk
        {
            return None;
        }
        while k >= self.checkpoints.len() && self.ended_count.is_none() {
            let p = self.checkpoints.len() - 1;
            let cp = self.checkpoints[p].clone().unwrap();
            let (_, next, ended, produced) = self.simulate_chunk(p, cp, false);
            if ended {
                self.ended_chunk = Some(p);
                self.ended_count = Some(p * CHUNK_SAMPLES + produced);
                break;
            }
            self.checkpoints.push(Some(next));
        }
        if k >= self.checkpoints.len() {
            return None;
        }
        let cp = self.checkpoints[k].clone().unwrap();
        let (chunk, next, ended, produced) = self.simulate_chunk(k, cp, true);
        if self.chunks.len() <= k {
            self.chunks.resize(k + 1, None);
        }
        self.chunks[k] = chunk.clone();
        if k == self.checkpoints.len() - 1 {
            if ended {
                self.ended_chunk = Some(k);
                self.ended_count = Some(k * CHUNK_SAMPLES + produced);
            } else {
                self.checkpoints.push(Some(next));
            }
        }
        chunk
    }

    fn sample_time(&self, index: usize, chunk: &Chunk) -> f32 {
        let local = index - chunk.start_index;
        let mut t = chunk.time_base;
        for _ in 0..local {
            t += SIMULATION_STEP_MS;
        }
        t as f32
    }

    fn sample_impl(&mut self, index: usize) -> Option<TimedSample> {
        if let Some(ended_count) = self.ended_count
            && index >= ended_count
        {
            return None;
        }
        if index > self.max_index_bound {
            return None;
        }
        let k = index / CHUNK_SAMPLES;
        let chunk = self.materialize_chunk(k)?;
        let local = index.checked_sub(chunk.start_index)?;
        if local >= chunk.sample_count() {
            return None;
        }
        let arr = chunk.sample(local);
        Some(TimedSample {
            time: self.sample_time(index, &chunk),
            position: [arr[0], arr[1]],
            velocity: [arr[2], arr[3]],
            id: chunk.id_at(local),
        })
    }

    fn ensure_end(&mut self) {
        if self.ended_count.is_some() {
            return;
        }
        while self.ended_count.is_none() {
            let p = self.checkpoints.len() - 1;
            let cp = self.checkpoints[p].clone().unwrap();
            let (_, next, ended, produced) = self.simulate_chunk(p, cp, false);
            if ended {
                self.ended_chunk = Some(p);
                self.ended_count = Some(p * CHUNK_SAMPLES + produced);
            } else {
                self.checkpoints.push(Some(next));
            }
        }
    }

    fn interpolate(&mut self, time_ms: f64) -> Option<InterpolatedCursorPosition> {
        super::lazy::interpolate_virtual(self, time_ms)
    }
}

impl VirtualSampler for SmoothedEngine {
    fn sample(&mut self, index: usize) -> Option<TimedSample> {
        self.sample_impl(index)
    }

    fn last(&mut self) -> Option<TimedSample> {
        self.ensure_end();
        let end = self.ended_count?;
        if end == 0 {
            return None;
        }
        self.sample_impl(end - 1)
    }

    fn id_string(&self, id: u32) -> String {
        self.ids.string(id).to_owned()
    }

    fn max_index_bound(&self) -> usize {
        self.max_index_bound
    }
}

#[derive(Clone)]
struct AnchoredSimState {
    sim: SpringMassDamperSimulation,
    context: ClickCursor,
    lead_ms: f64,
    target: XY<f32>,
    target_hint: usize,
    step: usize,
}

#[derive(Clone)]
struct AnchoredCheckpoint {
    state: AnchoredSimState,
    schedule: Arc<super::SpeedSchedule>,
    next_group: usize,
    cid_hint: usize,
}

struct AnchoredPrepared {
    moves: MoveColumns,
    clicks: Vec<CompactClick>,
    presets: CursorSpringPresets,
    moves_are_ordered: bool,
    end_time_ms: f64,
    settle_deadline: f64,
    anchors: Vec<super::InteractionAnchor>,
    groups: Vec<AnchorGroup>,
    waypoints: Vec<f64>,
    base_lead_ms: f64,
    longest_ramp_in_ms: f64,
    start_pos: XY<f32>,
    start_id: String,
}

struct AnchoredEngine {
    prepared: AnchoredPrepared,
    ids: IdTable,
    chunks: Vec<Option<Arc<Chunk>>>,
    checkpoints: Vec<Option<AnchoredCheckpoint>>,
    ended_chunk: Option<usize>,
    ended_count: Option<usize>,
    max_index_bound: usize,
}

fn waypoint_between(waypoints: &[f64], from_ms: f64, to_ms: f64) -> bool {
    let next = waypoints.partition_point(|&time| time <= from_ms);
    waypoints.get(next).is_some_and(|&time| time < to_ms)
}

fn last_waypoint_by(waypoints: &[f64], time_ms: f64) -> Option<f64> {
    let next = waypoints.partition_point(|&time| time <= time_ms);
    next.checked_sub(1).map(|index| waypoints[index])
}

fn advance_anchored(prepared: &AnchoredPrepared, state: &mut AnchoredSimState, scale: f64) {
    state.step += 1;
    let t_ms = state.step as f64 * SIMULATION_STEP_MS;
    let clamped_t = t_ms.min(prepared.end_time_ms);
    state.context.advance_to(&prepared.clicks, t_ms);
    let config = prepared
        .presets
        .config(state.context.profile(&prepared.clicks, t_ms));
    state.lead_ms += (spring_lag_ms(&config) - state.lead_ms) * LEAD_SMOOTHING;
    let speed = (1.0 / scale) as f32;
    state.sim.set_config(SpringMassDamperSimulationConfig {
        tension: config.tension * speed * speed,
        mass: config.mass,
        friction: config.friction * speed,
    });
    let press = state
        .context
        .anticipated_press(&prepared.clicks, t_ms)
        .filter(|&click_time| {
            !waypoint_between(&prepared.waypoints, t_ms - SIMULATION_STEP_MS, click_time)
        });
    let lead_t = (clamped_t + state.lead_ms * scale).min(prepared.end_time_ms);
    let (x, y) = position_at_time_hinted_cols(&prepared.moves, lead_t, &mut state.target_hint);
    let along_path = XY::new(x as f32, y as f32);
    let target = if let Some(click_time) = press {
        let (x, y) = position_at_time_cols(
            &prepared.moves,
            click_time.min(prepared.end_time_ms),
            prepared.moves_are_ordered,
        );
        let aim_from = (click_time - CLICK_LOOKAHEAD_TARGET_MS)
            .max(last_waypoint_by(&prepared.waypoints, t_ms).unwrap_or(f64::NEG_INFINITY));
        let aim = ((t_ms - aim_from) / ANCHOR_PRESS_AIM_BLEND_MS).clamp(0.0, 1.0) as f32;
        XY::new(
            along_path.x + (x as f32 - along_path.x) * aim,
            along_path.y + (y as f32 - along_path.y) * aim,
        )
    } else {
        along_path
    };
    let step_secs = (SIMULATION_STEP_MS / 1000.0) as f32;
    let target_velocity = XY::new(
        (target.x - state.target.x) / step_secs,
        (target.y - state.target.y) / step_secs,
    );
    state.sim.set_target_position(state.target);
    state
        .sim
        .run_toward_moving_target(SIMULATION_STEP_MS as f32, target_velocity);
    state.sim.set_target_position(target);
    state.target = target;
}

fn anchored_group_error(
    prepared: &AnchoredPrepared,
    start: &AnchoredSimState,
    schedule: &super::SpeedSchedule,
    candidate: Option<&super::SpeedBump>,
    group: &AnchorGroup,
    anchors: &[super::InteractionAnchor],
    give_up_above: f64,
) -> f64 {
    let mut state = start.clone();
    let mut previous = state.sim.position;
    let mut worst: f64 = 0.0;
    let mut position_hint = start.target_hint;
    for anchor in &anchors[group.anchors.clone()] {
        while state.step as f64 * SIMULATION_STEP_MS < anchor.time_ms {
            previous = state.sim.position;
            let next_t = (state.step + 1) as f64 * SIMULATION_STEP_MS;
            advance_anchored(prepared, &mut state, schedule.scale_at(next_t, candidate));
        }
        let t1 = state.step as f64 * SIMULATION_STEP_MS;
        let t0 = t1 - SIMULATION_STEP_MS;
        let u = if state.step == 0 {
            1.0
        } else {
            ((anchor.time_ms - t0) / SIMULATION_STEP_MS).clamp(0.0, 1.0) as f32
        };
        let x = f64::from(previous.x + (state.sim.position.x - previous.x) * u);
        let y = f64::from(previous.y + (state.sim.position.y - previous.y) * u);
        let (px, py) =
            position_at_time_hinted_cols(&prepared.moves, anchor.time_ms, &mut position_hint);
        let error =
            ((x - px) * ANCHOR_NOMINAL_DISPLAY.0).hypot((y - py) * ANCHOR_NOMINAL_DISPLAY.1);
        worst = worst.max(error / anchor.tolerance);
        if worst > give_up_above {
            break;
        }
    }
    worst
}

fn choose_anchored_speed(
    prepared: &AnchoredPrepared,
    start: &AnchoredSimState,
    schedule: &super::SpeedSchedule,
    group: &AnchorGroup,
    base_lead_ms: f64,
) -> Option<super::SpeedBump> {
    let error_at = |level: usize, give_up_above: f64| -> f64 {
        let bump = (level > 0)
            .then(|| super::SpeedBump::new(group, ANCHOR_SPEED_LEVELS[level], base_lead_ms));
        anchored_group_error(
            prepared,
            start,
            schedule,
            bump.as_ref(),
            group,
            &prepared.anchors,
            give_up_above,
        )
    };
    let meets =
        |level: usize| error_at(level, ANCHOR_ACCEPTED_ERROR_RATIO) <= ANCHOR_ACCEPTED_ERROR_RATIO;
    if meets(0) {
        return None;
    }
    let mut low = 0usize;
    let mut high = ANCHOR_SPEED_LEVELS.len() - 1;
    let chosen = if !meets(high) {
        if error_at(0, f64::INFINITY) < error_at(high, f64::INFINITY) {
            0
        } else {
            high
        }
    } else {
        while high - low > 1 {
            let mid = (low + high) / 2;
            if meets(mid) {
                high = mid;
            } else {
                low = mid;
            }
        }
        high
    };
    (chosen > 0).then(|| super::SpeedBump::new(group, ANCHOR_SPEED_LEVELS[chosen], base_lead_ms))
}

fn prune_schedule(
    schedule: &Arc<super::SpeedSchedule>,
    future_t: f64,
) -> Arc<super::SpeedSchedule> {
    let inner = &**schedule;
    let first_keep = inner
        .bumps
        .iter()
        .position(|bump| bump.end_ms + inner.longest_ramp_out_ms >= future_t)
        .unwrap_or(inner.bumps.len());
    if first_keep == 0 {
        return Arc::clone(schedule);
    }
    Arc::new(super::SpeedSchedule {
        bumps: inner.bumps[first_keep..].to_vec(),
        longest_ramp_out_ms: inner.longest_ramp_out_ms,
    })
}

impl AnchoredEngine {
    fn new(
        source: Source,
        smoothing_config: SpringMassDamperSimulationConfig,
        click_spring: Option<ClickSpringConfig>,
        hover_changes_ms: &[f64],
    ) -> Self {
        let all = MoveColumns::from_source(&source);
        let filtered = filter_cursor_shake_cols(&all);
        let decimated = decimate_cursor_moves_cols(&filtered);
        let clicks = clicks_from_source(&source);
        let kept = keep_drag_samples_cols(&all, &clicks).unwrap_or(decimated);
        let moves = fill_drag_gaps_cols(kept, &clicks);
        let end_time_ms = moves.t[moves.len() - 1];
        let start_pos = XY::new(moves.x[0] as f32, moves.y[0] as f32);
        let start_id = moves.id_str(0).to_owned();
        let mut anchors = interaction_anchors_cols(&source, moves.t[0], end_time_ms);
        anchors.extend(
            hover_changes_ms
                .iter()
                .filter(|&&time_ms| time_ms >= moves.t[0] && time_ms <= end_time_ms)
                .map(|&time_ms| super::InteractionAnchor {
                    time_ms,
                    tolerance: AnchorKind::Hover.tolerance(),
                    kind: AnchorKind::Hover,
                }),
        );
        anchors.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        let waypoints = anchors
            .iter()
            .filter(|anchor| matches!(anchor.kind, AnchorKind::CursorImage | AnchorKind::Hover))
            .map(|anchor| anchor.time_ms)
            .collect();
        let presets = CursorSpringPresets::new(smoothing_config, click_spring);
        let moves_are_ordered = !clicks.is_empty() && moves.is_sorted_by_time();
        let base_lead_ms = spring_lag_ms(&smoothing_config);
        let longest_ramp_in_ms = base_lead_ms
            * (1.0 - 1.0 / ANCHOR_SPEED_LEVELS[ANCHOR_SPEED_LEVELS.len() - 1])
            / ANCHOR_LEAD_DECAY_PER_MS;
        let groups = group_anchors(&anchors);
        let settle_deadline = end_time_ms + SPRING_SETTLE_TIMEOUT_MS;
        let max_index_bound = ((settle_deadline / SIMULATION_STEP_MS).ceil().max(0.0) as usize) + 4;
        let mut sim = SpringMassDamperSimulation::new(smoothing_config);
        sim.set_position(start_pos);
        sim.set_velocity(XY::new(0.0, 0.0));
        sim.set_target_position(start_pos);
        let state = AnchoredSimState {
            sim,
            context: ClickCursor::default(),
            lead_ms: base_lead_ms,
            target: start_pos,
            target_hint: 0,
            step: 0,
        };
        let prepared = AnchoredPrepared {
            moves,
            clicks,
            presets,
            moves_are_ordered,
            end_time_ms,
            settle_deadline,
            anchors,
            groups,
            waypoints,
            base_lead_ms,
            longest_ramp_in_ms,
            start_pos,
            start_id,
        };
        Self {
            prepared,
            ids: IdTable::new(),
            chunks: Vec::new(),
            checkpoints: vec![Some(AnchoredCheckpoint {
                state,
                schedule: Arc::new(super::SpeedSchedule::default()),
                next_group: 0,
                cid_hint: 0,
            })],
            ended_chunk: None,
            ended_count: None,
            max_index_bound,
        }
    }

    fn simulate_chunk(
        &mut self,
        k: usize,
        cp: AnchoredCheckpoint,
        collect: bool,
    ) -> (Option<Arc<Chunk>>, AnchoredCheckpoint, bool, usize) {
        let start_index = k * CHUNK_SAMPLES;
        let mut state = cp.state;
        let mut schedule = cp.schedule;
        let mut next_group = cp.next_group;
        let mut cid_hint = cp.cid_hint;
        let mut builder = collect.then(|| ChunkBuilder::new(start_index, 0.0));
        let mut produced = 0usize;
        let mut ended = false;
        for local in 0..CHUNK_SAMPLES {
            let event_index = start_index + local;
            if event_index == 0 {
                if let Some(builder) = builder.as_mut() {
                    let id = self.ids.intern(&self.prepared.start_id);
                    builder.push(
                        [
                            self.prepared.start_pos.x,
                            self.prepared.start_pos.y,
                            0.0,
                            0.0,
                        ],
                        id,
                    );
                }
                produced += 1;
                continue;
            }
            while let Some(group) = self.prepared.groups.get(next_group)
                && (state.step + 1) as f64 * SIMULATION_STEP_MS
                    > group.start_ms - self.prepared.longest_ramp_in_ms
            {
                if let Some(bump) = choose_anchored_speed(
                    &self.prepared,
                    &state,
                    &schedule,
                    group,
                    self.prepared.base_lead_ms,
                ) {
                    let schedule_mut = Arc::make_mut(&mut schedule);
                    schedule_mut.push(bump);
                }
                next_group += 1;
            }
            let t_ms = (state.step + 1) as f64 * SIMULATION_STEP_MS;
            if t_ms > self.prepared.settle_deadline {
                ended = true;
                break;
            }
            let scale = schedule.scale_at(t_ms, None);
            advance_anchored(&self.prepared, &mut state, scale);
            let clamped_t = t_ms.min(self.prepared.end_time_ms);
            let _ = position_at_time_hinted_cols(&self.prepared.moves, clamped_t, &mut cid_hint);
            if let Some(builder) = builder.as_mut() {
                let id_str = cursor_id_at_time_cols(&self.prepared.moves, clamped_t, cid_hint);
                let id = self.ids.intern(id_str);
                builder.push(
                    [
                        state.sim.position.x,
                        state.sim.position.y,
                        state.sim.velocity.x,
                        state.sim.velocity.y,
                    ],
                    id,
                );
            }
            produced += 1;
            if t_ms >= self.prepared.end_time_ms
                && next_group >= self.prepared.groups.len()
                && state.sim.is_at_rest()
            {
                ended = true;
                break;
            }
        }
        let next_boundary_index = start_index + CHUNK_SAMPLES;
        let future_t = next_boundary_index as f64 * SIMULATION_STEP_MS;
        let schedule = prune_schedule(&schedule, future_t);
        let next = AnchoredCheckpoint {
            state,
            schedule,
            next_group,
            cid_hint,
        };
        let chunk = builder.map(|builder| Arc::new(builder.finish()));
        (chunk, next, ended, produced)
    }

    fn materialize_chunk(&mut self, k: usize) -> Option<Arc<Chunk>> {
        if let Some(chunk) = self.chunks.get(k).and_then(Option::as_ref) {
            return Some(Arc::clone(chunk));
        }
        if let Some(ended_chunk) = self.ended_chunk
            && k > ended_chunk
        {
            return None;
        }
        while k >= self.checkpoints.len() && self.ended_count.is_none() {
            let p = self.checkpoints.len() - 1;
            let cp = self.checkpoints[p].clone().unwrap();
            let (_, next, ended, produced) = self.simulate_chunk(p, cp, false);
            if ended {
                self.ended_chunk = Some(p);
                self.ended_count = Some(p * CHUNK_SAMPLES + produced);
                break;
            }
            self.checkpoints.push(Some(next));
        }
        if k >= self.checkpoints.len() {
            return None;
        }
        let cp = self.checkpoints[k].clone().unwrap();
        let (chunk, next, ended, produced) = self.simulate_chunk(k, cp, true);
        if self.chunks.len() <= k {
            self.chunks.resize(k + 1, None);
        }
        self.chunks[k] = chunk.clone();
        if k == self.checkpoints.len() - 1 {
            if ended {
                self.ended_chunk = Some(k);
                self.ended_count = Some(k * CHUNK_SAMPLES + produced);
            } else {
                self.checkpoints.push(Some(next));
            }
        }
        chunk
    }

    fn sample_impl(&mut self, index: usize) -> Option<TimedSample> {
        if let Some(ended_count) = self.ended_count
            && index >= ended_count
        {
            return None;
        }
        if index > self.max_index_bound {
            return None;
        }
        let k = index / CHUNK_SAMPLES;
        let chunk = self.materialize_chunk(k)?;
        let local = index.checked_sub(chunk.start_index)?;
        if local >= chunk.sample_count() {
            return None;
        }
        let arr = chunk.sample(local);
        Some(TimedSample {
            time: (index as f64 * SIMULATION_STEP_MS) as f32,
            position: [arr[0], arr[1]],
            velocity: [arr[2], arr[3]],
            id: chunk.id_at(local),
        })
    }

    fn ensure_end(&mut self) {
        if self.ended_count.is_some() {
            return;
        }
        while self.ended_count.is_none() {
            let p = self.checkpoints.len() - 1;
            let cp = self.checkpoints[p].clone().unwrap();
            let (_, next, ended, produced) = self.simulate_chunk(p, cp, false);
            if ended {
                self.ended_chunk = Some(p);
                self.ended_count = Some(p * CHUNK_SAMPLES + produced);
            } else {
                self.checkpoints.push(Some(next));
            }
        }
    }

    fn interpolate(&mut self, time_ms: f64) -> Option<InterpolatedCursorPosition> {
        super::lazy::interpolate_virtual(self, time_ms)
    }
}

impl VirtualSampler for AnchoredEngine {
    fn sample(&mut self, index: usize) -> Option<TimedSample> {
        self.sample_impl(index)
    }

    fn last(&mut self) -> Option<TimedSample> {
        self.ensure_end();
        let end = self.ended_count?;
        if end == 0 {
            return None;
        }
        self.sample_impl(end - 1)
    }

    fn id_string(&self, id: u32) -> String {
        self.ids.string(id).to_owned()
    }

    fn max_index_bound(&self) -> usize {
        self.max_index_bound
    }
}

#[cfg(test)]
fn materialize_sampler(
    sampler: &mut dyn VirtualSampler,
) -> (Vec<super::SmoothedCursorEvent>, Vec<String>) {
    let mut events = Vec::new();
    let mut ids = Vec::new();
    let mut index = 0usize;
    while let Some(sample) = sampler.sample(index) {
        let id = sampler.id_string(sample.id);
        let id_index = ids.len() as u32;
        ids.push(id);
        events.push(super::SmoothedCursorEvent {
            time: sample.time,
            position: XY::new(sample.position[0], sample.position[1]),
            velocity: XY::new(sample.velocity[0], sample.velocity[1]),
            cursor_id: id_index,
        });
        index += 1;
    }
    (events, ids)
}

impl LazyCursor {
    #[cfg(test)]
    pub(super) fn engine_init_count(&self) -> u64 {
        self.engine_inits.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn materialized_chunks(&self) -> usize {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &*state {
            LazyState::Smoothed(engine) => {
                engine.chunks.iter().filter(|chunk| chunk.is_some()).count()
            }
            LazyState::Anchored(engine) => {
                engine.chunks.iter().filter(|chunk| chunk.is_some()).count()
            }
            LazyState::Trailing(engine) => engine.materialized_chunks(),
            _ => 0,
        }
    }

    #[cfg(test)]
    pub(super) fn materialize_all(&self) -> (Vec<super::SmoothedCursorEvent>, Vec<String>) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(*state, LazyState::Uninit) {
            *state = self.init_state();
        }
        match &mut *state {
            LazyState::Smoothed(engine) => materialize_sampler(engine),
            LazyState::Anchored(engine) => materialize_sampler(engine),
            LazyState::Trailing(engine) => materialize_sampler(engine),
            _ => (Vec::new(), Vec::new()),
        }
    }
}

enum LazyState {
    Uninit,
    Raw { source: Source, ordered: bool },
    Visible(Vec<VisibleCursorSpan>),
    Smoothed(SmoothedEngine),
    Anchored(AnchoredEngine),
    Trailing(TrailingEngine),
}

pub(super) struct LazyCursor {
    source: Source,
    smoothing: Option<SpringMassDamperSimulationConfig>,
    click_spring: Option<ClickSpringConfig>,
    anchors: CursorAnchors,
    hover_changes_ms: Arc<[f64]>,
    has_smoothing: bool,
    event_order_cache: OnceLock<CursorEventOrder>,
    state: Mutex<LazyState>,
    #[cfg(test)]
    engine_inits: std::sync::atomic::AtomicU64,
}

impl LazyCursor {
    pub(super) fn new(
        source: Source,
        smoothing: Option<SpringMassDamperSimulationConfig>,
        click_spring: Option<ClickSpringConfig>,
        anchors: CursorAnchors,
        hover_changes_ms: Arc<[f64]>,
    ) -> Self {
        let has_smoothing = smoothing.is_some() && source.move_len() > 0;
        Self {
            source,
            smoothing,
            click_spring,
            anchors,
            hover_changes_ms,
            has_smoothing,
            event_order_cache: OnceLock::new(),
            state: Mutex::new(LazyState::Uninit),
            #[cfg(test)]
            engine_inits: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub(super) fn has_smoothing(&self) -> bool {
        self.has_smoothing
    }

    pub(super) fn source_for(&self, cursor: &CursorEvents) -> Source {
        if let Source::Full(arc) = &self.source
            && std::ptr::eq(arc.as_ref(), cursor)
        {
            return self.source.clone();
        }
        Source::from_ref(cursor)
    }

    pub(super) fn hover_changes_arc(&self) -> Arc<[f64]> {
        Arc::clone(&self.hover_changes_ms)
    }

    pub(super) fn event_order(&self) -> CursorEventOrder {
        *self
            .event_order_cache
            .get_or_init(|| self.source.event_order())
    }

    fn init_state(&self) -> LazyState {
        #[cfg(test)]
        self.engine_inits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let event_order = self.event_order();
        let Some(smoothing) = self.smoothing else {
            return LazyState::Raw {
                source: self.source.clone(),
                ordered: event_order.moves,
            };
        };
        if self.source.move_len() == 0 {
            return LazyState::Raw {
                source: self.source.clone(),
                ordered: event_order.moves,
            };
        }
        let bounded = self.source.bounded();
        if bounded.move_len() == 0 {
            return LazyState::Raw {
                source: self.source.clone(),
                ordered: event_order.moves,
            };
        }
        if event_order.visibility_breaks {
            let spans = self.build_visible_spans_eager(&bounded, smoothing);
            return LazyState::Visible(spans);
        }
        if self.anchors.follow == cap_project::CursorFollow::Trailing {
            LazyState::Trailing(TrailingEngine::new(
                bounded,
                smoothing,
                self.anchors.interaction,
                if self.anchors.hover {
                    &self.hover_changes_ms
                } else {
                    &[]
                },
            ))
        } else if self.anchors.interaction {
            LazyState::Anchored(AnchoredEngine::new(
                bounded,
                smoothing,
                self.click_spring,
                if self.anchors.hover {
                    &self.hover_changes_ms
                } else {
                    &[]
                },
            ))
        } else {
            LazyState::Smoothed(SmoothedEngine::new(bounded, smoothing, self.click_spring))
        }
    }

    fn build_visible_spans_eager(
        &self,
        bounded: &Source,
        smoothing_config: SpringMassDamperSimulationConfig,
    ) -> Vec<VisibleCursorSpan> {
        let cursor: CursorEvents = bounded.to_cursor_events();
        let click_spring = self.click_spring;
        let anchors = self.anchors;
        let hover_changes_ms: &[f64] = &self.hover_changes_ms;
        let prepare = |cursor: &CursorEvents, hover_changes_ms: &[f64]| {
            let filtered_moves = super::filter_cursor_shake(&cursor.moves);
            let prepared_moves = super::decimate_cursor_moves(filtered_moves.as_ref());
            if anchors.follow == cap_project::CursorFollow::Trailing {
                super::trailing::build_trailing_timeline(
                    cursor,
                    &cursor.moves,
                    smoothing_config,
                    anchors.interaction,
                    if anchors.hover { hover_changes_ms } else { &[] },
                )
            } else if anchors.interaction {
                let with_drag_samples = super::keep_drag_samples(&cursor.moves, &cursor.clicks);
                super::build_anchored_timeline(
                    cursor,
                    with_drag_samples
                        .as_deref()
                        .unwrap_or(prepared_moves.as_ref()),
                    smoothing_config,
                    click_spring,
                    if anchors.hover { hover_changes_ms } else { &[] },
                )
            } else {
                super::build_smoothed_timeline(
                    cursor,
                    prepared_moves.as_ref(),
                    smoothing_config,
                    click_spring,
                )
            }
        };
        super::build_visible_spans(&cursor, hover_changes_ms, prepare)
    }

    pub(super) fn interpolate(&self, time_secs: f32) -> Option<InterpolatedCursorPosition> {
        let time_ms = (time_secs * 1000.0) as f64;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(*state, LazyState::Uninit) {
            *state = self.init_state();
        }
        match &mut *state {
            LazyState::Uninit => None,
            LazyState::Raw { source, ordered } => raw_interpolate_source(source, time_ms, *ordered),
            LazyState::Visible(spans) => {
                let after = spans.partition_point(|span| span.start_ms <= time_ms);
                let span = spans.get(after.checked_sub(1)?)?;
                if time_ms >= span.end_ms {
                    return None;
                }
                super::interpolate_timeline(
                    &span.timeline.events,
                    &span.timeline.cursor_ids,
                    time_ms - span.start_ms,
                )
            }
            LazyState::Smoothed(engine) => engine.interpolate(time_ms),
            LazyState::Anchored(engine) => engine.interpolate(time_ms),
            LazyState::Trailing(engine) => engine.interpolate(time_ms),
        }
    }
}
