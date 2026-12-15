//! Trailing follow. The cursor chases the recorded pointer on its spring
//! without sampling ahead, so on a free glide it trails by the spring's own
//! lag and comes to rest softly. Interaction anchors (presses, releases, drag
//! samples, hover and shape changes) are still met: for each group of anchors
//! the planner picks how far ahead in time the spring target runs (its lead)
//! and, only when no lead is enough, how much faster the spring runs around
//! the group. A lead is raised while the pointer rests, where running ahead in
//! time moves nothing, or else ramped in over the last 400 ms, and it decays
//! after the group at a bounded rate so the target never visibly jumps.
//!
//! Everything runs in recording time on 1 ms steps, so playback, seeking and
//! export read one deterministic path.

use cap_project::{CursorEvents, CursorMoveEvent, XY};

use super::lazy::{Chunk, ChunkBuilder, TimedSample, VirtualSampler};
use super::source::{IdTable, Source};

use super::{
    ANCHOR_ACCEPTED_ERROR_RATIO, ANCHOR_GROUP_GAP_MS as GROUP_GAP_MS,
    ANCHOR_LEAD_DECAY_PER_MS as LEAD_DECAY_PER_MS, ANCHOR_SPEED_LEVELS, AnchorKind, CursorIdIndex,
    InteractionAnchor, SIMULATION_STEP_MS, SPRING_SETTLE_TIMEOUT_MS, SmoothedCursorEvent,
    SmoothedTimeline, cursor_id_at_time, interaction_anchors, position_at_time_hinted,
};
use crate::spring_mass_damper::SpringMassDamperSimulationConfig;

/// Positions are planned in points of a 1512 x 982 display (a 14-inch
/// laptop), so the anchor tolerances are about the size they look on the
/// displays most recordings come from.
const DISPLAY_POINTS: (f64, f64) = (1512.0, 982.0);
/// Samples further apart than this mean the pointer stood still in between,
/// so the path holds the earlier sample instead of sliding to the next.
const HOLD_GAP_MS: f64 = 40.0;
/// A group that cannot be met is planned together with the previous one
/// when it starts within this long of it.
const MERGE_GAP_MS: f64 = 400.0;
const MAX_LEAD_MS: f64 = 600.0;
/// How far before a group the target may start running ahead.
const APPROACH_WINDOW_MS: f64 = 1500.0;
/// Without a rest to hide it in, a lead ramps in over at most this long.
const COMPRESSION_WINDOW_MS: f64 = 400.0;
/// While a lead ramps in or out, the target moves through recording time at
/// between 0.65x and 1.4x real time.
const MAX_COMPRESSION_RATE: f64 = 1.4;
const SPEED_BLEND_IN_MS: f64 = 250.0;
const SPEED_BLEND_OUT_MS: f64 = 300.0;
/// The spring's speed-up is re-read this often.
const SPEED_BUCKET_MS: f64 = 4.0;
/// Within this many points of the target, and slower than this many points
/// per second, an axis snaps onto the target.
const SNAP_PT: f64 = 0.01;
const KNOT_EPSILON_MS: f64 = 0.001;
/// The planner only brings the spring within a share of each anchor's
/// tolerance. Over this long either side of a press, release or drag
/// sample, the drawn cursor eases the rest of the way onto the pointer.
const LANDING_EASE_MS: f64 = 150.0;

#[derive(Clone, Copy, Debug)]
struct Sample {
    t: f64,
    x: f64,
    y: f64,
}

struct Path {
    samples: Vec<Sample>,
    /// Spans where the pointer moves, in time order.
    moving: Vec<(f64, f64)>,
}

impl Path {
    fn new(samples: Vec<Sample>) -> Self {
        let moving = Self::moving_of(&samples);
        Self { samples, moving }
    }

    pub(super) fn from_source(source: super::source::Source, width: f64, height: f64) -> Self {
        let mut samples: Vec<Sample> = match &source {
            super::source::Source::Full(cursor) => cursor
                .moves
                .iter()
                .filter(|event| event.time_ms.is_finite())
                .map(|event| Sample {
                    t: event.time_ms,
                    x: event.x * width,
                    y: event.y * height,
                })
                .collect(),
            super::source::Source::Compact(cursor) => (0..cursor.times.len())
                .filter(|&index| cursor.times[index].is_finite())
                .map(|index| Sample {
                    t: cursor.times[index],
                    x: cursor.xs[index] * width,
                    y: cursor.ys[index] * height,
                })
                .collect(),
        };
        if !samples.is_sorted_by(|a, b| a.t.total_cmp(&b.t) != std::cmp::Ordering::Greater) {
            samples.sort_by(|a, b| a.t.total_cmp(&b.t));
        }
        Self::new(samples)
    }

    fn moving_of(samples: &[Sample]) -> Vec<(f64, f64)> {
        let mut moving: Vec<(f64, f64)> = Vec::new();
        for pair in samples.windows(2) {
            append_moving_span(&mut moving, pair[0], pair[1]);
        }
        moving
    }

    fn start_ms(&self) -> f64 {
        self.samples[0].t
    }

    fn last_ms(&self) -> f64 {
        self.samples[self.samples.len() - 1].t
    }

    fn hint_for(&self, t: f64) -> usize {
        if t.is_nan() {
            return 0;
        }
        let count = self.partition_count(t);
        count.saturating_sub(1)
    }

    fn partition_count(&self, t: f64) -> usize {
        let mut low = 0usize;
        let mut high = self.samples.len();
        while low < high {
            let mid = low + (high - low) / 2;
            if self.samples[mid].t <= t {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low
    }

    fn position_at(&self, t: f64) -> (f64, f64) {
        let next = self.partition_count(t);
        if next == 0 {
            let sample = self.samples[0];
            return (sample.x, sample.y);
        }
        let a = self.samples[next - 1];
        if next < self.samples.len() {
            let b = self.samples[next];
            if b.t - a.t <= HOLD_GAP_MS && b.t != a.t {
                let u = (t - a.t) / (b.t - a.t);
                return (a.x + (b.x - a.x) * u, a.y + (b.y - a.y) * u);
            }
        }
        (a.x, a.y)
    }

    #[inline]
    fn position_at_hinted(&self, t: f64, hint: &mut usize) -> (f64, f64) {
        let len = self.samples.len();
        let next = if t.is_nan() {
            0
        } else {
            let mut idx = (*hint).min(len.saturating_sub(1));
            while idx > 0 && self.samples[idx].t > t {
                idx -= 1;
            }
            while idx + 1 < len && self.samples[idx + 1].t <= t {
                idx += 1;
            }
            *hint = idx;
            if self.samples[0].t > t { 0 } else { idx + 1 }
        };
        if next == 0 {
            let sample = self.samples[0];
            return (sample.x, sample.y);
        }
        let a = self.samples[next - 1];
        if next < len {
            let b = self.samples[next];
            if b.t - a.t <= HOLD_GAP_MS && b.t != a.t {
                let u = (t - a.t) / (b.t - a.t);
                return (a.x + (b.x - a.x) * u, a.y + (b.y - a.y) * u);
            }
        }
        (a.x, a.y)
    }

    /// The moving span starting at `t`, or else the last one starting before.
    fn moving_index_by(&self, t: f64) -> Option<usize> {
        let index = self.moving.partition_point(|range| range.0 < t);
        if self.moving.get(index).is_some_and(|range| range.0 == t) {
            Some(index)
        } else {
            index.checked_sub(1)
        }
    }

    fn is_still_between(&self, a: f64, b: f64) -> bool {
        let (a, b) = if b < a { (b, a) } else { (a, b) };
        self.moving_index_by(b)
            .is_none_or(|index| self.moving[index].1 <= a)
    }

    /// The rest that ends where the last moving span starting by `t` begins.
    fn last_rest_ending_by(&self, t: f64) -> Option<(f64, f64)> {
        let index = self.moving_index_by(t)?;
        let start = index
            .checked_sub(1)
            .map_or(f64::NEG_INFINITY, |previous| self.moving[previous].1);
        Some((start, self.moving[index].0))
    }
}

fn append_moving_span(moving: &mut Vec<(f64, f64)>, previous: Sample, current: Sample) {
    if previous.x == current.x && previous.y == current.y {
        return;
    }
    let start = if current.t - previous.t <= HOLD_GAP_MS {
        previous.t
    } else {
        current.t
    };
    match moving.last_mut() {
        Some(last) if last.1 >= start => last.1 = last.1.max(current.t),
        _ => moving.push((start, current.t.max(start + 1e-6))),
    }
}

type Knot = (f64, f64);

/// Planned lead in ms, piecewise linear between knots in time order: the
/// committed knots followed by a candidate's.
#[derive(Clone, Copy)]
struct Lead<'a> {
    committed: &'a [Knot],
    extra: &'a [Knot],
}

impl<'a> Lead<'a> {
    fn new(committed: &'a [Knot], extra: &'a [Knot]) -> Self {
        Self { committed, extra }
    }

    fn knot(&self, index: usize) -> Option<Knot> {
        match index.checked_sub(self.committed.len()) {
            None => Some(self.committed[index]),
            Some(extra) => self.extra.get(extra).copied(),
        }
    }

    fn planned_at(&self, t: f64) -> f64 {
        let next = self.committed.partition_point(|knot| knot.0 <= t)
            + self.extra.partition_point(|knot| knot.0 <= t);
        let Some(a) = next.checked_sub(1).and_then(|index| self.knot(index)) else {
            return 0.0;
        };
        match self.knot(next) {
            Some(b) if b.0 != a.0 => a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0),
            _ => a.1,
        }
    }

    fn at(&self, t: f64) -> f64 {
        self.planned_at(t).max(0.0)
    }
}

/// Knots that let a lead of `lead_ms` held at `from_ms` run out: at once when
/// the pointer is still for that long, so dropping the lead moves nothing,
/// otherwise at the bounded decay rate.
fn lead_decay(path: &Path, from_ms: f64, lead_ms: f64) -> Vec<Knot> {
    if lead_ms <= 0.0 {
        vec![(from_ms, 0.0)]
    } else if path.is_still_between(from_ms, from_ms + lead_ms) {
        vec![(from_ms, lead_ms), (from_ms + KNOT_EPSILON_MS, 0.0)]
    } else {
        vec![
            (from_ms, lead_ms),
            (from_ms + lead_ms / LEAD_DECAY_PER_MS, 0.0),
        ]
    }
}

