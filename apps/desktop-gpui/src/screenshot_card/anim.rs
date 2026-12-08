//! The card's motion: curves and timings measured from the reference at
//! 60 fps. Every animated value is computed from when its change started, so
//! a frame drawn late lands where it should and nothing drifts.

use std::time::{Duration, Instant};

/// A CSS cubic-bezier timing curve from (0,0) to (1,1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bezier {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

impl Bezier {
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    fn sample(a1: f32, a2: f32, s: f32) -> f32 {
        let inv = 1. - s;
        3. * inv * inv * s * a1 + 3. * inv * s * s * a2 + s * s * s
    }

    fn slope(a1: f32, a2: f32, s: f32) -> f32 {
        let inv = 1. - s;
        3. * inv * inv * a1 + 6. * inv * s * (a2 - a1) + 3. * s * s * (1. - a2)
    }

    /// The curve's value at time fraction `t` (clamped to 0..=1).
    pub fn at(&self, t: f32) -> f32 {
        let t = t.clamp(0., 1.);
        if t == 0. || t == 1. {
            return t;
        }
        // Newton on x(s) = t, falling back to bisection where the slope is flat.
        let mut s = t;
        for _ in 0..8 {
            let x = Self::sample(self.x1, self.x2, s) - t;
            if x.abs() < 1e-5 {
                return Self::sample(self.y1, self.y2, s);
            }
            let d = Self::slope(self.x1, self.x2, s);
            if d.abs() < 1e-6 {
                break;
            }
            s = (s - x / d).clamp(0., 1.);
        }
        let (mut lo, mut hi) = (0f32, 1f32);
        s = t;
        for _ in 0..30 {
            let x = Self::sample(self.x1, self.x2, s);
            if (x - t).abs() < 1e-5 {
                break;
            }
            if x < t {
                lo = s;
            } else {
                hi = s;
            }
            s = (lo + hi) / 2.;
        }
        Self::sample(self.y1, self.y2, s)
    }
}

/// CSS `ease`.
pub const EASE: Bezier = Bezier::new(0.25, 0.1, 0.25, 1.);
#[cfg(test)]
pub const EASE_IN: Bezier = Bezier::new(0.42, 0., 1., 1.);
pub const EASE_OUT: Bezier = Bezier::new(0., 0., 0.58, 1.);
pub const EASE_IN_OUT: Bezier = Bezier::new(0.42, 0., 0.58, 1.);
/// The stack coming back up from the tab, with its ~3 % overshoot.
pub const RESTORE: Bezier = Bezier::new(0.30, 0.59, 0.56, 1.17);

pub const APPEAR: Duration = Duration::from_millis(280);
pub const OUTLINE_IN: Duration = Duration::from_millis(210);
pub const OUTLINE_HOLD: Duration = Duration::from_millis(1100);
pub const OUTLINE_OUT: Duration = Duration::from_millis(2600);
/// The fade-out with `quickOutlineFade` on. Every frame the outline draws can
/// hold the main thread in `nextDrawable`, which delays a global shortcut
/// pressed meanwhile; this keeps the card idle for most of that time.
pub const OUTLINE_OUT_QUICK: Duration = Duration::from_millis(200);
pub const HOVER_IN: Duration = Duration::from_millis(200);
pub const HOVER_OUT: Duration = Duration::from_millis(190);
/// How long Copy and Save show ✓ before the card leaves.
pub const CHECK: Duration = Duration::from_millis(200);
pub const LEAVE: Duration = Duration::from_millis(285);

/// How a card slides out, by what sent it: the reference's fitted curves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Exit {
    /// ✕, a swipe, auto-close, the stack limit: ~285 ms.
    #[default]
    Close,
    /// After Copy's ✓: ~300 ms.
    Copied,
    /// After Save's ✓: exactly as Copy, ~300 ms on the same curve.
    Saved,
    /// A sideways swipe: the card is already moving with the fingers, so it
    /// carries on and speeds up over 300 ms, gone ~340 ms after the swipe
    /// starts (the reference: ~375 ms, sliding for the last ~185).
    Swiped,
}

const CLOSE_CURVE: Bezier = Bezier::new(0.76, 0.46, 1.0, 0.53);
const DONE_CURVE: Bezier = Bezier::new(0.93, 0.38, 1.0, 0.73);
/// Starts at the fingers' pace and speeds up to the edge.
const SWIPE_CURVE: Bezier = Bezier::new(0.35, 0.2, 0.95, 1.0);

