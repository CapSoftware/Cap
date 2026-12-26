use super::*;
use crate::screenshot_tools::{ToolSettings, new_annotation};
use cap_project::{ArrowStyle, TextStyle};

type Point2 = (f64, f64);

#[derive(Default)]
pub(crate) struct Ruler {
    pub(crate) active: bool,
    pub(super) start: Option<(Point2, bool)>,
    span: Option<Span>,
    density: f64,
}

#[derive(Clone, Copy)]
struct Span {
    origin: Point2,
    delta: Point2,
}

fn run(length: usize, at: usize, pixel: impl Fn(usize) -> [u8; 4]) -> (usize, usize) {
    let sample = pixel(at);
    let same = |i| pixel(i).iter().zip(sample).all(|(a, b)| a.abs_diff(b) <= 8);
    let mut first = at;
    let mut end = at + 1;
    while first > 0 && same(first - 1) {
        first -= 1
    }
    while end < length && same(end) {
        end += 1
    }
    (first, end)
}

impl ScreenshotEditorWindow {
    pub(crate) fn toggle_ruler(&mut self, window: &Window, cx: &mut Context<Self>) {
        let active = !self.ruler.active;
        if active {
            self.select_tool(Tool::Select, cx);
            self.selected_annotation = None;
        }
        self.ruler = Ruler {
            active,
            density: f64::from(window.scale_factor()).max(1.),
            ..Default::default()
        };
        cx.notify();
    }

    fn ruler_bounds(&self) -> Option<annotations::Rect> {
        let (w, h) = self.frame_size;
        if !w.is_finite() || !h.is_finite() || w <= 0. || h <= 0. {
            return None;
        }
        let rect = self.annotation_image_rect();
        (rect.width.is_finite() && rect.height.is_finite() && rect.width > 0. && rect.height > 0.)
            .then_some(rect)
    }

    fn ruler_point(&self, position: gpui::Point<gpui::Pixels>) -> Option<Point2> {
        let r = self.ruler_bounds()?;
        let (x, y) = self.frame_point(position)?;
        Some((x.clamp(r.x, r.x + r.width), y.clamp(r.y, r.y + r.height)))
    }

    pub(super) fn ruler_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if let Some(p) = self.ruler_point(event.position) {
            self.ruler.start = Some((p, event.modifiers.shift));
            self.ruler.span = None;
            cx.notify();
        }
    }

    pub(super) fn ruler_move(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((a, _)) = self.ruler.start else {
            return false;
        };
        if let Some(b) = self.ruler_point(position) {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            self.ruler.span = if dx.abs().max(dy.abs()) < 1. {
                None
            } else if dx.abs() >= dy.abs() {
                Some(Span {
                    origin: (b.0.min(a.0), a.1),
                    delta: (dx.abs(), 0.),
                })
            } else {
                Some(Span {
                    origin: (a.0, b.1.min(a.1)),
                    delta: (0., dy.abs()),
                })
            };
            cx.notify();
        }
        true
    }

    pub(super) fn ruler_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        self.ruler_move(event.position, cx);
        if let Some((p, vertical)) = self.ruler.start.take()
            && self.ruler.span.is_none()
        {
            self.ruler.span = self.detect_span(p, vertical);
            cx.notify();
        }
    }

    fn detect_span(&self, p: Point2, vertical: bool) -> Option<Span> {
        let r = self.ruler_bounds()?;
        let frame = self.frame.as_ref()?;
        let size = frame.size(0);
        let (w, h) = (size.width.0 as usize, size.height.0 as usize);
        let bytes = frame.as_bytes(0)?;
        if w == 0 || h == 0 || bytes.len() / 4 < w * h {
            return None;
        }
        let sx = self.frame_size.0 as f64 / w as f64;
        let sy = self.frame_size.1 as f64 / h as f64;
        let x = ((p.0 / sx) as usize).min(w - 1);
        let y = ((p.1 / sy) as usize).min(h - 1);
        let (n, at) = if vertical { (h, y) } else { (w, x) };
        let (first, end) = run(n, at, |i| {
            let k = 4 * if vertical { i * w + x } else { y * w + i };
            [bytes[k], bytes[k + 1], bytes[k + 2], bytes[k + 3]]
        });
        let (start, limit, scale) = if vertical {
            (r.y, r.y + r.height, sy)
        } else {
            (r.x, r.x + r.width, sx)
        };
        let a = start.max(first as f64 * scale);
        let len = limit.min(end as f64 * scale) - a;
        (len > 0.).then_some(if vertical {
            Span {
                origin: (p.0, a),
                delta: (0., len),
            }
        } else {
            Span {
                origin: (a, p.1),
                delta: (len, 0.),
            }
        })
    }

    fn ruler_label(&self, s: Span) -> Option<String> {
        let rect = self.ruler_bounds()?;
        let (w, h) = self.image_size?;
        let (w, h) = self
            .project
            .background
            .crop
            .as_ref()
            .map_or((w as f64, h as f64), |c| (c.size.x as f64, c.size.y as f64));
        if w <= 0. || h <= 0. || self.ruler.density <= 0. || !self.ruler.density.is_finite() {
            return None;
        }
        let pixels = (s.delta.0 * w / rect.width + s.delta.1 * h / rect.height).round();
        Some(format!(
            "{pixels:.0} px · {:.1} pt @{}×",
            pixels / self.ruler.density,
            self.ruler.density
        ))
    }

    pub(super) fn ruler_key(
        &mut self,
        key: &str,
        mods: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if mods.alt && !mods.control && !mods.platform && !mods.shift && key == "r" {
            self.toggle_ruler(window, cx);
            return true;
        }
        if !self.ruler.active || mods.modified() {
            return false;
        }
        match key {
            "escape" => self.toggle_ruler(window, cx),
            "1" | "2" | "3" => {
                self.ruler.density = if key == "1" {
                    1.
                } else if key == "2" {
                    2.
                } else {
                    3.
                };
                cx.notify()
            }
            "enter" => {
                if let Some(s) = self.ruler.span
                    && self.ruler.start.is_none()
                    && let Some(label) = self.ruler_label(s)
                {
                    let settings = ToolSettings {
                        arrow_style: ArrowStyle::Double,
                        text_style: TextStyle::Box,
                        text_size: 16.,
                        stroke_width: 2.,
                        color: "#1967D2".into(),
                        ..Default::default()
                    };
                    if let (Some(mut arrow), Some(mut text)) = (
                        new_annotation(
                            Tool::Arrow,
                            &settings,
                            s.origin,
                            crate::store::new_uuid_v4(),
                        ),
                        new_annotation(
                            Tool::Text,
                            &settings,
                            s.origin,
                            crate::store::new_uuid_v4(),
                        ),
                    ) {
                        (arrow.width, arrow.height) = s.delta;
                        text.width = label.chars().count() as f64 * 9.;
                        text.x = (s.origin.0 + s.delta.0 / 2. - text.width / 2.)
                            .clamp(6., (self.frame_size.0 as f64 - text.width - 6.).max(6.));
                        text.y = (s.origin.1 + s.delta.1 / 2. + 10.)
                            .clamp(4., (self.frame_size.1 as f64 - 26.).max(4.));
                        text.text = Some(label);
                        self.toggle_ruler(window, cx);
                        self.edit_project(
                            move |p| {
                                p.annotations.extend([arrow, text]);
                                true
                            },
                            window,
                            cx,
                        );
                    }
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn ruler_layer(&self, size: (f32, f32)) -> Option<impl IntoElement> {
        if !self.ruler.active || size.0 <= 0. || size.1 <= 0. {
            return None;
        }
        self.ruler_bounds()?;
        let scale = size.0 / self.frame_size.0;
        if !scale.is_finite() || !size.1.is_finite() {
            return None;
        }
        let mut layer = div().absolute().top_0().left_0().size_full();
        let mut x = 8.;
        let mut y = 8.;
        let mut label = tr::screenshot_editor::measure_hint().to_string();
        if let Some(s) = self.ruler.span {
            let left = s.origin.0 as f32 * scale;
            let top = s.origin.1 as f32 * scale;
            let w = s.delta.0 as f32 * scale;
            let h = s.delta.1 as f32 * scale;
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(w.max(2.)))
                    .h(px(h.max(2.)))
                    .bg(gpui::rgb(0x1967d2)),
            );
            x = (left + w / 2. - 95.).clamp(0., (size.0 - 210.).max(0.));
            y = (top + h / 2. + 10.).clamp(0., (size.1 - 30.).max(0.));
            label = format!("{}  ↵", self.ruler_label(s)?);
        }
        Some(
            layer.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .bg(gpui::rgb(0x16345c))
                    .text_color(gpui::white())
                    .rounded_md()
                    .text_size(px(12.))
                    .px(px(8.))
                    .py(px(4.))
                    .child(label),
            ),
        )
    }
}

