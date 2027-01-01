use super::{AreaRect, CLUSTER_WIDTH, Mode, OverlayWindow, TargetType, app_windows, tr};
use gpui::{
    App, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled, div, px,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Unavailable,
    FullDisplay,
    Selected,
}

pub(super) fn recorded_size(
    (width, height): (u32, u32),
    logical_height: f32,
    crop_height: f32,
) -> (u32, u32) {
    let scale = f64::from(height) / f64::from(logical_height);
    (
        width & !1,
        (f64::from(crop_height) * scale).round() as u32 & !1,
    )
}

fn capture_area((width, height): (f32, f32), work_bottom: f32) -> Option<AreaRect> {
    if !width.is_finite()
        || !height.is_finite()
        || !work_bottom.is_finite()
        || width < CLUSTER_WIDTH + 32.
        || height < 560.
    {
        return None;
    }
    let bottom = work_bottom.min(height);
    let captured = bottom - app_windows::CONTROLS_HEIGHT - 30.;
    (captured >= 360.).then(|| AreaRect {
        x: 0.,
        y: 0.,
        width,
        height: (captured / 2.).floor() * 2.,
    })
}

impl OverlayWindow {
    pub(super) fn check_control_strip(cx: &mut Context<Self>) {
        let probe = gpui_tokio::Tokio::spawn(cx, app_windows::floating::offer_control_strip());
        cx.spawn(async move |this, cx| {
            if probe.await.unwrap_or(false) {
                let _ = this.update(cx, |this, cx| {
                    this.control_strip = Choice::FullDisplay;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn control_strip_option(&self, cx: &App) -> Option<AreaRect> {
        if self.control_strip == Choice::Unavailable
            || self.recording_mode(cx) != Mode::Studio
            || self.select.read(cx).mode != Some(TargetType::Display)
            || cx.global::<app_windows::AppWindows>().overlays.len() != 1
        {
            return None;
        }
        capture_area(self.display_size, self.hud_work_area.bottom())
    }

    fn toggle_control_strip(&mut self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if self.control_strip_option(cx).is_some() {
            self.control_strip = if self.control_strip == Choice::Selected {
                Choice::FullDisplay
            } else {
                Choice::Selected
            };
            cx.notify();
        }
    }

    pub(super) fn render_control_strip(
        &self,
        area: AreaRect,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let selected = self.control_strip == Choice::Selected;
        let title = tr::main::clean_capture::strip_title();
        let body = tr::main::clean_capture::strip_body();
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(self.display_size.1
                - self.hud_work_area.bottom().min(self.display_size.1)
                + 24.))
            .flex()
            .justify_center()
            .child(
                self.glass_surface()
                    .id("recording-control-strip")
                    .w(px(CLUSTER_WIDTH.min(area.width - 32.)))
                    .px(px(14.))
                    .py(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_control_strip(cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(17.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.gray_12)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(theme.gray_11)
                                    .child(body),
                            ),
                    )
                    .child(
                        crate::ui::GlassSwitch::new(
                            "recording-control-strip-toggle",
                            selected,
                            theme.is_dark(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_control_strip(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linux_controls_place::{Desktop, Place, Rect, Request, Screen, controls_place};

    #[test]
    fn control_strip_leaves_the_bar_and_tooltips_outside_the_video() {
        for (desktop, scale, width, height, bottom, expected) in [
            (Desktop::LayerShell, 1., 1600., 900., 900., 720.),
            (Desktop::LayerShell, 1., 1365., 767., 767., 586.),
            (Desktop::X11, 2., 960., 600., 572., 392.),
        ] {
            let area = capture_area((width, height), bottom).unwrap();
            assert_eq!(area.height, expected);
            let area = area.scaled(scale);
            let scale = f64::from(scale);
            let screen = Screen {
                id: 1,
                bounds: Rect::new(0., 0., f64::from(area.width), f64::from(height) * scale),
            };
            let place = controls_place(&Request {
                desktop,
                screens: &[screen],
                recorded: &1,
                area: Some(Rect::new(
                    0.,
                    0.,
                    f64::from(area.width),
                    f64::from(area.height),
                )),
                preferred: None,
                size: (
                    f64::from(app_windows::CONTROLS_WIDTH) * scale,
                    f64::from(app_windows::CONTROLS_HEIGHT) * scale,
                ),
                gap: 16. * scale,
                bottom_offset: 120. * scale,
                growth: 300. * scale,
            });
            let Some(Place::At { origin, .. }) = place else {
                panic!("missing recording controls")
            };
            assert!(origin.1 > f64::from(area.height));
            assert!(
                origin.1 + f64::from(app_windows::CONTROLS_HEIGHT) * scale
                    <= f64::from(bottom) * scale
            );
        }
    }

    #[test]
    fn control_strip_matches_the_encoders_even_physical_dimensions() {
        assert_eq!(recorded_size((1365, 767), 767., 586.), (1364, 586));
        assert_eq!(recorded_size((2048, 1536), 1229., 1048.), (2048, 1310));
    }

    #[test]
    fn control_strip_refuses_unusable_work_areas() {
        for (display, bottom) in [
            ((320., 900.), 900.),
            ((800., 500.), 500.),
            ((800., 600.), 200.),
            ((1600., 900.), f32::NAN),
            ((f32::INFINITY, 900.), 900.),
        ] {
            assert!(capture_area(display, bottom).is_none());
        }
    }
}
