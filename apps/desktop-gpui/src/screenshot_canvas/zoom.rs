use std::time::{Duration, Instant};

use gpui::{Context, Window};

use crate::screenshot_editor::ScreenshotEditorWindow;

/// Zoom steps run linearly in scale for 150 ms: in the reference clip the
/// image edge moves the same distance every frame for nine frames.
const ZOOM_ANIMATION: Duration = Duration::from_millis(150);
pub const MIN_ACTUAL: f32 = 0.1;
pub const MAX_ACTUAL: f32 = 8.;

/// What the canvas zoom holds to, in display terms: a percentage of the
/// image's own pixels, or Fit (the image fills the canvas, no padding).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomTarget {
    Actual(f32),
    Fit,
}

#[derive(Clone, Copy)]
struct Animation {
    from: (f32, (f32, f32)),
    to: (f32, (f32, f32)),
    start: Instant,
}

#[derive(Default)]
pub struct ZoomState {
    target: Option<ZoomTarget>,
    animation: Option<Animation>,
    /// The editor zoom this module last wrote; anything else moved it since.
    written: Option<f32>,
}

/// The scale (points per frame pixel) at which `frame` fills `area`.
pub fn fill_scale(area: (f32, f32), frame: (f32, f32)) -> f32 {
    if frame.0 <= 0. || frame.1 <= 0. {
        return 1.;
    }
    (area.0 / frame.0).min(area.1 / frame.1)
}

/// The pan that keeps the frame point under `anchor` (viewport-local) still
/// while the scale goes from `from` to `to`.
pub fn anchored_pan(
    viewport: (f32, f32),
    frame: (f32, f32),
    pan: (f32, f32),
    from: f32,
    to: f32,
    anchor: (f32, f32),
) -> (f32, f32) {
    if from <= 0. {
        return pan;
    }
    let axis = |view: f32, size: f32, pan: f32, anchor: f32| {
        let left = (view - size * from) / 2. + pan;
        let point = (anchor - left) / from;
        anchor - point * to - (view - size * to) / 2.
    };
    (
        axis(viewport.0, frame.0, pan.0, anchor.0),
        axis(viewport.1, frame.1, pan.1, anchor.1),
    )
}

/// Scroll-view bounds: an image smaller than the canvas sits centred, a larger
/// one can not be pulled past its own edge.
pub fn clamp_pan(area: (f32, f32), frame: (f32, f32), scale: f32, pan: (f32, f32)) -> (f32, f32) {
    let axis = |area: f32, size: f32, pan: f32| {
        let slack = (size * scale - area) / 2.;
        if slack <= 0. { 0. } else { pan.clamp(-slack, slack) }
    };
    (axis(area.0, frame.0, pan.0), axis(area.1, frame.1, pan.1))
}

