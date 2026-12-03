//! Time-based tweens for UI transitions: a value that moves toward a target
//! after an optional delay, over a duration, along a cubic-bezier easing. A
//! new target mid-way continues from the current value instead of jumping.
//!
//! Keep one [`Tween`] per animated value in the view, call [`Tween::set`]
//! when the state changes, and read it in `render` with [`level`], which
//! keeps frames coming while it moves and honours Reduce Motion.
//!
//! In a window that is not key (a floating panel, a card, a HUD) gpui caps
//! frames requested that way at 30 fps. There, read values with [`value`] and
//! keep a [`Driver`] in the view: [`Driver::follow`] redraws the view at the
//! display rate until its tweens settle.

use std::time::{Duration, Instant};

use gpui::{App, Context, Task, Window};

/// How often a [`Driver`] marks its view dirty: under one 120 Hz frame, so
/// every display refresh has a new frame to draw.
const DRIVE_INTERVAL: Duration = Duration::from_millis(4);
/// How long a [`Driver`] keeps going past the last tween's end, so a tween
/// that starts on its first drawn frame (a few frames after it was set) still
/// gets its last frames.
const DRIVE_MARGIN: Duration = Duration::from_millis(80);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Easing {
    Linear,
    /// CSS `cubic-bezier(x1, y1, x2, y2)`.
    CubicBezier(f32, f32, f32, f32),
}

impl Easing {
    pub const EASE_OUT: Self = Self::CubicBezier(0., 0., 0.58, 1.);
    pub const EASE_IN_OUT: Self = Self::CubicBezier(0.42, 0., 0.58, 1.);

    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0., 1.);
        match self {
            Self::Linear => t,
            Self::CubicBezier(x1, y1, x2, y2) => cubic_bezier(x1, y1, x2, y2, t),
        }
    }
}

fn bezier(a: f32, b: f32, s: f32) -> f32 {
    let inv = 1. - s;
    3. * inv * inv * s * a + 3. * inv * s * s * b + s * s * s
}

fn bezier_slope(a: f32, b: f32, s: f32) -> f32 {
    let inv = 1. - s;
    3. * inv * inv * a + 6. * inv * s * (b - a) + 3. * s * s * (1. - b)
}

/// Solve x(s) = t for s (Newton, then bisection), then return y(s).
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let mut s = t;
    for _ in 0..8 {
        let error = bezier(x1, x2, s) - t;
        if error.abs() < 1e-5 {
            return bezier(y1, y2, s);
        }
        let slope = bezier_slope(x1, x2, s);
        if slope.abs() < 1e-6 {
            break;
        }
        s = (s - error / slope).clamp(0., 1.);
    }
    let (mut low, mut high) = (0f32, 1f32);
    s = t;
    for _ in 0..30 {
        let x = bezier(x1, x2, s);
        if (x - t).abs() < 1e-5 {
            break;
        }
        if x < t {
            low = s;
        } else {
            high = s;
        }
        s = (low + high) / 2.;
    }
    bezier(y1, y2, s)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Curve {
    pub delay: Duration,
    pub duration: Duration,
    pub easing: Easing,
}

impl Curve {
    pub const INSTANT: Self = Self {
        delay: Duration::ZERO,
        duration: Duration::ZERO,
        easing: Easing::Linear,
    };

    pub const fn new(duration_ms: u64, easing: Easing) -> Self {
        Self {
            delay: Duration::ZERO,
            duration: Duration::from_millis(duration_ms),
            easing,
        }
    }

    pub const fn delayed(self, delay_ms: u64) -> Self {
        Self {
            delay: Duration::from_millis(delay_ms),
            ..self
        }
    }

    pub fn total(&self) -> Duration {
        self.delay + self.duration
    }
}

/// A value easing toward `target`, restarting from its current value each
/// time the target changes.
#[derive(Debug, Clone, Copy)]
pub struct Tween {
    from: f32,
    target: f32,
    since: Option<Instant>,
    curve: Curve,
    /// Restart the clock on the next sampled frame: see
    /// [`Tween::start_on_next_frame`].
    pending: bool,
}

