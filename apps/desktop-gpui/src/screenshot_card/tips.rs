//! First-use tips: a small dark note above the stack, text only, each shown
//! once. They appear and move with no animation, and "Got it!" dismisses
//! them.

use std::ops::Range;

use gpui::{
    App, AppContext as _, Bounds, Context, FontWeight, HighlightStyle, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, StatefulInteractiveElement as _, Styled,
    StyledText, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, px,
    size,
};

use crate::{i18n::tr, platform};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tip {
    /// The first screenshot ever: what the card is for.
    FirstCapture,
    /// Three cards up: swipe down to put them away.
    SwipeDown,
    RightClick,
    Space,
    DoubleClick,
    /// After the preview: Pin keeps an image on screen.
    Pin,
    /// After a swipe close: History brings it back.
    History,
}

impl Tip {
    pub fn key(self) -> &'static str {
        match self {
            Self::FirstCapture => super::settings::FIRST_CAPTURE_TIP,
            Self::SwipeDown => "swipeDown",
            Self::RightClick => "rightClick",
            Self::Space => "space",
            Self::DoubleClick => "doubleClick",
            Self::Pin => "pin",
            Self::History => "history",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::FirstCapture => tr::screenshot_card::tips::first_title(),
            _ => tr::screenshot_card::tips::quick_tip(),
        }
    }

    /// The body, with `**` around the words drawn bold.
    pub fn body(self) -> &'static str {
        match self {
            Self::FirstCapture => tr::screenshot_card::tips::first_body(),
            Self::SwipeDown => tr::screenshot_card::tips::swipe_down(),
            Self::RightClick => tr::screenshot_card::tips::right_click(),
            Self::Space => tr::screenshot_card::tips::space(),
            Self::DoubleClick => tr::screenshot_card::tips::double_click(),
            Self::Pin => tr::screenshot_card::tips::pin(),
            Self::History => tr::screenshot_card::tips::history(),
        }
    }
}

/// The tip a new capture brings, given the tips already shown and how many
/// cards are up: the first-screenshot note first, the swipe-down note once
/// three cards are up, then one of the others per capture. The reference's
/// order is known for the first two only; the rest teach one thing each.
pub fn for_capture(shown: &[String], cards: usize) -> Option<Tip> {
    let new = |tip: Tip| !shown.iter().any(|key| key == tip.key());
    if new(Tip::FirstCapture) {
        return Some(Tip::FirstCapture);
    }
    if cards >= 3 && new(Tip::SwipeDown) {
        return Some(Tip::SwipeDown);
    }
    [Tip::RightClick, Tip::Space, Tip::DoubleClick]
        .into_iter()
        .find(|tip| new(*tip))
}

/// Room the note's window takes; the note itself sits at its bottom.
pub const HEIGHT: f32 = 170.;

pub struct TipNoteView {
    tip: Tip,
    on_done: Box<dyn Fn(&mut App)>,
    pub empty: bool,
}

/// `text` without its `**` markers, and the byte ranges they made bold.
pub fn bold_ranges(text: &str) -> (String, Vec<Range<usize>>) {
    let mut plain = String::new();
    let mut bold = Vec::new();
    for (index, run) in text.split("**").enumerate() {
        let start = plain.len();
        plain.push_str(run);
        if index % 2 == 1 && !run.is_empty() {
            bold.push(start..plain.len());
        }
    }
    (plain, bold)
}

impl Render for TipNoteView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.empty {
            return div().id("screenshot-card-tip").size_full();
        }
        let (plain, bold) = bold_ranges(self.tip.body());
        let body = div()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(gpui::white().opacity(0.9))
            .child(StyledText::new(plain).with_highlights(bold.into_iter().map(|range| {
                (
                    range,
                    HighlightStyle {
                        font_weight: Some(FontWeight::BOLD),
                        color: Some(gpui::white()),
                        ..Default::default()
                    },
                )
            })));
        div()
            .id("screenshot-card-tip")
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .font_family(crate::theme::UI_FONT)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(gpui::rgb(0x2b2b2b))
                    .border_1()
                    .border_color(gpui::white().opacity(0.1))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::white())
                            .child(self.tip.title()),
                    )
                    .child(body)
                    .child(
                        div()
                            .id("screenshot-card-tip-done")
                            .h(px(26.))
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(gpui::white().opacity(0.14))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::white())
                            .child(tr::screenshot_card::tips::got_it())
                            .on_click(cx.listener(|this, _, _, cx| (this.on_done)(cx))),
                    ),
            )
    }
}

