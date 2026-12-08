//! `Select`'s trigger -- the closed half of a select. Each platform gets the
//! control its own settings use:
//!
//! - macOS settings rows: the grouped-form pop-up of System Settings, the
//!   value followed by a round up-down chip, no frame.
//! - macOS elsewhere: `NSPopUpButton` at the regular control size, a 24pt
//!   rounded rectangle with a soft fill.
//! - Windows: the Fluent `ComboBox`, 32 tall with an elevation border.
//! - Linux settings rows: libadwaita's `AdwComboRow`, the value and a
//!   pan-down arrow, no frame.
//! - Linux elsewhere: the libadwaita `GtkDropDown` button.
//!
//! On macOS the open list is the system menu ([`super::native_menu`]); the
//! frame handed to `on_open` there is the `NSPopUpButton` frame that lines
//! the menu's checked row up with the value drawn here.

use std::{cell::Cell, rc::Rc};

use gpui::{
    App, Bounds, ClickEvent, ElementId, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window,
    div, point, prelude::FluentBuilder, px, size, svg,
};

use super::{keyboard_nav, menu::OpenHandler};
use crate::theme::Theme;

/// How far a drawn menu's rows sit from the trigger's leading edge when it
/// opens over the trigger: the trigger's own label inset.
pub(crate) const SETTINGS_LABEL_INSET: f32 = if cfg!(target_os = "windows") {
    12.
} else if cfg!(target_os = "linux") {
    10.
} else {
    13.
};

/// `NSPopUpButton` at the regular size is 24pt tall. Its menu opens with the
/// checked row's text 17pt in from the button's leading edge (measured on
/// macOS 27), so the frame starts that far before our value.
const MAC_BEZEL_HEIGHT: f32 = 24.;
const MAC_TITLE_INSET: f32 = 17.;
const MAC_CHIP: f32 = 20.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// The value and a round chip, no frame (System Settings).
    Form,
    /// A filled rounded rectangle with the chevron at its trailing edge.
    Bezel,
}

#[derive(IntoElement)]
pub struct Select {
    id: ElementId,
    label: SharedString,
    shape: Shape,
    padding_left: Pixels,
    padding_right: Pixels,
    height: Pixels,
    hit_height: Pixels,
    min_width: Pixels,
    radius: Pixels,
    text_size: Pixels,
    weight: FontWeight,
    bg: Hsla,
    hover_bg: Hsla,
    active_bg: Hsla,
    border: Option<Hsla>,
    /// Fluent's elevation border is darker along the bottom edge.
    border_bottom: Option<Hsla>,
    text: Hsla,
    chevron: Hsla,
    chevron_icon: &'static str,
    chevron_size: (Pixels, Pixels),
    chip: Option<Hsla>,
    gap: Pixels,
    stretch: bool,
    disabled: bool,
    on_click: Option<crate::ui::button::ClickHandler>,
    on_open: Option<OpenHandler>,
}

fn ink(dark: bool, alpha: f32) -> Hsla {
    if dark {
        gpui::hsla(0., 0., 1., alpha)
    } else {
        gpui::hsla(0., 0., 0., alpha)
    }
}

impl Select {
    pub fn settings(
        theme: &Theme,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        let dark = theme.is_dark();
        let base = Self::bezel(theme, id, label);
        if cfg!(target_os = "macos") {
            Self {
                shape: Shape::Form,
                padding_left: px(8.),
                padding_right: px(0.),
                height: px(MAC_CHIP),
                hit_height: px(28.),
                min_width: px(0.),
                radius: px(0.),
                bg: gpui::transparent_black(),
                hover_bg: gpui::transparent_black(),
                active_bg: gpui::transparent_black(),
                chip: Some(ink(dark, 0.08)),
                gap: px(11.),
                ..base
            }
        } else if cfg!(target_os = "linux") {
            // libadwaita `AdwComboRow`: the value in the row's own text and
            // the pan-down arrow 6px after it, no button behind them.
            let text = theme.settings_text();
            Self {
                shape: Shape::Form,
                padding_left: px(8.),
                padding_right: px(0.),
                bg: gpui::transparent_black(),
                hover_bg: gpui::transparent_black(),
                active_bg: gpui::transparent_black(),
                weight: FontWeight::NORMAL,
                text,
                chevron: text,
                gap: px(6.),
                ..base
            }
        } else {
            base
        }
    }

