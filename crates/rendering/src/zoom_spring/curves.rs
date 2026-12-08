//! The camera's path through every pairing of zoom speeds, read the way a
//! viewer gets it, 60 frames a second through `sample`, and on the 8 ms steps
//! every frame is blended from.
//!
//! Brakes and kicks are judged on the steps: a velocity that changes in one
//! step stands out there against both neighbours, while at 60 frames a second
//! a fast spring starting between two frames reaches full speed within two
//! of them and reads the same as a kick.

use cap_project::GlideDirection;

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

struct Curve {
    /// Zoom amount of every frame, as `sample` hands it to the renderer.
    amounts: Vec<f64>,
    centers: Vec<(f64, f64)>,
    /// Frames motion effects are told follow a cut.
    cuts: Vec<bool>,
    step_amounts: Vec<f64>,
    step_centers: Vec<(f64, f64)>,
    step_cuts: Vec<bool>,
}

fn curve(segments: &[ZoomSegment], spring: ScreenMovementSpring, duration: f64) -> Curve {
    let mut timeline = ZoomTransformTimeline::new(
        segments,
        None,
        &CursorEvents::default(),
        spring,
        duration,
        None,
    );
    timeline.precompute();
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
    }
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

/// A zoom-out that a slower zoom catches before it could land moves exactly
/// as if it had left at that zoom's speed, so at normal speed it is the
/// motion two default zooms that close have always had.
#[test]
fn a_zoom_out_caught_before_it_lands_leaves_at_the_speed_of_the_zoom_that_catches_it() {
    for (name, spring) in SPRINGS {
        for slower in [Speed::Slow, Speed::Normal] {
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
                        into: slower,
                        out: slower,
                    }),
                ];
                curve(&segments, spring, 8.0)
            };
            let (caught, left_slower) = (run(Speed::Fast), run(slower));
            assert_eq!(
                caught.step_amounts, left_slower.step_amounts,
                "{name}: fast out caught by {slower:?}"
            );
            assert_eq!(
                caught.step_centers, left_slower.step_centers,
                "{name}: fast out caught by {slower:?}"
            );
        }
    }
}

