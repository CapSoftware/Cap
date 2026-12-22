//! The pin's hover bar: a slim row above the pin, outside the image, with an
//! opacity slider, Click-through, Copy, Edit and Close. It has its own small
//! window so it never covers what was pinned, and it shows and fades with the
//! pin's other hover controls.

use std::{cell::Cell, rc::Rc};

use gpui::{
    App, Context, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, StatefulInteractiveElement,
    Styled, Subscription, Window, WindowHandle, canvas, div, prelude::FluentBuilder, px, svg,
};

use super::{MIN_OPACITY, PinView};
use crate::{i18n::tr, theme::LocaleFont as _, ui};

pub const BAR_HEIGHT: f32 = 30.;
/// Space between the bar and the pin's edge.
pub const BAR_GAP: f32 = 6.;
/// The window's width until the row has been laid out once.
pub const BAR_START_WIDTH: f32 = 340.;
const SLIDER_WIDTH: f32 = 84.;

/// What the bar shows of its pin.
#[derive(Debug, Clone, Copy)]
pub struct BarState {
    pub chrome: f32,
    pub opacity: f32,
    pub locked: bool,
}

/// Where the bar goes for a pin at `pin` (x, y, width, height, in screen
/// points): centred above it; below it when there is no room above; inside
/// its top edge when there is room on neither side. Always kept inside the
/// display's usable `area`, so its buttons stay reachable.
pub fn bar_origin(pin: (f32, f32, f32, f32), width: f32, area: (f32, f32, f32, f32)) -> (f32, f32) {
    let (pin_x, pin_y, pin_width, pin_height) = pin;
    let (area_x, area_y, area_width, area_height) = area;
    let x =
        (pin_x + (pin_width - width) / 2.).clamp(area_x, (area_x + area_width - width).max(area_x));
    let above = pin_y - BAR_GAP - BAR_HEIGHT;
    let below = pin_y + pin_height + BAR_GAP;
    let y = if above >= area_y {
        above
    } else if below + BAR_HEIGHT <= area_y + area_height {
        below
    } else {
        pin_y.max(area_y) + BAR_GAP
    };
    (
        x,
        y.clamp(area_y, (area_y + area_height - BAR_HEIGHT).max(area_y)),
    )
}

/// The usable area of the display a pin at `pin` is on now, from each
/// display's (bounds, usable area): the one holding the pin's centre, else
/// the one it overlaps most. A pin dragged onto another display takes its
/// bar with it.
pub fn display_area(
    pin: (f32, f32, f32, f32),
    displays: &[((f32, f32, f32, f32), (f32, f32, f32, f32))],
) -> Option<(f32, f32, f32, f32)> {
    let (pin_x, pin_y, pin_width, pin_height) = pin;
    let centre = (pin_x + pin_width / 2., pin_y + pin_height / 2.);
    let holds = |(x, y, width, height): (f32, f32, f32, f32)| {
        centre.0 >= x && centre.0 < x + width && centre.1 >= y && centre.1 < y + height
    };
    let overlap = |(x, y, width, height): (f32, f32, f32, f32)| {
        let across = (pin_x + pin_width).min(x + width) - pin_x.max(x);
        let down = (pin_y + pin_height).min(y + height) - pin_y.max(y);
        across.max(0.) * down.max(0.)
    };
    displays
        .iter()
        .find(|(bounds, _)| holds(*bounds))
        .or_else(|| {
            displays
                .iter()
                .filter(|(bounds, _)| overlap(*bounds) > 0.)
                .max_by(|a, b| overlap(a.0).total_cmp(&overlap(b.0)))
        })
        .map(|(_, area)| *area)
}

/// The slider covers the pin's whole opacity range, from the '2' preset up.
pub fn opacity_fraction(opacity: f32) -> f32 {
    ((opacity - MIN_OPACITY) / (1. - MIN_OPACITY)).clamp(0., 1.)
}

pub fn opacity_at(fraction: f32) -> f32 {
    MIN_OPACITY + fraction.clamp(0., 1.) * (1. - MIN_OPACITY)
}

pub struct PinBar {
    pin: WindowHandle<PinView>,
    track: ui::SliderTrack,
    dragging: bool,
    /// The row's laid-out width, written during prepaint.
    measured: Rc<Cell<f32>>,
    reported: f32,
    _pin_changed: Subscription,
}