pub fn step_actual(current: f32, zoom_in: bool) -> f32 {
    let next = if zoom_in { current * 2. } else { current / 2. };
    next.clamp(MIN_ACTUAL, MAX_ACTUAL)
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

struct Inputs {
    area: (f32, f32),
    viewport: (f32, f32),
    frame: (f32, f32),
    fit_scale: f32,
    scale_factor: f32,
}

impl Inputs {
    fn scale_for(&self, target: ZoomTarget) -> f32 {
        match target {
            ZoomTarget::Actual(actual) => actual / self.scale_factor,
            ZoomTarget::Fit => fill_scale(self.area, self.frame),
        }
    }
}

impl super::CanvasUi {
    pub(crate) fn zoom_target(&self) -> Option<ZoomTarget> {
        self.zoom.target
    }
}

impl ScreenshotEditorWindow {
    /// The zoom on screen, as a fraction of the image's own pixels.
    pub(crate) fn displayed_zoom(&self, window: &Window) -> Option<f32> {
        self.zoom_inputs(window).map(|inputs| self.current_actual(&inputs))
    }

    fn zoom_inputs(&self, window: &Window) -> Option<Inputs> {
        self.frame.as_ref()?;
        let geometry = self.preview_geometry()?;
        let area = self.preview_area.get()?;
        let frame = self.frame_size;
        if frame.0 <= 0. || frame.1 <= 0. || geometry.fit_scale <= 0. {
            return None;
        }
        Some(Inputs {
            area: (f32::from(area.size.width), f32::from(area.size.height)),
            viewport: geometry.size,
            frame,
            fit_scale: geometry.fit_scale,
            scale_factor: window.scale_factor().max(1.),
        })
    }

    fn current_actual(&self, inputs: &Inputs) -> f32 {
        self.zoom * inputs.fit_scale * inputs.scale_factor
    }

    /// Move the zoom to `target`, animated. `anchor` is a viewport-local
    /// point that stays put; `None` keeps the canvas centre.
    pub(crate) fn zoom_to(
        &mut self,
        target: ZoomTarget,
        anchor: Option<(f32, f32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.canvas.zoom.target = Some(target);
        let Some(inputs) = self.zoom_inputs(window) else {
            cx.notify();
            return;
        };
        let from_scale = self.zoom * inputs.fit_scale;
        let to_scale = inputs.scale_for(target);
        let to_pan = match (target, anchor) {
            (ZoomTarget::Fit, _) => (0., 0.),
            (_, anchor) => {
                let anchor = anchor.unwrap_or((inputs.viewport.0 / 2., inputs.viewport.1 / 2.));
                anchored_pan(inputs.viewport, inputs.frame, self.pan, from_scale, to_scale, anchor)
            }
        };
        let to_pan = clamp_pan(inputs.area, inputs.frame, to_scale, to_pan);
        self.canvas.zoom.animation = Some(Animation {
            from: (from_scale, self.pan),
            to: (to_scale, to_pan),
            start: Instant::now(),
        });
        cx.notify();
    }

    /// ⌘+ / ⌘−: double or halve, at the pointer when it is over the canvas.
    pub(crate) fn zoom_step(&mut self, zoom_in: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = self.zoom_inputs(window) else {
            return;
        };
        let current = match self.canvas.zoom.target {
            Some(ZoomTarget::Actual(actual)) => actual,
            _ => self.current_actual(&inputs),
        };
        let anchor = self.pointer_over_canvas(window);
        self.zoom_to(ZoomTarget::Actual(step_actual(current, zoom_in)), anchor, window, cx);
    }

    fn pointer_over_canvas(&self, window: &Window) -> Option<(f32, f32)> {
        let area = self.preview_area.get()?;
        let viewport = self.viewport.get()?;
        let pointer = window.mouse_position();
        area.contains(&pointer).then(|| {
            (
                f32::from(pointer.x - viewport.origin.x),
                f32::from(pointer.y - viewport.origin.y),
            )
        })
    }

    /// Holds the editor's fit-relative zoom to the canvas target every frame,
    /// so a resize keeps the image at its zoom instead of refitting.
    pub(crate) fn zoom_tick(&mut self, window: &mut Window) {
        let Some(inputs) = self.zoom_inputs(window) else {
            return;
        };
        let state = &mut self.canvas.zoom;
        if state.written.is_some_and(|written| (written - self.zoom).abs() > 1e-4) {
            state.animation = None;
            state.target = Some(ZoomTarget::Actual(
                self.zoom * inputs.fit_scale * inputs.scale_factor,
            ));
        }
        let target = *state.target.get_or_insert_with(|| {
            if fill_scale(inputs.area, inputs.frame) * inputs.scale_factor >= 1. {
                ZoomTarget::Actual(1.)
            } else {
                ZoomTarget::Fit
            }
        });
        let (scale, pan) = match state.animation {
            Some(animation) => {
                let t = animation.start.elapsed().as_secs_f32() / ZOOM_ANIMATION.as_secs_f32();
                if t >= 1. {
                    state.animation = None;
                    animation.to
                } else {
                    window.request_animation_frame();
                    let (from_scale, from_pan) = animation.from;
                    let (to_scale, to_pan) = animation.to;
                    (
                        lerp(from_scale, to_scale, t),
                        (lerp(from_pan.0, to_pan.0, t), lerp(from_pan.1, to_pan.1, t)),
                    )
                }
            }
            None => {
                let scale = inputs.scale_for(target);
                (scale, clamp_pan(inputs.area, inputs.frame, scale, self.pan))
            }
        };
        self.zoom = scale / inputs.fit_scale;
        self.pan = pan;
        self.canvas.zoom.written = Some(self.zoom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_fills_the_canvas_and_may_pass_100_percent() {
        // A 600 x 300 image in the reference's 990 x 399 canvas: 133 %.
        let scale = fill_scale((990., 399.), (600., 300.));
        assert!((scale - 1.33).abs() < 0.001);
        assert!(fill_scale((300., 300.), (600., 300.)) < 1.);
    }

    #[test]
    fn steps_double_and_halve_within_10_to_800_percent() {
        assert_eq!(step_actual(1., true), 2.);
        assert_eq!(step_actual(4., true), 8.);
        assert_eq!(step_actual(8., true), 8.);
        assert_eq!(step_actual(1., false), 0.5);
        assert_eq!(step_actual(0.15, false), 0.1);
    }

    #[test]
    fn the_anchor_point_stays_under_the_pointer() {
        let viewport = (600., 300.);
        let frame = (600., 300.);
        let anchor = (450., 100.);
        let pan = anchored_pan(viewport, frame, (0., 0.), 1., 2., anchor);
        let left = (viewport.0 - frame.0 * 2.) / 2. + pan.0;
        let top = (viewport.1 - frame.1 * 2.) / 2. + pan.1;
        assert!(((anchor.0 - left) / 2. - 450.).abs() < 1e-3);
        assert!(((anchor.1 - top) / 2. - 100.).abs() < 1e-3);
    }

    #[test]
    fn a_small_image_stays_centred_and_a_big_one_keeps_its_edges() {
        assert_eq!(clamp_pan((990., 399.), (600., 300.), 1., (40., -20.)), (0., 0.));
        // 1200 x 600 shown in 990 x 399: 105 / 100.5 of slack each side.
        assert_eq!(
            clamp_pan((990., 399.), (600., 300.), 2., (500., -20.)),
            (105., -20.)
        );
    }
}