#[test]
fn scan_stops_at_first_edge_without_drifting() {
    assert_eq!(
        run(4, 1, |i| [0, 0, 0, if i == 2 { 0 } else { 255 }]),
        (0, 2)
    );
    let pixels = [0, 100, 107, 109, 100];
    assert_eq!(run(5, 1, |i| [pixels[i]; 4]), (1, 3));
    assert_eq!(run(5, 4, |i| [pixels[i]; 4]), (4, 5));
    assert_eq!(run(5, 0, |_| [0; 4]), (0, 5));
}

#[cfg(test)]
#[gpui::test]
fn empty_ruler_bounds_neither_render_nor_commit(cx: &mut gpui::TestAppContext) {
    let project = tempfile::tempdir().unwrap();
    let bundle = project.path().to_path_buf();
    let (editor, cx) = cx
        .add_window_view(move |window, cx| ScreenshotEditorWindow::new(bundle.clone(), window, cx));
    editor.update_in(cx, |editor, window, cx| {
        let span = Span {
            origin: (0., 0.),
            delta: (1., 0.),
        };
        editor.frame = Some(Arc::new(RenderImage::new(smallvec::smallvec![
            image::Frame::new(image::RgbaImage::new(2, 2))
        ])));
        editor.image_size = Some((2, 2));
        editor.project.background.padding = 0.;
        editor.ruler.active = true;
        editor.ruler.density = 1.;
        editor.ruler.span = Some(span);
        for size in [(0., 2.), (2., 0.), (0., 0.)] {
            editor.frame_size = size;
            assert!(editor.ruler_label(span).is_none());
            assert!(editor.ruler_layer((2., 2.)).is_none());
            for vertical in [true, false] {
                assert!(editor.detect_span((0., 0.), vertical).is_none());
            }
            assert!(editor.ruler_key("enter", Default::default(), window, cx));
            assert!(editor.project.annotations.is_empty());
        }
        editor.frame_size = (2., 2.);
        assert!(editor.ruler_layer((0., 2.)).is_none());
        assert!(editor.ruler_layer((2., 0.)).is_none());
        assert_eq!(
            editor.ruler_label(span).as_deref(),
            Some("1 px · 1.0 pt @1×")
        );
        assert!(editor.detect_span((0., 0.), false).is_some());
    });
}