impl PinBar {
    pub fn new(
        pin: WindowHandle<PinView>,
        entity: &Entity<PinView>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            pin,
            track: ui::SliderTrack::default(),
            dragging: false,
            measured: Rc::new(Cell::new(0.)),
            reported: 0.,
            _pin_changed: cx.observe(entity, |_, _, cx| cx.notify()),
        }
    }

    fn act(
        &self,
        cx: &mut App,
        action: impl FnOnce(&mut PinView, &mut Window, &mut Context<PinView>),
    ) {
        self.pin
            .update(cx, |view, window, cx| action(view, window, cx))
            .ok();
    }

    fn set_from_x(&self, x: Pixels, cx: &mut App) {
        let Some(track) = self.track.get() else {
            return;
        };
        if let Some(fraction) = ui::fraction_from_x(x, track) {
            let opacity = opacity_at(fraction);
            self.act(cx, |view, _, cx| view.set_opacity(opacity, cx));
        }
    }
}

impl Render for PinBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Ok(state) = self.pin.read(cx).map(PinView::bar_state) else {
            return div().into_any_element();
        };
        let measured = self.measured.get();
        if measured > 0. && (measured - self.reported).abs() > 0.5 {
            self.reported = measured;
            let pin = self.pin;
            cx.spawn(async move |_, cx| {
                pin.update(cx, |view, window, cx| {
                    view.bar_measured(measured, window, cx)
                })
                .ok();
            })
            .detach();
        }
        let white = |alpha: f32| gpui::hsla(0., 0., 1., alpha);
        let button = |id: &'static str, pressed: bool| {
            div()
                .id(id)
                .h(px(22.))
                .px(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .when(pressed, |this| this.bg(white(0.2)))
                .hover(|style| style.bg(white(0.12)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        let measured_cell = self.measured.clone();
        let row = div()
            .relative()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .h(px(BAR_HEIGHT))
            .pl(px(12.))
            .pr(px(4.))
            .rounded(px(9.))
            .bg(gpui::hsla(240. / 360., 0.04, 0.13, 0.94))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(white(0.92))
            .whitespace_nowrap()
            .child(
                canvas(
                    move |bounds, _, _| measured_cell.set(f32::from(bounds.size.width)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .text_color(white(0.7))
                    .child(tr::pinned_screenshots::menu::opacity()),
            )
            .child(
                div().ml(px(8.)).mr(px(6.)).child(
                    ui::Slider::new(
                        "pin-bar-opacity",
                        opacity_fraction(state.opacity),
                        self.track.clone(),
                    )
                    .row_width(px(SLIDER_WIDTH))
                    .row_height(px(BAR_HEIGHT))
                    .track(px(4.), white(0.22))
                    .fill(white(0.85))
                    .thumb(px(12.), white(1.), None)
                    .on_drag_start(cx.listener(
                        |this, event: &MouseDownEvent, _, cx| {
                            this.dragging = true;
                            this.set_from_x(event.position.x, cx);
                            cx.notify();
                        },
                    )),
                ),
            )
            .child(div().w(px(1.)).h(px(16.)).mx(px(4.)).bg(white(0.2)))
            .child(
                button("pin-bar-click-through", state.locked)
                    .child(tr::pinned_screenshots::tooltip_lock())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.act(cx, |view, window, cx| {
                            let locked = view.locked;
                            view.set_locked(!locked, window, cx)
                        })
                    })),
            )
            .child(
                button("pin-bar-copy", false)
                    .child(tr::pinned_screenshots::menu::copy())
                    .on_click(
                        cx.listener(|this, _, _, cx| this.act(cx, |view, _, cx| view.copy(cx))),
                    ),
            )
            .child(
                button("pin-bar-edit", false)
                    .child(tr::pinned_screenshots::menu::open_annotation_tool())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.act(cx, |view, _, cx| view.open_in_editor(cx))
                    })),
            )
            .child(
                button("pin-bar-close", false)
                    .w(px(24.))
                    .px_0()
                    .child(
                        svg()
                            .path("icons/pin-x.svg")
                            .size(px(8.))
                            .text_color(white(0.92)),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.act(cx, |view, window, cx| view.close(window, cx))
                    })),
            );
        div()
            .id("pin-bar")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .opacity(state.chrome)
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                let hovered = *hovered;
                this.act(cx, |view, window, cx| view.bar_crossed(hovered, window, cx));
            }))
            .child(row)
            .when(self.dragging, |this| {
                this.child(ui::Slider::drag_layer(
                    "pin-bar-drag",
                    cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        this.set_from_x(event.position.x, cx)
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        this.dragging = false;
                        cx.notify();
                    }),
                ))
            })
            .into_any_element()
    }
}