impl Exit {
    pub fn length(self) -> Duration {
        match self {
            Self::Close => LEAVE,
            Self::Copied => Duration::from_millis(300),
            Self::Saved => Duration::from_millis(300),
            Self::Swiped => Duration::from_millis(300),
        }
    }

    pub fn curve(self) -> Bezier {
        match self {
            Self::Close => CLOSE_CURVE,
            Self::Copied | Self::Saved => DONE_CURVE,
            Self::Swiped => SWIPE_CURVE,
        }
    }
}
pub const HIDE: Duration = Duration::from_millis(300);
/// How long the cards take to frost over as they start sliding into the tab
/// (the reference is fully frosted ~80 ms in).
pub const HIDE_VEIL: Duration = Duration::from_millis(90);
pub const RESTORE_TIME: Duration = Duration::from_millis(250);
pub const DRAG_DIM: Duration = Duration::from_millis(180);
pub const DRAG_UNDIM: Duration = Duration::from_millis(400);
/// The source card's opacity while it is dragged.
pub const DRAGGED: f32 = 0.5;
pub const TOOLTIP_DELAY: Duration = Duration::from_millis(2080);
/// Auto-close waits this long past its interval before the card slides
/// out: a 5 s interval has the card gone about 6.4 s after the capture, and
/// the same after the pointer leaves.
pub const AUTO_CLOSE_EXTRA: Duration = Duration::from_millis(650);
/// CSS ease over 130 ms: 86 ms from 5 % to 95 %, as measured.
pub const TOOLTIP_IN: Duration = Duration::from_millis(130);
/// A tooltip's window opens this much before it starts to show, so the
/// window's own opening never delays the fade.
pub const TOOLTIP_OPEN_EARLY: Duration = Duration::from_millis(500);

/// Keeps a view that is animating drawing once per display refresh, and
/// idle otherwise. While `moving`, every draw marks the view dirty again
/// right after it (a deferred notify runs once the frame is drawn), so the
/// display link draws the next frame: one render per vsync, no timer, and
/// none of the ~30 fps cap gpui puts on `request_animation_frame` for
/// windows that are not key (the card, tooltip and preview windows never
/// are). When nothing moves but something will start changing at
/// `wake_at` (the end of the outline's hold), one timer wakes it then.
pub fn redraw_while<V: 'static>(
    moving: bool,
    wake_at: Option<Instant>,
    ticker: &mut Option<gpui::Task<()>>,
    cx: &mut gpui::Context<V>,
) {
    if moving {
        *ticker = None;
        let view = cx.entity().downgrade();
        cx.defer(move |cx| {
            view.update(cx, |_, cx| cx.notify()).ok();
        });
        return;
    }
    *ticker = wake_at.map(|at| {
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(at.saturating_duration_since(Instant::now()))
                .await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
    });
}

/// How far through `length` the time since `since` is, 0..=1.
pub fn progress(since: Instant, now: Instant, length: Duration) -> f32 {
    if length.is_zero() {
        return 1.;
    }
    (now.saturating_duration_since(since).as_secs_f32() / length.as_secs_f32()).clamp(0., 1.)
}

/// A critically damped spring from 0 to 1, `omega` in rad/s.
pub fn spring(elapsed: Duration, omega: f32) -> f32 {
    let t = elapsed.as_secs_f32();
    (1. - (1. + omega * t) * (-omega * t).exp()).clamp(0., 1.)
}

/// The drag dim's spring, fitted at ω 33.7 (ζ ≈ 1).
pub const DRAG_SPRING_OMEGA: f32 = 33.7;

/// Cards dropping into the slot a card left: an underdamped spring that
/// passes its rest by about 2.5 % before settling.
pub const DROP_OMEGA: f32 = 18.5;
pub const DROP_ZETA: f32 = 0.77;
/// By then the drop is within a fraction of a point of its rest.
pub const DROP_SETTLE: Duration = Duration::from_millis(600);

/// How much of a spring's starting displacement is left after `elapsed`:
/// 1 at the start, 0 at rest, below 0 while it overshoots.
pub fn damped(elapsed: Duration, omega: f32, zeta: f32) -> f32 {
    let t = elapsed.as_secs_f32();
    let damped_omega = omega * (1. - zeta * zeta).sqrt();
    (-zeta * omega * t).exp()
        * ((damped_omega * t).cos() + zeta * omega / damped_omega * (damped_omega * t).sin())
}

