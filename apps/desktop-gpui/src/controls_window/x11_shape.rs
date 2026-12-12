use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    App, Bounds, Div, ParentElement as _, Pixels, Point, Styled as _, Window, div, point, px,
};
use x11rb::protocol::xproto::Rectangle;

use super::ControlsWindow;
use crate::platform;

#[derive(PartialEq)]
struct Layout {
    panels: Vec<Bounds<Pixels>>,
    drawing: bool,
    tooltip: Option<Bounds<Pixels>>,
    scale: f32,
}

#[derive(Default)]
pub(super) struct Shape {
    applied: RefCell<Option<Layout>>,
    tooltip: Cell<Option<Bounds<Pixels>>>,
    unavailable: Cell<bool>,
}

impl Shape {
    pub(super) fn new(window: &Window, cx: &App) -> Option<Rc<Self>> {
        platform::x11_window_id(window)?;
        (crate::app_windows::floating::protected_x11(cx) || !crate::x11_query::compositing())
            .then(Rc::default)
    }

    pub(super) fn track(self: &Rc<Self>, content: Div, settings: bool, drawing: bool) -> Div {
        let shape = self.clone();
        content.on_children_prepainted(move |panels, window, cx| {
            if shape.unavailable.get() {
                return;
            }
            shape.tooltip.set(None);
            let shape = shape.clone();
            // GPUI prepaints the tooltip after its root. Wait for both before changing the shape.
            window.defer(cx, move |window, _| {
                let Some(id) = platform::x11_window_id(window) else {
                    return;
                };
                let layout = (!settings && !window.has_active_prompt()).then(|| Layout {
                    panels,
                    drawing,
                    tooltip: shape.tooltip.take(),
                    scale: window.scale_factor(),
                });
                if *shape.applied.borrow() == layout {
                    return;
                }
                let rows = layout.as_ref().and_then(Layout::rows);
                if let Err(error) = platform::x11_bounding_shape(id, rows.as_deref()) {
                    tracing::debug!(%error, "recording controls shape unavailable");
                    if shape.applied.borrow().is_none()
                        || platform::x11_bounding_shape(id, None).is_ok()
                    {
                        shape.unavailable.set(true);
                    }
                    return;
                }
                *shape.applied.borrow_mut() = layout;
            });
        })
    }
}

pub(crate) fn track_tooltip(bubble: Div, window: &Window, cx: &App) -> Div {
    let Some(bar) = window.root::<ControlsWindow>().flatten() else {
        return bubble;
    };
    if !window.is_window_hovered() {
        return div();
    }
    let controls = bar.read(cx);
    let Some(position) = tooltip_anchor(controls.tooltip_button.get(), window.mouse_position())
    else {
        return div();
    };
    let inset = px(10.);
    let max_width = (window.viewport_size().width - inset * 2.).max(px(0.));
    let mut tooltip = div().p(inset).child(bubble.max_w(max_width));
    if let Some(shape) = controls.shape.clone() {
        tooltip = tooltip.on_children_prepainted(move |bounds, _, _| {
            shape.tooltip.set(bounds.first().copied());
        });
    }
    div().child(
        gpui::anchored()
            .anchor(gpui::Anchor::BottomCenter)
            .position(position)
            .snap_to_window()
            .child(tooltip),
    )
}

fn tooltip_anchor(button: Option<Bounds<Pixels>>, pointer: Point<Pixels>) -> Option<Point<Pixels>> {
    let center = button.filter(|bounds| bounds.contains(&pointer))?.center();
    Some(point(center.x, center.y - px(20.)))
}

impl Layout {
    fn rows(&self) -> Option<Vec<Rectangle>> {
        let mut rows = Vec::new();
        if self.panels.is_empty() {
            return None;
        }
        for (i, panel) in self.panels.iter().rev().enumerate() {
            let radius = if i == 0 || (self.drawing && i == 1) {
                16.
            } else {
                12.
            };
            rounded_panel(&mut rows, *panel, radius, self.scale)?;
        }
        if let Some(tooltip) = self.tooltip {
            rounded_panel(&mut rows, tooltip, 6., self.scale)?;
        }
        Some(rows)
    }
}

