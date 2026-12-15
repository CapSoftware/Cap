use super::*;
use cap_project::Magnifier;

#[derive(Default)]
pub(super) struct State {
    pub(super) armed: bool,
    drag: Option<Drag>,
    overlays: Vec<(Sample, MaskOverlay)>,
}

struct Drag {
    start: (f64, f64),
    end: (f64, f64),
    target: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
struct Sample {
    revision: u64,
    source: Magnifier,
    round: bool,
    width: u32,
    height: u32,
    left: u32,
    top: u32,
}

pub(super) fn source(a: &Annotation) -> Option<Magnifier> {
    a.style.as_ref()?.magnifier
}

impl Sample {
    fn for_annotation(
        a: &Annotation,
        list: &[Annotation],
        size: (u32, u32),
        revision: u64,
    ) -> Option<Self> {
        let source = source(a)?;
        if !matches!(
            a.annotation_type,
            AnnotationType::Circle | AnnotationType::Rectangle
        ) || !(1.25..=8.).contains(&source.zoom)
            || !(0.0..size.0 as f64).contains(&source.x)
            || !(0.0..size.1 as f64).contains(&source.y)
        {
            return None;
        }
        let r = normalized_rect(a);
        let left = r.x.round().max(0.) as u32;
        let top = r.y.round().max(0.) as u32;
        let right = ((r.x + r.width).round() as u32).min(size.0);
        let bottom = ((r.y + r.height).round() as u32).min(size.1);
        if left >= right || top >= bottom {
            return None;
        }
        let width = right - left;
        let height = bottom - top;
        // Never sample the raw frame beneath a redaction, even while its
        // asynchronous preview is still being built.
        let dx = width as f64 / (2. * source.zoom) + 1.;
        let dy = height as f64 / (2. * source.zoom) + 1.;
        if list
            .iter()
            .filter(|m| m.annotation_type == AnnotationType::Mask)
            .any(|m| {
                let mask = normalized_rect(m);
                source.x + dx > mask.x
                    && source.x - dx < mask.x + mask.width
                    && source.y + dy > mask.y
                    && source.y - dy < mask.y + mask.height
            })
        {
            return None;
        }
        Some(Self {
            revision,
            source,
            round: a.annotation_type == AnnotationType::Circle,
            width,
            height,
            left,
            top,
        })
    }

    fn render(self, bytes: &[u8], size: (u32, u32)) -> Option<image::RgbaImage> {
        let (w, h) = size;
        if bytes.len() / 4 < (w as usize).checked_mul(h as usize)? {
            return None;
        }
        let (cx, cy) = (self.width as f64 / 2., self.height as f64 / 2.);
        Some(image::RgbaImage::from_fn(
            self.width,
            self.height,
            |x, y| {
                let dx = x as f64 + 0.5 - cx;
                let dy = y as f64 + 0.5 - cy;
                if self.round && (dx / cx).powi(2) + (dy / cy).powi(2) > 1. {
                    return image::Rgba([0; 4]);
                }
                let sx = ((self.source.x + dx / self.source.zoom) as u32).min(w - 1);
                let sy = ((self.source.y + dy / self.source.zoom) as u32).min(h - 1);
                let i = (sy as usize * w as usize + sx as usize) * 4;
                image::Rgba([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]])
            },
        ))
    }
}

pub(crate) fn composite(canvas: &mut [u8], raw: &[u8], size: (u32, u32), list: &[Annotation]) {
    for a in list {
        if let Some(s) = Sample::for_annotation(a, list, size, 0)
            && let Some(region) = s.render(raw, size)
        {
            cap_gpui_kernels::screenshot::blit_over(canvas, size, &region, (s.left, s.top));
        }
    }
}

impl ScreenshotEditorWindow {
    pub(super) fn refresh_lenses(&mut self, window: &mut Window) {
        let mut old = std::mem::take(&mut self.annotation_state.lens.overlays);
        if let Some(frame) = self.frame.as_ref()
            && self.shown_frame_is_current()
        {
            let size = (frame.size(0).width.0 as u32, frame.size(0).height.0 as u32);
            for a in &self.project.annotations {
                let Some(s) = Sample::for_annotation(
                    a,
                    &self.project.annotations,
                    size,
                    self.mask_frame_revision,
                ) else {
                    continue;
                };
                let image = if let Some(index) = old.iter().position(|(v, _)| *v == s) {
                    old.swap_remove(index).1.image
                } else if let Some(region) =
                    frame.as_bytes(0).and_then(|bytes| s.render(bytes, size))
                {
                    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
                        region
                    )]))
                } else {
                    continue;
                };
                self.annotation_state.lens.overlays.push((
                    s,
                    MaskOverlay {
                        rect: Rect {
                            x: s.left as f64,
                            y: s.top as f64,
                            width: s.width as f64,
                            height: s.height as f64,
                        },
                        image,
                    },
                ));
            }
        }
        for (_, overlay) in old {
            let _ = window.drop_image(overlay.image);
        }
    }

    pub(super) fn lens_press(&mut self, p: (f64, f64), alt: bool) -> bool {
        let target = if self.annotation_state.lens.armed {
            None
        } else if alt && self.selected().and_then(source).is_some() {
            self.selected_annotation.clone()
        } else {
            return false;
        };
        self.annotation_state.lens.drag = Some(Drag {
            start: p,
            end: p,
            target,
        });
        true
    }

    pub(super) fn lens_move(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        if self.annotation_state.lens.drag.is_none() {
            return false;
        }
        let Some(p) = self.frame_point(position) else {
            return false;
        };
        let Some(drag) = self.annotation_state.lens.drag.as_mut() else {
            return false;
        };
        drag.end = (
            p.0.clamp(0., (self.frame_size.0 as f64 - 1.).max(0.)),
            p.1.clamp(0., (self.frame_size.1 as f64 - 1.).max(0.)),
        );
        cx.notify();
        true
    }

    pub(super) fn lens_release(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.annotation_state.lens.drag.take() else {
            return false;
        };
        self.annotation_state.lens.armed = false;
        if let Some(id) = drag.target {
            self.edit_project(
                move |p| {
                    let Some(lens) = p
                        .annotations
                        .iter_mut()
                        .find(|a| a.id == id)
                        .and_then(|a| a.style.as_mut())
                        .and_then(|s| s.magnifier.as_mut())
                    else {
                        return false;
                    };
                    (lens.x, lens.y) = drag.end;
                    true
                },
                window,
                cx,
            );
        } else {
            let side = 160_f64
                .min(self.frame_size.0 as f64)
                .min(self.frame_size.1 as f64);
            let pos = (
                (drag.end.0 - side / 2.).clamp(0., self.frame_size.0 as f64 - side),
                (drag.end.1 - side / 2.).clamp(0., self.frame_size.1 as f64 - side),
            );
            if let Some(mut a) = crate::screenshot_tools::new_annotation(
                Tool::Circle,
                &self.annotation_state.tools,
                pos,
                crate::store::new_uuid_v4(),
            ) {
                a.width = side;
                a.height = side;
                a.style.get_or_insert_with(Default::default).magnifier = Some(Magnifier {
                    x: drag.start.0,
                    y: drag.start.1,
                    zoom: 2.,
                });
                self.selected_annotation = Some(a.id.clone());
                self.edit_project(
                    move |p| {
                        p.annotations.push(a);
                        true
                    },
                    window,
                    cx,
                );
            }
        }
        true
    }
}

