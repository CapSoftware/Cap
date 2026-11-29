//! Turns a raw recording into an edited demo.
//!
//! Three stages, each usable on its own:
//!
//! 1. [`signals`] reads what happened in the recording (clicks, typing, what
//!    changed on screen and where) and groups it into numbered moments.
//! 2. A planner picks the story as a [`plan::BeatSheet`]: which moments to
//!    keep, the shot for each, and any title cards. The planner is a model
//!    (Cap's own or the user's agent over MCP) or [`heuristic::plan`] when
//!    there is none. It never writes timings or camera numbers.
//! 3. [`compile`] turns the beat sheet into an ordinary project
//!    configuration, so every decision stays editable in the editor.

pub mod compile;
pub mod geometry;
pub mod guide;
pub mod heuristic;
pub mod plan;
pub mod signals;
pub mod taste;

#[cfg(test)]
mod tests;

pub use compile::{CompileOptions, Compiled, Logo, MusicTrack, ShotReport, compile};
pub use geometry::Rect;
pub use plan::{Beat, BeatSheet, Look, Motion, Pace, Shot, Style, Theme};
pub use signals::{
    ElementHint, GrayFrame, Moment, MomentKind, SignalInput, Signals, Span, VisualSample, analyze,
    visual_samples,
};
pub use taste::Taste;