/// Where the note goes for a top card at `card` (screen bounds): its width,
/// just above it. A stack that reaches the top of the work area leaves no
/// room above, so the note comes down over the top card instead of losing
/// its text off screen.
pub fn bounds_above(card: Bounds<Pixels>, work_area: Bounds<Pixels>) -> Bounds<Pixels> {
    let above = card.origin.y - px(super::layout::GAP) - px(HEIGHT);
    Bounds {
        origin: point(card.origin.x, above.max(work_area.origin.y)),
        size: size(card.size.width, px(HEIGHT)),
    }
}

pub fn open(
    tip: Tip,
    bounds: Bounds<Pixels>,
    display_id: Option<gpui::DisplayId>,
    excluded: bool,
    on_done: impl Fn(&mut App) + 'static,
    cx: &mut App,
) -> Option<WindowHandle<TipNoteView>> {
    let handle = cx
        .open_window(
            WindowOptions {
                #[cfg(target_os = "linux")]
                app_id: Some(crate::app_windows::app_id().into()),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                display_id,
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: true,
                is_resizable: false,
                is_minimizable: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |_, cx| {
                cx.new(|_| TipNoteView {
                    tip,
                    on_done: Box::new(on_done),
                    empty: false,
                })
            },
        )
        .map_err(|error| tracing::warn!("screenshot card tip failed to open: {error:#}"))
        .ok()?;
    let native = handle
        .update(cx, |_, window, _| {
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: super::overlay_level(),
                    join_all_spaces: true,
                    shadow: false,
                },
            );
            platform::show_window_without_focus(window);
            platform::native_window(window)
        })
        .ok()
        .flatten();
    if let Some(native) = &native {
        platform::set_window_unanimated(native);
        if excluded {
            platform::set_window_capture_hidden(native, true);
        }
    }
    crate::app_windows::remove_popup_window_chrome(native, cx);
    Some(handle)
}

pub fn close(handle: WindowHandle<TipNoteView>, cx: &mut App) {
    handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn the_first_screenshot_gets_its_own_note() {
        assert_eq!(for_capture(&[], 1), Some(Tip::FirstCapture));
    }

    #[test]
    fn three_cards_bring_the_swipe_down_note() {
        let after_first = shown(&["firstCapture"]);
        assert_eq!(for_capture(&after_first, 3), Some(Tip::SwipeDown));
        assert_ne!(for_capture(&after_first, 2), Some(Tip::SwipeDown));
    }

    #[test]
    fn each_tip_shows_once_then_never_again() {
        let mut seen = Vec::new();
        let mut order = Vec::new();
        while let Some(tip) = for_capture(&seen, 3) {
            assert!(!order.contains(&tip), "{tip:?} came back");
            order.push(tip);
            seen.push(tip.key().to_string());
        }
        assert_eq!(
            order,
            [Tip::FirstCapture, Tip::SwipeDown, Tip::RightClick, Tip::Space, Tip::DoubleClick]
        );
    }

    #[test]
    fn the_note_sits_above_the_top_card_and_stays_on_screen() {
        let work_area = Bounds {
            origin: point(px(0.), px(25.)),
            size: size(px(1440.), px(875.)),
        };
        let card = |top: f32| Bounds {
            origin: point(px(40.), px(top)),
            size: size(px(210.), px(150.)),
        };
        let roomy = bounds_above(card(649.), work_area);
        assert_eq!(roomy.origin, point(px(40.), px(649. - 10. - HEIGHT)));
        assert_eq!(roomy.size, size(px(210.), px(HEIGHT)));
        // Four default cards on a 900 pt screen: the top card is at 169.
        let crowded = bounds_above(card(169.), work_area);
        assert_eq!(crowded.origin.y, px(25.));
        assert_eq!(crowded.size.height, px(HEIGHT));
    }

    #[test]
    fn bold_words_follow_the_markers() {
        let (plain, bold) = bold_ranges("Hover or simply **drag & drop** them");
        assert_eq!(plain, "Hover or simply drag & drop them");
        assert_eq!(bold, [16..27]);
        assert_eq!(&plain[16..27], "drag & drop");
    }
}
