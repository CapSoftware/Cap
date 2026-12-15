//! The camera's path through every pairing of zoom speeds, read the way a
//! viewer gets it, 60 frames a second through `sample`, and on the 8 ms steps
//! every frame is blended from.
//!
//! Brakes and kicks are judged on the steps: a velocity that changes in one
//! step stands out there against both neighbours, while at 60 frames a second
//! a fast spring starting between two frames reaches full speed within two
//! of them and reads the same as a kick.

use cap_project::{
    ClipTransition, ClipTransitionType, CursorMoveEvent, GlideDirection, TimelineSegment,
};

use super::*;

const FPS: f64 = 60.0;

/// The most one sample's change in velocity may stand above the larger of
/// its two neighbours'. A spring's pull changes gradually, so its velocity
/// changes run close to each other; a brake or a kick is one change far above
/// both sides.
const KICK_LIMIT: f64 = 2.5;

/// Velocity changes smaller than this in one 8 ms step are not judged: a
/// quarter of a pixel on a 1080p picture.
const STEP_FLOOR: f64 = 0.00016;

/// Below this amount the framing centre moves the picture by less than a
/// thousandth of the jump, so the centre is not judged there.
const CENTER_SEEN_FROM: f64 = 1.001;

/// The most the amount may move against the way it is going, or stand off
/// the amounts it moves between: under a pixel at the edge of a 1080p
/// picture.
const REVERSAL_LIMIT: f64 = 1e-3;

/// The room a gap between two eased zooms needs to hold a rest, stated here
/// on its own: the zoom-out within this share of the way to the full frame,
/// then that long at the full frame.
const ROOM_TO_SETTLE: f32 = 0.998;
const ROOM_TO_REST_SECS: f64 = 0.2;

/// The engine takes a change of rate in one step when it moves the on-screen
/// speed by less than 0.01 a second, which is 8e-5 a step. Nothing smaller is
/// judged as a step in speed.
const SPEED_STEP_FLOOR: f64 = 9e-5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Speed {
    Slow,
    Normal,
    Fast,
    Instant,
}

const SPEEDS: [Speed; 4] = [Speed::Slow, Speed::Normal, Speed::Fast, Speed::Instant];

impl Speed {
    fn letter(self) -> char {
        match self {
            Self::Slow => 'S',
            Self::Normal => 'N',
            Self::Fast => 'F',
            Self::Instant => 'I',
        }
    }

