//! The finish every "start" pill shares, so starting a recording and starting
//! a note look like the same kind of action: the record overlay's Start
//! Recording and Notes' Start note.
//!
//! `bg-linear-to-r from-blue-10 via-blue-10 to-blue-11` (one step lighter in
//! dark mode): the via stop sits at 50% with the from colour, so the ramp only
//! starts halfway. White ink, a white wash on hover, and the caret half set
//! off by a white hairline over a faint white panel.

use gpui::{Background, Hsla, linear_color_stop, linear_gradient};

use crate::theme::Theme;

/// The pill's fill.
pub fn fill(theme: &Theme) -> Background {
    let (from, to) = if theme.is_dark() {
        (theme.blue_9, theme.blue_10)
    } else {
        (theme.blue_10, theme.blue_11)
    };
    linear_gradient(
        90.,
        linear_color_stop(Hsla::from(from), 0.5),
        linear_color_stop(Hsla::from(to), 1.0),
    )
}

/// `hover:bg-white/10` on either half.
pub fn hover() -> Hsla {
    gpui::hsla(0., 0., 1., 0.1)
}

/// `border-l border-white/20` between the action and the caret.
pub fn divider() -> Hsla {
    gpui::hsla(0., 0., 1., 0.2)
}

/// `bg-white/5` under the caret.
pub fn caret_fill() -> Hsla {
    gpui::hsla(0., 0., 1., 0.05)
}

/// The caret glyph and its size.
pub const CARET_ICON: &str = "icons/caret-down.svg";
pub const CARET_WIDTH: f32 = 10.;
pub const CARET_HEIGHT: f32 = 6.;
