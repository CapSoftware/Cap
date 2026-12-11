//! Pieces shared by the capture HUDs (Quick Capture's bar, the scrolling
//! screenshot bar), so they look and behave the same.

use gpui::{
    Div, ElementId, FontWeight, InteractiveElement as _, ParentElement as _, Stateful,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px, rgb,
};

use crate::theme::Theme;

/// The HUD's main action (Capture, Done): accent fill, white label, and the
/// Return key hint where Return does the same thing.
pub fn primary_button(
    id: impl Into<ElementId>,
    label: &'static str,
    ready: bool,
    return_hint: bool,
) -> Stateful<Div> {
    action_button(id, label, ready, return_hint, false)
}

/// [`primary_button`] that starts a recording: a record dot before the label.
pub fn record_button(id: impl Into<ElementId>, label: &'static str, ready: bool) -> Stateful<Div> {
    action_button(id, label, ready, true, true)
}

fn action_button(
    id: impl Into<ElementId>,
    label: &'static str,
    ready: bool,
    return_hint: bool,
    record_dot: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(36.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(10.))
        .bg(rgb(Theme::TARGET_HIGHLIGHT))
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(gpui::white())
        .whitespace_nowrap()
        .when(ready, |button| {
            button.cursor_pointer().hover(|style| style.opacity(0.9))
        })
        .when(!ready, |button| button.opacity(0.4))
        .when(record_dot, |button| {
            button.child(
                div()
                    .size(px(8.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(Theme::dark().red_9),
            )
        })
        .child(label)
        .when(return_hint, |button| {
            button.child(
                div()
                    .text_color(gpui::hsla(0., 0., 1., 0.7))
                    .child(RETURN_KEY),
            )
        })
}

pub const RETURN_KEY: &str = "\u{23ce}";

/// Width of [`primary_button`] around a label `label_width` wide.
pub fn primary_button_width(label_width: f32, return_key_width: Option<f32>) -> f32 {
    label_width + 24. + return_key_width.map_or(0., |key| key + 6.)
}
