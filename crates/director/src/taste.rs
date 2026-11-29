//! The rules every film is held to, whatever the planner asked for.
//!
//! A planner picks the story. These numbers decide how it is shot, and the
//! compiler applies them to every beat sheet, so a weak plan or a dull
//! recording still comes out watchable. The motion figures were measured from
//! well-made product films: shots run for seconds rather than beats, every
//! shot keeps pushing in at a steady rate, and inside a scene the camera
//! travels to the next thing instead of cutting to it.
//!
//! Different kinds of film want different numbers, so the rules come as one
//! profile per [`Style`]. A demo is short and keeps moving. A tutorial keeps
//! every step, lets it breathe and stays wide enough to show where things are.

use crate::plan::Style;

/// Output frame shape. Everything is composed for 16:9.
pub const OUTPUT_ASPECT: f64 = 16.0 / 9.0;

/// Dead time that is cut keeps a breath on either side.
pub const IDLE_KEEP_HEAD: f64 = 0.25;
pub const IDLE_KEEP_TAIL: f64 = 0.1;

/// A whole-window shot needs at least this share of the window to hold
/// something to look at. Emptier than that, the content is framed instead.
pub const MIN_WIDE_FILL: f32 = 0.2;

/// Two framings whose centers are this close on screen, and whose sizes are
/// within this ratio, are one framing: the camera holds the wider of them
/// instead of breathing in and out on the same subject.
pub const SAME_FRAMING_SHIFT: f64 = 0.08;
pub const SAME_FRAMING_SCALE: f64 = 1.6;

/// The camera stays put for something already in view: when it is in at
/// least this close, this much of the new subject is inside the framing, and
/// framing it alone would not be much tighter.
pub const STAY_MIN_MAGNIFICATION: f64 = 1.5;
pub const STAY_OVERLAP: f64 = 0.7;
pub const STAY_MAX_TIGHTER: f64 = 1.5;

/// A part of the window lifted out on its own is one of the boxes the
/// capture knows around it: between these shares of the frame, and the one
/// nearest the size that reads best as a card.
pub const ELEMENT_MIN_AREA: f64 = 0.03;
pub const ELEMENT_MAX_AREA: f64 = 0.5;
pub const ELEMENT_IDEAL_AREA: f64 = 0.1;

/// A cursor that has stopped moving for this long gets out of the picture.
pub const IDLE_CURSOR_SECS: f32 = 1.2;

/// The window card on the backdrop.
pub const WINDOW_PADDING: f64 = 9.0;
pub const WINDOW_ROUNDING: f64 = 4.5;
pub const ISOLATED_ROUNDING: f64 = 5.0;

pub struct Taste {
    /// Steady push while the camera rests on something, as growth per second.
    pub push_wide: f64,
    pub push_close: f64,
    pub push_isolated: f64,
    pub push_opening: f64,
    /// How long the camera takes to travel to a new framing inside a scene.
    pub move_secs: f64,
    /// The camera never rests on a framing for less than this before moving on.
    pub min_framing_secs: f64,
    /// A shot that is cut into and out of lasts at least this long.
    pub min_cut_shot_secs: f64,
    /// A step inside a scene gets at least this long.
    pub min_step_secs: f64,
    /// What an action did stays on screen at least this long.
    pub result_hold_secs: f64,
    /// Longer when the camera has to travel to the result first.
    pub travel_result_hold_secs: f64,
    /// Between two moments of one step in the same place, only a breath.
    pub between_hold_secs: f64,
    /// The cursor's approach is shown for at least this long before an
    /// action, so the camera has landed by the time it happens.
    pub min_lead_secs: f64,
    /// The opening look at the whole window.
    pub opening_secs: f64,
    pub card_secs: f64,
    /// Typing plays at about this many keys a second, never faster than
    /// `max_typing_speed` times the recording.
    pub typing_keys_per_sec: f64,
    pub max_typing_speed: f64,
    pub min_typing_secs: f64,
    /// Dead time longer than this is cut.
    pub idle_cut_secs: f64,
    /// Nothing is held for longer than this after it has happened.
    pub max_hold_secs: f64,
    /// A close-up fills this much of the frame with its subject, and never
    /// magnifies the window more than `max_magnification`.
    pub close_fill_width: f64,
    pub close_fill_height: f64,
    pub max_magnification: f64,
    /// How loud the music sits.
    pub music_db: f32,
    /// The 3D lean, as tilt in degrees about the horizontal and vertical
    /// axes, that the opening look and a lifted-out element start with. Only
    /// shots nobody has to read closely lean; steps are always shot flat.
    pub opening_lean: [f64; 2],
    pub isolated_lean: [f64; 2],
    /// Card lettering, in px at 1080p.
    pub card_font_size: f64,
    pub card_font_weight: f64,
    /// Cards end on a beat of the music when its tempo is known.
    pub cut_on_beat: bool,
}

