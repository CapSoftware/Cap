use serde::{Deserialize, Serialize};

/// A box in fractions of the recorded frame: `x`/`y` are the top-left corner.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const FULL: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 1.0,
    };

    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn around(cx: f64, cy: f64, w: f64, h: f64) -> Self {
        Self::new(cx - w / 2.0, cy - h / 2.0, w, h)
    }

    pub fn is_valid(&self) -> bool {
        [self.x, self.y, self.w, self.h]
            .iter()
            .all(|value| value.is_finite())
            && self.w > 0.0
            && self.h > 0.0
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    pub fn area(&self) -> f64 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    pub fn union(self, other: Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }

    pub fn intersection_area(&self, other: &Rect) -> f64 {
        let w = self.right().min(other.right()) - self.x.max(other.x);
        let h = self.bottom().min(other.bottom()) - self.y.max(other.y);
        if w <= 0.0 || h <= 0.0 { 0.0 } else { w * h }
    }

    /// Share of the smaller box that the two have in common.
    pub fn overlap(&self, other: &Rect) -> f64 {
        let smaller = self.area().min(other.area());
        if smaller <= 0.0 {
            0.0
        } else {
            self.intersection_area(other) / smaller
        }
    }

    /// Grows each side by a fraction of the box's own size.
    pub fn inflate(self, fx: f64, fy: f64) -> Rect {
        Rect::new(
            self.x - self.w * fx,
            self.y - self.h * fy,
            self.w * (1.0 + 2.0 * fx),
            self.h * (1.0 + 2.0 * fy),
        )
    }

    /// Grows around the center until it is at least `min_w` by `min_h`.
    pub fn at_least(self, min_w: f64, min_h: f64) -> Rect {
        let (cx, cy) = self.center();
        Rect::around(cx, cy, self.w.max(min_w), self.h.max(min_h))
    }

    /// Moves and, only if it has to, shrinks the box so it sits in the frame.
    pub fn clamped(self) -> Rect {
        let w = self.w.clamp(0.0, 1.0);
        let h = self.h.clamp(0.0, 1.0);
        let (cx, cy) = self.center();
        Rect::new(
            (cx - w / 2.0).clamp(0.0, 1.0 - w),
            (cy - h / 2.0).clamp(0.0, 1.0 - h),
            w,
            h,
        )
    }

    /// The smallest box around this one whose pixels have `pixel_aspect`
    /// (width over height) in a frame of `frame_aspect`, kept in the frame.
    pub fn with_aspect(self, pixel_aspect: f64, frame_aspect: f64) -> Rect {
        let target = pixel_aspect / frame_aspect;
        let (mut w, mut h) = (self.w, self.h);
        if w / h < target {
            w = h * target;
        } else {
            h = w / target;
        }
        if w > 1.0 {
            h /= w;
            w = 1.0;
        }
        if h > 1.0 {
            w /= h;
            h = 1.0;
        }
        let (cx, cy) = self.center();
        Rect::around(cx, cy, w, h).clamped()
    }
}