/// The newest card's outline: in, held, then a slow fade. Zero once done.
pub fn outline(elapsed: Duration, out: Duration) -> f32 {
    if elapsed < OUTLINE_IN {
        return EASE_OUT.at(elapsed.as_secs_f32() / OUTLINE_IN.as_secs_f32());
    }
    let after_in = elapsed.saturating_sub(OUTLINE_IN);
    if after_in < OUTLINE_HOLD {
        return 1.;
    }
    let fading = after_in.saturating_sub(OUTLINE_HOLD);
    (1. - fading.as_secs_f32() / out.as_secs_f32()).clamp(0., 1.)
}

pub fn outline_done(elapsed: Duration, out: Duration) -> bool {
    elapsed >= OUTLINE_IN + OUTLINE_HOLD + out
}

/// Whether the outline is fading in or out at `elapsed` (not holding, not
/// gone): only then does it need a new frame.
pub fn outline_changing(elapsed: Duration, out: Duration) -> bool {
    !outline_done(elapsed, out) && outline_hold_left(elapsed).is_none()
}

/// How long the outline still holds steady at `elapsed`, if it is holding.
pub fn outline_hold_left(elapsed: Duration) -> Option<Duration> {
    let hold_ends = OUTLINE_IN + OUTLINE_HOLD;
    (elapsed >= OUTLINE_IN && elapsed < hold_ends).then(|| hold_ends.saturating_sub(elapsed))
}

/// A value that eases between 0 (off) and 1 (on) when it flips, starting
/// from wherever it was.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Toggle {
    on: bool,
    since: Option<Instant>,
    from: f32,
}

impl Default for Toggle {
    fn default() -> Self {
        Self {
            on: false,
            since: None,
            from: 0.,
        }
    }
}

impl Toggle {
    pub fn level(&self, now: Instant) -> f32 {
        let Some(since) = self.since else {
            return if self.on { 1. } else { 0. };
        };
        let (length, target) = if self.on {
            (HOVER_IN, 1.)
        } else {
            (HOVER_OUT, 0.)
        };
        let p = EASE.at(progress(since, now, length));
        self.from + (target - self.from) * p
    }

    pub fn settled(&self, now: Instant) -> bool {
        let length = if self.on { HOVER_IN } else { HOVER_OUT };
        self.since
            .is_none_or(|since| now.saturating_duration_since(since) >= length)
    }

