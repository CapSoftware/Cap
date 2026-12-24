//! The label tooltip for a row of icon buttons: one tooltip for the whole row,
//! so two labels never show at once.
//!
//! Pointer hover waits [`INTENT`] before the first label opens, so a pass
//! across the row opens nothing. Once a label has shown, the row stays warm
//! for [`GRACE`] after the pointer leaves it: the next button's label opens at
//! once, gliding over from a near neighbour or fading in quickly at a distant
//! one, never closing and reopening. Every value eases from where it is, so
//! leaving mid-open reverses smoothly. Under reduced motion only the opacity
//! animates.

use std::time::{Duration, Instant};

pub const OPEN: Duration = Duration::from_millis(150);
pub const CLOSE: Duration = Duration::from_millis(110);
pub const SWAP: Duration = Duration::from_millis(100);
pub const INTENT: Duration = Duration::from_millis(250);
pub const GRACE: Duration = Duration::from_millis(400);
/// How long the tooltip holds after the pointer leaves a button before it
/// starts closing: crossing the gap to a neighbour must not dim the label.
pub const LINGER: Duration = Duration::from_millis(60);
/// The farthest the tooltip glides to a new button; past this it fades in
/// at the new one instead of sliding across the row.
pub const GLIDE_MAX: f32 = 64.;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Tween {
    from: f32,
    to: f32,
    since: Instant,
    duration: Duration,
}

impl Tween {
    fn rest(value: f32, now: Instant) -> Self {
        Self {
            from: value,
            to: value,
            since: now,
            duration: Duration::ZERO,
        }
    }

    fn at(&self, now: Instant) -> (f32, bool) {
        if self.duration.is_zero() {
            return (self.to, false);
        }
        let t = (now.saturating_duration_since(self.since).as_secs_f32()
            / self.duration.as_secs_f32())
        .clamp(0., 1.);
        let eased = 1. - (1. - t).powi(3);
        (self.from + (self.to - self.from) * eased, t < 1.)
    }

    fn retarget(&mut self, to: f32, duration: Duration, now: Instant) {
        let current = self.at(now).0;
        *self = Self {
            from: current,
            to,
            since: now,
            duration,
        };
    }
}

/// Where a button's tooltip sits: the centre of its icon and the width of
/// its label bubble.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub center: f32,
    pub width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub shown: usize,
    /// The label fading out after a glide, with its opacity.
    pub previous: Option<(usize, f32)>,
    /// 0 closed, 1 open: the tooltip's opacity and slide.
    pub open: f32,
    pub center: f32,
    pub width: f32,
    pub animating: bool,
}

pub struct HoverLabel {
    target: Option<usize>,
    pending: Option<Instant>,
    leaving: Option<Instant>,
    shown: Option<usize>,
    previous: Option<(usize, Instant)>,
    open: Tween,
    center: Tween,
    width: Tween,
    warm_until: Option<Instant>,
    reduce_motion: bool,
}

impl HoverLabel {
    pub fn new(now: Instant) -> Self {
        Self {
            target: None,
            pending: None,
            leaving: None,
            shown: None,
            previous: None,
            open: Tween::rest(0., now),
            center: Tween::rest(0., now),
            width: Tween::rest(0., now),
            warm_until: None,
            reduce_motion: false,
        }
    }

    pub fn set_reduce_motion(&mut self, reduce: bool) {
        self.reduce_motion = reduce;
    }

    /// The button under the pointer or holding keyboard focus. `immediate`
    /// skips the intent delay, for focus.
    pub fn set_target(
        &mut self,
        target: Option<usize>,
        immediate: bool,
        now: Instant,
        geometry: impl Fn(usize) -> Geometry,
    ) {
        if target == self.target {
            return;
        }
        self.target = target;
        let Some(slot) = target else {
            self.pending = None;
            if self.open.to > 0. {
                self.warm_until = Some(now + LINGER + GRACE);
                self.leaving = Some(now);
            } else {
                self.open = Tween::rest(0., now);
            }
            return;
        };
        self.leaving = None;

        let next = geometry(slot);
        let visible = self.open.at(now).0 > 0.;
        let warm = self.warm_until.is_some_and(|until| now < until);
        let opens = self.open.to > 0. || warm || immediate;
        let glides = visible
            && !self.reduce_motion
            && self.shown.is_some_and(|shown| shown != slot)
            && (self.center.at(now).0 - next.center).abs() <= GLIDE_MAX;
        self.previous = self
            .shown
            .filter(|old| glides && *old != slot)
            .map(|old| (old, now));
        if glides {
            self.center.retarget(next.center, OPEN, now);
            self.width.retarget(next.width, OPEN, now);
        } else {
            self.center = Tween::rest(next.center, now);
            self.width = Tween::rest(next.width, now);
            if visible && opens {
                // A jump across the row: start the new label faded out so it
                // fades in where it now is.
                self.open = Tween::rest(0., now);
                self.open.retarget(1., SWAP, now);
            }
        }
        self.shown = Some(slot);

        if opens {
            self.pending = None;
            if self.open.to < 1. {
                self.open.retarget(1., OPEN, now);
            }
        } else {
            self.pending = Some(now);
            self.open = Tween::rest(0., now);
        }
    }