/// A spring speed-up over one group: eased in on a log scale before it and
/// out after it.
#[derive(Clone, Copy, Debug)]
struct SpeedBump {
    ramp_in_start: f64,
    full_start: f64,
    full_end: f64,
    ramp_out_end: f64,
    log_speed: f64,
}

impl SpeedBump {
    fn new(group: &Group, anchor_ms: f64, speed: f64) -> Self {
        Self {
            ramp_in_start: anchor_ms.max(group.start - SPEED_BLEND_IN_MS),
            full_start: group.start,
            full_end: group.end,
            ramp_out_end: group.end + SPEED_BLEND_OUT_MS,
            log_speed: speed.ln(),
        }
    }

    fn log_speed_at(&self, t: f64) -> f64 {
        if t < self.full_start {
            let ramp = self.full_start - self.ramp_in_start;
            return if ramp <= 0.0 {
                self.log_speed
            } else {
                self.log_speed * (t - self.ramp_in_start) / ramp
            };
        }
        if t <= self.full_end {
            return self.log_speed;
        }
        let ramp = self.ramp_out_end - self.full_end;
        if ramp <= 0.0 {
            0.0
        } else {
            self.log_speed * (self.ramp_out_end - t) / ramp
        }
    }

    fn covers(&self, t: f64) -> bool {
        self.ramp_in_start <= t && t < self.ramp_out_end
    }
}

/// Committed speed-ups plus an optional candidate. The spring runs at the
/// largest speed-up covering a moment, never slower than its own pace.
#[derive(Clone, Copy)]
struct Speed<'a> {
    committed: &'a [SpeedBump],
    candidate: Option<&'a SpeedBump>,
    /// The longest committed speed-up. They are sorted by start, so one that
    /// starts more than this long before a moment has ended by it, and a
    /// lookup stops there instead of scanning every earlier speed-up.
    longest: f64,
}

impl<'a> Speed<'a> {
    fn new(committed: &'a [SpeedBump], candidate: Option<&'a SpeedBump>) -> Self {
        let longest = committed
            .iter()
            .map(|bump| bump.ramp_out_end - bump.ramp_in_start)
            .fold(0.0, f64::max);
        Self {
            committed,
            candidate,
            longest,
        }
    }

    #[cfg(test)]
    fn at(&self, t: f64) -> f64 {
        let covering = self.committed[..self
            .committed
            .partition_point(|bump| bump.ramp_in_start <= t)]
            .iter()
            .rev()
            .take_while(|bump| bump.ramp_in_start >= t - self.longest)
            .chain(self.candidate)
            .filter(|bump| bump.covers(t))
            .map(|bump| bump.log_speed_at(t));
        covering.fold(0.0_f64, f64::max).exp()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct State {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
}

impl State {
    fn resting_at((x, y): (f64, f64)) -> Self {
        Self {
            x,
            y,
            vx: 0.0,
            vy: 0.0,
        }
    }
}

#[derive(Clone, Copy)]
struct LeadCursor<'a> {
    lead: Lead<'a>,
    committed: usize,
    extra: usize,
}

impl<'a> LeadCursor<'a> {
    fn new(lead: Lead<'a>, t: f64) -> Self {
        let committed = lead.committed.partition_point(|knot| knot.0 <= t);
        let extra = lead.extra.partition_point(|knot| knot.0 <= t);
        Self {
            lead,
            committed,
            extra,
        }
    }

    #[inline]
    fn at(&mut self, t: f64) -> f64 {
        let committed_len = self.lead.committed.len();
        while self.committed < committed_len && self.lead.committed[self.committed].0 <= t {
            self.committed += 1;
        }
        while self.committed > 0 && self.lead.committed[self.committed - 1].0 > t {
            self.committed -= 1;
        }
        let extra_len = self.lead.extra.len();
        while self.extra < extra_len && self.lead.extra[self.extra].0 <= t {
            self.extra += 1;
        }
        while self.extra > 0 && self.lead.extra[self.extra - 1].0 > t {
            self.extra -= 1;
        }
        let next = self.committed + self.extra;
        let Some(a) = next.checked_sub(1).and_then(|index| self.lead.knot(index)) else {
            return 0.0;
        };
        let planned = match self.lead.knot(next) {
            Some(b) if b.0 != a.0 => a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0),
            _ => a.1,
        };
        planned.max(0.0)
    }
}

struct SpeedCursor<'a> {
    speed: Speed<'a>,
    committed: usize,
}

impl<'a> SpeedCursor<'a> {
    fn new(speed: Speed<'a>, t: f64) -> Self {
        let committed = speed
            .committed
            .partition_point(|bump| bump.ramp_in_start <= t);
        Self { speed, committed }
    }

    #[inline]
    fn at(&mut self, t: f64) -> f64 {
        let len = self.speed.committed.len();
        while self.committed < len && self.speed.committed[self.committed].ramp_in_start <= t {
            self.committed += 1;
        }
        while self.committed > 0 && self.speed.committed[self.committed - 1].ramp_in_start > t {
            self.committed -= 1;
        }
        let mut covering = self.speed.committed[..self.committed]
            .iter()
            .rev()
            .take_while(|bump| bump.ramp_in_start >= t - self.speed.longest)
            .chain(self.speed.candidate)
            .filter(|bump| bump.covers(t))
            .map(|bump| bump.log_speed_at(t));
        let max_log = match covering.next() {
            Some(first) => covering.fold(first, f64::max),
            None => 0.0,
        };
        max_log.exp()
    }
}

struct Spring<'a> {
    path: &'a Path,
    tension: f64,
    friction: f64,
    mass: f64,
}

impl Spring<'_> {
    fn lag_ms(&self) -> f64 {
        if self.tension <= 0.0 {
            0.0
        } else {
            self.friction / self.tension * 1000.0
        }
    }

    /// Advances from `from` to `to` in 1 ms steps aligned to whole ms, the
    /// target being the path `lead` ms ahead. While an axis still closes on
    /// its target faster than the undamped spring would carry it there, it
    /// is critically damped, so the cursor never overshoots the pointer.
    /// `on_ms` sees the state at every whole ms reached.
    fn run<const EMIT: bool>(
        &self,
        lead: Lead,
        speed: Speed,
        from: f64,
        to: f64,
        mut state: State,
        mut on_ms: impl FnMut(f64, State),
    ) -> State {
        let mut t = from;
        let mut bucket = f64::NAN;
        let (mut tension, mut friction, mut omega, mut critical) = (0.0, 0.0, 0.0, 0.0);
        let mut path_hint = self.path.hint_for(from + lead.at(from));
        let mut lead_at = LeadCursor::new(lead, from);
        let mut speed_at = SpeedCursor::new(speed, from);
        while t < to {
            let next = to.min(t.floor() + 1.0);
            let dt = next - t;
            let (tx, ty) = self
                .path
                .position_at_hinted(next + lead_at.at(next), &mut path_hint);
            if self.mass <= 0.0 || self.tension <= 0.0 {
                state = State::resting_at((tx, ty));
            } else if !(state.x == tx && state.y == ty && state.vx == 0.0 && state.vy == 0.0) {
                if bucket.is_nan() || next >= bucket + SPEED_BUCKET_MS {
                    let step_bucket = (next / SPEED_BUCKET_MS).floor() * SPEED_BUCKET_MS;
                    bucket = step_bucket;
                    let s = speed_at.at(step_bucket);
                    tension = self.tension * s * s;
                    friction = self.friction * s;
                    omega = (tension / self.mass).sqrt();
                    critical = friction.max(2.0 * (self.mass * tension).sqrt());
                }
                let h = dt / 1000.0;
                let (dx, dy) = (tx - state.x, ty - state.y);
                let damping = |v: f64, d: f64| {
                    if v * d > 0.0 && v.abs() > d.abs() * omega {
                        critical
                    } else {
                        friction
                    }
                };
                let (cx, cy) = (damping(state.vx, dx), damping(state.vy, dy));
                state.vx += (dx * tension - state.vx * cx) / self.mass * h;
                state.vy += (dy * tension - state.vy * cy) / self.mass * h;
                state.x += state.vx * h;
                state.y += state.vy * h;
                if state.vx.abs() < SNAP_PT && (state.x - tx).abs() < SNAP_PT {
                    state.x = tx;
                    state.vx = 0.0;
                }
                if state.vy.abs() < SNAP_PT && (state.y - ty).abs() < SNAP_PT {
                    state.y = ty;
                    state.vy = 0.0;
                }
            }
            t = next;
            if EMIT && t == t.floor() {
                on_ms(t, state);
            }
        }
        state
    }
}

#[derive(Clone, Debug)]
struct Group {
    start: f64,
    end: f64,
    /// (time, tolerance in points)
    points: Vec<(f64, f64)>,
}

fn group_points(mut points: Vec<(f64, f64)>) -> Vec<Group> {
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut groups: Vec<Group> = Vec::new();
    for point in points {
        match groups.last_mut() {
            Some(group) if point.0 - group.end <= GROUP_GAP_MS => {
                group.points.push(point);
                group.end = point.0;
            }
            _ => groups.push(Group {
                start: point.0,
                end: point.0,
                points: vec![point],
            }),
        }
    }
    groups
}

#[derive(Clone, Debug)]
struct Choice {
    error_ratio: f64,
    end_state: State,
    knots: Vec<Knot>,
    bump: Option<SpeedBump>,
}

impl Choice {
    fn end_lead_ms(&self) -> f64 {
        self.knots.last().map_or(0.0, |knot| knot.1)
    }
}

struct LeadRaise {
    at_ms: f64,
    jump_to_ms: f64,
}

/// Plans one group against what is already committed before it.
struct GroupPlan<'a> {
    spring: &'a Spring<'a>,
    group: &'a Group,
    anchor_ms: f64,
    anchor_lead_ms: f64,
    anchor_state: State,
    lead: &'a [Knot],
    speed: &'a [SpeedBump],
    window_start: f64,
    committed_states: Option<Vec<State>>,
}