fn rounded_panel(
    rows: &mut Vec<Rectangle>,
    bounds: Bounds<Pixels>,
    radius: f32,
    scale: f32,
) -> Option<()> {
    let device = |value: Pixels| (f32::from(value) * scale).round() as i32;
    let (left, top) = (device(bounds.left()), device(bounds.top()));
    let (right, bottom) = (device(bounds.right()), device(bounds.bottom()));
    if left < 0
        || top < 0
        || right > i32::from(i16::MAX)
        || bottom > i32::from(i16::MAX)
        || left >= right
        || top >= bottom
    {
        return None;
    }
    let (width, height) = (right - left, bottom - top);
    let radius = (radius * scale).min((width.min(height) / 2) as f32);
    for y in top..bottom {
        let edge = (y - top).min(bottom - 1 - y) as f32 + 0.5;
        let d = (radius - edge).max(0.);
        let inset = (radius - (radius * radius - d * d).sqrt()).round() as i32;
        rows.push(Rectangle {
            x: (left + inset) as i16,
            y: y as i16,
            width: (width - 2 * inset) as u16,
            height: 1,
        });
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn tooltips_stay_above_the_button_row_as_the_pointer_moves() {
        for (x, y) in [
            (179., 104.),
            (299., 104.),
            (329., 104.),
            (20., 56.),
            (329., 322.),
        ] {
            let button = rect(x - 14., y, 28., 28.);
            for (dx, dy) in [(-13., 1.), (0., 14.), (13., 27.)] {
                assert_eq!(
                    tooltip_anchor(Some(button), point(px(x + dx), px(y + dy))),
                    Some(point(px(x), px(y - 6.)))
                );
            }
            assert_eq!(
                tooltip_anchor(Some(button), point(px(x + 16.), px(y))),
                None
            );
        }
        assert_eq!(tooltip_anchor(None, point(px(0.), px(0.))), None);
    }

    #[test]
    fn controls_follow_the_visible_bar_at_device_scale() {
        for scale in [1., 1.25, 1.5, 2.] {
            let bar = Layout {
                panels: vec![rect(12., 98., 360., 40.)],
                drawing: false,
                tooltip: None,
                scale,
            };
            let rows = bar.rows().unwrap();
            let middle = rows[rows.len() / 2];
            assert_eq!(middle.x, (12. * scale) as i16);
            assert_eq!(middle.width, (360. * scale) as u16);
            assert_eq!(rows.len(), (40. * scale) as usize);
            assert_eq!(rows[0].y, (98. * scale).round() as i16);
            assert!(rows[0].x > middle.x);
            assert_eq!(rows[0].width, rows.last().unwrap().width);
        }
    }

    #[test]
    fn issue_drawing_and_tooltip_add_only_their_own_rows() {
        let mut layout = Layout {
            panels: vec![
                rect(12., 12., 360., 28.),
                rect(12., 48., 360., 40.),
                rect(12., 96., 360., 40.),
            ],
            drawing: true,
            tooltip: Some(rect(18., 69., 100., 26.)),
            scale: 1.,
        };
        let rows = layout.rows().unwrap();
        assert!(rows.iter().any(|row| row.y == 92));
        layout.tooltip = None;
        let rows = layout.rows().unwrap();
        assert!(rows.iter().any(|row| row.y == 20));
        assert!(rows.iter().any(|row| row.y == 60));
        assert!(rows.iter().any(|row| row.y == 110));
        assert!(!rows.iter().any(|row| row.y == 44 || row.y == 92));
        layout.panels.clear();
        assert!(layout.rows().is_none());
        layout.panels.push(rect(12., 98., 0., 40.));
        assert!(layout.rows().is_none());
    }
}