    /// The tooltip to draw now, if any.
    pub fn frame(&mut self, now: Instant) -> Option<Frame> {
        let shown = self.shown?;
        if let Some(since) = self.pending
            && now.saturating_duration_since(since) >= INTENT
        {
            self.pending = None;
            self.open.retarget(1., OPEN, since + INTENT);
        }
        if let Some(since) = self.leaving
            && now.saturating_duration_since(since) >= LINGER
        {
            self.leaving = None;
            self.open.retarget(0., CLOSE, since + LINGER);
        }
        let (open, fading) = self.open.at(now);
        let (center, gliding) = self.center.at(now);
        let (width, sizing) = self.width.at(now);
        let waiting = self.pending.is_some() || self.leaving.is_some();
        if self.target.is_none() && !waiting && !fading && open <= 0. {
            self.shown = None;
            self.previous = None;
            return None;
        }
        let previous = self.previous.and_then(|(slot, since)| {
            let t = now.saturating_duration_since(since).as_secs_f32() / SWAP.as_secs_f32();
            (t < 1.).then_some((slot, 1. - t))
        });
        if previous.is_none() {
            self.previous = None;
        }
        Some(Frame {
            shown,
            previous,
            open,
            center,
            width,
            animating: fading || gliding || sizing || waiting || previous.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(slot: usize) -> Geometry {
        Geometry {
            center: if slot == 0 {
                30.
            } else {
                200. + 24. * slot as f32
            },
            width: 60. + slot as f32,
        }
    }

    fn at(label: &mut HoverLabel, now: Instant) -> Frame {
        label.frame(now).expect("a tooltip")
    }

    #[test]
    fn a_quick_pass_across_the_row_opens_nothing() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        for (step, slot) in [1, 2, 3, 4].into_iter().enumerate() {
            let now = start + Duration::from_millis(40 * step as u64);
            label.set_target(Some(slot), false, now, geometry);
            assert_eq!(at(&mut label, now).open, 0.);
        }
        let leave = start + Duration::from_millis(160);
        label.set_target(None, false, leave, geometry);
        assert!(label.frame(leave + INTENT).is_none());
        label.set_target(Some(2), false, leave + INTENT, geometry);
        assert_eq!(at(&mut label, leave + INTENT).open, 0.);
    }

    #[test]
    fn the_first_label_waits_for_intent_then_opens_under_its_button() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_target(Some(2), false, start, geometry);
        let waiting = at(&mut label, start + INTENT / 2);
        assert_eq!(waiting.open, 0.);
        assert!(waiting.animating);
        let opened = at(&mut label, start + INTENT + OPEN * 2);
        assert_eq!(
            (opened.open, opened.center, opened.width),
            (1., geometry(2).center, geometry(2).width)
        );
        assert!(!opened.animating);
    }

    #[test]
    fn a_neighbour_opens_at_once_and_the_tooltip_glides_with_a_crossfade() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_target(Some(2), false, start, geometry);
        let open = start + INTENT + OPEN * 2;
        at(&mut label, open);
        label.set_target(None, false, open, geometry);
        let next = open + Duration::from_millis(30);
        label.set_target(Some(3), false, next, geometry);
        let gliding = at(&mut label, next + Duration::from_millis(20));
        assert_eq!(gliding.shown, 3);
        assert_eq!(gliding.open, 1., "never closes between buttons");
        assert!(gliding.center > geometry(2).center && gliding.center < geometry(3).center);
        assert!(matches!(gliding.previous, Some((2, fade)) if fade > 0. && fade < 1.));
        let settled = at(&mut label, next + OPEN * 2);
        assert_eq!(
            (settled.center, settled.width, settled.previous),
            (geometry(3).center, geometry(3).width, None)
        );
    }

    #[test]
    fn a_distant_button_fades_in_where_it_is_instead_of_sliding() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_target(Some(1), true, start, geometry);
        at(&mut label, start + OPEN * 2);
        let jump = start + OPEN * 2;
        label.set_target(Some(0), false, jump, geometry);
        let moved = at(&mut label, jump + SWAP / 4);
        assert_eq!(moved.center, geometry(0).center);
        assert!(moved.open > 0. && moved.open < 1.);
        assert_eq!(moved.previous, None);
    }

    #[test]
    fn after_the_grace_period_the_row_is_cold_again() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_target(Some(1), false, start, geometry);
        let open = start + INTENT + OPEN * 2;
        at(&mut label, open);
        label.set_target(None, false, open, geometry);
        let later = open + LINGER + GRACE + Duration::from_millis(1);
        assert!(label.frame(later).is_none());
        label.set_target(Some(2), false, later, geometry);
        assert_eq!(at(&mut label, later).open, 0.);
    }

    #[test]
    fn leaving_mid_open_reverses_from_where_it_is() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_target(Some(1), false, start, geometry);
        let mid = start + INTENT + OPEN / 2;
        let before = at(&mut label, mid);
        assert!(before.open > 0. && before.open < 1.);
        label.set_target(None, false, mid, geometry);
        let after = at(&mut label, mid);
        assert!((after.open - before.open).abs() < 1e-5);
        let closing = at(&mut label, mid + LINGER + CLOSE / 2);
        assert!(closing.open < before.open && closing.open > 0.);
        let closed_at = mid + LINGER + CLOSE + Duration::from_millis(1);
        assert!(label.frame(closed_at).is_none());
    }

    #[test]
    fn focus_opens_without_the_intent_delay() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_target(Some(4), true, start, geometry);
        assert!(at(&mut label, start + OPEN / 2).open > 0.);
    }

    #[test]
    fn reduced_motion_only_fades() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_reduce_motion(true);
        label.set_target(Some(2), true, start, geometry);
        let early = at(&mut label, start + Duration::from_millis(10));
        assert!(early.open > 0. && early.open < 1.);
        label.set_target(Some(3), false, start + OPEN, geometry);
        let next = at(&mut label, start + OPEN);
        assert_eq!(
            (next.center, next.width),
            (geometry(3).center, geometry(3).width)
        );
    }
}
