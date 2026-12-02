//! The label pill behind a row of icon buttons: one pill for the whole row,
//! so two labels never show at once.
//!
//! Pointer hover waits [`INTENT`] before the first label opens, so a pass
//! across the row opens nothing. Once a label has shown, the row stays warm
//! for [`GRACE`] after the pointer leaves it: the next button's label opens at
//! once and the pill slides across instead of closing and reopening. Every
//! value eases from where it is, so leaving mid-open reverses smoothly.
//! Under reduced motion only the opacity animates.

use std::time::{Duration, Instant};

pub const OPEN: Duration = Duration::from_millis(160);
pub const CLOSE: Duration = Duration::from_millis(110);
pub const SWAP: Duration = Duration::from_millis(100);
pub const INTENT: Duration = Duration::from_millis(250);
pub const GRACE: Duration = Duration::from_millis(400);
/// How long the pill holds after the pointer leaves a button before it
/// starts closing: crossing the gap to a neighbour must not dim the label.
pub const LINGER: Duration = Duration::from_millis(60);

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

/// Where a button's pill sits, `right` measured from its group's right edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub group: u8,
    pub right: f32,
    pub closed_width: f32,
    pub open_width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub shown: usize,
    /// The label fading out after a swap, with its opacity.
    pub previous: Option<(usize, f32)>,
    /// 0 closed, 1 open: drives the label's opacity and slide.
    pub open: f32,
    pub right: f32,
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
    right: Tween,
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
            right: Tween::rest(0., now),
            width: Tween::rest(0., now),
            warm_until: None,
            reduce_motion: false,
        }
    }

    pub fn set_reduce_motion(&mut self, reduce: bool) {
        self.reduce_motion = reduce;
    }

    fn moves(&self, duration: Duration) -> Duration {
        if self.reduce_motion {
            Duration::ZERO
        } else {
            duration
        }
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
                self.close(now, &geometry);
            }
            return;
        };
        self.leaving = None;

        let next = geometry(slot);
        let visible = self.open.at(now).0 > 0.;
        let warm = self.warm_until.is_some_and(|until| now < until);
        // Within a group the pill's right edge jumps to the new button, under
        // its icon, while the left edge carries on from where it was.
        let keeps_left_edge = self
            .shown
            .is_some_and(|shown| visible && geometry(shown).group == next.group);
        if let Some(old) = self.shown.filter(|old| *old != slot && visible) {
            self.previous = Some((old, now));
        } else {
            self.previous = None;
        }
        let width = if keeps_left_edge {
            (self.width.at(now).0 + self.right.at(now).0 - next.right).max(next.closed_width)
        } else {
            next.closed_width
        };
        self.width = Tween::rest(width, now);
        self.right = Tween::rest(next.right, now);
        self.shown = Some(slot);

        if self.open.to > 0. || warm || immediate {
            self.pending = None;
            self.open.retarget(1., OPEN, now);
            self.width.retarget(next.open_width, self.moves(OPEN), now);
        } else {
            self.pending = Some(now);
            self.open = Tween::rest(0., now);
        }
    }

    fn close(&mut self, now: Instant, geometry: &impl Fn(usize) -> Geometry) {
        if let Some(shown) = self.shown {
            self.open.retarget(0., CLOSE, now);
            let closed = geometry(shown).closed_width;
            self.width.retarget(closed, self.moves(CLOSE), now);
        }
    }

    /// The pill to draw now, if any.
    pub fn frame(&mut self, now: Instant, geometry: impl Fn(usize) -> Geometry) -> Option<Frame> {
        let shown = self.shown?;
        if let Some(since) = self.leaving
            && now.saturating_duration_since(since) >= LINGER
        {
            self.leaving = None;
            self.close(since + LINGER, &geometry);
        }
        if let Some(since) = self.pending
            && now.saturating_duration_since(since) >= INTENT
        {
            self.pending = None;
            let opened = since + INTENT;
            self.open.retarget(1., OPEN, opened);
            self.width
                .retarget(geometry(shown).open_width, self.moves(OPEN), opened);
        }
        let (open, opening) = self.open.at(now);
        let right = self.right.at(now).0;
        let (width, sizing) = self.width.at(now);
        if self.target.is_none() && self.leaving.is_none() && !opening && !sizing && open <= 0. {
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
            right,
            width,
            animating: opening
                || sizing
                || self.pending.is_some()
                || self.leaving.is_some()
                || previous.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUTTON: f32 = 20.;

    fn geometry(slot: usize) -> Geometry {
        Geometry {
            group: if slot == 0 { 0 } else { 1 },
            right: (4 - slot.min(4)) as f32 * 24.,
            closed_width: BUTTON,
            open_width: 80. + slot as f32,
        }
    }

    fn at(label: &mut HoverLabel, now: Instant) -> Frame {
        label.frame(now, geometry).expect("a pill")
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
        assert!(label.frame(leave + INTENT, geometry).is_none());
        label.set_target(Some(2), false, leave + INTENT, geometry);
        assert_eq!(at(&mut label, leave + INTENT).open, 0.);
    }

    #[test]
    fn the_first_label_waits_for_intent_then_opens_in_place() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_target(Some(2), false, start, geometry);
        let waiting = at(&mut label, start + INTENT / 2);
        assert_eq!((waiting.open, waiting.width), (0., BUTTON));
        assert!(waiting.animating);
        let opened = at(&mut label, start + INTENT + OPEN * 2);
        assert_eq!((opened.open, opened.width), (1., 82.));
        assert_eq!(opened.right, geometry(2).right);
        assert!(!opened.animating);
    }

    #[test]
    fn a_neighbour_opens_at_once_keeping_the_left_edge_with_a_crossfade() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_target(Some(2), false, start, geometry);
        let open = start + INTENT + OPEN * 2;
        at(&mut label, open);
        label.set_target(None, false, open, geometry);
        let next = open + Duration::from_millis(30);
        label.set_target(Some(3), false, next, geometry);
        let swapping = at(&mut label, next + Duration::from_millis(20));
        assert_eq!(swapping.shown, 3);
        assert!(swapping.open > 0.9, "never closes between buttons");
        assert_eq!(swapping.right, geometry(3).right);
        assert!(swapping.width < 82. + 24. && swapping.width > 83.);
        assert!(matches!(swapping.previous, Some((2, fade)) if fade > 0. && fade < 1.));
        let settled = at(&mut label, next + OPEN * 2);
        assert_eq!(
            (settled.right, settled.width, settled.previous),
            (geometry(3).right, 83., None)
        );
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
        assert!(label.frame(later, geometry).is_none());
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
        assert!((after.width - before.width).abs() < 1e-3);
        let closing = at(&mut label, mid + LINGER + CLOSE / 2);
        assert!(closing.open < before.open && closing.open > 0.);
        let closed_at = mid + LINGER + CLOSE + Duration::from_millis(1);
        assert!(label.frame(closed_at, geometry).is_none());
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
        assert_eq!(early.width, 82.);
        assert!(early.open > 0. && early.open < 1.);
        label.set_target(Some(3), false, start + OPEN, geometry);
        assert_eq!(at(&mut label, start + OPEN).right, geometry(3).right);
    }

    #[test]
    fn crossing_groups_starts_a_fresh_pill() {
        let start = Instant::now();
        let mut label = HoverLabel::new(start);
        label.set_target(Some(1), true, start, geometry);
        at(&mut label, start + OPEN * 2);
        label.set_target(Some(0), false, start + OPEN * 2, geometry);
        let moved = at(&mut label, start + OPEN * 2);
        assert_eq!((moved.right, moved.width), (geometry(0).right, BUTTON));
    }
}