/// With room to land well before the next zoom, a zoom-out runs at its own
/// out speed, whatever the next zoom's speed.
#[test]
fn a_zoom_out_with_room_to_land_keeps_its_own_speed() {
    for (name, spring) in SPRINGS {
        let landing = spring_landing_secs(spring);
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
                    start: 3.0 + landing + 0.3,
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

/// A slow zoom that starts once a fast zoom-out has all but landed moves in
/// as it would from rest. Left at the zoom-out's speed, the gap made it lurch
/// in several times too fast before easing down to its own.
#[test]
fn a_slow_zoom_after_a_fast_zoom_out_starts_at_its_own_speed() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, spring) in SPRINGS {
        let landing = spring_landing_secs(spring);
        for gap in [0.6, 0.8, 1.0, 1.2, 1.5, 2.5].map(|share| landing * share) {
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
/// project saved by a released version can.
#[test]
fn an_instant_out_cuts_before_an_early_zoom_takes_over() {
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
            curve(&segments, spring, 9.0)
        };
        let left = (3.0 * 1000.0 / STEP_MS).round() as usize;
        for (into, gap) in [
            (Speed::Slow, 0.5),
            (Speed::Slow, 0.1),
            (Speed::Normal, 0.3),
            (Speed::Normal, 0.1),
            (Speed::Fast, 0.1),
        ] {
            let label = format!("{name} into {into:?} after a {gap} s gap");
            let curve = run(into, gap);
            let cut_steps: Vec<usize> = curve
                .step_cuts
                .iter()
                .enumerate()
                .filter_map(|(step, cut)| cut.then_some(step))
                .collect();
            assert_eq!(cut_steps, vec![left + 1], "{label}: cut steps");
            assert!(
                curve.step_amounts[left] > 1.99 && curve.step_amounts[left + 1] == 1.0,
                "{label}: the cut moved {} to {}",
                curve.step_amounts[left],
                curve.step_amounts[left + 1]
            );
            let fell = curve.step_amounts[left + 1..left + 300]
                .windows(2)
                .map(|pair| pair[0] - pair[1])
                .fold(f64::MIN, f64::max);
            assert!(fell < 1e-4, "{label}: fell {fell} while moving in");
            assert!(
                curve.step_amounts[left + 300] > 1.79,
                "{label}: reached {}",
                curve.step_amounts[left + 300]
            );
        }

        let touching = run(Speed::Slow, 0.0);
        assert!(
            !touching.step_cuts.iter().any(|cut| *cut),
            "{name}: touching zooms cut"
        );
        let lowest = touching.step_amounts[left..left + 300]
            .iter()
            .copied()
            .fold(f64::MAX, f64::min);
        assert!(
            lowest > 1.8 - 2e-3,
            "{name}: touching zooms dipped to {lowest}"
        );
    }
}

/// Every gap between two zooms, 8 ms apart from touching to two and a half
/// landing times, for every out speed into every in speed, bounded in
/// absolute terms: the on-screen speed never changes in one step by more
/// than a spring at the faster of the two speeds can change it plus one step
/// of the rate, and the lowest point of the gap moves by no more than 0.08
/// when the next zoom moves by one step. An instant out is left out of the
/// second: it cuts to the full frame as soon as the zooms stop touching. A
/// neighbour ratio is no use here: it misreads every step where the
/// acceleration passes through zero.
#[test]
fn every_gap_length_stays_inside_what_the_spring_and_the_rate_can_do() {
    let step = STEP_MS / 1000.0;
    let mut failures = Vec::new();
    let mut checked = 0;
    for (name, spring) in SPRINGS {
        let omega = f64::from((spring.stiffness / spring.mass).sqrt());
        let slew = (omega * step).exp();
        let gaps = (2.5 * spring_landing_secs(spring) / step).ceil() as usize;
        let ends = (3.0 / step).round() as usize;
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
                    let pull = (fastest * omega * step).powi(2);
                    let drag = 2.0 * fastest * omega * step + slew - 1.0;
                    let mut lowest_before: Option<f64> = None;
                    for gap_steps in 0..=gaps {
                        let pairing = Pairing {
                            first: (Speed::Normal, out),
                            second: (into, Speed::Normal),
                            gap: (gap_steps as f64 + 0.5) * step,
                            amounts: (2.0, 1.5),
                            spots: SPOTS[0],
                        };
                        let label = format!("{} early {early}", pairing.label(name));
                        let curve = curve(&pairing.segments(), spring, pairing.duration());
                        checked += 1;

                        let amounts = &curve.step_amounts;
                        let last = amounts.len() - 1;
                        if amounts
                            .iter()
                            .any(|amount| !(1.0..=2.0 + 1e-3).contains(amount))
                        {
                            failures.push(format!("{label}: amount left 1.0..2.0"));
                        }
                        let mut worst = (0.0, 0);
                        for at in 1..last - 1 {
                            let around = at.saturating_sub(2)..=(at + 2).min(last);
                            if curve.step_cuts[around].iter().any(|cut| *cut)
                                || amounts[at] == 1.0
                                || amounts[at + 1] == 1.0
                            {
                                continue;
                            }
                            let (before, after) =
                                (amounts[at] - amounts[at - 1], amounts[at + 1] - amounts[at]);
                            let allowed = pull + drag * before.abs().max(after.abs()) + 1e-5;
                            let share = (after - before).abs() / allowed;
                            if share > worst.0 {
                                worst = (share, at);
                            }
                        }
                        if worst.0 > 1.0 {
                            failures.push(format!(
                                "{label}: speed changed {:.2}x what the spring and the rate allow at {:.3} s",
                                worst.0,
                                worst.1 as f64 * step
                            ));
                        }

                        let lowest = amounts[ends..ends + gap_steps + 250]
                            .iter()
                            .copied()
                            .fold(f64::MAX, f64::min);
                        if let Some(before) = lowest_before
                            && out != Speed::Instant
                            && (lowest - before).abs() > 0.08
                        {
                            failures.push(format!(
                                "{label}: the lowest point jumped from {before} to {lowest} for one step of gap"
                            ));
                        }
                        lowest_before = Some(lowest);
                    }
                }
            }
        }
    }
    report(failures, checked);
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
                        WITHOUT_CUT_OUT_UNDER_LEAD.with(|without| without.set(true));
                        let without = sample_bits(&segments, spring, pairing.duration());
                        WITHOUT_CUT_OUT_UNDER_LEAD.with(|without| without.set(false));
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
    assert!(without_a_cut_out >= 2_000, "{without_a_cut_out}");
    assert!(
        changed_by_the_cut > 0,
        "the switch did nothing, so the comparison shows nothing"
    );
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