    /// How many times faster than normal the move runs.
    fn rate(self) -> Option<f64> {
        match self {
            Self::Slow => Some(ZoomSegment::TRANSITION_SPEED_SLOW),
            Self::Normal => Some(ZoomSegment::TRANSITION_SPEED_NORMAL),
            Self::Fast => Some(ZoomSegment::TRANSITION_SPEED_FAST),
            Self::Instant => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Shot {
    start: f64,
    end: f64,
    amount: f64,
    spot: (f64, f64),
    into: Speed,
    out: Speed,
}

fn segment(shot: Shot) -> ZoomSegment {
    let mut segment = ZoomSegment {
        start: shot.start,
        end: shot.end,
        amount: shot.amount,
        mode: ZoomMode::Manual {
            x: shot.spot.0 as f32,
            y: shot.spot.1 as f32,
        },
        glide_direction: GlideDirection::default(),
        glide_speed: 0.5,
        instant_animation: false,
        edge_snap_ratio: 0.25,
        in_speed: 1.0,
        out_speed: 1.0,
        instant_in: false,
        instant_out: false,
        separate_transition_speeds: false,
    };
    for (side, speed) in [(ZoomSide::In, shot.into), (ZoomSide::Out, shot.out)] {
        match speed.rate() {
            Some(rate) => segment.set_transition_speed(side, rate),
            None => segment.set_cut(side, true),
        }
    }
    segment
}

/// Every pairing of in and out speed one segment can have.
fn sides() -> Vec<(Speed, Speed)> {
    SPEEDS
        .into_iter()
        .flat_map(|into| SPEEDS.into_iter().map(move |out| (into, out)))
        .collect()
}

const SPRINGS: [(&str, ScreenMovementSpring); 2] = [
    ("new", ScreenMovementSpring::NEW_PROJECT),
    (
        "default",
        ScreenMovementSpring {
            stiffness: 200.0,
            damping: 40.0,
            mass: 2.25,
            start_zooms_early: false,
        },
    ),
];

/// The zoom springs of the shipped looks, on top of the two above. The
/// second bounces: it passes its target by 2% before it settles.
const LOOK_SPRINGS: [(&str, ScreenMovementSpring); 3] = [
    (
        "look 120",
        ScreenMovementSpring {
            stiffness: 120.0,
            damping: 28.0,
            mass: 2.0,
            start_zooms_early: false,
        },
    ),
    (
        "look 280",
        ScreenMovementSpring {
            stiffness: 280.0,
            damping: 26.0,
            mass: 1.0,
            start_zooms_early: false,
        },
    ),
    (
        "look 110",
        ScreenMovementSpring {
            stiffness: 110.0,
            damping: 30.0,
            mass: 2.4,
            start_zooms_early: false,
        },
    ),
];

struct Curve {
    /// Zoom amount of every frame, as `sample` hands it to the renderer.
    amounts: Vec<f64>,
    centers: Vec<(f64, f64)>,
    /// Frames motion effects are told follow a cut.
    cuts: Vec<bool>,
    step_amounts: Vec<f64>,
    step_centers: Vec<(f64, f64)>,
    step_cuts: Vec<bool>,
    /// The amount each step's springs were aimed at.
    step_targets: Vec<f64>,
}

fn precomputed(
    segments: &[ZoomSegment],
    spring: ScreenMovementSpring,
    duration: f64,
    rule: FollowRule,
) -> ZoomTransformTimeline {
    precomputed_with(
        segments,
        spring,
        duration,
        rule,
        None,
        &CursorEvents::default(),
    )
}

fn precomputed_with(
    segments: &[ZoomSegment],
    spring: ScreenMovementSpring,
    duration: f64,
    rule: FollowRule,
    clips: Option<&TimelineConfiguration>,
    pointer: &CursorEvents,
) -> ZoomTransformTimeline {
    let mut timeline = ZoomTransformTimeline::new_for_recording_clip(
        segments,
        clips,
        pointer,
        spring,
        duration,
        CursorCropMaps {
            base: None,
            styles: Vec::new(),
        },
        RecordingClipSelection {
            recording_clip: None,
            prefer_outgoing: false,
        },
        rule,
        None,
    );
    timeline.precompute();
    timeline
}

fn curve(segments: &[ZoomSegment], spring: ScreenMovementSpring, duration: f64) -> Curve {
    curve_under(FollowRule::BoxMiddle, segments, spring, duration)
}

fn curve_under(
    rule: FollowRule,
    segments: &[ZoomSegment],
    spring: ScreenMovementSpring,
    duration: f64,
) -> Curve {
    let timeline = precomputed(segments, spring, duration, rule);
    let last = timeline.samples.len() - 1;
    let frames = (duration * FPS).round() as usize;
    let mut amounts = Vec::with_capacity(frames + 1);
    let mut centers = Vec::with_capacity(frames + 1);
    let mut cuts = Vec::with_capacity(frames + 1);
    for frame in 0..=frames {
        let secs = (frame as f64 / FPS) as f32;
        amounts.push(timeline.sample(secs).display_amount());
        let position = f64::from(secs) * 1000.0 / STEP_MS;
        let index = (position as usize).min(last);
        let share = (position - index as f64).clamp(0.0, 1.0) as f32;
        let (a, b) = (
            timeline.samples[index].center,
            timeline.samples[(index + 1).min(last)].center,
        );
        centers.push((
            f64::from(a.x + (b.x - a.x) * share),
            f64::from(a.y + (b.y - a.y) * share),
        ));
        let previous = (frame.saturating_sub(1) as f64 / FPS) as f32;
        cuts.push(frame > 0 && timeline.snapped_within(previous, secs));
    }
    Curve {
        amounts,
        centers,
        cuts,
        step_amounts: timeline
            .samples
            .iter()
            .map(|sample| f64::from(sample.amount))
            .collect(),
        step_centers: timeline
            .samples
            .iter()
            .map(|sample| (f64::from(sample.center.x), f64::from(sample.center.y)))
            .collect(),
        step_cuts: timeline
            .samples
            .iter()
            .map(|sample| sample.snapped)
            .collect(),
        step_targets: (0..=last)
            .map(|step| {
                let secs = step as f64 * STEP_MS / 1000.0;
                f64::from(timeline.targets_at(secs, XY::new(0.5, 0.5)).amount)
            })
            .collect(),
    }
}

/// The largest change in on-screen speed between two steps, as a share of
/// the most a spring running no faster than `fastest` can make there, and
/// where. On its way to its target only a spring's pull speeds a move up and
/// only its damping slows it; on its way from it, both slow it. On top comes
/// one step of the rate. A stop, a brake or a kick is a change the spring has
/// nothing to make with. Steps within two of a cut are left out, and so are
/// steps at the full frame, where the amount is held from passing it.
fn speed_step(
    amounts: &[f64],
    targets: &[f64],
    cuts: &[bool],
    fastest: f64,
    spring: ScreenMovementSpring,
) -> (f64, usize) {
    let step = STEP_MS / 1000.0;
    let omega = f64::from((spring.stiffness / spring.mass).sqrt());
    let slew = (omega * step).exp();
    let reach = fastest * omega * step;
    let last = amounts.len() - 1;
    let mut worst = (0.0, 0);
    for at in 1..last {
        let around = at.saturating_sub(2)..=(at + 2).min(last);
        if cuts[around].iter().any(|cut| *cut) || amounts[at] == 1.0 || amounts[at + 1] == 1.0 {
            continue;
        }
        let (before, after) = (amounts[at] - amounts[at - 1], amounts[at + 1] - amounts[at]);
        let to_target = targets[at + 1] - amounts[at];
        let moving = if before != 0.0 { before } else { after };
        let approaching = moving * to_target > 0.0;
        let gained = (after - before) * moving.signum();
        let speed = before.abs().max(after.abs());
        let pull = reach * reach * to_target.abs();
        let damping = 2.0 * reach * speed;
        let rate_step = (slew - 1.0) * speed + SPEED_STEP_FLOOR;
        let allowed = match (gained > 0.0, approaching) {
            (true, true) => pull + rate_step,
            (true, false) => rate_step,
            (false, true) => damping + rate_step,
            (false, false) => pull + damping + rate_step,
        };
        let share = gained.abs() / allowed;
        if share > worst.0 {
            worst = (share, at);
        }
    }
    worst
}

/// What a spring does on its own, measured once for the checks below.
#[derive(Clone, Copy)]
struct SpringFacts {
    settling: f64,
    landing: f64,
    /// How far past its target a move goes before it settles, as a share of
    /// the move. The checks give a path this much on top of their own limit,
    /// so what they catch is the rule's doing and not the spring's.
    overshoot: f64,
    omega: f64,
}

fn facts(spring: ScreenMovementSpring) -> SpringFacts {
    let mut sim = SpringMassDamperSimulation::new(SpringMassDamperSimulationConfig {
        tension: spring.stiffness,
        mass: spring.mass,
        friction: spring.damping,
    });
    sim.set_position(XY::new(0.0, 0.0));
    sim.set_velocity(XY::new(0.0, 0.0));
    sim.set_target_position(XY::new(1.0, 0.0));
    let mut furthest = 1.0f32;
    for _ in 0..3_000 {
        sim.run(STEP_MS as f32);
        furthest = furthest.max(sim.position.x);
    }
    SpringFacts {
        settling: settling_secs(spring),
        landing: spring_landing_secs(spring),
        overshoot: f64::from(furthest - 1.0),
        omega: f64::from((spring.stiffness / spring.mass).sqrt()),
    }
}

/// Seconds a zoom-out at normal speed takes to come within [`ROOM_TO_SETTLE`]
/// of the full frame.
fn settling_secs(spring: ScreenMovementSpring) -> f64 {
    let mut sim = SpringMassDamperSimulation::new(SpringMassDamperSimulationConfig {
        tension: spring.stiffness,
        mass: spring.mass,
        friction: spring.damping,
    });
    sim.set_position(XY::new(0.0, 0.0));
    sim.set_velocity(XY::new(0.0, 0.0));
    sim.set_target_position(XY::new(1.0, 0.0));
    let steps = (1..=2_000)
        .find(|_| {
            sim.run(STEP_MS as f32);
            sim.position.x >= ROOM_TO_SETTLE
        })
        .unwrap_or(2_000);
    steps as f64 * STEP_MS / 1000.0
}

/// The largest change in velocity as a multiple of the larger change beside
/// it, and where. Samples within two of a `skipped` one are left out.
fn kick(values: &[f64], skipped: &[bool], floor: f64) -> (f64, usize) {
    let velocity: Vec<f64> = values.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let change: Vec<f64> = velocity
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .collect();
    let mut worst = (0.0, 0);
    for middle in 1..change.len().saturating_sub(1) {
        let at = middle + 1;
        if change[middle] <= floor {
            continue;
        }
        let around = at.saturating_sub(2)..=(at + 2).min(skipped.len() - 1);
        if skipped[around].iter().any(|skipped| *skipped) {
            continue;
        }
        let beside = change[middle - 1].max(change[middle + 1]).max(floor);
        let ratio = change[middle] / beside;
        if ratio > worst.0 {
            worst = (ratio, at);
        }
    }
    worst
}

/// How many times a path turns round, ignoring wobble under `slack`.
fn turns(values: &[f64], slack: f64) -> usize {
    let mut turns = 0;
    let mut direction = 0;
    let mut anchor = values[0];
    for &value in &values[1..] {
        if direction >= 0 && value < anchor - slack {
            if direction > 0 {
                turns += 1;
            }
            direction = -1;
            anchor = value;
        } else if direction <= 0 && value > anchor + slack {
            if direction < 0 {
                turns += 1;
            }
            direction = 1;
            anchor = value;
        } else if (direction > 0 && value > anchor) || (direction < 0 && value < anchor) {
            anchor = value;
        }
    }
    turns
}

/// Seconds after `from` until a step's amount first satisfies `reached`.
fn secs_until(curve: &Curve, from: f64, reached: impl Fn(f64) -> bool) -> f64 {
    let first = (from * 1000.0 / STEP_MS).round() as usize;
    let step = curve.step_amounts[first..]
        .iter()
        .position(|amount| reached(*amount))
        .expect("the amount never got there");
    step as f64 * STEP_MS / 1000.0
}

/// The checks every curve must pass, whatever its speeds: the amount stays
/// between the full frame and the larger zoom, nothing brakes or kicks
/// outside a cut, and the amount turns round no more often than its targets.
fn check(label: &str, curve: &Curve, top: f64, target_path: &[f64], failures: &mut Vec<String>) {
    let lowest = curve.step_amounts.iter().copied().fold(f64::MAX, f64::min);
    let highest = curve.step_amounts.iter().copied().fold(f64::MIN, f64::max);
    if lowest < 1.0 || highest > top + 1e-3 {
        failures.push(format!(
            "{label}: amount ran {lowest}..{highest}, top {top}"
        ));
    }

    let (ratio, at) = kick(&curve.step_amounts, &curve.step_cuts, STEP_FLOOR);
    if ratio > KICK_LIMIT {
        failures.push(format!(
            "{label}: amount velocity changed {ratio:.1}x its neighbours at {:.3} s",
            at as f64 * STEP_MS / 1000.0
        ));
    }
    let center_skipped: Vec<bool> = curve
        .step_cuts
        .iter()
        .zip(&curve.step_amounts)
        .map(|(cut, amount)| *cut || *amount <= CENTER_SEEN_FROM)
        .collect();
    for (axis, values) in [
        (
            "x",
            curve.step_centers.iter().map(|c| c.0).collect::<Vec<_>>(),
        ),
        (
            "y",
            curve.step_centers.iter().map(|c| c.1).collect::<Vec<_>>(),
        ),
    ] {
        let (ratio, at) = kick(&values, &center_skipped, STEP_FLOOR);
        if ratio > KICK_LIMIT {
            failures.push(format!(
                "{label}: centre {axis} velocity changed {ratio:.1}x its neighbours at {:.3} s",
                at as f64 * STEP_MS / 1000.0
            ));
        }
    }

    let asked = turns(target_path, 0.0);
    let made = turns(&curve.amounts, 2e-4);
    if made > asked {
        failures.push(format!(
            "{label}: amount turned round {made} times, its targets {asked}"
        ));
    }
}

fn report(failures: Vec<String>, checked: usize) {
    assert!(
        failures.is_empty(),
        "{} of {checked} curves failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[derive(Clone, Copy)]
struct Pairing {
    first: (Speed, Speed),
    second: (Speed, Speed),
    gap: f64,
    amounts: (f64, f64),
    spots: ((f64, f64), (f64, f64)),
}

impl Pairing {
    fn segments(self) -> [ZoomSegment; 2] {
        [
            segment(Shot {
                start: 1.0,
                end: 3.0,
                amount: self.amounts.0,
                spot: self.spots.0,
                into: self.first.0,
                out: self.first.1,
            }),
            segment(Shot {
                start: 3.0 + self.gap,
                end: 5.0 + self.gap,
                amount: self.amounts.1,
                spot: self.spots.1,
                into: self.second.0,
                out: self.second.1,
            }),
        ]
    }

    fn duration(self) -> f64 {
        8.0 + self.gap
    }

    fn label(self, spring: &str) -> String {
        format!(
            "{spring} {}{} then {}{} gap {} amounts {}/{} spots {}",
            self.first.0.letter(),
            self.first.1.letter(),
            self.second.0.letter(),
            self.second.1.letter(),
            self.gap,
            self.amounts.0,
            self.amounts.1,
            if self.spots.0 == self.spots.1 {
                "same"
            } else {
                "apart"
            }
        )
    }

    fn target_path(self) -> Vec<f64> {
        let mut path = vec![1.0, self.amounts.0];
        if self.gap > 0.0 {
            path.push(1.0);
        }
        path.extend([self.amounts.1, 1.0]);
        path
    }
}

const AMOUNTS: [(f64, f64); 3] = [(2.0, 2.0), (2.0, 1.5), (1.5, 2.5)];
const SPOTS: [((f64, f64), (f64, f64)); 2] = [((0.5, 0.5), (0.5, 0.5)), ((0.2, 0.3), (0.8, 0.7))];

const EASED: [Speed; 3] = [Speed::Slow, Speed::Normal, Speed::Fast];

/// How the two zooms of a pairing meet, both eased where they meet: whether
/// they are too close for a rest between them, so that the camera makes one
/// move from one to the other, and the speed the first zooms out at when
/// they are not. A zoom-out gets no more room than a normal one needs: under
/// that the camera makes the one move, and from there up to what its own
/// speed needs it runs at the speed that just fits. `None` for a cut on
/// either side, and for a gap that is a threshold itself to within rounding.
fn meeting(
    pairing: Pairing,
    spring: ScreenMovementSpring,
    facts: SpringFacts,
) -> Option<(bool, f64)> {
    let (out, into) = (pairing.first.1.rate()?, pairing.second.0.rate()?);
    let room = pairing.gap - lead_secs(spring, into);
    let own = facts.settling / out + ROOM_TO_REST_SECS;
    let normal = facts.settling + ROOM_TO_REST_SECS;
    if (room - own).abs() <= 1e-9 || (room - normal).abs() <= 1e-9 {
        return None;
    }
    Some(if room < own.min(normal) {
        (true, out)
    } else if room < own {
        (false, facts.settling / (room - ROOM_TO_REST_SECS))
    } else {
        (false, out)
    })
}

/// How long before its start a zoom begins to move when zooms start early.
fn lead_secs(spring: ScreenMovementSpring, into: f64) -> f64 {
    if spring.start_zooms_early {
        ScreenMovementSpring::EARLY_START_SECS / into
    } else {
        0.0
    }
}

/// One move from `from` to `to`: the amount stays between the two, never
/// goes back on its way by more than `give`, and covers 90% of the way in
/// the time `into` takes to.
fn check_one_move(
    label: &str,
    window: &[f64],
    (from, to): (f64, f64),
    (into, landing): (f64, f64),
    give: f64,
    failures: &mut Vec<String>,
) {
    let (lowest, highest) = window
        .iter()
        .fold((f64::MAX, f64::MIN), |(lowest, highest), amount| {
            (lowest.min(*amount), highest.max(*amount))
        });
    if lowest < from.min(to) - give || highest > from.max(to) + give {
        failures.push(format!(
            "{label}: one move from {from} to {to} ran {lowest}..{highest}"
        ));
    }
    if from == to {
        return;
    }
    let way = (to - from).signum();
    let mut furthest = f64::MIN;
    let mut back = 0.0f64;
    for amount in window {
        furthest = furthest.max(amount * way);
        back = back.max(furthest - amount * way);
    }
    if back > give {
        failures.push(format!(
            "{label}: one move from {from} to {to} went back by {back}"
        ));
    }
    let step = STEP_MS / 1000.0;
    let expected = landing / into;
    match window
        .iter()
        .position(|amount| (amount - to).abs() <= (to - from).abs() * 0.1)
    {
        Some(steps) => {
            let took = steps as f64 * step;
            if (took - expected).abs() > 3.0 * step * (1.0 / into).max(1.0) {
                failures.push(format!(
                    "{label}: covered 90% of the way from {from} to {to} in {took:.3} s, {expected:.3} s at its in speed"
                ));
            }
        }
        None => failures.push(format!("{label}: never got from {from} to {to}")),
    }
}

/// The gap between the two zooms of a pairing has one of two shapes. Too
/// short to rest in, it is one move from the first zoom's framing to the
/// second's, begun as the first ends, at the second's in speed. Otherwise
/// the first zooms out, the full frame holds for [`ROOM_TO_REST_SECS`]
/// counted in whole steps, and the second moves in from it at its own speed.
/// Returns which it had to be.
fn check_meeting(
    label: &str,
    curve: &Curve,
    pairing: Pairing,
    spring: ScreenMovementSpring,
    facts: SpringFacts,
    failures: &mut Vec<String>,
) -> Option<bool> {
    let (one_move, out) = meeting(pairing, spring, facts)?;
    let into = pairing.second.0.rate()?;
    let step = STEP_MS / 1000.0;
    let (from, to) = pairing.amounts;
    let ends = (3.0 / step).round() as usize;
    let closes = ((5.0 + pairing.gap) / step).round() as usize;
    let window = &curve.step_amounts[ends..closes];
    let give = facts.overshoot * (from.max(to) - 1.0) + REVERSAL_LIMIT;
    if one_move {
        check_one_move(
            label,
            window,
            (from, to),
            (into, facts.landing),
            give,
            failures,
        );
        if pairing.spots.0 != pairing.spots.1 {
            for (axis, from, to, values) in [
                (
                    "x",
                    pairing.spots.0.0,
                    pairing.spots.1.0,
                    curve.step_centers[ends..closes]
                        .iter()
                        .map(|center| center.0)
                        .collect::<Vec<_>>(),
                ),
                (
                    "y",
                    pairing.spots.0.1,
                    pairing.spots.1.1,
                    curve.step_centers[ends..closes]
                        .iter()
                        .map(|center| center.1)
                        .collect::<Vec<_>>(),
                ),
            ] {
                check_one_move(
                    &format!("{label} centre {axis}"),
                    &values,
                    (from, to),
                    (into, facts.landing),
                    facts.overshoot + REVERSAL_LIMIT,
                    failures,
                );
            }
        }
        return Some(true);
    }

    let opens = ((3.0 + pairing.gap) / step - 1e-9).ceil() as usize;
    let still = 1.0 + f64::from(1.0 - ROOM_TO_SETTLE) * (from - 1.0) + 1e-6;
    let rested = curve.step_amounts[ends..=opens]
        .iter()
        .filter(|amount| **amount <= still)
        .count() as f64
        * step;
    if rested < ROOM_TO_REST_SECS - step - 1e-9 {
        failures.push(format!(
            "{label}: the full frame held for {rested:.3} s between the zooms"
        ));
    }
    let made = turns(window, give);
    if made != 1 {
        failures.push(format!(
            "{label}: turned round {made} times across a rest at the full frame"
        ));
    }
    let moves = ((3.0 + pairing.gap - lead_secs(spring, into)) / step - 1e-9).ceil() as usize;
    let expected = facts.landing / into;
    match curve.step_amounts[moves..]
        .iter()
        .position(|amount| *amount >= 1.0 + (to - 1.0) * 0.9)
    {
        Some(steps) => {
            let took = steps as f64 * step;
            // A zoom faster than the zoom-out before it may take this long to
            // ease up to its speed when the zoom-out has not quite stopped.
            let eases_up = if into > out {
                (into / out).ln() / facts.omega
            } else {
                0.0
            };
            if (took - expected).abs() > 3.0 * step * (1.0 / into).max(1.0) + eases_up {
                failures.push(format!(
                    "{label}: moved in from the full frame in {took:.3} s, {expected:.3} s at its in speed"
                ));
            }
        }
        None => failures.push(format!("{label}: never moved in to {to}")),
    }
    Some(false)
}

/// Every step of a pairing's curve changes the on-screen speed by no more
/// than a spring at the fastest of its speeds can.
fn check_speed_steps(
    label: &str,
    curve: &Curve,
    fastest: f64,
    spring: ScreenMovementSpring,
    failures: &mut Vec<String>,
) {
    let (share, at) = speed_step(
        &curve.step_amounts,
        &curve.step_targets,
        &curve.step_cuts,
        fastest,
        spring,
    );
    if share > 1.0 {
        failures.push(format!(
            "{label}: speed changed {share:.2}x what the spring and the rate allow at {:.3} s",
            at as f64 * STEP_MS / 1000.0
        ));
    }
}

/// Two zooms `gap` apart, with every in and out pairing on both, at the same
/// and at different amounts and spots.
fn check_every_pairing(gap: f64, early: bool) {
    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, spring) in SPRINGS {
        let spring = ScreenMovementSpring {
            start_zooms_early: early,
            ..spring
        };
        for first in sides() {
            for second in sides() {
                for amounts in AMOUNTS {
                    for spots in SPOTS {
                        let pairing = Pairing {
                            first,
                            second,
                            gap,
                            amounts,
                            spots,
                        };
                        let curve = curve(&pairing.segments(), spring, pairing.duration());
                        check(
                            &pairing.label(name),
                            &curve,
                            amounts.0.max(amounts.1),
                            &pairing.target_path(),
                            &mut failures,
                        );
                        checked += 1;
                    }
                }
            }
        }
    }
    report(failures, checked);
}

#[test]
fn back_to_back_zooms_hand_over_smoothly_at_every_pairing_of_speeds() {
    check_every_pairing(0.0, false);
}

#[test]
fn zooms_a_tenth_of_a_second_apart_hand_over_smoothly_at_every_pairing_of_speeds() {
    check_every_pairing(0.1, false);
}

#[test]
fn zooms_two_seconds_apart_move_smoothly_at_every_pairing_of_speeds() {
    check_every_pairing(2.0, false);
}

#[test]
fn early_zooms_a_tenth_of_a_second_apart_hand_over_smoothly_at_every_pairing_of_speeds() {
    check_every_pairing(0.1, true);
}

#[test]
fn one_zoom_moves_in_and_out_at_its_own_two_speeds() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, spring) in SPRINGS {
        let landing = spring_landing_secs(spring);
        for (into, out) in sides() {
            let label = format!("{name} in {into:?} out {out:?}");
            let shot = Shot {
                start: 1.0,
                end: 3.0,
                amount: 2.0,
                spot: (0.3, 0.6),
                into,
                out,
            };
            let curve = curve(&[segment(shot)], spring, 6.0);
            check(&label, &curve, 2.0, &[1.0, 2.0, 1.0], &mut failures);
            checked += 1;

            let moving = |from: f64, to: f64| {
                let frames = (from * FPS).ceil() as usize..(to * FPS).floor() as usize;
                curve.amounts[frames]
                    .iter()
                    .filter(|amount| (1.02..1.98).contains(*amount))
                    .count()
            };
            let step = STEP_MS / 1000.0;
            for (side, speed, start, frames_moving, took) in [
                (
                    "in",
                    into,
                    1.0,
                    moving(1.0, 3.0),
                    secs_until(&curve, 1.0, |amount| amount >= 1.9),
                ),
                (
                    "out",
                    out,
                    3.0,
                    moving(3.0, 6.0),
                    secs_until(&curve, 3.0, |amount| amount <= 1.1),
                ),
            ] {
                match speed.rate() {
                    None => {
                        if frames_moving > 1 || took > 2.0 * step {
                            failures.push(format!(
                                "{label}: instant {side} at {start} s showed {frames_moving} frames on the way and took {took:.3} s"
                            ));
                        }
                    }
                    Some(rate) => {
                        let expected = landing / rate;
                        if (took - expected).abs() > 3.0 * step * (1.0 / rate).max(1.0) {
                            failures.push(format!(
                                "{label}: {side} covered 90% in {took:.3} s, {expected:.3} s at its speed"
                            ));
                        }
                    }
                }
            }

            let before_end = curve.step_amounts[(3.0 * 1000.0 / STEP_MS) as usize - 1];
            if before_end < 1.98 {
                failures.push(format!(
                    "{label}: only reached {before_end} inside the segment"
                ));
            }
        }
    }
    report(failures, checked);
}

/// A fast zoom ending a tenth of a second before a slow, smaller one: the
/// picture used to rush most of the way out, stop within a frame and creep
/// back in.
#[test]
fn a_fast_zoom_caught_by_a_slow_one_glides_straight_to_its_amount() {
    let mut failures = Vec::new();
    for (name, spring) in SPRINGS {
        let segments = [
            segment(Shot {
                start: 1.0,
                end: 3.0,
                amount: 2.0,
                spot: (0.5, 0.5),
                into: Speed::Fast,
                out: Speed::Fast,
            }),
            segment(Shot {
                start: 3.1,
                end: 6.0,
                amount: 1.5,
                spot: (0.5, 0.5),
                into: Speed::Slow,
                out: Speed::Slow,
            }),
        ];
        let label = format!("{name} fast then slow");
        let curve = curve(&segments, spring, 8.0);
        check(
            &label,
            &curve,
            2.0,
            &[1.0, 2.0, 1.0, 1.5, 1.0],
            &mut failures,
        );

        let between = (3.0 * FPS) as usize..=(6.0 * FPS) as usize;
        let lowest = curve.amounts[between.clone()]
            .iter()
            .copied()
            .fold(f64::MAX, f64::min);
        if lowest < 1.5 - 2e-3 {
            failures.push(format!(
                "{label}: dipped to {lowest} on the way from 2.0 to 1.5"
            ));
        }
        let rose = curve.amounts[between]
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .fold(f64::MIN, f64::max);
        if rose > 1e-4 {
            failures.push(format!(
                "{label}: moved back in by {rose} in one frame on the way from 2.0 to 1.5"
            ));
        }
    }
    report(failures, 2);
}

/// Across a gap too short to rest in there is no zoom-out, so the first
/// zoom's out speed has no part: the move is the second zoom's move in.
#[test]
fn a_short_gap_is_crossed_at_the_in_speed_of_the_zoom_after_it() {
    for (name, spring) in SPRINGS {
        for into in EASED {
            let run = |out: Speed| {
                let segments = [
                    segment(Shot {
                        start: 1.0,
                        end: 3.0,
                        amount: 2.0,
                        spot: (0.3, 0.4),
                        into: Speed::Fast,
                        out,
                    }),
                    segment(Shot {
                        start: 3.1,
                        end: 6.0,
                        amount: 1.5,
                        spot: (0.7, 0.6),
                        into,
                        out: into,
                    }),
                ];
                curve(&segments, spring, 8.0)
            };
            let slow_out = run(Speed::Slow);
            for out in [Speed::Normal, Speed::Fast] {
                let other = run(out);
                assert_eq!(
                    other.step_amounts, slow_out.step_amounts,
                    "{name}: out {out:?} changed a short gap into {into:?}"
                );
                assert_eq!(
                    other.step_centers, slow_out.step_centers,
                    "{name}: out {out:?} changed a short gap into {into:?}"
                );
            }
        }
    }
}

/// With room to land well before the next zoom, a zoom-out runs at its own
/// out speed, whatever the next zoom's speed.
#[test]
fn a_zoom_out_with_room_to_land_keeps_its_own_speed() {
    for (name, spring) in SPRINGS {
        let landing = spring_landing_secs(spring);
        let rests_from = settling_secs(spring) / 2.0 + ROOM_TO_REST_SECS;
        let run = |next: Option<Speed>| {
            let mut segments = vec![segment(Shot {
                start: 1.0,
                end: 3.0,
                amount: 2.0,
                spot: (0.5, 0.5),
                into: Speed::Normal,
                out: Speed::Fast,
            })];
            if let Some(into) = next {
                segments.push(segment(Shot {
                    start: 3.0 + rests_from + 0.1,
                    end: 6.0,
                    amount: 1.5,
                    spot: (0.5, 0.5),
                    into,
                    out: Speed::Normal,
                }));
            }
            curve(&segments, spring, 8.0)
        };
        let alone = run(None);
        let until = ((3.0 + landing) * 1000.0 / STEP_MS) as usize;
        for into in [Speed::Slow, Speed::Normal, Speed::Fast, Speed::Instant] {
            assert_eq!(
                run(Some(into)).step_amounts[..until],
                alone.step_amounts[..until],
                "{name}: a zoom {into:?} in, starting after the fast zoom-out landed, changed it"
            );
        }
    }
}

/// A slow zoom after a fast zoom-out that had room to rest moves in as it
/// would from rest. Left at the zoom-out's speed, the gap made it lurch in
/// several times too fast before easing down to its own.
#[test]
fn a_slow_zoom_after_a_fast_zoom_out_starts_at_its_own_speed() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, spring) in SPRINGS {
        let rests_from = settling_secs(spring) / 2.0 + ROOM_TO_REST_SECS;
        for gap in [0.004, 0.05, 0.1, 0.2, 0.5, 1.0].map(|longer| rests_from + longer) {
            let slow = segment(Shot {
                start: 3.0 + gap,
                end: 6.5,
                amount: 1.5,
                spot: (0.5, 0.5),
                into: Speed::Slow,
                out: Speed::Slow,
            });
            let fast = segment(Shot {
                start: 1.0,
                end: 3.0,
                amount: 2.0,
                spot: (0.5, 0.5),
                into: Speed::Fast,
                out: Speed::Fast,
            });
            let from = ((3.0 + gap) * 1000.0 / STEP_MS).ceil() as usize;
            let fastest_rise = |curve: &Curve| {
                curve.step_amounts[from..from + 100]
                    .windows(2)
                    .map(|pair| pair[1] - pair[0])
                    .fold(f64::MIN, f64::max)
            };
            let after_fast = fastest_rise(&curve(&[fast, slow.clone()], spring, 9.0));
            let from_rest = fastest_rise(&curve(&[slow], spring, 9.0));
            if after_fast > from_rest * 1.25 {
                failures.push(format!(
                    "{name} gap {gap:.3}: rose {after_fast} in one step, {from_rest} from rest"
                ));
            }
            checked += 1;
        }
    }
    report(failures, checked);
}

