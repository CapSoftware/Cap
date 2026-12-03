//! First-use tips: a small dark note above the stack, text only, each shown
//! once. They appear and move with no animation, and "Got it!" dismisses
//! them.

use std::{cell::Cell, ops::Range, rc::Rc};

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

/// The note's window height before the note has drawn and reported its
/// own; the note sits at the window's bottom either way.
pub const HEIGHT: f32 = 170.;

pub struct TipNoteView {
    tip: Tip,
    on_done: Box<dyn Fn(&mut App)>,
    /// Told the note's height whenever it changes, so the window can fit it.
    on_height: Rc<dyn Fn(f32, &mut App)>,
    reported: Rc<Cell<f32>>,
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
        let (on_height, reported) = (self.on_height.clone(), self.reported.clone());
        let measure = gpui::canvas(
            move |bounds, _, cx| {
                let height = f32::from(bounds.size.height).ceil();
                if height > 0. && height != reported.get() {
                    reported.set(height);
                    let on_height = on_height.clone();
                    cx.defer(move |cx| on_height(height, cx));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let body = div()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(gpui::white().opacity(0.9))
            .child(
                StyledText::new(plain).with_highlights(bold.into_iter().map(|range| {
                    (
                        range,
                        HighlightStyle {
                            font_weight: Some(FontWeight::BOLD),
                            color: Some(gpui::white()),
                            ..Default::default()
                        },
                    )
                })),
            );
        div()
            .id("screenshot-card-tip")
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .font_family(crate::theme::UI_FONT)
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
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
                    )
                    .child(measure),
            )
    }
}

/// Where a note `height` tall goes for a top card at `card` (screen
/// bounds): its width, just above it. On a stack too tall for it to fit
/// above, it goes beside the top card instead, on the side away from the
/// screen edge, so it never covers a card; either way it stays whole on
/// screen.
pub fn bounds_above(
    card: Bounds<Pixels>,
    work_area: Bounds<Pixels>,
    height: f32,
    side: super::settings::Side,
) -> Bounds<Pixels> {
    let gap = px(super::layout::GAP);
    let above = card.origin.y - gap - px(height);
    if above >= work_area.origin.y {
        return Bounds {
            origin: point(card.origin.x, above),
            size: size(card.size.width, px(height)),
        };
    }
    // Beside the stack, as wide as the card or the room there, whichever is
    // less; with too little room for a readable note it comes down over the
    // top card, still whole on screen.
    let room = match side {
        super::settings::Side::Left => {
            work_area.origin.x + work_area.size.width - (card.origin.x + card.size.width + gap)
        }
        super::settings::Side::Right => card.origin.x - gap - work_area.origin.x,
    };
    let width = card.size.width.min(room);
    if width < px(MIN_BESIDE_WIDTH) {
        return Bounds {
            origin: point(card.origin.x, work_area.origin.y),
            size: size(card.size.width, px(height)),
        };
    }
    let x = match side {
        super::settings::Side::Left => card.origin.x + card.size.width + gap,
        super::settings::Side::Right => card.origin.x - gap - width,
    };
    let lowest = work_area.origin.y + work_area.size.height - px(height);
    Bounds {
        origin: point(x, card.origin.y.min(lowest).max(work_area.origin.y)),
        size: size(width, px(height)),
    }
}

/// The narrowest a note beside the stack may be and still read well.
const MIN_BESIDE_WIDTH: f32 = 140.;

