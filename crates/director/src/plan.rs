use serde::{Deserialize, Serialize};

use crate::geometry::Rect;

/// The story of a demo. A planner writes this; it carries no timings and no
/// camera numbers, only what to show and how to frame it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BeatSheet {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub look: Look,
    pub beats: Vec<Beat>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Look {
    #[serde(default)]
    pub theme: Theme,
    /// Two hex colors for the backdrop gradient, light to dark. Left out, the
    /// theme's own backdrop is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<[String; 2]>,
    /// One hex color from the product's own brand, used sparingly: the line
    /// under a closing lockup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default)]
    pub style: Style,
    #[serde(default)]
    pub motion: Motion,
    #[serde(default = "default_true")]
    pub music: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    #[default]
    Light,
    Dark,
}

/// What kind of film this is, which decides how it is paced and shot.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Style {
    /// Short and punchy: the few steps that sell it, set to music.
    #[default]
    Demo,
    /// Every step in order, unhurried, with a caption on each.
    Tutorial,
    /// An announcement: big lines, bold moves, cut to the music, and the
    /// product's name to close.
    Launch,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Motion {
    /// Straight on, slow push in on every shot.
    #[default]
    Flat,
    /// Wide shots sit at a slight angle and drift.
    Cinematic,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Beat {
    /// Words on the backdrop, no recording.
    #[serde(rename_all = "camelCase")]
    Card {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subtext: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seconds: Option<f64>,
    },
    /// One or more moments of the recording, in order, as a single shot.
    #[serde(rename_all = "camelCase")]
    Clip {
        moments: Vec<u32>,
        #[serde(default)]
        shot: Shot,
        /// What to frame, in fractions of the recorded frame. Left out, the
        /// moments' own focus is used.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus: Option<Rect>,
        #[serde(default)]
        pace: Pace,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Shot {
    /// Let the compiler choose from the size of the focus.
    #[default]
    Auto,
    /// The whole window as a card on the backdrop.
    Wide,
    /// Zoomed into the focus inside the window card.
    Closeup,
    /// Only the focus, lifted out as its own card on the backdrop.
    Element,
    /// The focus filling the whole frame, edge to edge.
    Fullbleed,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Pace {
    /// Dead time cut, typing sped up.
    #[default]
    Auto,
    /// Exactly as recorded.
    Real,
    /// Everything sped up, for a step that only needs to be seen to happen.
    Fast,
}

impl BeatSheet {
    pub fn from_json(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|error| format!("Invalid beat sheet: {error}"))
    }
}