    pub fn set(&mut self, on: bool, now: Instant) {
        if self.on == on {
            return;
        }
        self.from = self.level(now);
        self.on = on;
        self.since = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_drop_overshoots_about_two_and_a_half_percent_then_settles() {
        let at = |ms: u64| damped(Duration::from_millis(ms), DROP_OMEGA, DROP_ZETA);
        assert_eq!(at(0), 1.);
        let lowest = (0..600).map(at).fold(f32::MAX, f32::min);
        assert!((-0.03..=-0.02).contains(&lowest), "{lowest}");
        assert!(at(DROP_SETTLE.as_millis() as u64).abs() < 0.005);
    }

    #[test]
    fn exits_start_slow_and_save_leaves_like_copy() {
        // A swiped card is already moving, so its curve does not start slow.
        let swipe = Exit::Swiped.curve();
        assert!(swipe.at(0.5) < 0.5 && swipe.at(1.) == 1.);
        for exit in [Exit::Close, Exit::Copied, Exit::Saved] {
            let curve = exit.curve();
            assert!(curve.at(0.3) < 0.3, "{exit:?}");
            assert_eq!(curve.at(1.), 1.);
        }
        assert!(Exit::Close.length() < Exit::Copied.length());
        // Save leaves exactly as Copy does.
        assert_eq!(Exit::Copied.length(), Exit::Saved.length());
    }

    /// The outline only needs frames while it fades in or out; its hold is
    /// steady and ends exactly when the fade-out starts.
    #[test]
    fn the_outline_rests_while_it_holds() {
        let ms = Duration::from_millis;
        assert!(
            outline_changing(ms(0), OUTLINE_OUT)
                && outline_changing(OUTLINE_IN.saturating_sub(ms(1)), OUTLINE_OUT)
        );
        assert!(!outline_changing(OUTLINE_IN, OUTLINE_OUT));
        assert_eq!(outline_hold_left(OUTLINE_IN), Some(OUTLINE_HOLD));
        assert_eq!(
            outline_hold_left(OUTLINE_IN + ms(100)),
            Some(OUTLINE_HOLD.saturating_sub(ms(100)))
        );
        let fade = OUTLINE_IN + OUTLINE_HOLD;
        assert_eq!(outline_hold_left(fade), None);
        for out in [OUTLINE_OUT, OUTLINE_OUT_QUICK] {
            assert!(
                outline_changing(fade, out)
                    && outline_changing((fade + out).saturating_sub(ms(1)), out)
            );
            assert!(!outline_changing(fade + out, out));
        }
        // Steady: the same level all through the hold.
        assert_eq!(
            outline(OUTLINE_IN, OUTLINE_OUT),
            outline(fade.saturating_sub(ms(1)), OUTLINE_OUT)
        );
    }

    #[test]
    fn named_curves_hit_known_points() {
        for curve in [EASE, EASE_IN, EASE_OUT, EASE_IN_OUT, RESTORE] {
            assert_eq!(curve.at(0.), 0.);
            assert_eq!(curve.at(1.), 1.);
        }
        // CSS ease at the halfway time is ~0.802.
        assert!((EASE.at(0.5) - 0.8024).abs() < 0.002, "{}", EASE.at(0.5));
        assert!((EASE_IN_OUT.at(0.5) - 0.5).abs() < 0.001);
        assert!(EASE_IN.at(0.3) < 0.3 && EASE_OUT.at(0.3) > 0.3);
    }

    #[test]
    fn curves_rise_monotonically_except_the_restore_overshoot() {
        for curve in [EASE, EASE_IN, EASE_OUT, EASE_IN_OUT] {
            let mut last = 0.;
            for i in 0..=100 {
                let v = curve.at(i as f32 / 100.);
                assert!(v + 1e-4 >= last, "{curve:?} at {i}");
                last = v;
            }
        }
        let peak = (0..=200)
            .map(|i| RESTORE.at(i as f32 / 200.))
            .fold(0f32, f32::max);
        assert!((1.02..1.05).contains(&peak), "restore peaks at {peak}");
    }

    #[test]
    fn the_outline_comes_in_holds_and_fades_out() {
        let at = |ms| outline(Duration::from_millis(ms), OUTLINE_OUT);
        assert_eq!(at(0), 0.);
        assert!(at(105) > 0.5);
        assert_eq!(at(210), 1.);
        assert_eq!(at(1300), 1.);
        let mid = at(210 + 1100 + 1300);
        assert!((mid - 0.5).abs() < 0.01, "{mid}");
        assert_eq!(at(3910), 0.);
        assert!(outline_done(Duration::from_millis(3910), OUTLINE_OUT));
        assert!(!outline_done(Duration::from_millis(3900), OUTLINE_OUT));
    }

    #[test]
    fn the_quick_outline_only_shortens_the_fade_out() {
        let ms = Duration::from_millis;
        for elapsed in [0, 105, 210, 1300] {
            assert_eq!(
                outline(ms(elapsed), OUTLINE_OUT_QUICK),
                outline(ms(elapsed), OUTLINE_OUT)
            );
        }
        let mid = outline(ms(210 + 1100 + 100), OUTLINE_OUT_QUICK);
        assert!((mid - 0.5).abs() < 0.01, "{mid}");
        assert!(outline_done(ms(1510), OUTLINE_OUT_QUICK));
        assert!(!outline_done(ms(1509), OUTLINE_OUT_QUICK));
    }

    #[test]
    fn the_drag_spring_is_nearly_settled_by_180_ms() {
        assert_eq!(spring(Duration::ZERO, DRAG_SPRING_OMEGA), 0.);
        assert!(spring(DRAG_DIM, DRAG_SPRING_OMEGA) > 0.9);
    }

    #[test]
    fn hover_eases_from_wherever_it_was() {
        let start = Instant::now();
        let mut hover = Toggle::default();
        assert_eq!(hover.level(start), 0.);
        hover.set(true, start);
        assert_eq!(hover.level(start), 0.);
        let half = start + HOVER_IN / 2;
        let mid = hover.level(half);
        assert!((mid - 0.8024).abs() < 0.01, "{mid}");
        hover.set(false, half);
        assert!((hover.level(half) - mid).abs() < 1e-4, "no jump on reversal");
        assert_eq!(hover.level(half + HOVER_OUT), 0.);
        assert!(hover.settled(half + HOVER_OUT));
        assert!(!hover.settled(half + HOVER_OUT / 2));
    }
}