impl State {
    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub(super) fn images(&self) -> impl Iterator<Item = MaskOverlay> + '_ {
        self.overlays.iter().map(|(_, overlay)| overlay.clone())
    }
    pub(super) fn cancel(&mut self) -> bool {
        self.drag.take().is_some() | std::mem::take(&mut self.armed)
    }
}

impl ScreenshotEditorWindow {
    pub(super) fn lens_guides(&self, scale: f32) -> Option<impl IntoElement> {
        let drag = self.annotation_state.lens.drag.as_ref();
        let selected = self.selected().and_then(source);
        let pos = match drag {
            Some(d) if d.target.is_some() => d.end,
            Some(d) => d.start,
            None => {
                let s = selected?;
                (s.x, s.y)
            }
        };
        let ring = |(x, y): (f64, f64), radius: f32| {
            div()
                .absolute()
                .left(px(x as f32 * scale - radius))
                .top(px(y as f32 * scale - radius))
                .size(px(radius * 2.))
                .rounded_full()
                .border_2()
                .border_color(gpui::rgb(0x0088ff))
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(ring(pos, 7.))
                .children(
                    drag.filter(|d| d.target.is_none())
                        .map(|d| ring(d.end, 80. * scale)),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screenshot_tools::{ToolSettings, new_annotation};

    fn example() -> Annotation {
        let mut a = new_annotation(
            Tool::Circle,
            &ToolSettings::default(),
            (10., 10.),
            "lens".into(),
        )
        .unwrap();
        a.width = 8.;
        a.height = 8.;
        a.style.as_mut().unwrap().magnifier = Some(Magnifier {
            x: 3.,
            y: 3.,
            zoom: 2.,
        });
        a
    }

    #[test]
    fn cropped_circle_and_rectangle_sample_the_original() {
        let circle = example();
        assert!(hit_annotation(&circle, (14., 14.), 2.));
        assert!(!hit_annotation(&circle, (0., 0.), 2.));
        let mut lens = example();
        let data =
            image::RgbaImage::from_fn(20, 20, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        let sample = |a: &Annotation| {
            Sample::for_annotation(a, &[], (20, 20), 1)
                .unwrap()
                .render(data.as_raw(), (20, 20))
                .unwrap()
        };
        let circle = sample(&lens);
        assert_eq!(circle[(0, 0)].0, [0; 4]);
        assert_eq!(circle[(4, 4)].0, [3, 3, 0, 255]);
        assert_eq!(circle[(5, 5)], circle[(4, 4)]);
        lens.annotation_type = AnnotationType::Rectangle;
        assert_eq!(sample(&lens)[(0, 0)].0, [1, 1, 0, 255]);
        lens.style.as_mut().unwrap().magnifier.as_mut().unwrap().x = 0.;
        assert_eq!(sample(&lens)[(0, 0)].0, [0, 1, 0, 255]);
        lens.x = 18.;
        assert_eq!(sample(&lens).width(), 2);
    }

    #[test]
    fn redacted_sources_and_invalid_zooms_cannot_create_a_sample() {
        let mut lens = example();
        let mut mask = new_annotation(
            Tool::Mask,
            &ToolSettings::default(),
            (4., 4.),
            "mask".into(),
        )
        .unwrap();
        mask.width = 2.;
        mask.height = 2.;
        assert!(Sample::for_annotation(&lens, &[mask.clone()], (20, 20), 1).is_none());
        mask.x = 10.;
        assert!(Sample::for_annotation(&lens, &[mask], (20, 20), 1).is_some());
        lens.style
            .as_mut()
            .unwrap()
            .magnifier
            .as_mut()
            .unwrap()
            .zoom = 0.;
        assert!(Sample::for_annotation(&lens, &[], (20, 20), 1).is_none());
    }

    #[test]
    fn zoom_is_dimensionless_during_export() {
        let scaled = crate::screenshot_export::scale_annotations(&[example()], 2., 3.);
        assert_eq!(
            source(&scaled[0]),
            Some(Magnifier {
                x: 6.,
                y: 9.,
                zoom: 2.
            })
        );
    }
}
