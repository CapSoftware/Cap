//! Geometry and gesture rules for the card stack, kept free of windows so
//! they can be tested.

use std::path::PathBuf;

use gpui::{Bounds, Pixels, point, px, size};

use super::settings::Side;

/// Space between the card and the side of the screen.
pub const EDGE: f32 = 40.;
/// How far above the bottom of the screen the first card ends, which clears
/// a Dock that is hidden until the pointer reaches it.
pub const BOTTOM: f32 = 101.;
/// The least room left between the first card and the bottom of the work
/// area, when a Dock or taskbar already takes the bottom of the screen.
pub const BOTTOM_MIN: f32 = 10.;
/// Space between stacked cards.
pub const GAP: f32 = 10.;
/// Room around the cards inside the window, so their shadows are not cut.
pub const PADDING: f32 = 12.;
/// How much of the tab the folded stack leaves at the bottom edge.
pub const TAB_HEIGHT: f32 = 31.;
/// How far above the tab a folding card's top stops.
pub const TAB_TUCK: f32 = 7.;
/// How far a two-finger swipe has to travel before it counts.
pub const SWIPE_DISTANCE: f32 = 70.;
/// A swipe down hides the stack as soon as it has gone this far.
pub const HIDE_START: f32 = 12.;
/// A sideways swipe towards the edge closes the card once it has gone this
/// far; the card then finishes the slide on its own.
pub const CLOSE_START: f32 = 24.;
/// How many closed captures Restore Last Capture can bring back.
pub const HISTORY: usize = 20;

pub fn stack_height(cards: usize, card_height: f32) -> f32 {
    if cards == 0 {
        return 0.;
    }
    cards as f32 * card_height + (cards - 1) as f32 * GAP + PADDING * 2.
}

/// Where the bottom of the first card goes: [`BOTTOM`] above the bottom of
/// the screen, but never lower than [`BOTTOM_MIN`] above the work area.
pub fn first_card_bottom(work_area: Bounds<Pixels>, screen_bottom: Pixels) -> Pixels {
    let work_bottom = work_area.origin.y + work_area.size.height;
    (screen_bottom - px(BOTTOM)).min(work_bottom - px(BOTTOM_MIN))
}

/// How many cards fit above `lifted` between the top of the work area and
/// the first card's bottom.
pub fn max_cards(work_area: Bounds<Pixels>, screen_bottom: Pixels, card_height: f32, lifted: f32) -> usize {
    let room = f32::from(first_card_bottom(work_area, screen_bottom) - work_area.origin.y)
        - lifted
        - PADDING * 2.
        + GAP;
    ((room / (card_height + GAP)).floor() as usize).max(1)
}

/// The window reaches the screen edge on its side, so a card leaving that
/// way slides all the way off the screen instead of being cut at the window.
fn side_left(work_area: Bounds<Pixels>, side: Side, width: Pixels) -> Pixels {
    match side {
        Side::Left => work_area.origin.x,
        Side::Right => work_area.origin.x + work_area.size.width - width,
    }
}

/// The window's width around a card: the edge gap on the screen side,
/// shadow room on the other.
pub fn stack_width(card_width: f32) -> f32 {
    card_width + EDGE + PADDING
}

/// From the window's left edge to the cards'.
pub fn card_inset(side: Side) -> f32 {
    match side {
        Side::Left => EDGE,
        Side::Right => PADDING,
    }
}

/// The window around `cards` cards in the bottom corner on `side`, raised by
/// `lifted` (another stack already in that corner).
pub fn stack_bounds(
    work_area: Bounds<Pixels>,
    screen_bottom: Pixels,
    side: Side,
    card_width: f32,
    card_height: f32,
    cards: usize,
    lifted: f32,
) -> Bounds<Pixels> {
    let width = px(stack_width(card_width));
    let height = px(stack_height(cards.max(1), card_height)).min(work_area.size.height);
    let bottom = first_card_bottom(work_area, screen_bottom) + px(PADDING) - px(lifted.max(0.));
    Bounds {
        origin: point(
            side_left(work_area, side, width),
            (bottom - height).max(work_area.origin.y),
        ),
        size: size(width, height),
    }
}