/// Two zooms at the same amount in different spots: the move between them is
/// all pan, and it takes the in speed of the zoom it moves into.
#[test]
fn a_pan_between_two_framings_runs_at_the_speed_of_the_zoom_it_enters() {
    let mut failures = Vec::new();
    for (name, spring) in SPRINGS {
        let pan_secs = |speed: Speed| {
            let segments = [
                segment(Shot {
                    start: 1.0,
                    end: 3.0,
                    amount: 2.0,
                    spot: (0.2, 0.3),
                    into: speed,
                    out: speed,
                }),
                segment(Shot {
                    start: 3.0,
                    end: 6.0,
                    amount: 2.0,
                    spot: (0.8, 0.7),
                    into: speed,
                    out: speed,
                }),
            ];
            let curve = curve(&segments, spring, 8.0);
            let covered = |center: &(f64, f64)| center.0 >= 0.2 + 0.6 * 0.9;
            let frame = curve.centers[(3.0 * FPS) as usize..]
                .iter()
                .position(covered)
                .expect("the pan never arrived");
            (frame as f64 / FPS, curve)
        };
        let (normal, _) = pan_secs(Speed::Normal);
        for (speed, rate) in [(Speed::Slow, 0.5), (Speed::Fast, 2.0)] {
            let (took, curve) = pan_secs(speed);
            let expected = normal / rate;
            if (took - expected).abs() > expected * 0.15 + 1.0 / FPS {
                failures.push(format!(
                    "{name} {speed:?}: the pan took {took:.3} s, {normal:.3} s at normal speed"
                ));
            }
            let wandered = curve
                .step_amounts
                .iter()
                .skip((3.0 * 1000.0 / STEP_MS) as usize)
                .take((2.5 * 1000.0 / STEP_MS) as usize)
                .map(|amount| (amount - 2.0).abs())
                .fold(0.0, f64::max);
            if wandered > 2e-3 {
                failures.push(format!(
                    "{name} {speed:?}: the amount moved by {wandered} during a pan at one amount"
                ));
            }
        }
    }
    report(failures, 4);
}

/// A slow zoom that takes over at another spot and another amount: the pan
/// and the amount both run at the slow zoom's speed, so the camera makes one
/// move and the spot and the amount arrive together.
#[test]
fn a_slow_hand_over_to_another_spot_pans_and_zooms_as_one_slow_move() {
    let mut failures = Vec::new();
    let mut checked = 0;
    let step = STEP_MS / 1000.0;
    for (name, spring) in SPRINGS {
        let landing = spring_landing_secs(spring);
        for (from, to) in [(2.0, 1.5), (1.5, 2.5)] {
            for gap in [0.0, 0.2] {
                let pairing = Pairing {
                    first: (Speed::Slow, Speed::Slow),
                    second: (Speed::Slow, Speed::Slow),
                    gap,
                    amounts: (from, to),
                    spots: SPOTS[1],
                };
                let label = pairing.label(name);
                let curve = curve(&pairing.segments(), spring, pairing.duration());
                let ends = (3.0 / step).round() as usize;
                let window = ends..ends + (2.0 / step) as usize;
                check_one_move(
                    &label,
                    &curve.step_amounts[window.clone()],
                    (from, to),
                    (ZoomSegment::TRANSITION_SPEED_SLOW, landing),
                    REVERSAL_LIMIT,
                    &mut failures,
                );
                let across: Vec<f64> = curve.step_centers[window]
                    .iter()
                    .map(|center| center.0)
                    .collect();
                check_one_move(
                    &format!("{label} centre"),
                    &across,
                    (SPOTS[1].0.0, SPOTS[1].1.0),
                    (ZoomSegment::TRANSITION_SPEED_SLOW, landing),
                    REVERSAL_LIMIT,
                    &mut failures,
                );
                checked += 1;
            }
        }
    }
    report(failures, checked);
}

