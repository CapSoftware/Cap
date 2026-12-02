//! Geometry and gesture rules for the card stack, kept free of windows so
//! they can be tested.

use std::path::PathBuf;

use gpui::{Bounds, Pixels, point, px, size};

use super::settings::Side;

/// Space between the card and the screen edges.
pub const EDGE: f32 = 20.;
/// Space between stacked cards.
pub const GAP: f32 = 12.;
/// Room around the cards inside the window, so their shadows are not cut.
pub const PADDING: f32 = 12.;
/// The tab the stack folds into when it is hidden for a while.
pub const TAB_WIDTH: f32 = 56.;
pub const TAB_HEIGHT: f32 = 22.;
/// How far a two-finger swipe has to travel before it counts.
pub const SWIPE_DISTANCE: f32 = 70.;
/// How many closed captures Restore Last Capture can bring back.
pub const HISTORY: usize = 20;

pub fn stack_height(cards: usize, card_height: f32) -> f32 {
    if cards == 0 {
        return 0.;
    }
    cards as f32 * card_height + (cards - 1) as f32 * GAP + PADDING * 2.
}

/// How many cards fit above `lifted` on a work area this tall.
pub fn max_cards(available_height: f32, card_height: f32, lifted: f32) -> usize {
    let room = available_height - lifted - EDGE * 2. - PADDING * 2. + GAP;
    ((room / (card_height + GAP)).floor() as usize).max(1)
}

/// The window around `cards` cards in the bottom corner on `side`, raised by
/// `lifted` (another stack already in that corner).
pub fn stack_bounds(
    work_area: Bounds<Pixels>,
    side: Side,
    card_width: f32,
    card_height: f32,
    cards: usize,
    lifted: f32,
) -> Bounds<Pixels> {
    let width = px(card_width + PADDING * 2.);
    let height = px(stack_height(cards.max(1), card_height)).min(work_area.size.height);
    let left = match side {
        Side::Left => work_area.origin.x + px(EDGE - PADDING),
        Side::Right => {
            work_area.origin.x + work_area.size.width - width - px(EDGE - PADDING)
        }
    };
    let bottom =
        work_area.origin.y + work_area.size.height - px(EDGE - PADDING) - px(lifted.max(0.));
    Bounds {
        origin: point(left, (bottom - height).max(work_area.origin.y)),
        size: size(width, height),
    }
}