impl<'a> GroupPlan<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        spring: &'a Spring<'a>,
        group: &'a Group,
        anchor_ms: f64,
        anchor_lead_ms: f64,
        anchor_state: State,
        lead: &'a [Knot],
        speed: &'a [SpeedBump],
    ) -> Self {
        Self {
            spring,
            group,
            anchor_ms,
            anchor_lead_ms,
            anchor_state,
            lead,
            speed,
            window_start: anchor_ms
                .max(group.start - APPROACH_WINDOW_MS - MAX_LEAD_MS)
                .floor(),
            committed_states: None,
        }
    }

    fn path(&self) -> &Path {
        self.spring.path
    }

    /// The smallest speed-up whose best lead meets the group, or the best
    /// plan found when none does.
    fn choose(&mut self) -> Choice {
        let levels = ANCHOR_SPEED_LEVELS;
        let mut tried: Vec<(usize, Choice)> = Vec::new();
        let mut lead_for = |plan: &mut Self, level: usize| -> Choice {
            if let Some((_, choice)) = tried.iter().find(|(tried, _)| *tried == level) {
                return choice.clone();
            }
            let choice = plan.choose_lead_for(levels[level]);
            tried.push((level, choice.clone()));
            choice
        };

        let first = lead_for(self, 0);
        if first.error_ratio <= ANCHOR_ACCEPTED_ERROR_RATIO {
            return first;
        }
        let (mut low, mut high) = (0, levels.len() - 1);
        let fastest = lead_for(self, high);
        if fastest.error_ratio > ANCHOR_ACCEPTED_ERROR_RATIO {
            return if fastest.error_ratio < first.error_ratio {
                fastest
            } else {
                first
            };
        }
        while high - low > 1 {
            let mid = (low + high) / 2;
            if lead_for(self, mid).error_ratio <= ANCHOR_ACCEPTED_ERROR_RATIO {
                high = mid;
            } else {
                low = mid;
            }
        }
        lead_for(self, high)
    }

    /// The smallest lead that meets the group at `speed`, trying 0 and then
    /// doublings from an eighth of the sped-up spring's lag up to the
    /// maximum; or the lead closest to meeting it.
    fn choose_lead_for(&mut self, speed: f64) -> Choice {
        let lag = self.spring.lag_ms() / speed;
        let mut leads = vec![0.0];
        let mut lead = lag / 8.0;
        while lead > 0.0 && lead < MAX_LEAD_MS {
            leads.push(lead);
            lead *= 2.0;
        }
        leads.push(MAX_LEAD_MS);
        leads.sort_by(f64::total_cmp);
        leads.dedup();

        let mut results: Vec<Option<Choice>> = Vec::with_capacity(leads.len());
        let mut best: Option<usize> = None;
        for (index, &lead) in leads.iter().enumerate() {
            let best_error = best
                .and_then(|best| results[best].as_ref())
                .map_or(f64::INFINITY, |choice| choice.error_ratio);
            let result = self.try_lead(lead, speed, ANCHOR_ACCEPTED_ERROR_RATIO.max(best_error));
            if let Some(choice) = &result {
                if choice.error_ratio <= ANCHOR_ACCEPTED_ERROR_RATIO {
                    let choice = choice.clone();
                    return if index == 0 {
                        choice
                    } else {
                        self.refine_lead(leads[index - 1], lead, choice, speed)
                    };
                }
                if choice.error_ratio < best_error {
                    best = Some(index);
                }
            }
            results.push(result);
        }

        match best {
            None => self
                .try_lead(0.0, speed, f64::INFINITY)
                .expect("a zero lead always has knots"),
            Some(index) => {
                let found = results[index].clone().expect("best is a tried lead");
                self.minimize_lead(
                    leads[index.saturating_sub(1)],
                    leads[(index + 1).min(leads.len() - 1)],
                    found,
                    speed,
                )
            }
        }
    }

    /// Bisects between a failing and a meeting lead for a smaller one that
    /// still meets the group.
    fn refine_lead(&mut self, mut low: f64, mut high: f64, found: Choice, speed: f64) -> Choice {
        let mut best = found;
        for _ in 0..6 {
            if high - low <= 0.5 {
                break;
            }
            let mid = (low + high) / 2.0;
            match self.try_lead(mid, speed, f64::INFINITY) {
                Some(choice) if choice.error_ratio <= ANCHOR_ACCEPTED_ERROR_RATIO => {
                    best = choice;
                    high = mid;
                }
                _ => low = mid,
            }
        }
        best
    }

    /// Golden-section search for the lead with the smallest error around
    /// the best one tried.
    fn minimize_lead(&mut self, mut low: f64, mut high: f64, found: Choice, speed: f64) -> Choice {
        let ratio = (5.0_f64.sqrt() - 1.0) / 2.0;
        let mut best = found;
        for _ in 0..12 {
            if high - low <= 0.25 {
                break;
            }
            let a = high - (high - low) * ratio;
            let b = low + (high - low) * ratio;
            let at_a = self.try_lead(a, speed, f64::INFINITY);
            let at_b = self.try_lead(b, speed, f64::INFINITY);
            let error_a = at_a.as_ref().map_or(f64::INFINITY, |c| c.error_ratio);
            let error_b = at_b.as_ref().map_or(f64::INFINITY, |c| c.error_ratio);
            if let Some(choice) = at_a
                && error_a < best.error_ratio
            {
                best = choice;
            }
            if let Some(choice) = at_b
                && error_b < best.error_ratio
            {
                best = choice;
            }
            if best.error_ratio <= ANCHOR_ACCEPTED_ERROR_RATIO {
                return best;
            }
            if error_a < error_b {
                high = b;
            } else {
                low = a;
            }
        }
        best
    }

    /// Worst anchor error in the group, as a share of each anchor's
    /// tolerance, with a lead of `lead_ms` at `speed`. Stops once past
    /// `give_up_above`.
    fn try_lead(&mut self, lead_ms: f64, speed: f64, give_up_above: f64) -> Option<Choice> {
        let (knots, changes_from) = self.lead_knots(lead_ms)?;
        let bump = (speed > 1.0).then(|| SpeedBump::new(self.group, self.anchor_ms, speed));
        let start = changes_from
            .min(bump.map_or(f64::INFINITY, |bump| bump.ramp_in_start))
            .min(self.group.start);
        let mut from = self.window_start.max(start.floor());
        let mut state = self.committed_state_at(from);
        let lead = Lead::new(self.lead, &knots);
        let speed_schedule = Speed::new(self.speed, bump.as_ref());
        let mut worst: f64 = 0.0;
        for &(time, tolerance) in &self.group.points {
            state = self
                .spring
                .run::<false>(lead, speed_schedule, from, time, state, |_, _| {});
            from = time;
            let (px, py) = self.path().position_at(time);
            let error = (state.x - px).hypot(state.y - py);
            worst = worst.max(error / tolerance);
            if worst > give_up_above {
                break;
            }
        }
        Some(Choice {
            error_ratio: worst,
            end_state: state,
            knots,
            bump,
        })
    }

    /// The committed motion, with the previous group's lead running out, at
    /// whole ms from the window start to the group start.
    fn committed_state_at(&mut self, t: f64) -> State {
        if self.committed_states.is_none() {
            let decay = lead_decay(self.path(), self.anchor_ms, self.anchor_lead_ms);
            let lead = Lead::new(self.lead, &decay);
            let speed = Speed::new(self.speed, None);
            let first = self.spring.run::<false>(
                lead,
                speed,
                self.anchor_ms,
                self.window_start,
                self.anchor_state,
                |_, _| {},
            );
            let count = (self.group.start.ceil() - self.window_start + 1.0).max(1.0) as usize;
            let mut states = Vec::with_capacity(count);
            states.push(first);
            if count > 1 {
                let end = self.window_start + (count - 1) as f64;
                let mut index = 1usize;
                self.spring
                    .run::<true>(lead, speed, self.window_start, end, first, |_, state| {
                        if index < count {
                            states.push(state);
                        }
                        index += 1;
                    });
            }
            self.committed_states = Some(states);
        }
        let states = self.committed_states.as_ref().unwrap();
        let index = (t - self.window_start).max(0.0) as usize;
        states[index.min(states.len() - 1)]
    }

    /// Lead knots for a lead of `lead_ms` held over the group, and the time
    /// they start to differ from the committed plan.
    fn lead_knots(&self, lead_ms: f64) -> Option<(Vec<Knot>, f64)> {
        let decay = lead_decay(self.path(), self.anchor_ms, self.anchor_lead_ms);
        let planned = |t: f64| Lead::new(&[], &decay).planned_at(t);
        if lead_ms <= 0.0 {
            let mut knots: Vec<Knot> = decay
                .iter()
                .copied()
                .filter(|knot| knot.0 < self.group.end)
                .collect();
            knots.push((self.group.end, planned(self.group.end)));
            return Some((knots, self.group.start));
        }
        let raise = self.find_lead_raise(lead_ms, planned)?;
        let mut knots: Vec<Knot> = decay
            .iter()
            .copied()
            .filter(|knot| knot.0 < raise.at_ms)
            .collect();
        knots.extend([
            (raise.at_ms, planned(raise.at_ms)),
            (raise.at_ms + KNOT_EPSILON_MS, raise.jump_to_ms),
            (self.group.start, lead_ms),
            (self.group.end, lead_ms),
        ]);
        Some((knots, raise.at_ms))
    }

    /// Where the lead rises to `lead_ms`: preferably inside a rest, jumping
    /// to as much of it as the rest hides, otherwise ramping in over the
    /// last 400 ms before the group. Either way the target then moves at a
    /// bounded rate until the group starts.
    fn find_lead_raise(&self, lead_ms: f64, planned: impl Fn(f64) -> f64) -> Option<LeadRaise> {
        let start = self.group.start;
        let earliest = self.anchor_ms.max(start - APPROACH_WINDOW_MS);
        let paced = |at: f64, jump: f64| {
            let rate = (start + lead_ms - (at + jump)) / (start - at);
            (1.0 - LEAD_DECAY_PER_MS..=MAX_COMPRESSION_RATE).contains(&rate)
        };

        let mut rest = self.path().last_rest_ending_by(start + lead_ms);
        while let Some((rest_start, rest_end)) = rest
            && rest_end > earliest
        {
            let at = (start - 1.0).min(earliest.max(rest_end - lead_ms));
            let current = planned(at);
            let jump = lead_ms.min(rest_end - at);
            if at >= self.anchor_ms
                && at + jump.min(current) >= rest_start
                && at + jump.max(current) <= rest_end
                && paced(at, jump)
            {
                return Some(LeadRaise {
                    at_ms: at,
                    jump_to_ms: jump,
                });
            }
            rest = self.path().last_rest_ending_by(rest_start);
        }

        let at = self.anchor_ms.max(start - COMPRESSION_WINDOW_MS);
        if at >= start {
            return None;
        }
        let current = planned(at);
        paced(at, current).then_some(LeadRaise {
            at_ms: at,
            jump_to_ms: current,
        })
    }
}