/// Between two zooms that touch, the camera never returns to the full frame,
/// so the first zoom's out speed has no part: the hand-over is the second
/// zoom's move in.
#[test]
fn a_hand_over_takes_the_in_speed_of_the_zoom_it_enters() {
    for (name, spring) in SPRINGS {
        let landing = spring_landing_secs(spring);
        for into in [Speed::Slow, Speed::Normal, Speed::Fast] {
            let run = |out: Speed| {
                let segments = [
                    segment(Shot {
                        start: 1.0,
                        end: 3.0,
                        amount: 2.0,
                        spot: (0.5, 0.5),
                        into: Speed::Normal,
                        out,
                    }),
                    segment(Shot {
                        start: 3.0,
                        end: 6.0,
                        amount: 3.0,
                        spot: (0.5, 0.5),
                        into,
                        out: Speed::Normal,
                    }),
                ];
                curve(&segments, spring, 8.0)
            };
            let slow_out = run(Speed::Slow);
            for out in [Speed::Normal, Speed::Fast, Speed::Instant] {
                assert_eq!(
                    run(out).step_amounts,
                    slow_out.step_amounts,
                    "{name}: out {out:?} changed a hand-over into {into:?}"
                );
            }
            let took = secs_until(&slow_out, 3.0, |amount| amount >= 2.9);
            let expected = landing / into.rate().unwrap();
            let step = STEP_MS / 1000.0;
            assert!(
                (took - expected).abs() <= 3.0 * step * (expected / landing).max(1.0),
                "{name} into {into:?}: hand-over took {took:.3} s, {expected:.3} s at its speed"
            );
        }
    }
}

/// A cut on one side is one step: the frame before shows the old framing and
/// the frame after the new one, with at most one blend of the two between.
#[test]
fn a_cut_on_one_side_leaves_the_other_side_eased() {
    for (name, spring) in SPRINGS {
        for (into, out) in [
            (Speed::Instant, Speed::Slow),
            (Speed::Slow, Speed::Instant),
            (Speed::Instant, Speed::Fast),
            (Speed::Fast, Speed::Instant),
        ] {
            let shot = Shot {
                start: 1.0,
                end: 3.0,
                amount: 2.0,
                spot: (0.8, 0.2),
                into,
                out,
            };
            let curve = curve(&[segment(shot)], spring, 6.0);
            let label = format!("{name} in {into:?} out {out:?}");
            let (cut_at, eased_at) = if into == Speed::Instant {
                (1.0, 3.0)
            } else {
                (3.0, 1.0)
            };
            let cut_step = (cut_at * 1000.0 / STEP_MS).round() as usize;
            let cut_steps: Vec<usize> = curve
                .step_cuts
                .iter()
                .enumerate()
                .filter_map(|(step, cut)| cut.then_some(step))
                .collect();
            assert_eq!(cut_steps, vec![cut_step + 1], "{label}: cut steps");
            let (before, after) = (
                curve.step_amounts[cut_step],
                curve.step_amounts[cut_step + 1],
            );
            assert!(
                (before - after).abs() > 0.999,
                "{label}: the cut moved {before} to {after}"
            );
            let eased_frame = (eased_at * FPS) as usize;
            assert!(
                !curve.cuts[eased_frame..eased_frame + 30]
                    .iter()
                    .any(|cut| *cut),
                "{label}: the eased side reported a cut"
            );
            let moved_in_one_frame = curve.amounts[eased_frame..eased_frame + 60]
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .fold(0.0, f64::max);
            assert!(
                moved_in_one_frame < 0.25,
                "{label}: the eased side jumped {moved_in_one_frame} in one frame"
            );
        }
    }
}

/// Instant on the way out cuts to the full frame even when an early start
/// already aims the camera at the next zoom, which then moves in from the
/// full frame at its own speed. Only a stored `instantOut` gets here, so no
/// project saved by a released version can. The cut is the step the zoom
/// stops being active on, which is its last instant under the rule that
/// counts a segment from its first.
#[test]
fn an_instant_out_cuts_before_an_early_zoom_takes_over() {
    let left = (3.0 * 1000.0 / STEP_MS).round() as usize;
    for (rule, cut_step) in [
        (FollowRule::BoxMiddle, left + 1),
        (FollowRule::TimeWeighted, left),
    ] {
        for (name, spring) in SPRINGS {
            let spring = ScreenMovementSpring {
                start_zooms_early: true,
                ..spring
            };
            let run = |into: Speed, gap: f64| {
                let segments = [
                    segment(Shot {
                        start: 1.0,
                        end: 3.0,
                        amount: 2.0,
                        spot: (0.3, 0.4),
                        into: Speed::Normal,
                        out: Speed::Instant,
                    }),
                    segment(Shot {
                        start: 3.0 + gap,
                        end: 6.5,
                        amount: 1.8,
                        spot: (0.7, 0.6),
                        into,
                        out: Speed::Normal,
                    }),
                ];
                curve_under(rule, &segments, spring, 9.0)
            };
            for (into, gap) in [
                (Speed::Slow, 0.5),
                (Speed::Slow, 0.1),
                (Speed::Normal, 0.3),
                (Speed::Normal, 0.1),
                (Speed::Fast, 0.1),
            ] {
                let label = format!("{rule:?} {name} into {into:?} after a {gap} s gap");
                let curve = run(into, gap);
                let cut_steps: Vec<usize> = curve
                    .step_cuts
                    .iter()
                    .enumerate()
                    .filter_map(|(step, cut)| cut.then_some(step))
                    .collect();
                assert_eq!(cut_steps, vec![cut_step], "{label}: cut steps");
                assert!(
                    curve.step_amounts[cut_step - 1] > 1.99 && curve.step_amounts[cut_step] == 1.0,
                    "{label}: the cut moved {} to {}",
                    curve.step_amounts[cut_step - 1],
                    curve.step_amounts[cut_step]
                );
                let fell = curve.step_amounts[cut_step..cut_step + 299]
                    .windows(2)
                    .map(|pair| pair[0] - pair[1])
                    .fold(f64::MIN, f64::max);
                assert!(fell < 1e-4, "{label}: fell {fell} while moving in");
                assert!(
                    curve.step_amounts[cut_step + 299] > 1.79,
                    "{label}: reached {}",
                    curve.step_amounts[cut_step + 299]
                );
            }

            let touching = run(Speed::Slow, 0.0);
            assert!(
                !touching.step_cuts.iter().any(|cut| *cut),
                "{rule:?} {name}: touching zooms cut"
            );
            let lowest = touching.step_amounts[left..left + 300]
                .iter()
                .copied()
                .fold(f64::MAX, f64::min);
            assert!(
                lowest > 1.8 - 2e-3,
                "{rule:?} {name}: touching zooms dipped to {lowest}"
            );
        }
    }
}