/// How far the stack slides down when it folds: until the first card's top
/// sits [`TAB_TUCK`] above the tab, so the cards go in under it. 213 pt at
/// the default size with a hidden Dock, as measured.
pub fn fold_distance(work_area: Bounds<Pixels>, first_card_top: Pixels) -> f32 {
    let tab_top = work_area.origin.y + work_area.size.height - px(TAB_HEIGHT);
    f32::from(tab_top - px(TAB_TUCK) - first_card_top).max(0.)
}

/// The tab at the bottom edge that brings a hidden stack back: as wide as a
/// card, under where the cards were.
pub fn tab_bounds(work_area: Bounds<Pixels>, side: Side, card_width: f32) -> Bounds<Pixels> {
    let width = px(card_width);
    let left = match side {
        Side::Left => work_area.origin.x + px(EDGE),
        Side::Right => work_area.origin.x + work_area.size.width - width - px(EDGE),
    };
    Bounds {
        origin: point(
            left,
            work_area.origin.y + work_area.size.height - px(TAB_HEIGHT),
        ),
        size: size(width, px(TAB_HEIGHT)),
    }
}

/// Which cards to drop when there are more than fit: the oldest that are not
/// busy. Indexes are newest first, the stack's order.
pub fn overflow(busy: &[bool], limit: usize) -> Vec<usize> {
    let mut excess = busy.len().saturating_sub(limit);
    let mut dropped = Vec::new();
    for (index, busy) in busy.iter().enumerate().rev() {
        if excess == 0 {
            break;
        }
        if !busy {
            dropped.push(index);
            excess -= 1;
        }
    }
    dropped
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swipe {
    /// Sideways towards the screen edge the stack sits on: close the card.
    Close,
    /// Down: fold the stack into the tab.
    Hide,
}

/// How far a sideways swipe has gone towards closing the card: positive
/// scroll totals (content moving right) for a stack on the left, negative
/// for one on the right. The other direction does nothing.
fn closing_distance(dx: f32, side: Side) -> f32 {
    match side {
        Side::Left => dx.max(0.),
        Side::Right => (-dx).max(0.),
    }
}

/// What a finished two-finger swipe does, from scroll totals in the
/// device's own direction (natural scrolling undone; see
/// `native::scroll_inverted`): negative `dy` is fingers moving down.
pub fn swipe(dx: f32, dy: f32, side: Side) -> Option<Swipe> {
    if dx.abs() >= dy.abs() {
        (closing_distance(dx, side) >= SWIPE_DISTANCE).then_some(Swipe::Close)
    } else {
        (-dy >= SWIPE_DISTANCE).then_some(Swipe::Hide)
    }
}

/// Whether a swipe still under way already reads as one down: the stack
/// hides at once, without waiting for the fingers to lift.
pub fn hides_early(dx: f32, dy: f32) -> bool {
    -dy >= HIDE_START && -dy > dx.abs()
}

/// Whether a swipe still under way already reads as a close: towards the
/// screen edge, mostly sideways, and far enough.
pub fn closes_early(dx: f32, dy: f32, side: Side) -> bool {
    closing_distance(dx, side) >= CLOSE_START && dx.abs() > dy.abs()
}

/// How far the card has slid towards the screen edge while a closing swipe
/// is under way.
pub fn swipe_offset(dx: f32, side: Side) -> f32 {
    let distance = closing_distance(dx, side);
    match side {
        Side::Left => -distance,
        Side::Right => distance,
    }
}

/// Recently closed captures, newest last, for Restore Last Capture.
#[derive(Default, Debug)]
pub struct Closed(Vec<PathBuf>);

impl Closed {
    pub fn push(&mut self, png: PathBuf) {
        self.0.retain(|existing| *existing != png);
        self.0.push(png);
        if self.0.len() > HISTORY {
            self.0.remove(0);
        }
    }

    /// The newest closed capture whose file still exists and is not already
    /// on screen.
    pub fn pop(&mut self, on_screen: &[PathBuf], exists: impl Fn(&PathBuf) -> bool) -> Option<PathBuf> {
        while let Some(png) = self.0.pop() {
            if exists(&png) && !on_screen.contains(&png) {
                return Some(png);
            }
        }
        None
    }

    pub fn forget(&mut self, png: &PathBuf) {
        self.0.retain(|existing| existing != png);
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A file name that does not clash with what is already in `dir`:
/// `name.png`, then `name 2.png`, `name 3.png`, ...
pub fn unique_path(dir: &std::path::Path, stem: &str, extension: &str, exists: impl Fn(&std::path::Path) -> bool) -> PathBuf {
    let first = dir.join(format!("{stem}.{extension}"));
    if !exists(&first) {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{stem} {n}.{extension}")))
        .find(|candidate| !exists(candidate))
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1440 x 900 screen with a 25 pt menu bar and a hidden Dock.
    fn work_area() -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.), px(25.)),
            size: size(px(1440.), px(875.)),
        }
    }

    const SCREEN_BOTTOM: f32 = 900.;

    #[test]
    fn the_first_card_sits_40_in_and_101_above_the_screen_bottom() {
        let left = stack_bounds(work_area(), px(SCREEN_BOTTOM), Side::Left, 210., 150., 1, 0.);
        assert_eq!(left.origin.x, px(0.), "the window reaches the screen edge");
        assert_eq!(left.origin.x + px(card_inset(Side::Left)), px(EDGE));
        assert_eq!(
            left.origin.y + left.size.height - px(PADDING),
            px(SCREEN_BOTTOM - BOTTOM)
        );
        assert_eq!(left.size.width, px(210. + EDGE + PADDING));
        assert_eq!(left.size.height, px(150. + PADDING * 2.));

        let right = stack_bounds(work_area(), px(SCREEN_BOTTOM), Side::Right, 210., 150., 1, 0.);
        assert_eq!(right.origin.x + right.size.width, px(1440.));
        assert_eq!(
            right.origin.x + px(card_inset(Side::Right)) + px(210.),
            px(1440. - EDGE)
        );
    }

    #[test]
    fn a_dock_that_takes_the_bottom_keeps_the_card_above_it() {
        let docked = Bounds {
            origin: point(px(0.), px(25.)),
            size: size(px(1440.), px(775.)),
        };
        assert_eq!(
            first_card_bottom(docked, px(SCREEN_BOTTOM)),
            px(800. - BOTTOM_MIN)
        );
        assert_eq!(
            first_card_bottom(work_area(), px(SCREEN_BOTTOM)),
            px(SCREEN_BOTTOM - BOTTOM)
        );
    }

    #[test]
    fn more_cards_grow_the_stack_upwards_160_apart() {
        let one = stack_bounds(work_area(), px(SCREEN_BOTTOM), Side::Left, 210., 150., 1, 0.);
        let three = stack_bounds(work_area(), px(SCREEN_BOTTOM), Side::Left, 210., 150., 3, 0.);
        assert_eq!(
            one.origin.y + one.size.height,
            three.origin.y + three.size.height
        );
        assert_eq!(three.size.height - one.size.height, px(2. * 160.));
        let lifted = stack_bounds(work_area(), px(SCREEN_BOTTOM), Side::Left, 210., 150., 1, 200.);
        assert_eq!(lifted.origin.y, one.origin.y - px(200.));
    }

    #[test]
    fn the_stack_never_leaves_the_work_area() {
        let many = stack_bounds(work_area(), px(SCREEN_BOTTOM), Side::Left, 210., 150., 40, 0.);
        assert!(many.origin.y >= px(25.));
        assert!(many.size.height <= px(875.));
        let limit = max_cards(work_area(), px(SCREEN_BOTTOM), 150., 0.);
        assert_eq!(limit, 4);
        let fits = stack_bounds(work_area(), px(SCREEN_BOTTOM), Side::Left, 210., 150., limit, 0.);
        assert!(fits.origin.y >= px(25.));
        let short = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(800.), px(200.)),
        };
        assert_eq!(max_cards(short, px(200.), 150., 0.), 1);
        assert!(max_cards(work_area(), px(SCREEN_BOTTOM), 150., 400.) < limit);
    }

    #[test]
    fn the_tab_is_a_card_wide_strip_at_the_bottom_edge() {
        let tab = tab_bounds(work_area(), Side::Left, 210.);
        assert_eq!(tab.origin.y + tab.size.height, px(900.));
        assert_eq!(tab.size, size(px(210.), px(TAB_HEIGHT)));
        assert_eq!(tab.origin.x, px(EDGE));
        let right = tab_bounds(work_area(), Side::Right, 210.);
        assert_eq!(right.origin.x + right.size.width, px(1440. - EDGE));
    }

    #[test]
    fn folding_slides_the_stack_213_pt_with_the_dock_hidden() {
        let full = Bounds {
            origin: point(px(0.), px(25.)),
            size: size(px(1440.), px(1415.)),
        };
        let first = stack_bounds(full, px(1440.), Side::Left, 210., 150., 1, 0.);
        let card_top = first.origin.y + px(PADDING);
        assert_eq!(fold_distance(full, card_top), 213.);
        // A larger card starts higher, so it travels further.
        let big = stack_bounds(full, px(1440.), Side::Left, 270., 193., 1, 0.);
        assert_eq!(fold_distance(full, big.origin.y + px(PADDING)), 256.);
    }

    #[test]
    fn a_swipe_down_hides_as_soon_as_it_reads_as_one() {
        assert!(!hides_early(0., -8.));
        assert!(hides_early(0., -12.));
        assert!(hides_early(5., -15.));
        assert!(!hides_early(20., -15.));
        assert!(!hides_early(0., 30.));
    }

    #[test]
    fn a_sideways_swipe_closes_once_it_has_gone_far_enough_towards_the_edge() {
        assert!(!closes_early(20., 0., Side::Left));
        assert!(closes_early(24., 0., Side::Left));
        assert!(closes_early(30., 10., Side::Left));
        assert!(!closes_early(-30., 0., Side::Left));
        assert!(closes_early(-30., 0., Side::Right));
        assert!(!closes_early(30., 40., Side::Left));
    }

    #[test]
    fn overflow_drops_the_oldest_idle_cards() {
        assert_eq!(overflow(&[false, false, false], 2), vec![2]);
        assert_eq!(overflow(&[false, false, true], 2), vec![1]);
        assert!(overflow(&[true, true, true], 2).is_empty());
        assert!(overflow(&[false], 3).is_empty());
    }

    #[test]
    fn one_sideways_direction_closes_and_the_other_does_nothing() {
        assert_eq!(swipe(80., 5., Side::Left), Some(Swipe::Close));
        assert_eq!(swipe(-80., 5., Side::Left), None);
        assert_eq!(swipe(-80., 5., Side::Right), Some(Swipe::Close));
        assert_eq!(swipe(80., 5., Side::Right), None);
        assert_eq!(swipe(30., 2., Side::Left), None, "too short");
        assert_eq!(swipe(5., -90., Side::Left), Some(Swipe::Hide));
        assert_eq!(swipe(5., 90., Side::Left), None, "up does nothing");
    }

    #[test]
    fn a_closing_card_slides_towards_its_edge() {
        assert_eq!(swipe_offset(40., Side::Left), -40.);
        assert_eq!(swipe_offset(-40., Side::Left), 0.);
        assert_eq!(swipe_offset(-40., Side::Right), 40.);
        assert_eq!(swipe_offset(40., Side::Right), 0.);
    }

    #[test]
    fn restore_brings_back_the_newest_closed_capture_still_on_disk() {
        let mut closed = Closed::default();
        let a = PathBuf::from("/a.png");
        let b = PathBuf::from("/b.png");
        let c = PathBuf::from("/c.png");
        closed.push(a.clone());
        closed.push(b.clone());
        closed.push(c.clone());
        closed.push(a.clone());
        assert_eq!(closed.pop(&[], |path| *path != a), Some(c.clone()));
        assert_eq!(closed.pop(&[b.clone()], |_| true), None);
        assert!(closed.is_empty());

        for n in 0..(HISTORY + 5) {
            closed.push(PathBuf::from(format!("/{n}.png")));
        }
        assert_eq!(closed.0.len(), HISTORY);
        closed.forget(&PathBuf::from(format!("/{}.png", HISTORY + 4)));
        assert_eq!(
            closed.pop(&[], |_| true),
            Some(PathBuf::from(format!("/{}.png", HISTORY + 3)))
        );
    }

    #[test]
    fn saved_files_never_overwrite() {
        let dir = std::path::Path::new("/out");
        let taken = ["/out/Shot.png", "/out/Shot 2.png"];
        let path = unique_path(dir, "Shot", "png", |path| {
            taken.iter().any(|taken| std::path::Path::new(taken) == path)
        });
        assert_eq!(path, PathBuf::from("/out/Shot 3.png"));
        assert_eq!(
            unique_path(dir, "New", "png", |_| false),
            PathBuf::from("/out/New.png")
        );
    }
}