/// `build_smoothed_timeline` for the trailing follow.
pub(super) fn build_trailing_timeline(
    cursor: &CursorEvents,
    moves: &[CursorMoveEvent],
    smoothing_config: SpringMassDamperSimulationConfig,
    interaction: bool,
    hover_changes_ms: &[f64],
) -> SmoothedTimeline {
    if moves.is_empty() {
        return SmoothedTimeline {
            events: vec![],
            cursor_ids: Vec::new(),
        };
    }

    let (width, height) = DISPLAY_POINTS;
    let mut samples: Vec<Sample> = moves
        .iter()
        .filter(|event| event.time_ms.is_finite())
        .map(|event| Sample {
            t: event.time_ms,
            x: event.x * width,
            y: event.y * height,
        })
        .collect();
    if samples.is_empty() {
        return SmoothedTimeline {
            events: vec![],
            cursor_ids: Vec::new(),
        };
    }
    samples.sort_by(|a, b| a.t.total_cmp(&b.t));
    // Presses after the last move still count: the pointer rests there.
    let end_time_ms = cursor
        .clicks
        .iter()
        .map(|click| click.time_ms)
        .filter(|time| time.is_finite())
        .fold(samples.last().unwrap().t, f64::max);
    let path = Path::new(samples);

    let mut points: Vec<(f64, f64)> = Vec::new();
    let mut landings: Vec<Landing> = Vec::new();
    if interaction {
        let anchors = interaction_anchors(cursor, path.start_ms(), end_time_ms);
        points.extend(
            anchors
                .iter()
                .map(|anchor| (anchor.time_ms, anchor.tolerance)),
        );
        landings = landings_of(&anchors);
        points.extend(
            hover_changes_ms
                .iter()
                .filter(|&&time| time >= path.start_ms() && time <= end_time_ms)
                .map(|&time| (time, AnchorKind::Hover.tolerance())),
        );
    }

    let spring = Spring {
        path: &path,
        tension: f64::from(smoothing_config.tension),
        friction: f64::from(smoothing_config.friction),
        mass: f64::from(smoothing_config.mass),
    };
    let origin = path.start_ms().floor().min(0.0);
    let (lead, speed) = plan(&spring, group_points(points), origin);

    let lead_view = Lead::new(&lead, &[]);
    let speed_view = Speed::new(&speed, None);
    let initial = State::resting_at(path.position_at(origin + lead_view.at(origin)));

    let settle_deadline = end_time_ms + SPRING_SETTLE_TIMEOUT_MS;
    let settle_after = landings.last().map_or(end_time_ms, |last| {
        end_time_ms.max(last.time + LANDING_EASE_MS)
    });
    let capacity = ((settle_deadline / SIMULATION_STEP_MS).ceil().max(0.0) as usize) + 2;
    let mut events = Vec::with_capacity(capacity);
    let mut cursor_ids = CursorIdIndex::new();
    let mut cid_hint = 0;
    let mut push = |time: f64, state: State, events: &mut Vec<SmoothedCursorEvent>| {
        let clamped = time.min(end_time_ms);
        let _ = position_at_time_hinted(moves, clamped, &mut cid_hint);
        events.push(SmoothedCursorEvent {
            time: time as f32,
            position: XY::new((state.x / width) as f32, (state.y / height) as f32),
            velocity: XY::new((state.vx / width) as f32, (state.vy / height) as f32),
            cursor_id: cursor_ids.intern(cursor_id_at_time(moves, clamped, cid_hint)),
        });
    };

    // Whole-ms states, read at the 60 Hz step times by interpolation.
    let mut previous = (origin, initial);
    let mut next_step = 0usize;
    let mut state = initial;
    let mut t = origin;
    let chunk_ms = 250.0;
    while t < settle_deadline {
        let to = (t + chunk_ms).min(settle_deadline);
        let mut settled_at = None;
        state = spring.run::<true>(lead_view, speed_view, t, to, state, |time, current| {
            let step_time = |step: usize| step as f64 * SIMULATION_STEP_MS;
            while step_time(next_step) <= time {
                let at = step_time(next_step);
                let (t0, s0) = previous;
                let u = if time > t0 {
                    (at - t0) / (time - t0)
                } else {
                    1.0
                };
                let u = u.clamp(0.0, 1.0);
                let blended = State {
                    x: s0.x + (current.x - s0.x) * u,
                    y: s0.y + (current.y - s0.y) * u,
                    vx: s0.vx + (current.vx - s0.vx) * u,
                    vy: s0.vy + (current.vy - s0.vy) * u,
                };
                push(at, blended, &mut events);
                next_step += 1;
            }
            previous = (time, current);
            if settled_at.is_none()
                && time >= settle_after
                && current.vx == 0.0
                && current.vy == 0.0
            {
                let target = path.position_at(time + lead_view.at(time));
                if current.x == target.0 && current.y == target.1 {
                    settled_at = Some(time);
                }
            }
        });
        t = to;
        if settled_at.is_some() {
            break;
        }
    }
    if events.is_empty() {
        push(0.0, state, &mut events);
    }
    ease_onto_landings(&mut events, &path, &landings);

    SmoothedTimeline {
        events,
        cursor_ids: cursor_ids.ids,
    }
}

/// A moment the drawn cursor eases onto the pointer.
#[derive(Clone, Copy, Debug)]
struct Landing {
    time: f64,
    /// What the planner left is taken away in full up to this many points.
    /// A larger remainder means the pointer moved faster than the spring can
    /// follow, and meeting it would copy the pointer's jolts, so the cursor
    /// is moved by `full_pt^2 / remainder` instead: less the further off.
    full_pt: f64,
}

/// Presses and releases, met in full within their tolerance. Drag samples
/// only up to half the error the planner accepts, and none within two
/// output steps of a press or release: closer than that, the offset could
/// only meet both by turning sharply between two frames.
fn landings_of(anchors: &[InteractionAnchor]) -> Vec<Landing> {
    let clicks: Vec<f64> = anchors
        .iter()
        .filter(|anchor| anchor.kind == AnchorKind::Click)
        .map(|anchor| anchor.time_ms)
        .collect();
    let near_click = |time: f64| {
        let next = clicks.partition_point(|&click| click < time);
        let within = |click: f64| (click - time).abs() < 2.0 * SIMULATION_STEP_MS;
        clicks.get(next).is_some_and(|&click| within(click))
            || next
                .checked_sub(1)
                .is_some_and(|previous| within(clicks[previous]))
    };
    let mut landings: Vec<Landing> = Vec::new();
    for anchor in anchors.iter().filter(|anchor| anchor.time_ms >= 0.0) {
        let full_pt = match anchor.kind {
            AnchorKind::Click => anchor.tolerance,
            AnchorKind::Drag if !near_click(anchor.time_ms) => {
                anchor.tolerance * ANCHOR_ACCEPTED_ERROR_RATIO / 2.0
            }
            _ => continue,
        };
        if landings
            .last()
            .is_some_and(|last| anchor.time_ms - last.time < 1.0)
        {
            continue;
        }
        landings.push(Landing {
            time: anchor.time_ms,
            full_pt,
        });
    }
    landings
}