pub fn open(
    tip: Tip,
    bounds: Bounds<Pixels>,
    display_id: Option<gpui::DisplayId>,
    excluded: bool,
    on_done: impl Fn(&mut App) + 'static,
    on_height: impl Fn(f32, &mut App) + 'static,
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
                    on_height: Rc::new(on_height),
                    reported: Rc::new(Cell::new(0.)),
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
    use super::super::settings::Side;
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
            [
                Tip::FirstCapture,
                Tip::SwipeDown,
                Tip::RightClick,
                Tip::Space,
                Tip::DoubleClick
            ]
        );
    }

    fn card(top: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(40.), px(top)),
            size: size(px(width), px(height)),
        }
    }

    #[test]
    fn the_note_sits_just_above_the_top_card_when_there_is_room() {
        let work_area = Bounds {
            origin: point(px(0.), px(25.)),
            size: size(px(1440.), px(875.)),
        };
        let note = bounds_above(card(649., 210., 150.), work_area, 140., Side::Left);
        assert_eq!(note.origin, point(px(40.), px(649. - 10. - 140.)));
        assert_eq!(note.size, size(px(210.), px(140.)));
    }

    /// Every card size, every stack height up to a full stack (a 1440 pt
    /// ultrawide among them), both sides, and notes as tall as long
    /// translations make them: the note is always whole on screen and never
    /// covers a card.
    #[test]
    fn the_note_stays_on_screen_over_a_full_stack() {
        use super::super::{layout, settings};
        // Screen height, menu bar, and a visible Dock's height.
        for (screen, menu_bar, dock) in [
            (900., 25., 0.),
            (900., 25., 70.),
            (1080., 25., 0.),
            (1117., 37., 0.),
            (1440., 25., 0.),
        ] {
            let work_area = Bounds {
                origin: point(px(0.), px(menu_bar)),
                size: size(px(1440.), px(screen - menu_bar - dock)),
            };
            for (width, height) in settings::SIZE_STEPS.iter().zip(settings::SIZE_HEIGHTS) {
                let limit = layout::max_cards(work_area, px(screen), height, 0.);
                assert!(limit >= 1);
                let first_top =
                    f32::from(layout::first_card_bottom(work_area, px(screen))) - height;
                for cards in 1..=limit {
                    let top = first_top - (cards - 1) as f32 * (height + layout::GAP);
                    assert!(top >= menu_bar, "{cards} cards of {height} on {screen}");
                    for (note, side) in [100., HEIGHT, 230., 320.]
                        .into_iter()
                        .flat_map(|note| [(note, Side::Left), (note, Side::Right)])
                    {
                        let left = match side {
                            Side::Left => 40.,
                            Side::Right => 1440. - 40. - width,
                        };
                        let top_card = Bounds {
                            origin: point(px(left), px(top)),
                            size: size(px(*width), px(height)),
                        };
                        let bounds = bounds_above(top_card, work_area, note, side);
                        // No card of the stack (all in the top card's column,
                        // from its top down) is under the note.
                        let column = Bounds {
                            origin: top_card.origin,
                            size: size(px(*width), px(screen) - px(top)),
                        };
                        assert!(!bounds.intersects(&column), "{note} covers {cards} cards");
                        assert!(
                            bounds.origin.x >= work_area.origin.x
                                && bounds.origin.x + bounds.size.width
                                    <= work_area.origin.x + work_area.size.width,
                            "{note} off screen sideways"
                        );
                        assert!(
                            bounds.origin.y >= work_area.origin.y,
                            "{note} over {cards} cards"
                        );
                        assert!(
                            bounds.origin.y + bounds.size.height
                                <= work_area.origin.y + work_area.size.height,
                            "{note} over {cards} cards"
                        );
                        assert_eq!(bounds.size.height, px(note));
                    }
                }
            }
        }
    }

    /// A narrow screen with big cards: the note beside a full stack narrows to
    /// the room there and never leaves the screen; with no room at all it
    /// stays whole on screen over the top card.
    #[test]
    fn the_note_beside_a_full_stack_fits_a_narrow_screen() {
        for (screen_width, card_width) in [(720., 350.), (600., 350.), (560., 350.)] {
            let work_area = Bounds {
                origin: point(px(0.), px(25.)),
                size: size(px(screen_width), px(875.)),
            };
            for side in [Side::Left, Side::Right] {
                let left = match side {
                    Side::Left => 40.,
                    Side::Right => screen_width - 40. - card_width,
                };
                let top_card = Bounds {
                    origin: point(px(left), px(30.)),
                    size: size(px(card_width), px(250.)),
                };
                let bounds = bounds_above(top_card, work_area, HEIGHT, side);
                assert!(
                    bounds.origin.x >= work_area.origin.x,
                    "{screen_width} {side:?}"
                );
                assert!(
                    bounds.origin.x + bounds.size.width
                        <= work_area.origin.x + work_area.size.width,
                    "{screen_width} {side:?}"
                );
                assert!(bounds.origin.y >= work_area.origin.y);
            }
        }
    }

    #[test]
    fn bold_words_follow_the_markers() {
        let (plain, bold) = bold_ranges("Hover or simply **drag & drop** them");
        assert_eq!(plain, "Hover or simply drag & drop them");
        assert_eq!(bold, [16..27]);
        assert_eq!(&plain[16..27], "drag & drop");
    }
}