/// The small tab at the bottom edge that brings a hidden stack back.
pub fn tab_bounds(work_area: Bounds<Pixels>, side: Side, card_width: f32) -> Bounds<Pixels> {
    let center = match side {
        Side::Left => work_area.origin.x + px(EDGE + card_width / 2.),
        Side::Right => work_area.origin.x + work_area.size.width - px(EDGE + card_width / 2.),
    };
    Bounds {
        origin: point(
            center - px(TAB_WIDTH / 2.),
            work_area.origin.y + work_area.size.height - px(TAB_HEIGHT),
        ),
        size: size(px(TAB_WIDTH), px(TAB_HEIGHT)),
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

/// What a finished two-finger swipe does. `dx`/`dy` are the content-direction
/// scroll totals, so natural scrolling is honoured the way the system
/// applies it: a card moves the way the content would.
pub fn swipe(dx: f32, dy: f32, side: Side) -> Option<Swipe> {
    if dx.abs() >= dy.abs() {
        let towards_edge = match side {
            Side::Left => dx < 0.,
            Side::Right => dx > 0.,
        };
        (towards_edge && dx.abs() >= SWIPE_DISTANCE).then_some(Swipe::Close)
    } else {
        (dy > 0. && dy >= SWIPE_DISTANCE).then_some(Swipe::Hide)
    }
}

/// How far a card follows the fingers while a sideways swipe is under way:
/// only towards the edge, the way it will leave.
pub fn swipe_offset(dx: f32, side: Side) -> f32 {
    match side {
        Side::Left => dx.min(0.),
        Side::Right => dx.max(0.),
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

    fn work_area() -> Bounds<Pixels> {
        Bounds {
            origin: point(px(0.), px(25.)),
            size: size(px(1440.), px(875.)),
        }
    }

    #[test]
    fn the_stack_sits_in_the_chosen_bottom_corner_twenty_points_in() {
        let left = stack_bounds(work_area(), Side::Left, 160., 110., 1, 0.);
        assert_eq!(left.origin.x + px(PADDING), px(EDGE));
        assert_eq!(
            left.origin.y + left.size.height - px(PADDING),
            px(25. + 875. - EDGE)
        );
        assert_eq!(left.size.width, px(160. + PADDING * 2.));
        assert_eq!(left.size.height, px(110. + PADDING * 2.));

        let right = stack_bounds(work_area(), Side::Right, 160., 110., 1, 0.);
        assert_eq!(
            right.origin.x + right.size.width - px(PADDING),
            px(1440. - EDGE)
        );
    }

    #[test]
    fn more_cards_grow_the_stack_upwards_and_a_studio_stack_lifts_it() {
        let one = stack_bounds(work_area(), Side::Left, 160., 110., 1, 0.);
        let three = stack_bounds(work_area(), Side::Left, 160., 110., 3, 0.);
        assert_eq!(
            one.origin.y + one.size.height,
            three.origin.y + three.size.height
        );
        assert_eq!(three.size.height, px(3. * 110. + 2. * GAP + PADDING * 2.));
        let lifted = stack_bounds(work_area(), Side::Left, 160., 110., 1, 200.);
        assert_eq!(lifted.origin.y, one.origin.y - px(200.));
    }

    #[test]
    fn the_stack_never_leaves_the_work_area() {
        let many = stack_bounds(work_area(), Side::Left, 160., 110., 40, 0.);
        assert!(many.origin.y >= px(25.));
        assert!(many.size.height <= px(875.));
        let limit = max_cards(875., 110., 0.);
        assert_eq!(limit, 6);
        let fits = stack_bounds(work_area(), Side::Left, 160., 110., limit, 0.);
        assert!(fits.origin.y >= px(25.));
        assert_eq!(max_cards(100., 110., 0.), 1);
        assert!(max_cards(875., 110., 400.) < limit);
    }

    #[test]
    fn the_tab_hugs_the_bottom_edge_under_the_stack() {
        let tab = tab_bounds(work_area(), Side::Left, 160.);
        assert_eq!(tab.origin.y + tab.size.height, px(900.));
        assert_eq!(tab.origin.x + tab.size.width / 2., px(EDGE + 80.));
        let right = tab_bounds(work_area(), Side::Right, 160.);
        assert_eq!(right.origin.x + right.size.width / 2., px(1440. - EDGE - 80.));
    }

    #[test]
    fn overflow_drops_the_oldest_idle_cards() {
        assert_eq!(overflow(&[false, false, false], 2), vec![2]);
        assert_eq!(overflow(&[false, false, true], 2), vec![1]);
        assert!(overflow(&[true, true, true], 2).is_empty());
        assert!(overflow(&[false], 3).is_empty());
    }

    #[test]
    fn swipes_close_towards_the_edge_and_hide_downwards() {
        assert_eq!(swipe(-80., 5., Side::Left), Some(Swipe::Close));
        assert_eq!(swipe(80., 5., Side::Left), None);
        assert_eq!(swipe(80., 5., Side::Right), Some(Swipe::Close));
        assert_eq!(swipe(-30., 2., Side::Left), None, "too short");
        assert_eq!(swipe(5., 90., Side::Left), Some(Swipe::Hide));
        assert_eq!(swipe(5., -90., Side::Left), None, "up does nothing");
        assert_eq!(swipe_offset(-40., Side::Left), -40.);
        assert_eq!(swipe_offset(40., Side::Left), 0.);
        assert_eq!(swipe_offset(40., Side::Right), 40.);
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