/// Where playback draws the cursor at `time_ms`, in points.
fn drawn_at(events: &[SmoothedCursorEvent], time_ms: f64) -> (f64, f64) {
    let query = time_ms as f32;
    let next = events.partition_point(|event| event.time <= query);
    let a = &events[next.saturating_sub(1)];
    let b = events.get(next).unwrap_or(a);
    let span = b.time - a.time;
    let u = if span > 0.0 {
        ((query - a.time) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (
        f64::from(a.position.x + (b.position.x - a.position.x) * u) * DISPLAY_POINTS.0,
        f64::from(a.position.y + (b.position.y - a.position.y) * u) * DISPLAY_POINTS.1,
    )
}

#[derive(Clone, Copy)]
struct LandingKnot {
    time: f64,
    /// Points, and points per ms.
    offset: (f64, f64),
    slope: (f64, f64),
    /// Where the offset has run out, either side of a run of landings.
    rest: bool,
}

/// Takes away what the planner left between the cursor and the pointer at
/// each landing with an offset that passes through it and runs out over
/// `LANDING_EASE_MS` either side. Landings closer than twice that are
/// joined directly. The offset is a monotone cubic, so it is C1 and never
/// overshoots the values it joins.
fn ease_onto_landings(events: &mut [SmoothedCursorEvent], path: &Path, landings: &[Landing]) {
    let Some(last) = events.last() else {
        return;
    };
    let last_ms = f64::from(last.time);
    let landings = &landings[..landings.partition_point(|landing| landing.time <= last_ms)];
    if landings.is_empty() {
        return;
    }
    let rest = |time: f64| LandingKnot {
        time,
        offset: (0.0, 0.0),
        slope: (0.0, 0.0),
        rest: true,
    };
    let mut knots: Vec<LandingKnot> = Vec::with_capacity(landings.len() + 2);
    for landing in landings {
        let time = landing.time;
        let (px, py) = path.position_at(time);
        let (cx, cy) = drawn_at(events, time);
        let (dx, dy) = (px - cx, py - cy);
        match knots.last() {
            Some(previous) if time - previous.time <= 2.0 * LANDING_EASE_MS => {}
            Some(previous) => {
                let previous = previous.time;
                knots.push(rest(previous + LANDING_EASE_MS));
                knots.push(rest(time - LANDING_EASE_MS));
            }
            None => knots.push(rest(time - LANDING_EASE_MS)),
        }
        let share = (landing.full_pt / dx.hypot(dy)).powi(2).min(1.0);
        knots.push(LandingKnot {
            time,
            offset: (dx * share, dy * share),
            slope: (0.0, 0.0),
            rest: false,
        });
    }
    let end = knots.last().unwrap().time + LANDING_EASE_MS;
    knots.push(rest(end));
    for index in 1..knots.len() - 1 {
        if knots[index].rest {
            continue;
        }
        let (before, at, after) = (knots[index - 1], knots[index], knots[index + 1]);
        let (h0, h1) = (at.time - before.time, after.time - at.time);
        let slope = |p0: f64, p1: f64, p2: f64| {
            let (d0, d1) = ((p1 - p0) / h0, (p2 - p1) / h1);
            if d0 * d1 <= 0.0 {
                return 0.0;
            }
            let (w0, w1) = (2.0 * h1 + h0, h1 + 2.0 * h0);
            (w0 + w1) / (w0 / d0 + w1 / d1)
        };
        knots[index].slope = (
            slope(before.offset.0, at.offset.0, after.offset.0),
            slope(before.offset.1, at.offset.1, after.offset.1),
        );
    }

    let (width, height) = DISPLAY_POINTS;
    let mut segment = 0;
    for event in events.iter_mut() {
        let time = f64::from(event.time);
        if time <= knots[0].time {
            continue;
        }
        if time >= end {
            break;
        }
        while knots[segment + 1].time <= time {
            segment += 1;
        }
        let (a, b) = (knots[segment], knots[segment + 1]);
        let h = b.time - a.time;
        let s = (time - a.time) / h;
        let (s2, s3) = (s * s, s * s * s);
        let (h00, h10, h01, h11) = (
            2.0 * s3 - 3.0 * s2 + 1.0,
            s3 - 2.0 * s2 + s,
            3.0 * s2 - 2.0 * s3,
            s3 - s2,
        );
        let (d00, d10, d11) = (
            6.0 * s2 - 6.0 * s,
            3.0 * s2 - 4.0 * s + 1.0,
            3.0 * s2 - 2.0 * s,
        );
        let hermite = |p0: f64, m0: f64, p1: f64, m1: f64| {
            (
                h00 * p0 + h10 * h * m0 + h01 * p1 + h11 * h * m1,
                d00 * (p0 - p1) / h + d10 * m0 + d11 * m1,
            )
        };
        let (ox, vx) = hermite(a.offset.0, a.slope.0, b.offset.0, b.slope.0);
        let (oy, vy) = hermite(a.offset.1, a.slope.1, b.offset.1, b.slope.1);
        event.position.x += (ox / width) as f32;
        event.position.y += (oy / height) as f32;
        event.velocity.x += (vx * 1000.0 / width) as f32;
        event.velocity.y += (vy * 1000.0 / height) as f32;
    }
}

/// One forward pass over the groups. A group that cannot be met and starts
/// soon after the previous one is planned together with it instead.
fn plan(spring: &Spring, mut groups: Vec<Group>, origin: f64) -> (Vec<Knot>, Vec<SpeedBump>) {
    struct Committed {
        group: Group,
        choice: Choice,
        lead_before: usize,
        /// Where this group's speed-up went, so dropping the group (the last
        /// one committed) takes exactly that out again.
        speed_inserted: Option<usize>,
    }

    let path = spring.path;
    let mut lead: Vec<Knot> = Vec::new();
    let mut speed: Vec<SpeedBump> = Vec::new();
    let mut committed: Vec<Committed> = Vec::new();
    let mut index = 0;
    while index < groups.len() {
        let group = groups[index].clone();
        let previous = committed.last();
        let anchor_ms = previous.map_or(origin, |previous| previous.group.end);
        let anchor_lead_ms = previous.map_or(0.0, |previous| previous.choice.end_lead_ms());
        let anchor_state = previous.map_or_else(
            || State::resting_at(path.position_at(origin)),
            |previous| previous.choice.end_state,
        );
        let choice = GroupPlan::new(
            spring,
            &group,
            anchor_ms,
            anchor_lead_ms,
            anchor_state,
            &lead,
            &speed,
        )
        .choose();

        if choice.error_ratio > 1.0
            && let Some(previous) = committed.last()
            && group.start - previous.group.end <= MERGE_GAP_MS
        {
            let previous = committed.pop().unwrap();
            lead.truncate(previous.lead_before);
            if let Some(at) = previous.speed_inserted {
                speed.remove(at);
            }
            let mut points = previous.group.points;
            points.extend(group.points);
            groups[index] = Group {
                start: previous.group.start,
                end: group.end,
                points,
            };
            continue;
        }

        let lead_before = lead.len();
        lead.extend(choice.knots.iter().copied());
        let speed_inserted = choice.bump.map(|bump| {
            let at = speed.partition_point(|existing| existing.ramp_in_start <= bump.ramp_in_start);
            speed.insert(at, bump);
            at
        });
        committed.push(Committed {
            group,
            choice,
            lead_before,
            speed_inserted,
        });
        index += 1;
    }

    let (end_ms, end_lead_ms) = committed.last().map_or((origin, 0.0), |last| {
        (last.group.end, last.choice.end_lead_ms())
    });
    lead.extend(lead_decay(path, end_ms, end_lead_ms));
    (lead, speed)
}

const TRAILING_CHUNK_MS: i64 = 250;
const PLAN_LOOKAHEAD_MS: f64 = 2000.0;

struct LazyCommitted {
    group: Group,
    choice: Choice,
    lead_before: usize,
    speed_inserted: Option<usize>,
}

struct LazyPlan {
    groups: Vec<Group>,
    index: usize,
    lead: Vec<Knot>,
    speed: Vec<SpeedBump>,
    last: Option<LazyCommitted>,
}

struct TrailingPrepared {
    source: Source,
    path: Path,
    end_time_ms: f64,
    origin: f64,
    origin_ms: i64,
    settle_deadline: f64,
    settle_after: f64,
    tension: f64,
    friction: f64,
    mass: f64,
    landings: Vec<Landing>,
}

#[derive(Clone, Copy)]
struct TrailingCheckpoint {
    t: f64,
    state: State,
    previous: (f64, State),
    next_step: usize,
    cid_hint: usize,
}

pub(super) struct TrailingEngine {
    prepared: TrailingPrepared,
    plan: LazyPlan,
    ids: IdTable,
    chunks: Vec<Option<std::sync::Arc<Chunk>>>,
    checkpoints: Vec<Option<TrailingCheckpoint>>,
    ended_chunk: Option<usize>,
    ended_count: Option<usize>,
    max_index_bound: usize,
}

fn is_primary(cursor_num: u8) -> bool {
    cursor_num <= 1
}

fn interaction_anchors_source(
    source: &Source,
    start_ms: f64,
    end_ms: f64,
) -> Vec<super::InteractionAnchor> {
    let mut anchors = Vec::new();
    let mut push = |time_ms: f64, kind: super::AnchorKind| {
        if time_ms.is_finite() && time_ms >= start_ms && time_ms <= end_ms {
            anchors.push(super::InteractionAnchor {
                time_ms,
                tolerance: kind.tolerance(),
                kind,
            });
        }
    };
    for click_index in 0..source.click_len() {
        let click = source.click_at(click_index);
        push(click.time_ms, super::AnchorKind::Click);
    }
    let mut drags = Vec::new();
    let mut sorted_clicks: Vec<(f64, bool)> = (0..source.click_len())
        .filter_map(|index| {
            let click = source.click_at(index);
            is_primary(click.cursor_num).then_some((click.time_ms, click.down))
        })
        .collect();
    sorted_clicks.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut drag_start = None;
    for (time_ms, down) in sorted_clicks {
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

    let mut drag_index = 0usize;
    let mut previous_id: Option<usize> = None;
    let move_len = source.move_len();
    for index in 0..move_len {
        let event_time = source.move_time(index);
        if let Some(previous) = previous_id
            && source.move_cursor_id(previous) != source.move_cursor_id(index)
        {
            push(event_time, super::AnchorKind::CursorImage);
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
            push(event_time, super::AnchorKind::Drag);
        }
    }
    anchors.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
    anchors
}

fn plan_tail_decay(path: &Path, plan: &LazyPlan) -> Vec<Knot> {
    match &plan.last {
        Some(last) => lead_decay(path, last.group.end, last.choice.end_lead_ms()),
        None => Vec::new(),
    }
}

fn ensure_plan_through(prepared: &TrailingPrepared, plan: &mut LazyPlan, time_ms: f64) {
    while let Some(group_start) = plan.groups.get(plan.index).map(|group| group.start) {
        let merge_candidate = plan
            .last
            .as_ref()
            .is_some_and(|last| group_start <= last.group.end + MERGE_GAP_MS);
        if group_start > time_ms + PLAN_LOOKAHEAD_MS && !merge_candidate {
            break;
        }
        let group = plan.groups[plan.index].clone();
        let spring = Spring {
            path: &prepared.path,
            tension: prepared.tension,
            friction: prepared.friction,
            mass: prepared.mass,
        };
        let anchor_ms = plan
            .last
            .as_ref()
            .map_or(prepared.origin, |last| last.group.end);
        let anchor_lead_ms = plan
            .last
            .as_ref()
            .map_or(0.0, |last| last.choice.end_lead_ms());
        let anchor_state = plan.last.as_ref().map_or_else(
            || State::resting_at(prepared.path.position_at(prepared.origin)),
            |last| last.choice.end_state,
        );
        let choice = GroupPlan::new(
            &spring,
            &group,
            anchor_ms,
            anchor_lead_ms,
            anchor_state,
            &plan.lead,
            &plan.speed,
        )
        .choose();
        if choice.error_ratio > 1.0
            && let Some(previous) = plan.last.as_ref()
            && group.start - previous.group.end <= MERGE_GAP_MS
        {
            let previous = plan.last.take().unwrap();
            plan.lead.truncate(previous.lead_before);
            if let Some(at) = previous.speed_inserted {
                plan.speed.remove(at);
            }
            let mut points = previous.group.points;
            points.extend(group.points);
            plan.groups[plan.index] = Group {
                start: previous.group.start,
                end: group.end,
                points,
            };
            continue;
        }
        let lead_before = plan.lead.len();
        plan.lead.extend(choice.knots.iter().copied());
        let speed_inserted = choice.bump.map(|bump| {
            let at = plan
                .speed
                .partition_point(|existing| existing.ramp_in_start <= bump.ramp_in_start);
            plan.speed.insert(at, bump);
            at
        });
        plan.last = Some(LazyCommitted {
            group,
            choice,
            lead_before,
            speed_inserted,
        });
        plan.index += 1;
    }
}

fn step_time(step: usize) -> f64 {
    step as f64 * SIMULATION_STEP_MS
}

fn update_cursor_hint(source: &Source, time_ms: f64, hint: &mut usize) {
    let len = source.move_len();
    while *hint > 0 && source.move_time(*hint) > time_ms {
        *hint -= 1;
    }
    while *hint + 1 < len && source.move_time(*hint + 1) <= time_ms {
        *hint += 1;
    }
}

fn run_trailing_chunk(
    prepared: &TrailingPrepared,
    plan: &LazyPlan,
    tail: &[Knot],
    cp: TrailingCheckpoint,
    collect: bool,
    ids: &mut IdTable,
) -> (Option<std::sync::Arc<Chunk>>, TrailingCheckpoint, bool) {
    let lead = Lead::new(&plan.lead, tail);
    let speed = Speed::new(&plan.speed, None);
    let spring = Spring {
        path: &prepared.path,
        tension: prepared.tension,
        friction: prepared.friction,
        mass: prepared.mass,
    };
    let path = &prepared.path;
    let source = &prepared.source;
    let end_time_ms = prepared.end_time_ms;
    let to = (cp.t + TRAILING_CHUNK_MS as f64).min(prepared.settle_deadline);
    let mut builder = collect.then(|| ChunkBuilder::new(cp.next_step, 0.0));
    let mut next_step = cp.next_step;
    let mut cid_hint = cp.cid_hint;
    let mut previous = cp.previous;
    let mut settled = false;
    let (width, height) = (DISPLAY_POINTS.0, DISPLAY_POINTS.1);
    let state = spring.run::<true>(lead, speed, cp.t, to, cp.state, |time, current| {
        while step_time(next_step) <= time {
            let at = step_time(next_step);
            let (t0, s0) = previous;
            let u = if time > t0 {
                (at - t0) / (time - t0)
            } else {
                1.0
            };
            let u = u.clamp(0.0, 1.0);
            let blended = State {
                x: s0.x + (current.x - s0.x) * u,
                y: s0.y + (current.y - s0.y) * u,
                vx: s0.vx + (current.vx - s0.vx) * u,
                vy: s0.vy + (current.vy - s0.vy) * u,
            };
            let clamped = at.min(end_time_ms);
            update_cursor_hint(source, clamped, &mut cid_hint);
            if let Some(builder) = builder.as_mut() {
                let id = ids.intern(source.move_cursor_id(cid_hint));
                builder.push(
                    [
                        (blended.x / width) as f32,
                        (blended.y / height) as f32,
                        (blended.vx / width) as f32,
                        (blended.vy / height) as f32,
                    ],
                    id,
                );
            }
            next_step += 1;
        }
        previous = (time, current);
        if !settled && time >= prepared.settle_after && current.vx == 0.0 && current.vy == 0.0 {
            let target = path.position_at(time + lead.at(time));
            if current.x == target.0 && current.y == target.1 {
                settled = true;
            }
        }
    });
    let ended = settled || to >= prepared.settle_deadline;
    let next = TrailingCheckpoint {
        t: to,
        state,
        previous,
        next_step,
        cid_hint,
    };
    (
        builder.map(|builder| std::sync::Arc::new(builder.finish())),
        next,
        ended,
    )
}

impl TrailingEngine {
    pub(super) fn new(
        source: Source,
        smoothing_config: SpringMassDamperSimulationConfig,
        interaction: bool,
        hover_changes_ms: &[f64],
    ) -> Self {
        let path = Path::from_source(source.clone(), DISPLAY_POINTS.0, DISPLAY_POINTS.1);
        let end_time_ms = (0..source.click_len())
            .map(|index| source.click_time(index))
            .filter(|time| time.is_finite())
            .fold(path.last_ms(), f64::max);
        let mut points: Vec<(f64, f64)> = Vec::new();
        let mut landings: Vec<Landing> = Vec::new();
        if interaction {
            let anchors = interaction_anchors_source(&source, path.start_ms(), end_time_ms);
            points.extend(
                anchors
                    .iter()
                    .map(|anchor| (anchor.time_ms, anchor.tolerance)),
            );
            landings = landings_of(&anchors);
            points.extend(
                hover_changes_ms
                    .iter()
                    .filter(|&&time| time >= path.start_ms() && time <= end_time_ms)
                    .map(|&time| (time, AnchorKind::Hover.tolerance())),
            );
        }
        let origin = path.start_ms().floor().min(0.0);
        let origin_ms = origin as i64;
        let settle_deadline = end_time_ms + SPRING_SETTLE_TIMEOUT_MS;
        let settle_after = landings.last().map_or(end_time_ms, |last| {
            end_time_ms.max(last.time + LANDING_EASE_MS)
        });
        let tension = f64::from(smoothing_config.tension);
        let friction = f64::from(smoothing_config.friction);
        let mass = f64::from(smoothing_config.mass);
        let max_index_bound = ((settle_deadline / SIMULATION_STEP_MS).ceil().max(0.0) as usize) + 4;
        let prepared = TrailingPrepared {
            source,
            path,
            end_time_ms,
            origin,
            origin_ms,
            settle_deadline,
            settle_after,
            tension,
            friction,
            mass,
            landings,
        };
        let mut plan = LazyPlan {
            groups: group_points(points),
            index: 0,
            lead: Vec::new(),
            speed: Vec::new(),
            last: None,
        };
        ensure_plan_through(&prepared, &mut plan, prepared.origin);
        let tail = plan_tail_decay(&prepared.path, &plan);
        let lead_view = Lead::new(&plan.lead, &tail);
        let initial = State::resting_at(
            prepared
                .path
                .position_at(prepared.origin + lead_view.at(prepared.origin)),
        );
        Self {
            prepared,
            plan,
            ids: IdTable::new(),
            chunks: Vec::new(),
            checkpoints: vec![Some(TrailingCheckpoint {
                t: origin,
                state: initial,
                previous: (origin, initial),
                next_step: 0,
                cid_hint: 0,
            })],
            ended_chunk: None,
            ended_count: None,
            max_index_bound,
        }
    }

    fn chunk_id_for_capture(&self, capture_ms: i64) -> usize {
        let k = (capture_ms - self.prepared.origin_ms - 1).div_euclid(TRAILING_CHUNK_MS);
        k.max(0) as usize
    }

    fn chunk_id_for_index(&self, index: usize) -> usize {
        let raw_time = index as f64 * SIMULATION_STEP_MS;
        let capture = raw_time.ceil();
        let capture = if capture.is_finite() {
            capture.min(i64::MAX as f64) as i64
        } else {
            i64::MAX
        };
        let capture = capture.max(self.prepared.origin_ms + 1);
        self.chunk_id_for_capture(capture)
    }

    fn materialize_chunk(&mut self, k: usize) -> Option<std::sync::Arc<Chunk>> {
        if let Some(chunk) = self.chunks.get(k).and_then(Option::as_ref) {
            return Some(std::sync::Arc::clone(chunk));
        }
        if let Some(ended_chunk) = self.ended_chunk
            && k > ended_chunk
        {
            return None;
        }
        while k >= self.checkpoints.len() && self.ended_count.is_none() {
            let p = self.checkpoints.len() - 1;
            let cp = self.checkpoints[p].unwrap();
            let to = (cp.t + TRAILING_CHUNK_MS as f64).min(self.prepared.settle_deadline);
            ensure_plan_through(&self.prepared, &mut self.plan, to);
            let tail = plan_tail_decay(&self.prepared.path, &self.plan);
            let (_, next, ended) =
                run_trailing_chunk(&self.prepared, &self.plan, &tail, cp, false, &mut self.ids);
            if ended {
                self.ended_chunk = Some(p);
                self.ended_count = Some(next.next_step);
                break;
            }
            self.checkpoints.push(Some(next));
        }
        if k >= self.checkpoints.len() {
            return None;
        }
        let cp = self.checkpoints[k].unwrap();
        ensure_plan_through(
            &self.prepared,
            &mut self.plan,
            (cp.t + TRAILING_CHUNK_MS as f64).min(self.prepared.settle_deadline),
        );
        let tail = plan_tail_decay(&self.prepared.path, &self.plan);
        let (chunk, next, ended) =
            run_trailing_chunk(&self.prepared, &self.plan, &tail, cp, true, &mut self.ids);
        if self.chunks.len() <= k {
            self.chunks.resize(k + 1, None);
        }
        self.chunks[k] = chunk.clone();
        if k == self.checkpoints.len() - 1 {
            if ended {
                self.ended_chunk = Some(k);
                self.ended_count = Some(next.next_step);
            } else {
                self.checkpoints.push(Some(next));
            }
        }
        chunk
    }

    fn raw_sample(&mut self, index: usize) -> Option<TimedSample> {
        if let Some(ended_count) = self.ended_count
            && index >= ended_count
        {
            return None;
        }
        if index > self.max_index_bound {
            return None;
        }
        let k = self.chunk_id_for_index(index);
        let chunk = self.materialize_chunk(k)?;
        let local = index.checked_sub(chunk.start_index)?;
        if local >= chunk.sample_count() {
            return None;
        }
        let arr = chunk.sample(local);
        let time = (index as f64 * SIMULATION_STEP_MS) as f32;
        Some(TimedSample {
            time,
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
            let cp = self.checkpoints[p].unwrap();
            let to = (cp.t + TRAILING_CHUNK_MS as f64).min(self.prepared.settle_deadline);
            ensure_plan_through(&self.prepared, &mut self.plan, to);
            let tail = plan_tail_decay(&self.prepared.path, &self.plan);
            let (_, next, ended) =
                run_trailing_chunk(&self.prepared, &self.plan, &tail, cp, false, &mut self.ids);
            if ended {
                self.ended_chunk = Some(p);
                self.ended_count = Some(next.next_step);
            } else {
                self.checkpoints.push(Some(next));
            }
        }
    }

    fn raw_drawn_at(&mut self, time_ms: f64) -> (f64, f64) {
        let query = time_ms as f32;
        let max = self.max_index_bound;
        let mut low = 0usize;
        let mut high = max;
        while low < high {
            let mid = low + (high - low) / 2;
            let time = (mid as f64 * SIMULATION_STEP_MS) as f32;
            if time <= query {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let next = low;
        let a_index = next.saturating_sub(1);
        let a = match self.raw_sample(a_index) {
            Some(sample) => sample,
            None => match self.last_raw_or_eased(a_index) {
                Some(sample) => sample,
                None => return (0.0, 0.0),
            },
        };
        let b = if next == 0 {
            a.clone()
        } else {
            self.raw_sample(next).unwrap_or_else(|| a.clone())
        };
        let span = b.time - a.time;
        let u = if span > 0.0 {
            ((query - a.time) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let x = a.position[0] + (b.position[0] - a.position[0]) * u;
        let y = a.position[1] + (b.position[1] - a.position[1]) * u;
        (
            f64::from(x) * DISPLAY_POINTS.0,
            f64::from(y) * DISPLAY_POINTS.1,
        )
    }

    fn last_raw_or_eased(&mut self, _index: usize) -> Option<TimedSample> {
        self.ensure_end();
        let end = self.ended_count?;
        if end == 0 {
            return None;
        }
        self.raw_sample(end - 1)
    }

    fn landing_knot_offset(&mut self, time: f64, full_pt: f64) -> (f64, f64) {
        let (px, py) = self.prepared.path.position_at(time);
        let (cx, cy) = self.raw_drawn_at(time);
        let (dx, dy) = (px - cx, py - cy);
        let share = (full_pt / dx.hypot(dy)).powi(2).min(1.0);
        (dx * share, dy * share)
    }

    fn ease_correction(&mut self, time_ms: f64) -> Option<(f64, f64, f64, f64)> {
        if self.prepared.landings.is_empty() {
            return None;
        }
        let (lo, hi, prev_before_lo) = {
            let landings = &self.prepared.landings;
            let len = landings.len();
            let p = landings.partition_point(|landing| landing.time <= time_ms);
            let inside_global = time_ms > landings[0].time - LANDING_EASE_MS
                && time_ms < landings[len - 1].time + LANDING_EASE_MS;
            if !inside_global {
                return None;
            }
            if p >= 1 && p < len {
                let prev = landings[p - 1];
                let next = landings[p];
                if next.time - prev.time > 2.0 * LANDING_EASE_MS
                    && time_ms >= prev.time + LANDING_EASE_MS
                    && time_ms <= next.time - LANDING_EASE_MS
                {
                    return None;
                }
            }
            let joined = |a: usize, b: usize| -> bool {
                landings[b].time - landings[a].time <= 2.0 * LANDING_EASE_MS
            };
            let (lo, hi) = if p == 0 {
                (0, if len > 1 && joined(0, 1) { 1 } else { 0 })
            } else if p == len {
                (
                    if len > 1 && joined(len - 2, len - 1) {
                        len - 2
                    } else {
                        len - 1
                    },
                    len - 1,
                )
            } else {
                let prev_index = p - 1;
                let next_index = p;
                let prev = landings[prev_index];
                let next = landings[next_index];
                if next.time - prev.time <= 2.0 * LANDING_EASE_MS {
                    (
                        if prev_index > 0 && joined(prev_index - 1, prev_index) {
                            prev_index - 1
                        } else {
                            prev_index
                        },
                        if next_index + 1 < len && joined(next_index, next_index + 1) {
                            next_index + 1
                        } else {
                            next_index
                        },
                    )
                } else if time_ms < prev.time + LANDING_EASE_MS {
                    (
                        if prev_index > 0 && joined(prev_index - 1, prev_index) {
                            prev_index - 1
                        } else {
                            prev_index
                        },
                        prev_index,
                    )
                } else {
                    (
                        next_index,
                        if next_index + 1 < len && joined(next_index, next_index + 1) {
                            next_index + 1
                        } else {
                            next_index
                        },
                    )
                }
            };
            let prev_before_lo = (lo > 0).then(|| landings[lo - 1].time);
            (lo, hi, prev_before_lo)
        };
        let local: Vec<(f64, f64)> = self.prepared.landings[lo..=hi]
            .iter()
            .map(|landing| (landing.time, landing.full_pt))
            .collect();
        let rest = |time: f64| LandingKnot {
            time,
            offset: (0.0, 0.0),
            slope: (0.0, 0.0),
            rest: true,
        };
        let mut knots: Vec<LandingKnot> = Vec::with_capacity(hi - lo + 7);
        for (local_index, &(time, full_pt)) in local.iter().enumerate() {
            let index = lo + local_index;
            if index == lo {
                if lo == 0
                    || prev_before_lo.is_none_or(|previous| time - previous > 2.0 * LANDING_EASE_MS)
                {
                    knots.push(rest(time - LANDING_EASE_MS));
                }
            } else {
                let previous_time = local[local_index - 1].0;
                if time - previous_time > 2.0 * LANDING_EASE_MS {
                    knots.push(rest(previous_time + LANDING_EASE_MS));
                    knots.push(rest(time - LANDING_EASE_MS));
                }
            }
            let offset = self.landing_knot_offset(time, full_pt);
            knots.push(LandingKnot {
                time,
                offset,
                slope: (0.0, 0.0),
                rest: false,
            });
        }
        knots.push(rest(local.last().unwrap().0 + LANDING_EASE_MS));
        for index in 1..knots.len() - 1 {
            if knots[index].rest {
                continue;
            }
            let (before, at, after) = (knots[index - 1], knots[index], knots[index + 1]);
            let (h0, h1) = (at.time - before.time, after.time - at.time);
            if h0 == 0.0 || h1 == 0.0 {
                continue;
            }
            let slope = |p0: f64, p1: f64, p2: f64| {
                let (d0, d1) = ((p1 - p0) / h0, (p2 - p1) / h1);
                if d0 * d1 <= 0.0 {
                    return 0.0;
                }
                let (w0, w1) = (2.0 * h1 + h0, h1 + 2.0 * h0);
                (w0 + w1) / (w0 / d0 + w1 / d1)
            };
            knots[index].slope = (
                slope(before.offset.0, at.offset.0, after.offset.0),
                slope(before.offset.1, at.offset.1, after.offset.1),
            );
        }
        if time_ms <= knots[0].time || time_ms >= knots.last().unwrap().time {
            return None;
        }
        let mut segment = 0usize;
        while segment + 1 < knots.len() && knots[segment + 1].time <= time_ms {
            segment += 1;
        }
        if segment + 1 >= knots.len() {
            return None;
        }
        let (a, b) = (knots[segment], knots[segment + 1]);
        let h = b.time - a.time;
        if h == 0.0 {
            return None;
        }
        let s = (time_ms - a.time) / h;
        let (s2, s3) = (s * s, s * s * s);
        let (h00, h10, h01, h11) = (
            2.0 * s3 - 3.0 * s2 + 1.0,
            s3 - 2.0 * s2 + s,
            3.0 * s2 - 2.0 * s3,
            s3 - s2,
        );
        let (d00, d10, d11) = (
            6.0 * s2 - 6.0 * s,
            3.0 * s2 - 4.0 * s + 1.0,
            3.0 * s2 - 2.0 * s,
        );
        let hermite = |p0: f64, m0: f64, p1: f64, m1: f64| {
            (
                h00 * p0 + h10 * h * m0 + h01 * p1 + h11 * h * m1,
                d00 * (p0 - p1) / h + d10 * m0 + d11 * m1,
            )
        };
        let (ox, vx) = hermite(a.offset.0, a.slope.0, b.offset.0, b.slope.0);
        let (oy, vy) = hermite(a.offset.1, a.slope.1, b.offset.1, b.slope.1);
        Some((ox, oy, vx, vy))
    }

    fn eased_sample(&mut self, index: usize) -> Option<TimedSample> {
        let mut sample = self.raw_sample(index)?;
        if self.prepared.landings.is_empty() {
            return Some(sample);
        }
        let time_ms = f64::from(sample.time);
        if let Some((ox, oy, vx, vy)) = self.ease_correction(time_ms) {
            let (width, height) = (DISPLAY_POINTS.0, DISPLAY_POINTS.1);
            sample.position[0] += (ox / width) as f32;
            sample.position[1] += (oy / height) as f32;
            sample.velocity[0] += (vx * 1000.0 / width) as f32;
            sample.velocity[1] += (vy * 1000.0 / height) as f32;
        }
        Some(sample)
    }

    #[cfg(test)]
    pub(super) fn materialized_chunks(&self) -> usize {
        self.chunks.iter().filter(|chunk| chunk.is_some()).count()
    }

    pub(super) fn interpolate(
        &mut self,
        time_ms: f64,
    ) -> Option<super::InterpolatedCursorPosition> {
        super::lazy::interpolate_virtual(self, time_ms)
    }
}

impl VirtualSampler for TrailingEngine {
    fn sample(&mut self, index: usize) -> Option<TimedSample> {
        self.eased_sample(index)
    }

    fn last(&mut self) -> Option<TimedSample> {
        self.ensure_end();
        let end = self.ended_count?;
        if end == 0 {
            return None;
        }
        self.eased_sample(end - 1)
    }

    fn id_string(&self, id: u32) -> String {
        self.ids.string(id).to_owned()
    }

    fn max_index_bound(&self) -> usize {
        self.max_index_bound
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(points: &[(f64, f64, f64)]) -> Path {
        Path::new(points.iter().map(|&(t, x, y)| Sample { t, x, y }).collect())
    }

    #[test]
    fn samples_far_apart_hold_instead_of_sliding() {
        let path = path(&[(0.0, 0.0, 0.0), (100.0, 100.0, 0.0), (120.0, 120.0, 0.0)]);
        assert_eq!(path.position_at(50.0), (0.0, 0.0));
        assert_eq!(path.position_at(110.0), (110.0, 0.0));
        assert_eq!(path.moving, vec![(100.0, 120.0)]);
        assert!(path.is_still_between(10.0, 90.0));
        assert!(!path.is_still_between(90.0, 110.0));
        assert_eq!(
            path.last_rest_ending_by(500.0),
            Some((f64::NEG_INFINITY, 100.0))
        );
    }

    #[test]
    fn lead_interpolates_across_committed_and_candidate_knots() {
        let committed = [(0.0, 0.0), (100.0, 50.0)];
        let extra = [(100.0, 50.0), (200.0, 0.0)];
        let lead = Lead::new(&committed, &extra);
        assert_eq!(lead.at(-5.0), 0.0);
        assert_eq!(lead.at(50.0), 25.0);
        assert_eq!(lead.at(150.0), 25.0);
        assert_eq!(lead.at(300.0), 0.0);
    }

    #[test]
    fn a_speed_lookup_skipping_ended_speed_ups_reads_the_same() {
        let bumps: Vec<SpeedBump> = (0..400)
            .map(|index| {
                let start = index as f64 * 37.0 + (index % 7) as f64 * 11.0;
                let group = Group {
                    start,
                    end: start + 20.0 + (index % 5) as f64 * 90.0,
                    points: vec![],
                };
                SpeedBump::new(&group, start - 400.0, 1.0 + (index % 9) as f64 * 0.4)
            })
            .collect();
        let mut sorted = bumps.clone();
        sorted.sort_by(|a, b| a.ramp_in_start.total_cmp(&b.ramp_in_start));
        let speed = Speed::new(&sorted, None);
        for step in 0..4000 {
            let t = step as f64 * 4.0;
            let full = sorted
                .iter()
                .filter(|bump| bump.covers(t))
                .map(|bump| bump.log_speed_at(t))
                .fold(0.0_f64, f64::max)
                .exp();
            assert_eq!(speed.at(t), full, "{t}");
        }
    }

    #[test]
    fn speed_bumps_blend_on_a_log_scale() {
        let group = Group {
            start: 1000.0,
            end: 1100.0,
            points: vec![],
        };
        let bump = SpeedBump::new(&group, 0.0, 4.0);
        let speed = Speed::new(&[], Some(&bump));
        assert_eq!(speed.at(500.0), 1.0);
        assert!((speed.at(875.0) - 2.0).abs() < 1e-9);
        assert!((speed.at(1050.0) - 4.0).abs() < 1e-9);
        assert!((speed.at(1250.0) - 2.0).abs() < 1e-9);
        assert_eq!(speed.at(1400.0), 1.0);
    }

    const SPRING: SpringMassDamperSimulationConfig = SpringMassDamperSimulationConfig {
        tension: 125.0,
        mass: 1.5,
        friction: 12.0,
    };

    fn moves_along(
        from: (f64, f64),
        to: (f64, f64),
        start_ms: f64,
        duration_ms: f64,
    ) -> Vec<CursorMoveEvent> {
        let mut moves = vec![CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "0".into(),
            time_ms: 0.0,
            x: from.0,
            y: from.1,
        }];
        let steps = (duration_ms / (1000.0 / 120.0)).round() as usize;
        for step in 1..=steps {
            let u = step as f64 / steps as f64;
            moves.push(CursorMoveEvent {
                active_modifiers: vec![],
                cursor_id: "0".into(),
                time_ms: start_ms + duration_ms * u,
                x: from.0 + (to.0 - from.0) * u,
                y: from.1 + (to.1 - from.1) * u,
            });
        }
        moves
    }

    fn click(time_ms: f64, down: bool) -> cap_project::CursorClickEvent {
        cap_project::CursorClickEvent {
            active_modifiers: vec![],
            cursor_num: 1,
            cursor_id: "0".into(),
            time_ms,
            down,
        }
    }

    fn position(timeline: &SmoothedTimeline, time_ms: f64) -> (f64, f64) {
        let p = super::super::interpolate_timeline(&timeline.events, &timeline.cursor_ids, time_ms)
            .unwrap()
            .position
            .coord;
        (p.x, p.y)
    }

    fn distance_pt(a: (f64, f64), b: (f64, f64)) -> f64 {
        ((a.0 - b.0) * DISPLAY_POINTS.0).hypot((a.1 - b.1) * DISPLAY_POINTS.1)
    }

    /// Chasing a steady glide the clamp holds the spring at the edge of
    /// critical damping, so it trails by sqrt(mass / tension): 110 ms here.
    #[test]
    fn a_free_glide_trails_the_pointer_by_the_spring_lag() {
        let moves = moves_along((0.1, 0.5), (0.9, 0.5), 100.0, 3000.0);
        let cursor = CursorEvents {
            moves: moves.clone(),
            clicks: vec![],
        };
        let timeline = build_trailing_timeline(&cursor, &moves, SPRING, true, &[]);
        let speed_uv_per_ms = 0.8 / 3000.0;
        for time_ms in [1500.0, 2000.0, 2500.0] {
            let (x, _) = position(&timeline, time_ms);
            let pointer_x = 0.1 + (time_ms - 100.0) * speed_uv_per_ms;
            let lag_ms = (pointer_x - x) / speed_uv_per_ms;
            let expected = (1.5f64 / 125.0).sqrt() * 1000.0;
            assert!(
                (lag_ms - expected).abs() < 2.0,
                "lag {lag_ms} ms at {time_ms}"
            );
        }
        let (x, y) = position(&timeline, 6000.0);
        assert_eq!((x as f32, y as f32), (0.9, 0.5));
    }

    #[test]
    fn a_press_soon_after_a_move_still_lands_on_the_pointer() {
        // The move ends 200 ms before the press, its last sample long before
        // the press, so the press lies past the recorded moves.
        let moves = moves_along((0.2, 0.3), (0.6, 0.7), 100.0, 600.0);
        let cursor = CursorEvents {
            moves: moves.clone(),
            clicks: vec![click(900.0, true), click(980.0, false)],
        };
        let target = (0.6, 0.7);
        let anchored = build_trailing_timeline(&cursor, &moves, SPRING, true, &[]);
        for time_ms in [900.0, 980.0] {
            let error = distance_pt(position(&anchored, time_ms), target);
            assert!(
                error <= 2.0 * ANCHOR_ACCEPTED_ERROR_RATIO + 0.05,
                "{error} pt at {time_ms}"
            );
        }
        let free = build_trailing_timeline(&cursor, &moves, SPRING, false, &[]);
        assert!(distance_pt(position(&free, 900.0), target) > 2.0);
        // To get there in time the cursor runs ahead of the pointer through
        // the move, setting off a little before it.
        let (x, _) = position(&anchored, 400.0);
        let pointer_x = 0.2 + 0.4 * (300.0 / 600.0);
        assert!(x > pointer_x, "cursor at {x}, pointer at {pointer_x}");
        assert_eq!(position(&anchored, 0.0), (0.2f32 as f64, 0.3f32 as f64));
    }

    /// The planner stops once the spring is within 1.5 pt of a 2 pt press;
    /// a press after a glide, one at the right edge of the screen and a
    /// release are all drawn on the pointer.
    #[test]
    fn presses_and_releases_are_drawn_on_the_pointer() {
        for to in [(0.6, 0.7), (0.992, 0.5), (0.02, 0.02)] {
            let moves = moves_along((0.4, 0.4), to, 300.0, 500.0);
            let cursor = CursorEvents {
                moves: moves.clone(),
                clicks: vec![click(1300.0, true), click(1380.0, false)],
            };
            let timeline = build_trailing_timeline(&cursor, &moves, SPRING, true, &[]);
            for time_ms in [1300.0, 1380.0] {
                let error = distance_pt(position(&timeline, time_ms), to);
                assert!(error < 0.05, "{error} pt at {time_ms} going to {to:?}");
            }
            assert_eq!(
                position(&timeline, 3000.0),
                (to.0 as f32 as f64, to.1 as f32 as f64)
            );
        }
    }

    /// A press right after a glide starts a drag: the press and release land
    /// on the pointer and no sample in between is drawn further off than the
    /// planner allows.
    #[test]
    fn a_drag_keeps_its_samples_while_its_ends_land() {
        let mut moves = moves_along((0.4, 0.4), (0.2, 0.5), 300.0, 500.0);
        moves.extend(
            moves_along((0.2, 0.5), (0.7, 0.6), 1100.0, 900.0)
                .into_iter()
                .skip(1),
        );
        let cursor = CursorEvents {
            moves: moves.clone(),
            clicks: vec![click(1000.0, true), click(2100.0, false)],
        };
        let timeline = build_trailing_timeline(&cursor, &moves, SPRING, true, &[]);
        assert!(distance_pt(position(&timeline, 1000.0), (0.2, 0.5)) < 0.05);
        assert!(distance_pt(position(&timeline, 2100.0), (0.7, 0.6)) < 0.05);
        let pointer = |t: f64| {
            let u = ((t - 1100.0) / 900.0).clamp(0.0, 1.0);
            (0.2 + 0.5 * u, 0.5 + 0.1 * u)
        };
        for sample in moves.iter().filter(|m| m.time_ms > 1000.0) {
            let t = sample.time_ms;
            let error = distance_pt(position(&timeline, t), pointer(t));
            assert!(
                error <= 2.0 * ANCHOR_ACCEPTED_ERROR_RATIO,
                "{error} pt at {t}"
            );
        }
    }

    fn resting_events(at: (f64, f64), count: usize) -> Vec<SmoothedCursorEvent> {
        (0..count)
            .map(|index| SmoothedCursorEvent {
                time: (index as f64 * SIMULATION_STEP_MS) as f32,
                position: XY::new(
                    (at.0 / DISPLAY_POINTS.0) as f32,
                    (at.1 / DISPLAY_POINTS.1) as f32,
                ),
                velocity: XY::new(0.0, 0.0),
                cursor_id: 0,
            })
            .collect()
    }

    /// The ease meets the pointer at the landing, leaves every frame more
    /// than `LANDING_EASE_MS` away untouched and turns no faster than a
    /// smoothstep over that span would.
    #[test]
    fn the_landing_ease_is_local_and_smooth() {
        let pointer = path(&[(0.0, 101.2, 100.8)]);
        let original = resting_events((100.0, 100.0), 180);
        let mut eased = resting_events((100.0, 100.0), 180);
        let landing = Landing {
            time: 1005.0,
            full_pt: 2.0,
        };
        ease_onto_landings(&mut eased, &pointer, &[landing]);
        let (x, y) = drawn_at(&eased, landing.time);
        assert!((x - 101.2).hypot(y - 100.8) < 0.02, "({x}, {y})");

        let points = |events: &[SmoothedCursorEvent]| -> Vec<(f64, f64)> {
            events
                .iter()
                .map(|event| {
                    (
                        f64::from(event.position.x) * DISPLAY_POINTS.0,
                        f64::from(event.position.y) * DISPLAY_POINTS.1,
                    )
                })
                .collect()
        };
        let (before, after) = (points(&original), points(&eased));
        for (index, event) in eased.iter().enumerate() {
            if (f64::from(event.time) - landing.time).abs() >= LANDING_EASE_MS {
                assert_eq!(before[index], after[index], "{}", event.time);
            }
        }
        let remainder = 1.2f64.hypot(0.8);
        let step = SIMULATION_STEP_MS / LANDING_EASE_MS;
        let smoothstep_bound = 6.0 * remainder * step * step;
        for index in 1..after.len() - 1 {
            let bend = (after[index - 1].0 - 2.0 * after[index].0 + after[index + 1].0)
                .hypot(after[index - 1].1 - 2.0 * after[index].1 + after[index + 1].1);
            assert!(bend <= smoothstep_bound * 1.05, "{bend} at frame {index}");
        }
    }

    /// A remainder past the landing's full share means the spring could not
    /// keep up; the cursor is moved by less the further off it is.
    #[test]
    fn a_far_remainder_is_eased_only_in_part() {
        let pointer = path(&[(0.0, 108.0, 100.0)]);
        let mut eased = resting_events((100.0, 100.0), 180);
        ease_onto_landings(
            &mut eased,
            &pointer,
            &[Landing {
                time: 1000.0,
                full_pt: 2.0,
            }],
        );
        let (x, _) = drawn_at(&eased, 1000.0);
        assert!((x - 100.5).abs() < 0.01, "{x}");
    }
}