impl Tween {
    pub fn at(value: f32) -> Self {
        Self {
            from: value,
            target: value,
            since: None,
            curve: Curve::INSTANT,
            pending: false,
        }
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    /// The value at `now`, and whether it is still moving.
    pub fn sample(&self, now: Instant) -> (f32, bool) {
        let Some(since) = self.since else {
            return (self.target, false);
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed < self.curve.delay {
            return (self.from, true);
        }
        let running = elapsed.saturating_sub(self.curve.delay);
        if self.curve.duration.is_zero() || running >= self.curve.duration {
            return (self.target, false);
        }
        let t = running.as_secs_f32() / self.curve.duration.as_secs_f32();
        let eased = self.curve.easing.apply(t);
        (self.from + (self.target - self.from) * eased, true)
    }

    /// Head for `target` along `curve`, starting from the value at `now`.
    pub fn set(&mut self, target: f32, curve: Curve, now: Instant) {
        if (target - self.target).abs() < f32::EPSILON {
            return;
        }
        self.from = self.sample(now).0;
        self.target = target;
        self.curve = curve;
        self.since = Some(now);
        self.pending = false;
    }

    /// Start the current transition's clock on the first frame drawn after
    /// this, read with [`frame_value`], rather than when it was set. A view
    /// that changes state on an event shows its first frame a few frames
    /// later; starting there keeps the start of the curve on screen.
    pub fn start_on_next_frame(&mut self) {
        if self.since.is_some() {
            self.pending = true;
        }
    }

    fn begin_frame(&mut self, now: Instant) {
        if self.pending {
            self.pending = false;
            self.since = Some(now);
        }
    }

    /// When the tween stops moving, or `None` if it is at rest.
    pub fn settles_at(&self, now: Instant) -> Option<Instant> {
        let since = self.since?;
        let end = since + self.curve.total();
        (end > now).then_some(end)
    }

    /// Jump straight to `value` (Reduce Motion, or a state with no
    /// transition).
    pub fn snap(&mut self, value: f32) {
        *self = Self::at(value);
    }
}

/// The tween's value for this frame. While it is moving, the next frame is
/// requested so it keeps animating; with Reduce Motion on it is already at
/// its target.
pub fn level(tween: &Tween, window: &mut Window, cx: &App) -> f32 {
    if cx.reduce_motion() {
        return tween.target();
    }
    let (value, moving) = tween.sample(Instant::now());
    if moving {
        window.request_animation_frame();
    }
    value
}

/// The tween's value for this frame without requesting another one, for
/// views animated by a [`Driver`]. With Reduce Motion on it is already at its
/// target.
pub fn value(tween: &Tween, cx: &App) -> f32 {
    if cx.reduce_motion() {
        return tween.target();
    }
    tween.sample(Instant::now()).0
}

/// Like [`value`], for a tween that may be waiting to start on this frame
/// ([`Tween::start_on_next_frame`]).
pub fn frame_value(tween: &mut Tween, cx: &App) -> f32 {
    tween.begin_frame(Instant::now());
    value(tween, cx)
}

/// Redraws a view at the display rate while its tweens move. Plain dirty
/// redraws are not throttled in windows that are not key, unlike frames asked
/// for with `request_animation_frame`.
#[derive(Default)]
pub struct Driver {
    until: Option<Instant>,
    task: Option<Task<()>>,
    /// [`Driver::keep_moving`]'s deadline, shared with its task; `None` once
    /// that task has stopped.
    moving_until: std::rc::Rc<std::cell::Cell<Option<Instant>>>,
    moving_task: Option<Task<()>>,
}

impl Driver {
    /// Keep the view redrawing until every tween in `tweens` has settled. Call
    /// it after changing any of them.
    pub fn follow<V: 'static>(&mut self, tweens: &[&Tween], cx: &mut Context<V>) {
        if cx.reduce_motion() {
            return;
        }
        let now = Instant::now();
        let Some(until) = tweens
            .iter()
            .filter_map(|tween| tween.settles_at(now))
            .max()
            .map(|until| until + DRIVE_MARGIN)
        else {
            return;
        };
        if self.task.is_some() && self.until.is_some_and(|current| current >= until) {
            return;
        }
        self.until = Some(until);
        self.task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DRIVE_INTERVAL).await;
                let settled = Instant::now() >= until;
                if this.update(cx, |_, cx| cx.notify()).is_err() || settled {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// For motion timed by hand rather than by a [`Tween`]: call it from a
    /// render that is still moving. The view keeps redrawing at the display
    /// rate and stops [`DRIVE_MARGIN`] after the last such render.
    pub fn keep_moving<V: 'static>(&mut self, cx: &mut Context<V>) {
        if cx.reduce_motion() {
            return;
        }
        let running = self.moving_until.get().is_some() && self.moving_task.is_some();
        self.moving_until.set(Some(Instant::now() + DRIVE_MARGIN));
        if running {
            return;
        }
        let until = self.moving_until.clone();
        self.moving_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DRIVE_INTERVAL).await;
                if until.get().is_none_or(|until| Instant::now() >= until)
                    || this.update(cx, |_, cx| cx.notify()).is_err()
                {
                    until.set(None);
                    break;
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn linear_and_bezier_easings_hit_their_ends() {
        for easing in [Easing::Linear, Easing::EASE_OUT, Easing::EASE_IN_OUT] {
            assert!(close(easing.apply(0.), 0.));
            assert!(close(easing.apply(1.), 1.));
        }
        assert!(close(Easing::Linear.apply(0.25), 0.25));
        assert!(Easing::EASE_OUT.apply(0.25) > 0.25);
        assert!(close(Easing::EASE_IN_OUT.apply(0.5), 0.5));
        // `cubic-bezier(0.25, 0.1, 0.25, 1)` (CSS `ease`) at x = 0.5 is about 0.8024.
        assert!((Easing::CubicBezier(0.25, 0.1, 0.25, 1.).apply(0.5) - 0.8024).abs() < 0.002);
    }

    #[test]
    fn a_tween_moves_over_its_curve_and_settles() {
        let start = Instant::now();
        let mut tween = Tween::at(0.);
        tween.set(1., Curve::new(200, Easing::Linear), start);
        assert_eq!(tween.sample(start), (0., true));
        let (mid, moving) = tween.sample(start + Duration::from_millis(100));
        assert!(close(mid, 0.5) && moving);
        assert_eq!(tween.sample(start + Duration::from_millis(250)), (1., false));
    }

    #[test]
    fn a_delay_holds_the_start_value() {
        let start = Instant::now();
        let mut tween = Tween::at(1.);
        tween.set(0.2, Curve::new(100, Easing::Linear).delayed(50), start);
        assert_eq!(tween.sample(start + Duration::from_millis(40)), (1., true));
        let (value, _) = tween.sample(start + Duration::from_millis(100));
        assert!(close(value, 0.6));
    }

    #[test]
    fn a_reversal_continues_from_the_current_value() {
        let start = Instant::now();
        let mut tween = Tween::at(0.);
        tween.set(1., Curve::new(100, Easing::Linear), start);
        let turn = start + Duration::from_millis(50);
        tween.set(0., Curve::new(100, Easing::Linear), turn);
        let (value, _) = tween.sample(turn);
        assert!(close(value, 0.5));
        assert_eq!(tween.sample(turn + Duration::from_millis(100)), (0., false));
    }

    #[test]
    fn a_tween_reports_when_it_settles() {
        let start = Instant::now();
        let mut tween = Tween::at(0.);
        assert_eq!(tween.settles_at(start), None);
        tween.set(1., Curve::new(100, Easing::Linear).delayed(20), start);
        assert_eq!(
            tween.settles_at(start),
            Some(start + Duration::from_millis(120))
        );
        assert_eq!(tween.settles_at(start + Duration::from_millis(130)), None);
    }

    #[test]
    fn a_deferred_start_runs_from_the_first_frame() {
        let set_at = Instant::now();
        let mut tween = Tween::at(0.);
        tween.set(1., Curve::new(100, Easing::Linear), set_at);
        tween.start_on_next_frame();
        let first_frame = set_at + Duration::from_millis(40);
        tween.begin_frame(first_frame);
        let (value, moving) = tween.sample(first_frame + Duration::from_millis(50));
        assert!(close(value, 0.5) && moving);
    }

    #[test]
    fn instant_curves_and_snaps_do_not_animate() {
        let now = Instant::now();
        let mut tween = Tween::at(0.);
        tween.set(1., Curve::INSTANT, now);
        assert_eq!(tween.sample(now), (1., false));
        tween.snap(0.3);
        assert_eq!(tween.sample(now), (0.3, false));
    }
}