    pub fn bezel(theme: &Theme, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        let dark = theme.is_dark();
        let mut text = theme.settings_text();
        let base = Self {
            id: id.into(),
            label: label.into(),
            shape: Shape::Bezel,
            padding_left: px(SETTINGS_LABEL_INSET),
            padding_right: px(10.),
            height: px(MAC_BEZEL_HEIGHT),
            hit_height: px(MAC_BEZEL_HEIGHT),
            min_width: px(0.),
            radius: px(7.),
            text_size: px(13.),
            weight: FontWeight::NORMAL,
            bg: ink(dark, 0.075),
            hover_bg: ink(dark, 0.075),
            active_bg: ink(dark, 0.15),
            border: None,
            border_bottom: None,
            text,
            chevron: text,
            chevron_icon: "icons/select-up-down-mac.svg",
            chevron_size: (px(7.), px(11.)),
            chip: None,
            gap: px(8.),
            stretch: false,
            disabled: false,
            on_click: None,
            on_open: None,
        };
        if cfg!(target_os = "windows") {
            // WinUI 3 `ComboBox`: ControlFillColorDefault/Secondary/Tertiary,
            // ControlElevationBorderBrush, TextFillColorPrimary/Secondary,
            // the E70D glyph at 12 with a 14 trailing margin.
            let fill = |light_alpha: f32, dark_alpha: f32| {
                if dark {
                    gpui::hsla(0., 0., 1., dark_alpha)
                } else {
                    gpui::hsla(0., 0., 249. / 255., light_alpha)
                }
            };
            text = if dark {
                gpui::white()
            } else {
                gpui::hsla(0., 0., 0., 0.894)
            };
            Self {
                padding_right: px(14.),
                height: px(32.),
                hit_height: px(32.),
                min_width: px(120.),
                radius: px(4.),
                text_size: px(14.),
                bg: if dark {
                    gpui::hsla(0., 0., 1., 0.059)
                } else {
                    gpui::hsla(0., 0., 1., 0.7)
                },
                hover_bg: fill(0.5, 0.082),
                active_bg: fill(0.3, 0.031),
                border: Some(ink(dark, if dark { 0.08 } else { 0.058 })),
                border_bottom: (!dark).then(|| gpui::hsla(0., 0., 0., 0.162)),
                text,
                chevron: if dark {
                    gpui::hsla(0., 0., 1., 0.786)
                } else {
                    gpui::hsla(0., 0., 0., 0.62)
                },
                chevron_icon: "icons/select-chevron-windows.svg",
                chevron_size: (px(12.), px(12.)),
                gap: px(12.),
                ..base
            }
        } else if cfg!(target_os = "linux") {
            // libadwaita `GtkDropDown` (measured on Ubuntu 24.04): a 34px
            // button at alpha(currentColor, .1 / .15 / .3), 6px radius, bold
            // label, the pan-down triangle 16px in from the trailing edge.
            text = if dark {
                gpui::white()
            } else {
                gpui::hsla(240. / 360., 1., 0.012, 0.8)
            };
            let current = |alpha: f32| Hsla { a: alpha, ..text };
            Self {
                padding_right: px(16.),
                height: px(34.),
                hit_height: px(34.),
                min_width: px(0.),
                radius: px(6.),
                text_size: px(14.),
                bg: current(0.1),
                hover_bg: current(0.15),
                active_bg: current(0.3),
                text,
                chevron: text,
                chevron_icon: "icons/select-pan-down-linux.svg",
                chevron_size: (px(16.), px(16.)),
                gap: px(0.),
                weight: FontWeight::BOLD,
                ..base
            }
        } else {
            base
        }
    }

    /// The editor sidebar's select: the platform control in the editor's
    /// palette, the label filling the width.
    pub fn plain(theme: &Theme, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        let text = Hsla::from(theme.editor.text_1);
        let base = Self::bezel(theme, id, label);
        if cfg!(target_os = "macos") {
            Self {
                hit_height: px(30.),
                text,
                chevron: text,
                ..base
            }
            .stretch_label()
        } else {
            Self {
                padding_left: px(10.),
                padding_right: px(10.),
                height: px(30.),
                hit_height: px(30.),
                min_width: px(0.),
                radius: px(7.),
                text_size: px(13.),
                bg: Hsla::from(theme.editor.ctl),
                hover_bg: Hsla::from(theme.editor.ctl_hover),
                active_bg: Hsla::from(theme.editor.ctl_active),
                border: None,
                border_bottom: None,
                text,
                chevron: Hsla::from(theme.editor.text_3),
                chevron_icon: "icons/chevron-down.svg",
                chevron_size: (px(12.), px(12.)),
                gap: px(8.),
                ..base
            }
            .stretch_label()
        }
    }