/// Short, music-led and always moving.
pub const DEMO: Taste = Taste {
    push_wide: 0.03,
    push_close: 0.022,
    push_isolated: 0.035,
    push_opening: 0.11,
    move_secs: 0.75,
    min_framing_secs: 1.4,
    min_cut_shot_secs: 2.2,
    min_step_secs: 1.6,
    result_hold_secs: 1.5,
    travel_result_hold_secs: 2.0,
    between_hold_secs: 0.35,
    min_lead_secs: 0.8,
    opening_secs: 1.0,
    card_secs: 2.4,
    typing_keys_per_sec: 15.0,
    max_typing_speed: 2.5,
    min_typing_secs: 1.2,
    idle_cut_secs: 0.8,
    max_hold_secs: 3.6,
    close_fill_width: 0.8,
    close_fill_height: 0.72,
    max_magnification: 2.6,
    music_db: -6.0,
    opening_lean: [14.0, -12.0],
    isolated_lean: [6.0, -7.0],
    card_font_size: 64.0,
    card_font_weight: 500.0,
    cut_on_beat: false,
};

/// Complete and unhurried: every step is there to be followed along with, so
/// the camera stays wider, moves slower and holds results for longer.
pub const TUTORIAL: Taste = Taste {
    push_wide: 0.012,
    push_close: 0.01,
    push_isolated: 0.015,
    push_opening: 0.04,
    move_secs: 0.95,
    min_framing_secs: 2.0,
    min_cut_shot_secs: 3.0,
    min_step_secs: 2.4,
    result_hold_secs: 2.2,
    travel_result_hold_secs: 2.8,
    between_hold_secs: 0.6,
    min_lead_secs: 1.1,
    opening_secs: 1.6,
    card_secs: 2.8,
    typing_keys_per_sec: 9.0,
    max_typing_speed: 1.6,
    min_typing_secs: 1.6,
    idle_cut_secs: 1.5,
    max_hold_secs: 6.0,
    close_fill_width: 0.92,
    close_fill_height: 0.86,
    max_magnification: 1.9,
    music_db: -14.0,
    opening_lean: [0.0, 0.0],
    isolated_lean: [0.0, 0.0],
    card_font_size: 60.0,
    card_font_weight: 500.0,
    cut_on_beat: false,
};

/// An announcement: fewer, bolder shots, larger lettering, every card landing
/// on the beat.
pub const LAUNCH: Taste = Taste {
    push_wide: 0.045,
    push_close: 0.03,
    push_isolated: 0.05,
    push_opening: 0.13,
    move_secs: 0.6,
    min_framing_secs: 1.2,
    min_cut_shot_secs: 2.0,
    min_step_secs: 1.4,
    result_hold_secs: 1.3,
    travel_result_hold_secs: 1.8,
    between_hold_secs: 0.3,
    min_lead_secs: 0.7,
    opening_secs: 1.4,
    card_secs: 1.9,
    typing_keys_per_sec: 18.0,
    max_typing_speed: 3.0,
    min_typing_secs: 1.0,
    idle_cut_secs: 0.6,
    max_hold_secs: 2.4,
    close_fill_width: 0.86,
    close_fill_height: 0.8,
    max_magnification: 2.2,
    music_db: -4.0,
    opening_lean: [20.0, -18.0],
    isolated_lean: [9.0, -10.0],
    card_font_size: 92.0,
    card_font_weight: 600.0,
    cut_on_beat: true,
};

impl Taste {
    pub fn of(style: Style) -> &'static Taste {
        match style {
            Style::Demo => &DEMO,
            Style::Tutorial => &TUTORIAL,
            Style::Launch => &LAUNCH,
        }
    }
}
