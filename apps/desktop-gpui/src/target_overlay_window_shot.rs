//! Screenshot mode's window picker: the window under the pointer is tinted
//! and outlined, the rest of the screen is left as it is, and a click
//! captures the window. Windows behind others and windows of inactive apps
//! are picked the same way.

use gpui::{
    App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px, rgb,
};

use super::{AreaRect, OverlayWindow};
use crate::theme::Theme;

/// The outline follows the window's own corners.
const OUTLINE_RADIUS: f32 = if cfg!(target_os = "macos") {
    10.
} else if cfg!(target_os = "windows") {
    8.
} else {
    0.
};

const TINT_ALPHA: f32 = 0.22;
const OUTLINE_ALPHA: f32 = 0.9;

/// Not visible, but enough for the overlay to take a click anywhere on its
/// display rather than let it fall through to the app below.
const CLICK_CATCHER_ALPHA: f32 = 0.004;

impl OverlayWindow {
    pub(super) fn render_window_shot_variant(
        &mut self,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let bounds = self
            .select
            .read(cx)
            .active_window()
            .filter(|window| window.display_id == self.display_id)
            .map(|window| window.bounds.scaled(1. / self.capture_scale));
        self.window_drawn.set(bounds);

        div()
            .id("window-shot-variant")
            .size_full()
            .relative()
            .bg(gpui::hsla(0., 0., 0., CLICK_CATCHER_ALPHA))
            .on_click(cx.listener(|this, _, _, cx| this.capture_hovered_window(cx)))
            .when_some(bounds, |variant, bounds| variant.child(highlight(bounds)))
            .into_any_element()
    }

    fn capture_hovered_window(&mut self, cx: &mut Context<Self>) {
        self.select.update(cx, |select, cx| {
            select.pin_hovered(cx);
        });
        let Some(target) = self.target(cx) else {
            return;
        };
        tracing::info!("window picked for a screenshot");
        cx.defer(move |cx: &mut App| crate::screenshot::take_screenshot(target, cx));
    }
}

fn highlight(bounds: AreaRect) -> impl IntoElement {
    div()
        .absolute()
        .left(px(bounds.x))
        .top(px(bounds.y))
        .w(px(bounds.width))
        .h(px(bounds.height))
        .rounded(px(OUTLINE_RADIUS))
        .bg(Theme::with_alpha(rgb(Theme::TARGET_HIGHLIGHT), TINT_ALPHA))
        .border_2()
        .border_color(Theme::with_alpha(
            rgb(Theme::TARGET_HIGHLIGHT),
            OUTLINE_ALPHA,
        ))
}