    /// The label takes the remaining width and the chevron is pushed to the
    /// end.
    pub fn stretch_label(mut self) -> Self {
        self.stretch = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    pub fn on_open(
        mut self,
        handler: impl Fn(&Bounds<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open = Some(Box::new(handler));
        self
    }
}

/// The `NSPopUpButton` frame whose title sits where this trigger draws its
/// value, so the system menu opens with the checked row over it.
fn appkit_frame(shape: Shape, trigger: Bounds<Pixels>, anchor: Bounds<Pixels>) -> Bounds<Pixels> {
    match shape {
        Shape::Bezel => {
            let shift = px(MAC_TITLE_INSET - SETTINGS_LABEL_INSET);
            Bounds::new(
                point(anchor.left() - shift, anchor.top()),
                size(anchor.size.width + shift, anchor.size.height),
            )
        }
        Shape::Form => {
            let left = anchor.left() - px(MAC_TITLE_INSET);
            Bounds::new(
                point(left, anchor.center().y - px(MAC_BEZEL_HEIGHT / 2.)),
                size(trigger.right() - left, px(MAC_BEZEL_HEIGHT)),
            )
        }
    }
}

/// The `NSPopUpButton` frame for a trigger of another shape whose value is
/// drawn `label_inset` in from its left edge.
pub fn appkit_frame_for_label(trigger: Bounds<Pixels>, label_inset: Pixels) -> Bounds<Pixels> {
    let shift = px(MAC_TITLE_INSET) - label_inset;
    Bounds::new(
        point(trigger.left() - shift, trigger.top()),
        size(trigger.size.width + shift, trigger.size.height),
    )
}

fn measure(cell: Rc<Cell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    gpui::canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
        .absolute()
        .inset_0()
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Select {
            id,
            label,
            shape,
            padding_left,
            padding_right,
            height,
            hit_height,
            min_width,
            radius,
            text_size,
            weight,
            bg,
            hover_bg,
            active_bg,
            border,
            border_bottom,
            text,
            chevron,
            chevron_icon,
            chevron_size,
            chip,
            gap,
            stretch,
            disabled,
            on_click,
            on_open,
        } = self;

        let interactive = !disabled && (on_click.is_some() || on_open.is_some());
        let (text, chevron, chip) = if disabled {
            let fade = |mut color: Hsla, factor: f32| {
                color.a *= factor;
                color
            };
            (
                fade(text, 0.3),
                fade(chevron, 0.3),
                chip.map(|chip| fade(chip, 0.5)),
            )
        } else {
            (text, chevron, chip)
        };
        let anchor = Rc::new(Cell::new(None));
        let group = SharedString::from(format!("select-{id:?}"));

        let glyph = svg()
            .path(chevron_icon)
            .w(chevron_size.0)
            .h(chevron_size.1)
            .flex_shrink_0()
            .text_color(chevron);
        let value = div()
            .relative()
            .min_w_0()
            .truncate()
            .when(stretch, |this| this.flex_1())
            .child(label.clone())
            .when(shape == Shape::Form, |this| {
                this.child(measure(anchor.clone()))
            });

        let control = div()
            .id("select-control")
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(gap)
            .h(height)
            .when(shape == Shape::Bezel, |this| {
                this.flex_1()
                    .min_w(min_width)
                    .pl(padding_left)
                    .pr(padding_right)
                    .rounded(radius)
                    .overflow_hidden()
                    .bg(bg)
                    .when_some(border, |this, border| this.border_1().border_color(border))
                    .when(interactive, |this| {
                        this.group_hover(group.clone(), move |style| style.bg(hover_bg))
                            .group_active(group.clone(), move |style| style.bg(active_bg))
                    })
                    .child(measure(anchor.clone()))
                    .when_some(border_bottom, |this, line| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(1.))
                                .bg(line),
                        )
                    })
            })
            .child(value)
            .when(shape == Shape::Bezel && !stretch, |this| {
                this.child(div().flex_1())
            })
            .map(|this| match chip {
                Some(fill) => this.child(
                    div()
                        .size(px(MAC_CHIP))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(fill)
                        .child(glyph),
                ),
                None => this.child(glyph),
            });

        let frame_shape = shape;
        let frame_anchor = anchor.clone();
        let on_open = on_open.filter(|_| !disabled).map(|handler| {
            move |bounds: &Bounds<Pixels>, window: &mut Window, cx: &mut App| {
                let frame = if cfg!(target_os = "macos") {
                    frame_anchor
                        .get()
                        .map_or(*bounds, |anchor| appkit_frame(frame_shape, *bounds, anchor))
                } else {
                    *bounds
                };
                handler(&frame, window, cx)
            }
        });

        div()
            .id(id)
            .group(group)
            .role(gpui::Role::ComboBox)
            .aria_label(label)
            .when(
                interactive && keyboard_nav::active(window, cx),
                keyboard_nav::stop,
            )
            .flex()
            .flex_row()
            .items_center()
            .when(shape == Shape::Form, |this| {
                this.justify_end().pl(padding_left).pr(padding_right)
            })
            .h(hit_height)
            .text_size(text_size)
            .font_weight(weight)
            .text_color(text)
            .when(interactive, |this| this.cursor_pointer())
            .child(control)
            .when_some(on_click.filter(|_| !disabled), |this, handler| {
                this.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .when_some(on_open, crate::ui::Menu::trigger)
    }
}