/// Every gap between two zooms, 8 ms apart from touching to two and a half
/// landing times and across the gap lengths where the shape changes, for
/// every out speed into every in speed, under both follow rules, bounded in
/// absolute terms. Where both sides ease, the gap has one of the two shapes.
/// Everywhere, the on-screen speed never changes in one step by more than a
/// spring at the fastest of the speeds can change it plus one step of the
/// rate. A neighbour ratio is no use here: it misreads every step where the
/// acceleration passes through zero.
#[test]
fn every_gap_length_stays_inside_what_the_spring_and_the_rate_can_do() {
    let step = STEP_MS / 1000.0;
    let mut failures = Vec::new();
    let mut checked = 0;
    let mut shapes = [0usize; 2];
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS {
            let facts = facts(spring);
            let short_gaps = (2.5 * facts.landing / step).ceil() as usize;
            for early in [false, true] {
                let spring = ScreenMovementSpring {
                    start_zooms_early: early,
                    ..spring
                };
                for out in SPEEDS {
                    for into in SPEEDS {
                        let fastest = [out, into]
                            .into_iter()
                            .filter_map(Speed::rate)
                            .fold(1.0, f64::max);
                        let changes: Vec<usize> = match (out.rate(), into.rate()) {
                            (Some(out), Some(into)) => [facts.settling / out, facts.settling]
                                .into_iter()
                                .map(|settling| {
                                    ((settling + ROOM_TO_REST_SECS + lead_secs(spring, into))
                                        / step) as usize
                                })
                                .flat_map(|changes| changes.saturating_sub(8)..changes + 9)
                                .filter(|gap_steps| *gap_steps > short_gaps)
                                .collect(),
                            _ => Vec::new(),
                        };
                        let mut gaps: Vec<usize> = (0..=short_gaps).chain(changes).collect();
                        gaps.sort_unstable();
                        gaps.dedup();
                        for gap_steps in gaps {
                            let pairing = Pairing {
                                first: (Speed::Normal, out),
                                second: (into, Speed::Slow),
                                gap: (gap_steps as f64 + 0.5) * step,
                                amounts: (2.0, 1.5),
                                spots: SPOTS[0],
                            };
                            let label = format!("{rule:?} {} early {early}", pairing.label(name));
                            let curve =
                                curve_under(rule, &pairing.segments(), spring, pairing.duration());
                            checked += 1;

                            if curve
                                .step_amounts
                                .iter()
                                .any(|amount| !(1.0..=2.0 + 1e-3).contains(amount))
                            {
                                failures.push(format!("{label}: amount left 1.0..2.0"));
                            }
                            check_speed_steps(&label, &curve, fastest, spring, &mut failures);
                            if let Some(one_move) =
                                check_meeting(&label, &curve, pairing, spring, facts, &mut failures)
                            {
                                shapes[usize::from(one_move)] += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        shapes[0] > 400 && shapes[1] > 1_000,
        "the sweep has to cross the change of shape: {shapes:?}"
    );
    report(failures, checked);
}

/// Two eased zooms from touching to 2.5 s apart in steps of 0.05 s, every
/// out speed into every in speed, toward a smaller and a larger amount, at
/// one spot and at two, under both follow rules and on the spring of every
/// shipped look: below the room a rest needs the camera makes one move, from
/// there on it rests at the full frame, and no gap gives anything between
/// the two. A zoom-out
/// slower than normal gets no more room than a normal one: in a gap a normal
/// zoom-out could rest in, it runs at the speed that just fits.
#[test]
fn two_zooms_meet_in_one_move_or_across_a_rest_and_nothing_between() {
    let cases = [
        ((2.0, 1.5), SPOTS[0]),
        ((2.0, 3.0), SPOTS[0]),
        ((2.0, 2.0), SPOTS[1]),
        ((2.0, 1.5), SPOTS[1]),
    ];
    let mut failures = Vec::new();
    let mut checked = 0;
    let mut shapes = [0usize; 2];
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS.into_iter().chain(LOOK_SPRINGS) {
            let facts = facts(spring);
            for early in [false, true] {
                let spring = ScreenMovementSpring {
                    start_zooms_early: early,
                    ..spring
                };
                for out in EASED {
                    for into in EASED {
                        let fastest = [out, into]
                            .into_iter()
                            .filter_map(Speed::rate)
                            .fold(1.0, f64::max);
                        for (amounts, spots) in cases {
                            for gap in (0..=50).map(|gap| f64::from(gap) * 0.05) {
                                let pairing = Pairing {
                                    first: (Speed::Normal, out),
                                    second: (into, Speed::Slow),
                                    gap,
                                    amounts,
                                    spots,
                                };
                                let label =
                                    format!("{rule:?} {} early {early}", pairing.label(name));
                                let curve = curve_under(
                                    rule,
                                    &pairing.segments(),
                                    spring,
                                    pairing.duration(),
                                );
                                checked += 1;

                                let largest = amounts.0.max(amounts.1);
                                let top = largest + facts.overshoot * (largest - 1.0) + 1e-3;
                                if curve
                                    .step_amounts
                                    .iter()
                                    .any(|amount| !(1.0..=top).contains(amount))
                                {
                                    failures.push(format!("{label}: amount left 1.0..{top}"));
                                }
                                check_speed_steps(&label, &curve, fastest, spring, &mut failures);
                                if let Some(one_move) = check_meeting(
                                    &label,
                                    &curve,
                                    pairing,
                                    spring,
                                    facts,
                                    &mut failures,
                                ) {
                                    shapes[usize::from(one_move)] += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        shapes[0] > 10_000 && shapes[1] > 10_000,
        "the sweep has to show both shapes: {shapes:?}"
    );
    report(failures, checked);
}

/// Three zooms, each a short gap after the one before, at every mix of
/// speeds and under both follow rules: one move up to the second and one
/// move down to the third, without a visit to the full frame or a dip under
/// the smallest of them.
#[test]
fn three_zooms_in_a_row_hand_over_in_one_move_each() {
    let step = STEP_MS / 1000.0;
    let mut failures = Vec::new();
    let mut checked = 0;
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS {
            let landing = spring_landing_secs(spring);
            for early in [false, true] {
                let spring = ScreenMovementSpring {
                    start_zooms_early: early,
                    ..spring
                };
                for (first_gap, second_gap) in [(0.1, 0.3), (0.3, 0.1), (0.0, 0.2)] {
                    for second in EASED {
                        for between in EASED {
                            for third in EASED {
                                let second_ends = 5.0 + first_gap;
                                let segments = [
                                    segment(Shot {
                                        start: 1.0,
                                        end: 3.0,
                                        amount: 2.0,
                                        spot: (0.2, 0.3),
                                        into: Speed::Slow,
                                        out: between,
                                    }),
                                    segment(Shot {
                                        start: 3.0 + first_gap,
                                        end: second_ends,
                                        amount: 3.0,
                                        spot: (0.8, 0.7),
                                        into: second,
                                        out: between,
                                    }),
                                    segment(Shot {
                                        start: second_ends + second_gap,
                                        end: second_ends + second_gap + 2.0,
                                        amount: 1.5,
                                        spot: (0.5, 0.5),
                                        into: third,
                                        out: Speed::Normal,
                                    }),
                                ];
                                let label = format!(
                                    "{rule:?} {name} early {early} gaps {first_gap}/{second_gap} into {second:?}, out {between:?}, into {third:?}"
                                );
                                let curve = curve_under(
                                    rule,
                                    &segments,
                                    spring,
                                    second_ends + second_gap + 4.0,
                                );
                                let at = |secs: f64| (secs / step).round() as usize;
                                check_one_move(
                                    &format!("{label}, first to second"),
                                    &curve.step_amounts[at(3.0)..at(second_ends)],
                                    (2.0, 3.0),
                                    (second.rate().unwrap(), landing),
                                    REVERSAL_LIMIT,
                                    &mut failures,
                                );
                                check_one_move(
                                    &format!("{label}, second to third"),
                                    &curve.step_amounts
                                        [at(second_ends)..at(second_ends + second_gap + 2.0)],
                                    (3.0, 1.5),
                                    (third.rate().unwrap(), landing),
                                    REVERSAL_LIMIT,
                                    &mut failures,
                                );
                                let fastest = [second, between, third]
                                    .into_iter()
                                    .filter_map(Speed::rate)
                                    .fold(1.0, f64::max);
                                check_speed_steps(&label, &curve, fastest, spring, &mut failures);
                                checked += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    report(failures, checked);
}

/// A zoom that ends where it starts, or before, or at no time at all, never
/// plays, so no hand-over is made to it or from it: across the gap before it
/// the camera does not aim at it, and the zoom after it is not aimed at
/// before its own start.
#[test]
fn a_zoom_of_no_length_takes_no_part_in_a_hand_over() {
    for (name, spring) in SPRINGS {
        for (start, end) in [(3.3, 3.3), (3.3, 3.2), (3.3, f64::NAN)] {
            for next_starts in [3.9, 3.5] {
                let segments = [
                    segment(Shot {
                        start: 1.0,
                        end: 3.0,
                        amount: 2.0,
                        spot: (0.3, 0.4),
                        into: Speed::Normal,
                        out: Speed::Fast,
                    }),
                    segment(Shot {
                        start,
                        end,
                        amount: 3.0,
                        spot: (0.9, 0.9),
                        into: Speed::Normal,
                        out: Speed::Normal,
                    }),
                    segment(Shot {
                        start: next_starts,
                        end: 6.0,
                        amount: 1.5,
                        spot: (0.6, 0.5),
                        into: Speed::Normal,
                        out: Speed::Normal,
                    }),
                ];
                let curve = curve(&segments, spring, 8.0);
                let label = format!("{name} a zoom {start}..{end} before one at {next_starts}");
                assert!(
                    curve.step_targets.iter().all(|target| *target != 3.0),
                    "{label}: the camera aimed at it"
                );
                let until = (next_starts * 1000.0 / STEP_MS) as usize;
                assert!(
                    curve.step_targets[..=until]
                        .iter()
                        .all(|target| *target != 1.5),
                    "{label}: the camera was handed on from it to the zoom after it"
                );
                let highest = curve.step_amounts[376..until]
                    .iter()
                    .copied()
                    .fold(f64::MIN, f64::max);
                assert!(
                    highest <= curve.step_amounts[375] + 1e-6,
                    "{label}: the amount rose to {highest} on the way out"
                );
            }
        }
    }
}

/// A slow zoom too short to land in takes the gap it takes over across as
/// room, as it takes an early start: it speeds up only as far as it has to.
#[test]
fn the_gap_a_short_slow_zoom_takes_over_across_is_room_to_land_in() {
    for (name, spring) in SPRINGS {
        let landing = spring_landing_secs(spring);
        let segments = [
            segment(Shot {
                start: 1.0,
                end: 3.0,
                amount: 2.0,
                spot: (0.5, 0.5),
                into: Speed::Normal,
                out: Speed::Fast,
            }),
            segment(Shot {
                start: 3.3,
                end: 3.5,
                amount: 1.5,
                spot: (0.5, 0.5),
                into: Speed::Slow,
                out: Speed::Normal,
            }),
        ];
        let into = |segments: &[ZoomSegment], lead_in_secs: f64| {
            f64::from(
                segment_transitions(segments, spring, lead_in_secs)
                    .0
                    .last()
                    .unwrap()
                    .into,
            )
        };
        let expected = (landing / 0.5).clamp(0.5, 1.0);
        assert!(
            (into(&segments, 0.0) - expected).abs() < 1e-6,
            "{name}: {} with 0.3 s to take over across, expected {expected}",
            into(&segments, 0.0)
        );
        assert!(
            (into(&segments, ScreenMovementSpring::EARLY_START_SECS) - expected).abs() < 1e-6,
            "{name}: {} with an early start",
            into(&segments, ScreenMovementSpring::EARLY_START_SECS)
        );
        assert_eq!(
            into(&segments[1..], 0.0),
            1.0,
            "{name}: with nothing before it"
        );

        let curve = curve(&segments, spring, 6.0);
        let at_end = curve.step_amounts[(3.5 * 1000.0 / STEP_MS) as usize];
        assert!(
            (at_end - 1.5).abs() <= 0.07,
            "{name}: reached {at_end} by the end of the short zoom"
        );
    }
}

/// A fast zoom-out with room to land and rest keeps both, also where a
/// normal one would have to take over in one move: 0.6 s is more than a fast
/// zoom-out needs and less than a normal one does.
#[test]
fn a_fast_zoom_out_six_tenths_before_the_next_zoom_still_rests() {
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS {
            let facts = facts(spring);
            for into in EASED {
                let pairing = Pairing {
                    first: (Speed::Normal, Speed::Fast),
                    second: (into, Speed::Normal),
                    gap: 0.6,
                    amounts: (2.0, 1.5),
                    spots: SPOTS[1],
                };
                assert!(
                    0.6 < facts.settling + ROOM_TO_REST_SECS,
                    "{name}: a normal zoom-out rests in 0.6 s, so this shows nothing"
                );
                let label = format!("{rule:?} {}", pairing.label(name));
                let curve = curve_under(rule, &pairing.segments(), spring, pairing.duration());
                let mut failures = Vec::new();
                let one_move = check_meeting(&label, &curve, pairing, spring, facts, &mut failures);
                assert_eq!(one_move, Some(false), "{label}");
                assert!(failures.is_empty(), "{}", failures.join("\n"));
                let lowest = curve.step_amounts[375..450]
                    .iter()
                    .copied()
                    .fold(f64::MAX, f64::min);
                assert!(lowest <= 1.002, "{label}: only went out to {lowest}");
            }
        }
    }
}

/// A slow zoom-out in a gap a normal one could land and rest in does the
/// same: it runs at the speed that just fits, never past normal, and never
/// slower than chosen.
#[test]
fn a_slow_zoom_out_speeds_up_to_rest_before_the_next_zoom() {
    for (name, spring) in SPRINGS {
        let facts = facts(spring);
        let normal = facts.settling + ROOM_TO_REST_SECS;
        let own = facts.settling / 0.5 + ROOM_TO_REST_SECS;
        let out_rate = |gap: f64| {
            let segments = [
                segment(Shot {
                    start: 1.0,
                    end: 3.0,
                    amount: 2.0,
                    spot: (0.5, 0.5),
                    into: Speed::Normal,
                    out: Speed::Slow,
                }),
                segment(Shot {
                    start: 3.0 + gap,
                    end: 6.0 + gap,
                    amount: 1.5,
                    spot: (0.5, 0.5),
                    into: Speed::Normal,
                    out: Speed::Normal,
                }),
            ];
            f64::from(segment_transitions(&segments, spring, 0.0).0[0].after)
        };
        assert_eq!(
            out_rate(normal - 0.01),
            0.5,
            "{name}: joined, the out is not played"
        );
        assert!(
            (out_rate(normal + 1e-6) - 1.0).abs() < 1e-4,
            "{name}: {} at the gap a normal zoom-out needs",
            out_rate(normal + 1e-6)
        );
        let halfway = (normal + own) / 2.0;
        let fitted = facts.settling / (halfway - ROOM_TO_REST_SECS);
        assert!(
            (out_rate(halfway) - fitted).abs() < 1e-6 && fitted > 0.5 && fitted < 1.0,
            "{name}: {} halfway, {fitted} fits",
            out_rate(halfway)
        );
        assert_eq!(
            out_rate(own + 0.01),
            0.5,
            "{name}: with room for a slow zoom-out"
        );
    }
}

/// Whether a project has a speed is read once, before a slow zoom-out is
/// refitted to the gap after it. One refitted to exactly normal speed, in a
/// project with no other speed, leaves the project one with a speed: its
/// other zooms still meet as they do a hair further apart.
#[test]
fn a_zoom_out_refitted_to_normal_speed_leaves_the_project_with_a_speed() {
    for (name, spring) in SPRINGS {
        let needed = spring_secs_to_cover(spring, SETTLED_FRACTION) + REST_SECS;
        let shots = |second_starts: f64| {
            [
                (-1.0, 0.0, Speed::Slow),
                (second_starts, second_starts + 1.5, Speed::Normal),
                (4.0, 5.0, Speed::Normal),
                (5.3, 6.5, Speed::Normal),
            ]
            .map(|(start, end, out)| {
                segment(Shot {
                    start,
                    end,
                    amount: 2.0,
                    spot: if start > 4.5 { (0.7, 0.6) } else { (0.3, 0.4) },
                    into: Speed::Normal,
                    out,
                })
            })
        };
        let (transitions, paced) = segment_transitions(&shots(needed), spring, 0.0);
        assert_eq!(transitions[0].after, 1.0, "{name}: not refitted to normal");
        assert!(paced, "{name}: the project lost its speed");
        assert!(
            transitions[3].lead_secs > 0.0,
            "{name}: the last pair is not joined"
        );

        let (at, past) = (
            curve(&shots(needed), spring, 8.0),
            curve(&shots(needed + 1e-4), spring, 8.0),
        );
        let apart = at
            .step_amounts
            .iter()
            .zip(&past.step_amounts)
            .map(|(at, past)| (at - past).abs())
            .chain(
                at.step_centers
                    .iter()
                    .zip(&past.step_centers)
                    .map(|(at, past)| (at.0 - past.0).abs().max((at.1 - past.1).abs())),
            )
            .fold(0.0, f64::max);
        assert!(
            apart < 0.01,
            "{name}: {apart} apart a tenth of a millisecond on"
        );
    }
}

/// Share of the way from the middle of the picture to its edge within which
/// the pointer keeps the camera on a zoom that has ended, stated here on its
/// own.
const KEEPS_THE_CAMERA_WITHIN: f64 = 0.8;

const FIRST_SPOT: (f64, f64) = (0.3, 0.3);
const SECOND_SPOT: (f64, f64) = (0.7, 0.6);

/// A pointer resting at the first spot until `leaves`, then gliding to the
/// second in 0.6 s, one event a step.
fn pointer_leaving_at(leaves: f64) -> CursorEvents {
    let moves = (0..1_000)
        .map(|step| {
            let secs = step as f64 * STEP_MS / 1000.0;
            let share = ((secs - leaves) / 0.6).clamp(0.0, 1.0);
            let eased = share * share * (3.0 - 2.0 * share);
            CursorMoveEvent {
                active_modifiers: Vec::new(),
                cursor_id: "0".to_string(),
                time_ms: step as f64 * STEP_MS,
                x: FIRST_SPOT.0 + (SECOND_SPOT.0 - FIRST_SPOT.0) * eased,
                y: FIRST_SPOT.1 + (SECOND_SPOT.1 - FIRST_SPOT.1) * eased,
            }
        })
        .collect();
    CursorEvents {
        moves,
        clicks: Vec::new(),
    }
}

/// Two zooms half a second apart, too close for a rest, the first with a
/// fast zoom-out so the project has a speed.
fn zooms_half_a_second_apart(first: ZoomMode, amount: f64, into: Speed) -> [ZoomSegment; 2] {
    let mut segments = [
        segment(Shot {
            start: 1.0,
            end: 3.0,
            amount,
            spot: FIRST_SPOT,
            into: Speed::Normal,
            out: Speed::Fast,
        }),
        segment(Shot {
            start: 3.5,
            end: 6.0,
            amount,
            spot: SECOND_SPOT,
            into,
            out: Speed::Normal,
        }),
    ];
    segments[0].mode = first;
    segments
}

/// The segment the camera is aimed at on every step.
fn aims(timeline: &ZoomTransformTimeline) -> Vec<Option<usize>> {
    (0..timeline.samples.len())
        .map(|step| {
            timeline
                .targets_at(step as f64 * STEP_MS / 1000.0, XY::new(0.5, 0.5))
                .segment
        })
        .collect()
}

/// The first step, from the end of the first zoom to the start of the
/// second, on which the pointer is further from the middle of the picture
/// kept on screen than keeps the camera there; the second zoom's start when
/// there is none.
fn pointer_leaves_the_kept_picture(
    pointer: &CursorEvents,
    amount: f64,
    center: (f64, f64),
) -> usize {
    let middle = |center: f64| (center * (amount - 1.0) + 0.5) / amount;
    let reach = 0.5 / amount * KEEPS_THE_CAMERA_WITHIN;
    let (ends, starts) = (
        (3.0 * 1000.0 / STEP_MS) as usize,
        (3.5 * 1000.0 / STEP_MS) as usize,
    );
    (ends..starts)
        .find(|step| {
            let at = &pointer.moves[*step];
            (at.x - middle(center.0)).abs() > reach || (at.y - middle(center.1)).abs() > reach
        })
        .unwrap_or(starts)
}

/// The longest stretch, in seconds, the pointer is outside what the camera
/// shows.
fn longest_out_of_the_picture(timeline: &ZoomTransformTimeline, pointer: &CursorEvents) -> f64 {
    let mut longest = 0;
    let mut run = 0;
    for (sample, at) in timeline.samples.iter().zip(&pointer.moves) {
        let amount = f64::from(sample.amount);
        let shown = SegmentBounds::from_amount_center(
            amount,
            XY::new(f64::from(sample.center.x), f64::from(sample.center.y)),
        );
        let across = shown.top_left.x + at.x * amount;
        let down = shown.top_left.y + at.y * amount;
        if (0.0..=1.0).contains(&across) && (0.0..=1.0).contains(&down) {
            run = 0;
        } else {
            run += 1;
            longest = longest.max(run);
        }
    }
    longest as f64 * STEP_MS / 1000.0
}

/// Between two zooms too close for a rest, the first stays on screen until
/// the pointer leaves its picture, and at the latest until the second
/// starts; then the camera makes the one move. The amount never leaves the
/// two zooms' own. A project without the pointer's path makes the move as
/// the first zoom ends, and one without a speed zooms out as it always has.
#[test]
fn the_camera_stays_on_a_zoom_until_the_pointer_leaves_its_picture() {
    let step = STEP_MS / 1000.0;
    let (ends, starts) = ((3.0 / step) as usize, (3.5 / step) as usize);
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS {
            for early in [false, true] {
                let spring = ScreenMovementSpring {
                    start_zooms_early: early,
                    ..spring
                };
                for into in EASED {
                    for amount in [2.0, 3.0] {
                        let first = ZoomMode::Manual {
                            x: FIRST_SPOT.0 as f32,
                            y: FIRST_SPOT.1 as f32,
                        };
                        let segments = zooms_half_a_second_apart(first, amount, into);
                        for leaves in [3.0, 3.1, 3.2, 3.4, 3.5, 100.0] {
                            let label = format!(
                                "{rule:?} {name} early {early} into {into:?} at {amount}x, the pointer leaving at {leaves}"
                            );
                            let pointer = pointer_leaving_at(leaves);
                            let timeline =
                                precomputed_with(&segments, spring, 8.0, rule, None, &pointer);
                            let aims = aims(&timeline);
                            let moves_on = aims
                                .iter()
                                .position(|aim| *aim == Some(1))
                                .expect("never aimed at the second zoom");
                            let expected =
                                pointer_leaves_the_kept_picture(&pointer, amount, FIRST_SPOT);
                            assert!(
                                (expected..=expected + 2).contains(&moves_on),
                                "{label}: moved on at step {moves_on}, the pointer left at {expected}"
                            );
                            assert!(
                                aims[ends - 10..moves_on].iter().all(|aim| *aim == Some(0)),
                                "{label}: the first zoom did not stay on screen"
                            );
                            let lowest = timeline.samples[ends - 10..starts + 250]
                                .iter()
                                .map(|sample| f64::from(sample.amount))
                                .fold(f64::MAX, f64::min);
                            assert!(
                                lowest >= amount - REVERSAL_LIMIT,
                                "{label}: the amount dipped to {lowest}"
                            );
                            if into == Speed::Normal && leaves < 4.0 {
                                let out = longest_out_of_the_picture(&timeline, &pointer);
                                assert!(
                                    out <= 0.12,
                                    "{label}: the pointer was out of the picture for {out} s"
                                );
                            }
                        }

                        let no_pointer = precomputed(&segments, spring, 8.0, rule);
                        let moves_on = aims(&no_pointer)
                            .iter()
                            .position(|aim| *aim == Some(1))
                            .unwrap();
                        assert!(
                            (ends..=ends + 1).contains(&moves_on),
                            "{rule:?} {name} early {early}: without a pointer the move began at step {moves_on}"
                        );
                    }
                }

                let mut no_speed = zooms_half_a_second_apart(
                    ZoomMode::Manual {
                        x: FIRST_SPOT.0 as f32,
                        y: FIRST_SPOT.1 as f32,
                    },
                    2.0,
                    Speed::Normal,
                );
                no_speed[0].set_transition_speed(ZoomSide::Out, 1.0);
                let timeline =
                    precomputed_with(&no_speed, spring, 8.0, rule, None, &pointer_leaving_at(3.4));
                assert_eq!(
                    aims(&timeline)[ends + 2],
                    None,
                    "{rule:?} {name} early {early}: a project without a speed kept the first zoom on screen"
                );
            }
        }
    }
}

/// The picture kept on screen after an auto zoom is the one it ended on: the
/// camera's aim does not move until the pointer leaves that picture.
#[test]
fn an_auto_zoom_stays_as_it_ended_until_the_pointer_leaves() {
    let step = STEP_MS / 1000.0;
    let ends = (3.0 / step) as usize;
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS {
            for amount in [2.0, 3.0] {
                let label = format!("{rule:?} {name} at {amount}x");
                let segments = zooms_half_a_second_apart(ZoomMode::Auto, amount, Speed::Normal);
                let pointer = pointer_leaving_at(3.2);
                let timeline = precomputed_with(&segments, spring, 8.0, rule, None, &pointer);
                let aim_at = |step: usize| {
                    timeline.targets_at(step as f64 * STEP_MS / 1000.0, XY::new(0.5, 0.5))
                };
                let ended_on = aim_at(ends - 1);
                assert_eq!(ended_on.segment, Some(0), "{label}");
                let center = (f64::from(ended_on.center.x), f64::from(ended_on.center.y));
                let expected = pointer_leaves_the_kept_picture(&pointer, amount, center);
                let moves_on = aims(&timeline)
                    .iter()
                    .position(|aim| *aim == Some(1))
                    .expect("never aimed at the second zoom");
                assert!(
                    (expected..=expected + 2).contains(&moves_on) && moves_on > ends + 10,
                    "{label}: moved on at step {moves_on}, the pointer left at {expected}"
                );
                for step in ends..moves_on {
                    let kept = aim_at(step);
                    assert_eq!(kept.segment, Some(0), "{label}: step {step}");
                    assert!(
                        (kept.center.x - ended_on.center.x).abs() < 1e-4
                            && (kept.center.y - ended_on.center.y).abs() < 1e-4
                            && kept.amount == ended_on.amount,
                        "{label}: the kept picture moved on step {step}"
                    );
                }
            }
        }
    }
}

/// A split between two clips inside the gap leaves no one pointer path
/// through it, so the camera makes its move as the first zoom ends.
#[test]
fn a_split_between_clips_inside_the_gap_does_not_wait_for_the_pointer() {
    let step = STEP_MS / 1000.0;
    let ends = (3.0 / step) as usize;
    let clips = |pieces: &[(f64, f64)]| clips_with(pieces, Vec::new());
    let first = ZoomMode::Manual {
        x: FIRST_SPOT.0 as f32,
        y: FIRST_SPOT.1 as f32,
    };
    let segments = zooms_half_a_second_apart(first, 2.0, Speed::Normal);
    let pointer = pointer_leaving_at(3.4);
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS {
            let moves_on = |pieces: &[(f64, f64)]| {
                let clips = clips(pieces);
                let timeline =
                    precomputed_with(&segments, spring, 8.0, rule, Some(&clips), &pointer);
                aims(&timeline)
                    .iter()
                    .position(|aim| *aim == Some(1))
                    .unwrap()
            };
            let one_clip = moves_on(&[(0.0, 8.0)]);
            assert!(
                one_clip > ends + 40,
                "{rule:?} {name}: on one clip the move began at step {one_clip}"
            );
            let cut_in_the_gap = moves_on(&[(0.0, 3.2), (3.2, 8.0)]);
            assert!(
                (ends..=ends + 1).contains(&cut_in_the_gap),
                "{rule:?} {name}: across a cut the move began at step {cut_in_the_gap}"
            );
        }
    }
}

fn clips_with(pieces: &[(f64, f64)], transitions: Vec<ClipTransition>) -> TimelineConfiguration {
    TimelineConfiguration::new(cap_project::TimelineConfigurationFields {
        segments: pieces
            .iter()
            .map(|(start, end)| TimelineSegment {
                start: *start,
                end: *end,
                timescale: 1.0,
                ..Default::default()
            })
            .collect(),
        transitions,
        zoom_segments: Vec::new(),
        scene_segments: Vec::new(),
        style_segments: Vec::new(),
        image_segments: Vec::new(),
        shape_segments: Vec::new(),
        mask_segments: Vec::new(),
        text_segments: Vec::new(),
        caption_segments: Vec::new(),
        keyboard_segments: Vec::new(),
        audio_segments: Vec::new(),
        camera3d_segments: Vec::new(),
    })
}

/// Inside a transition between two clips the picture blends two stretches
/// of the recording, so the pointer has no one path through the gap: the
/// camera makes its move as the first zoom ends, on both layers alike.
#[test]
fn a_transition_between_clips_inside_the_gap_does_not_wait_for_the_pointer() {
    let step = STEP_MS / 1000.0;
    let ends = (4.2 / step).round() as usize;
    let moves = (0..1_800)
        .map(|index| {
            let secs = index as f64 * STEP_MS / 1000.0;
            let spot = if secs < 8.0 { FIRST_SPOT } else { SECOND_SPOT };
            CursorMoveEvent {
                active_modifiers: Vec::new(),
                cursor_id: "0".to_string(),
                time_ms: index as f64 * STEP_MS,
                x: spot.0,
                y: spot.1,
            }
        })
        .collect();
    let pointer = CursorEvents {
        moves,
        clicks: Vec::new(),
    };
    let segments = [
        segment(Shot {
            start: 1.0,
            end: 4.2,
            amount: 2.0,
            spot: FIRST_SPOT,
            into: Speed::Fast,
            out: Speed::Normal,
        }),
        segment(Shot {
            start: 4.8,
            end: 7.0,
            amount: 2.0,
            spot: SECOND_SPOT,
            into: Speed::Normal,
            out: Speed::Normal,
        }),
    ];
    let clips = clips_with(
        &[(0.0, 5.0), (8.0, 13.0)],
        vec![ClipTransition {
            segment_index: 1,
            kind: ClipTransitionType::CrossFade,
            duration: 0.5,
        }],
    );
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS {
            let timeline = precomputed_with(&segments, spring, 9.0, rule, Some(&clips), &pointer);
            let moves_on = aims(&timeline)
                .iter()
                .position(|aim| *aim == Some(1))
                .unwrap();
            assert!(
                (ends..=ends + 1).contains(&moves_on),
                "{rule:?} {name}: with a transition in the gap the move began at step {moves_on}"
            );
        }
    }
}

/// A short slow zoom the camera reaches late, because the pointer stays in
/// the zoom before it, still lands inside itself: its move speeds up from
/// where it begins as far as it has to.
#[test]
fn a_short_slow_zoom_moved_to_late_still_lands_inside_itself() {
    let step = STEP_MS / 1000.0;
    let ends = (3.9 / step).round() as usize;
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS {
            for early in [false, true] {
                let spring = ScreenMovementSpring {
                    start_zooms_early: early,
                    ..spring
                };
                let segments = [
                    segment(Shot {
                        start: 1.0,
                        end: 3.0,
                        amount: 2.0,
                        spot: FIRST_SPOT,
                        into: Speed::Normal,
                        out: Speed::Fast,
                    }),
                    segment(Shot {
                        start: 3.5,
                        end: 3.9,
                        amount: 3.0,
                        spot: SECOND_SPOT,
                        into: Speed::Slow,
                        out: Speed::Normal,
                    }),
                ];
                let label = format!("{rule:?} {name} early {early}");
                let pointer = pointer_leaving_at(100.0);
                let timeline = precomputed_with(&segments, spring, 6.0, rule, None, &pointer);
                let into = f64::from(timeline.transitions[1].into);
                assert!(into > 0.5, "{label}: moved in at {into}");
                let at_end = f64::from(timeline.samples[ends].amount);
                assert!(
                    at_end >= 2.85,
                    "{label}: reached {at_end} of 3.0 by the end of the short zoom"
                );
            }
        }
    }
}

/// Zooms that touch or overlap have no gap between them, and keep the
/// hand-over they had before zoom speeds: the zoom-out a slower zoom
/// catches runs at that zoom's speed, nothing waits and nothing is led into.
#[test]
fn touching_and_nested_zooms_keep_the_hand_over_from_before_zoom_speeds() {
    for (name, spring) in SPRINGS {
        for early in [false, true] {
            let lead_in_secs = if early {
                ScreenMovementSpring::EARLY_START_SECS
            } else {
                0.0
            };
            for (inner_start, inner_end, outer_end) in [(2.0, 3.0, 5.0), (3.0, 6.0, 3.0)] {
                let label = format!(
                    "{name} early {early} {inner_start}..{inner_end} after one to {outer_end}"
                );
                let segments = [
                    segment(Shot {
                        start: 1.0,
                        end: outer_end,
                        amount: 2.0,
                        spot: FIRST_SPOT,
                        into: Speed::Normal,
                        out: Speed::Fast,
                    }),
                    segment(Shot {
                        start: inner_start,
                        end: inner_end,
                        amount: 1.5,
                        spot: SECOND_SPOT,
                        into: Speed::Slow,
                        out: Speed::Normal,
                    }),
                ];
                let (transitions, _) = segment_transitions(&segments, spring, lead_in_secs);
                assert_eq!(transitions[1].into, 0.5, "{label}");
                assert_eq!(
                    transitions[0].after, 0.5,
                    "{label}: the zoom-out was not caught"
                );
                assert!(transitions[0].yield_secs.is_infinite(), "{label}");
                assert_eq!(transitions[1].hold_secs, -1.0, "{label}: something waits");
                let early_lead = if early { lead_in_secs / 0.5 } else { -1.0 };
                assert_eq!(transitions[1].lead_secs, early_lead, "{label}: led into");
            }
        }
    }
}

/// A zoom that asks for a slow move in paces the project even when it is
/// too short for one and plays at normal speed: two zooms that close still
/// meet in one move.
#[test]
fn a_short_zoom_that_asks_for_slow_still_paces_the_project() {
    let step = STEP_MS / 1000.0;
    for (name, spring) in SPRINGS {
        let segments = [
            segment(Shot {
                start: 1.0,
                end: 3.0,
                amount: 2.0,
                spot: (0.5, 0.5),
                into: Speed::Normal,
                out: Speed::Normal,
            }),
            segment(Shot {
                start: 3.3,
                end: 3.5,
                amount: 1.5,
                spot: (0.5, 0.5),
                into: Speed::Slow,
                out: Speed::Normal,
            }),
        ];
        let curve = curve(&segments, spring, 6.0);
        let window = &curve.step_amounts[(3.0 / step) as usize..=(3.496 / step).round() as usize];
        let lowest = window.iter().copied().fold(f64::MAX, f64::min);
        let rose = window
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .fold(f64::MIN, f64::max);
        assert!(
            lowest >= 1.5 - REVERSAL_LIMIT && rose <= REVERSAL_LIMIT,
            "{name}: went down to {lowest} and back up by {rose} between the two zooms"
        );
    }
}

// Frozen copy of a3874fbe289163a8965bc0c583e4990c8c8589fd:crates/rendering/src/zoom_spring.rs
// lines 1096-1116 (the transition struct), 2013-2116 (the function working out
// each segment's moves) and 2121-2141 (its landing helper), copied as they are
// with only their names changed. Never edit it to follow a change to the
// timeline: it is what touching, overlapping and nested zooms must keep.

/// How the camera moves into and out of one zoom segment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SegmentTransitionBeforeGapShapes {
    /// Time multiplier of the move into the segment, from the full frame or
    /// from another segment.
    into: f32,
    /// Time multiplier once the segment has ended, until another is aimed at.
    after: f32,
    /// From this time on, a slower zoom about to start takes the gap over at
    /// `yield_rate`; never, when the next zoom is no slower.
    yield_secs: f64,
    yield_rate: f32,
    cut_in: bool,
    cut_out: bool,
    /// How far ahead of its start an early zoom begins moving; negative for a
    /// segment that never starts early.
    lead_secs: f64,
    /// When the segment itself begins: before it, the segment can only be
    /// aimed at by an early zoom.
    start: f64,
}

/// Works out each segment's moves in and out.
///
/// A slowed move in that has no room to land by the end of its segment
/// speeds back up just enough to land inside it, never past normal. An early
/// start counts as room, as far back as the zoom before it leaves free. A
/// segment that cuts on both sides plays as released versions play it and has
/// no speeds of its own.
///
/// A zoom-out that a slower zoom catches before it could land runs at that
/// zoom's speed from the start: the faster speed would only pull the picture
/// most of the way out for the slower one to crawl back in. The share blends
/// back to the segment's own out speed as the gap grows to twice the landing
/// time, so moving a segment never flips the motion at a threshold. Whatever
/// speed is left over then eases down to the slower zoom's just before it
/// starts: a zoom that began while the gap still ran faster would lurch in
/// at that speed before settling to its own.
fn segment_transitions_before_gap_shapes(
    zoom_segments: &[ZoomSegment],
    spring: ScreenMovementSpring,
    lead_in_secs: f64,
) -> Vec<SegmentTransitionBeforeGapShapes> {
    let mut normal_landing_secs = None;
    let mut landing_secs = || {
        *normal_landing_secs.get_or_insert_with(|| spring_landing_secs_before_gap_shapes(spring))
    };

    let mut free_from = 0.0f64;
    let mut transitions: Vec<SegmentTransitionBeforeGapShapes> = zoom_segments
        .iter()
        .map(|segment| {
            let cut_in = segment.cuts(ZoomSide::In);
            let cut_out = segment.cuts(ZoomSide::Out);
            let length = segment.end - segment.start;
            let room_before = if lead_in_secs > 0.0 {
                (segment.start - free_from).max(0.0)
            } else {
                0.0
            };
            // A zoom that cuts on both sides holds off early starts until its
            // snap window has passed.
            free_from = free_from.max(if segment.cuts_both_sides() {
                segment.end + INSTANT_SNAP_WINDOW_SECS
            } else {
                segment.end
            });
            let into = match segment.transition_speed(ZoomSide::In) {
                _ if cut_in => 1.0,
                speed if speed < 1.0 && length.is_finite() && length > 0.0 => {
                    let landing = landing_secs();
                    let with_full_lead = (landing - lead_in_secs).max(0.0) / length;
                    let with_room_before = landing / (length + room_before);
                    speed.max(with_full_lead.max(with_room_before).min(1.0))
                }
                speed => speed,
            };
            let after = if cut_out {
                1.0
            } else {
                segment.transition_speed(ZoomSide::Out)
            };
            let released_cut = segment.cuts_both_sides();
            let (into, after) = (into as f32, after as f32);
            SegmentTransitionBeforeGapShapes {
                into,
                after,
                yield_secs: f64::INFINITY,
                yield_rate: into,
                cut_in: cut_in && !released_cut,
                cut_out: cut_out && !released_cut,
                lead_secs: if lead_in_secs > 0.0 && !cut_in {
                    lead_in_secs / f64::from(into)
                } else {
                    -1.0
                },
                start: segment.start,
            }
        })
        .collect();

    let omega = f64::from((spring.stiffness / spring.mass.max(0.001)).sqrt());
    let mut next: Option<(&ZoomSegment, SegmentTransitionBeforeGapShapes)> = None;
    for (segment, transition) in zoom_segments.iter().zip(transitions.iter_mut()).rev() {
        if let Some((next_segment, next_transition)) = next
            && !segment.cuts(ZoomSide::Out)
            && !next_segment.cuts(ZoomSide::In)
            && next_transition.into < transition.after
        {
            let slower = f64::from(next_transition.into);
            let moves_from = next_segment.start - next_transition.lead_secs.max(0.0);
            let settle = landing_secs() / f64::from(transition.after);
            let own_share = ((moves_from - segment.end) / settle - 1.0).clamp(0.0, 1.0);
            if !own_share.is_nan() {
                let ratio = f64::from(transition.after) / slower;
                transition.after = (slower * ratio.powf(own_share)) as f32;
                let easing_secs = (f64::from(transition.after) / slower).ln() / omega;
                if easing_secs.is_finite() && easing_secs > 0.0 {
                    transition.yield_secs = moves_from - easing_secs - STEP_MS / 1000.0;
                    transition.yield_rate = next_transition.into;
                }
            }
        }
        next = Some((segment, *transition));
    }
    transitions
}

/// Seconds the project's zoom spring takes, at normal speed, to cover
/// [`LANDING_FRACTION`] of a step from rest, measured on the same 8 ms steps
/// the timeline integrates with.
fn spring_landing_secs_before_gap_shapes(spring: ScreenMovementSpring) -> f64 {
    const MAX_STEPS: usize = 2_000;
    let mut sim = SpringMassDamperSimulation::new(SpringMassDamperSimulationConfig {
        tension: spring.stiffness,
        mass: spring.mass,
        friction: spring.damping,
    });
    sim.set_position(XY::new(0.0, 0.0));
    sim.set_velocity(XY::new(0.0, 0.0));
    sim.set_target_position(XY::new(1.0, 0.0));
    for step in 1..=MAX_STEPS {
        sim.run(STEP_MS as f32);
        if sim.position.x >= LANDING_FRACTION {
            return step as f64 * STEP_MS / 1000.0;
        }
    }
    MAX_STEPS as f64 * STEP_MS / 1000.0
}

/// Zooms that touch, overlap, or start while an earlier zoom is still on
/// screen have no gap between them, and keep the moves they had before gaps
/// were given their shapes, whatever their speeds: nothing is joined, capped
/// or held.
#[test]
fn zooms_without_a_gap_keep_the_moves_from_before_gap_shapes() {
    let layouts: [(&str, [(f64, f64); 3]); 5] = [
        (
            "one inside another, then one overlapping the outer",
            [(1.0, 4.5), (2.0, 3.2), (3.8, 4.7)],
        ),
        (
            "three overlapping in a row",
            [(1.0, 3.0), (2.5, 4.5), (4.0, 6.0)],
        ),
        ("three touching", [(1.0, 3.0), (3.0, 5.0), (5.0, 7.0)]),
        ("two inside one", [(1.0, 6.0), (2.0, 3.0), (3.5, 4.5)]),
        (
            "one inside another, then one touching the outer",
            [(1.0, 4.0), (1.5, 2.5), (4.0, 5.5)],
        ),
    ];
    let speeds: [Option<f64>; 5] = [Some(0.25), Some(0.5), Some(1.0), Some(2.0), None];
    let mut failures = Vec::new();
    let mut checked = 0;
    for (layout, spans) in layouts {
        let mut reach = f64::NEG_INFINITY;
        for pair in spans.windows(2) {
            reach = reach.max(pair[0].1);
            assert!(pair[1].0 <= reach, "{layout}: has a gap");
        }
        for (name, spring) in SPRINGS {
            for early in [false, true] {
                let lead_in_secs = if early {
                    ScreenMovementSpring::EARLY_START_SECS
                } else {
                    0.0
                };
                for choice in 0..speeds.len().pow(6) {
                    let pick = |side: usize| {
                        speeds[(choice / speeds.len().pow(side as u32)) % speeds.len()]
                    };
                    let segments: Vec<ZoomSegment> = spans
                        .iter()
                        .enumerate()
                        .map(|(index, (start, end))| {
                            let mut zoom = segment(Shot {
                                start: *start,
                                end: *end,
                                amount: 2.0 + index as f64 * 0.25,
                                spot: SPOTS[1].0,
                                into: Speed::Normal,
                                out: Speed::Normal,
                            });
                            for (offset, side) in
                                [ZoomSide::In, ZoomSide::Out].into_iter().enumerate()
                            {
                                match pick(index * 2 + offset) {
                                    Some(speed) => zoom.set_transition_speed(side, speed),
                                    None => zoom.set_cut(side, true),
                                }
                            }
                            zoom
                        })
                        .collect();
                    let expected =
                        segment_transitions_before_gap_shapes(&segments, spring, lead_in_secs);
                    let (transitions, _) = segment_transitions(&segments, spring, lead_in_secs);
                    let fields = |into: f32,
                                  after: f32,
                                  yield_secs: f64,
                                  yield_rate: f32,
                                  cuts: (bool, bool),
                                  lead_secs: f64,
                                  start: f64| {
                        (into, after, yield_secs, yield_rate, cuts, lead_secs, start)
                    };
                    let got: Vec<_> = transitions
                        .iter()
                        .map(|t| {
                            fields(
                                t.into,
                                t.after,
                                t.yield_secs,
                                t.yield_rate,
                                (t.cut_in, t.cut_out),
                                t.lead_secs,
                                t.start,
                            )
                        })
                        .collect();
                    let expected: Vec<_> = expected
                        .iter()
                        .map(|t| {
                            fields(
                                t.into,
                                t.after,
                                t.yield_secs,
                                t.yield_rate,
                                (t.cut_in, t.cut_out),
                                t.lead_secs,
                                t.start,
                            )
                        })
                        .collect();
                    checked += 1;
                    if got != expected || transitions.iter().any(|t| t.hold_secs != -1.0) {
                        failures.push(format!(
                            "{layout}, {name}, early {early}, speeds {:?}: {got:?} against {expected:?}",
                            (0..6).map(pick).collect::<Vec<_>>()
                        ));
                    }
                }
            }
        }
    }
    report(failures, checked);
}

/// The speed bound has to see what it is there for: a move that stops dead
/// for one step fails it at every speed and travel, wherever the move is
/// fast enough for the stop to show, and the same move left alone passes.
#[test]
fn the_speed_bound_sees_a_dead_stop_anywhere_in_a_move() {
    let mut stops = 0;
    for (name, spring) in SPRINGS {
        for rate in [0.5, 1.0, 2.0] {
            for travel in [0.5f32, 1.0] {
                let path = |stopped_at: Option<usize>| {
                    let mut sim =
                        SpringMassDamperSimulation::new(SpringMassDamperSimulationConfig {
                            tension: spring.stiffness,
                            mass: spring.mass,
                            friction: spring.damping,
                        });
                    sim.set_position(XY::new(2.0, 0.0));
                    sim.set_velocity(XY::new(0.0, 0.0));
                    sim.set_target_position(XY::new(2.0 - travel, 0.0));
                    let mut amounts = vec![2.0, 2.0];
                    for step in 1..400 {
                        if stopped_at == Some(step) {
                            sim.set_velocity(XY::new(0.0, 0.0));
                        }
                        sim.run((STEP_MS * rate) as f32);
                        amounts.push(f64::from(sim.position.x));
                    }
                    amounts
                };
                let judge = |amounts: &[f64]| {
                    let targets = vec![f64::from(2.0 - travel); amounts.len()];
                    let cuts = vec![false; amounts.len()];
                    speed_step(amounts, &targets, &cuts, 2.0, spring).0
                };
                let alone = path(None);
                let share = judge(&alone);
                assert!(
                    share < 0.9,
                    "{name} rate {rate} travel {travel}: a clean move reads {share}"
                );
                for stopped_at in 3..200 {
                    let seen = (alone[stopped_at + 1] - alone[stopped_at]).abs() >= 2.5e-4;
                    if !seen {
                        continue;
                    }
                    let share = judge(&path(Some(stopped_at)));
                    assert!(
                        share > 1.0,
                        "{name} rate {rate} travel {travel}: a dead stop at step {stopped_at} reads {share}"
                    );
                    stops += 1;
                }
            }
        }
    }
    assert!(stops > 500, "only {stops} dead stops tried");
}

/// Switches off the cut an instant out makes under a lead-in until dropped,
/// however the code between leaves.
struct WithoutCutOutUnderLead;

impl WithoutCutOutUnderLead {
    fn new() -> Self {
        WITHOUT_CUT_OUT_UNDER_LEAD.with(|without| without.set(true));
        Self
    }
}

impl Drop for WithoutCutOutUnderLead {
    fn drop(&mut self) {
        WITHOUT_CUT_OUT_UNDER_LEAD.with(|without| without.set(false));
    }
}

fn sample_bits(
    segments: &[ZoomSegment],
    spring: ScreenMovementSpring,
    duration: f64,
) -> Vec<[u32; 5]> {
    let mut timeline = ZoomTransformTimeline::new(
        segments,
        None,
        &CursorEvents::default(),
        spring,
        duration,
        None,
    );
    timeline.precompute();
    timeline
        .samples
        .iter()
        .map(|sample| {
            [
                sample.amount.to_bits(),
                sample.center.x.to_bits(),
                sample.center.y.to_bits(),
                sample.activity.to_bits(),
                u32::from(sample.snapped),
            ]
        })
        .collect()
}

/// The cut an instant out makes under a lead-in is reached only through a
/// segment that cuts on its way out alone, which takes a stored `instantOut`.
/// Every other pairing gives the same samples, bit for bit, with that cut
/// taken out of the step.
#[test]
fn only_a_zoom_that_cuts_out_alone_reaches_the_cut_under_a_lead_in() {
    let cuts_out_alone =
        |(into, out): (Speed, Speed)| out == Speed::Instant && into != Speed::Instant;
    let mut without_a_cut_out = 0;
    let mut changed_by_the_cut = 0;
    for (name, spring) in SPRINGS {
        for early in [false, true] {
            let spring = ScreenMovementSpring {
                start_zooms_early: early,
                ..spring
            };
            for gap in [0.0, 0.1, 0.3, 2.0] {
                for first in sides() {
                    for second in sides() {
                        let pairing = Pairing {
                            first,
                            second,
                            gap,
                            amounts: (2.0, 1.5),
                            spots: SPOTS[1],
                        };
                        let segments = pairing.segments();
                        let with = sample_bits(&segments, spring, pairing.duration());
                        let without = {
                            let _switched_off = WithoutCutOutUnderLead::new();
                            sample_bits(&segments, spring, pairing.duration())
                        };
                        if cuts_out_alone(first) || cuts_out_alone(second) {
                            changed_by_the_cut += usize::from(with != without);
                        } else {
                            without_a_cut_out += 1;
                            assert!(
                                with == without,
                                "{} early {early}: samples depend on the cut under a lead-in",
                                pairing.label(name)
                            );
                        }
                    }
                }
            }
        }
    }
    assert_eq!(without_a_cut_out, 2_704);
    assert!(
        changed_by_the_cut > 0,
        "the switch did nothing, so the comparison shows nothing"
    );
}

/// The step asks whether the zoom aimed at has begun, and the targets decide
/// whether a zoom is active or only led into. Both have to read the same
/// bound of the segment under either rule, on every step, also where a zoom
/// starts exactly on one.
#[test]
fn a_zoom_aimed_at_has_not_begun_exactly_while_it_is_only_led_into() {
    let on_step = |steps: f64| steps * STEP_MS / 1000.0;
    let mut led_into = 0;
    let mut begun = 0;
    for rule in [FollowRule::BoxMiddle, FollowRule::TimeWeighted] {
        for (name, spring) in SPRINGS {
            let spring = ScreenMovementSpring {
                start_zooms_early: true,
                ..spring
            };
            for gap_steps in [0.0, 13.0, 37.5, 250.0] {
                let segments = [
                    segment(Shot {
                        start: on_step(125.0),
                        end: on_step(375.0),
                        amount: 2.0,
                        spot: (0.3, 0.4),
                        into: Speed::Slow,
                        out: Speed::Fast,
                    }),
                    segment(Shot {
                        start: on_step(375.0 + gap_steps),
                        end: on_step(700.0 + gap_steps),
                        amount: 1.5,
                        spot: (0.7, 0.6),
                        into: Speed::Normal,
                        out: Speed::Normal,
                    }),
                ];
                let timeline = precomputed(&segments, spring, 9.0, rule);
                for step in 0..timeline.samples.len() {
                    let secs = step as f64 * STEP_MS / 1000.0;
                    let Some(aimed_at) = timeline.targets_at(secs, XY::new(0.5, 0.5)).segment
                    else {
                        continue;
                    };
                    let active = match rule {
                        FollowRule::BoxMiddle => timeline.segment_index.active_at(secs),
                        FollowRule::TimeWeighted => timeline.segment_index.active_from(secs),
                    };
                    let only_led_into = active.is_none();
                    assert_eq!(
                        rule.not_yet_begun(secs, timeline.transitions[aimed_at].start),
                        only_led_into,
                        "{rule:?} {name} gap {gap_steps} steps at {secs} s"
                    );
                    led_into += usize::from(only_led_into);
                    begun += usize::from(!only_led_into);
                }
            }
        }
    }
    assert!(led_into > 500 && begun > 5_000, "{led_into} {begun}");
}

/// Prints curves as CSV for plotting when `CAP_ZOOM_CURVES` is set:
/// `CURVE,<case>,<spring>,<frame>,<secs>,<amount>,<centre x>,<centre y>,<cut>`.
#[test]
fn curves_as_csv() {
    if std::env::var_os("CAP_ZOOM_CURVES").is_none() {
        return;
    }
    let shot =
        |start: f64, end: f64, amount: f64, spot: (f64, f64), into: Speed, out: Speed| Shot {
            start,
            end,
            amount,
            spot,
            into,
            out,
        };
    let middle = (0.5, 0.5);
    let (left, right) = ((0.2, 0.3), (0.8, 0.7));
    use Speed::{Fast, Instant, Normal, Slow};
    let cases: Vec<(&str, Vec<Shot>)> = vec![
        (
            "fast-then-slow-gap-0.1",
            vec![
                shot(1.0, 3.0, 2.0, middle, Fast, Fast),
                shot(3.1, 6.0, 1.5, middle, Slow, Slow),
            ],
        ),
        (
            "slow-then-fast-gap-0.1",
            vec![
                shot(1.0, 3.0, 2.0, middle, Slow, Slow),
                shot(3.1, 6.0, 1.5, middle, Fast, Fast),
            ],
        ),
        (
            "normal-then-slow-gap-0.1",
            vec![
                shot(1.0, 3.0, 2.0, middle, Normal, Normal),
                shot(3.1, 6.0, 1.5, middle, Slow, Slow),
            ],
        ),
        (
            "fast-then-slow-gap-0.2",
            vec![
                shot(1.0, 3.0, 2.0, middle, Fast, Fast),
                shot(3.2, 6.0, 1.5, middle, Slow, Slow),
            ],
        ),
        (
            "fast-then-slow-gap-0.3",
            vec![
                shot(1.0, 3.0, 2.0, middle, Fast, Fast),
                shot(3.3, 6.0, 1.5, middle, Slow, Slow),
            ],
        ),
        (
            "pan-same-amount-slow",
            vec![
                shot(1.0, 3.0, 2.0, left, Slow, Slow),
                shot(3.0, 6.0, 2.0, right, Slow, Slow),
            ],
        ),
        (
            "pan-same-amount-normal",
            vec![
                shot(1.0, 3.0, 2.0, left, Normal, Normal),
                shot(3.0, 6.0, 2.0, right, Normal, Normal),
            ],
        ),
        (
            "pan-same-amount-fast",
            vec![
                shot(1.0, 3.0, 2.0, left, Fast, Fast),
                shot(3.0, 6.0, 2.0, right, Fast, Fast),
            ],
        ),
        (
            "pan-other-amount-slow",
            vec![
                shot(1.0, 3.0, 2.0, left, Slow, Slow),
                shot(3.0, 6.0, 1.5, right, Slow, Slow),
            ],
        ),
        (
            "fast-in-slow-out",
            vec![shot(1.0, 3.0, 2.0, right, Fast, Slow)],
        ),
        (
            "slow-in-fast-out",
            vec![shot(1.0, 3.0, 2.0, right, Slow, Fast)],
        ),
        (
            "instant-in-slow-out",
            vec![shot(1.0, 3.0, 2.0, right, Instant, Slow)],
        ),
        (
            "slow-in-instant-out",
            vec![shot(1.0, 3.0, 2.0, right, Slow, Instant)],
        ),
        (
            "instant-in-instant-out",
            vec![shot(1.0, 3.0, 2.0, right, Instant, Instant)],
        ),
        (
            "normal-in-normal-out",
            vec![shot(1.0, 3.0, 2.0, right, Normal, Normal)],
        ),
    ];
    let expressible = sides();
    for (case, shots) in cases {
        if !shots
            .iter()
            .all(|shot| expressible.contains(&(shot.into, shot.out)))
        {
            continue;
        }
        let segments: Vec<ZoomSegment> = shots.into_iter().map(segment).collect();
        for (name, spring) in SPRINGS {
            let curve = curve(&segments, spring, 8.0);
            for (frame, amount) in curve.amounts.iter().enumerate() {
                println!(
                    "CURVE,{case},{name},{frame},{:.4},{amount:.5},{:.5},{:.5},{}",
                    frame as f64 / FPS,
                    curve.centers[frame].0,
                    curve.centers[frame].1,
                    u8::from(curve.cuts[frame]),
                );
            }
        }
    }
}
