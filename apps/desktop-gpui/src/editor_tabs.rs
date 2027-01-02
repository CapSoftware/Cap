//! The five config-sidebar tabs beyond Background: Camera, Audio, Cursor,
//! Keyboard and Captions.
//!
//! | tab | source |
//! |---|---|
//! | Camera | `CameraConfig` (`ConfigSidebar.tsx:2978-3330`) |
//! | Audio | the inline `KTabs.Content value="audio"` (`:942-1016`) plus `SyncOffsetsConfig` (`:6081-6178`) |
//! | Cursor | the inline `KTabs.Content value="cursor"` (`:1017-1052`, controls at `:820-1000`) |
//! | Keyboard | `KeyboardTab.tsx` |
//! | Captions | `CaptionsTab.tsx` |
//!
//! Everything here writes a real `ProjectConfiguration` key path through
//! [`EditorWindow::edit_project`], which is the same fan-out a timeline edit or
//! a background slider takes.
//!
use std::{
    collections::HashSet,
    sync::{LazyLock, Mutex},
    time::Duration,
};

#[cfg(test)]
use cap_project::CaptionsData;
use cap_project::{
    BackgroundBlurConfig, BackgroundBlurMode, CameraShape, CameraXPosition, CameraYPosition,
    CaptionSegment, CaptionSettings, CornerStyle, CursorAnimationStyle, CursorRippleConfig,
    KeyboardData, KeyboardSettings, PaddingMode, ProjectConfiguration, RecordingMeta,
    ShadowConfiguration, StereoMode, transcription_ranges_cover, transcription_source_ranges,
};
use gpui::{
    AnyElement, Bounds, Context, EntityId, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, relative, svg,
};
use serde_json::Value;

use crate::{
    editor_color::GradeTarget,
    editor_sidebar::{SliderKey, collapsible, dashed_divider},
    editor_timeline::TrackKind,
    editor_window::EditorWindow,
    i18n::tr,
    store,
    theme::Theme,
    transcription, ui,
};

// ---------------------------------------------------------------------------
// Catalogues
// ---------------------------------------------------------------------------

pub type Label = fn() -> &'static str;

/// `CAMERA_SHAPES` (`ConfigSidebar.tsx:381-391`).
pub const CAMERA_SHAPES: [(CameraShape, Label); 2] = [
    (CameraShape::Square, tr::editor::tabs::camera::shape::square),
    (CameraShape::Source, tr::editor::tabs::camera::shape::source),
];

pub const CAMERA_BLUR_MODES: &[(BackgroundBlurMode, Label)] = &[
    (BackgroundBlurMode::Off, tr::editor::tabs::camera::blur::off),
    (
        BackgroundBlurMode::Light,
        tr::editor::tabs::camera::blur::light,
    ),
    (
        BackgroundBlurMode::Heavy,
        tr::editor::tabs::camera::blur::heavy,
    ),
    #[cfg(target_os = "macos")]
    (
        BackgroundBlurMode::Remove,
        tr::editor::tabs::camera::blur::remove,
    ),
];

/// `CORNER_STYLE_OPTIONS` (`:399-402`).
pub const CORNER_STYLES: [(CornerStyle, Label); 2] = [
    (CornerStyle::Squircle, tr::editor::tabs::corner::squircle),
    (CornerStyle::Rounded, tr::editor::tabs::corner::rounded),
];

pub const PADDING_MODES: [(PaddingMode, Label); 2] = [
    (PaddingMode::Even, tr::editor::tabs::padding::even),
    (
        PaddingMode::Proportional,
        tr::editor::tabs::padding::proportional,
    ),
];

/// `STEREO_MODES` (`:375-379`).
pub const STEREO_MODES: [(StereoMode, Label); 3] = [
    (StereoMode::Stereo, tr::editor::tabs::audio::stereo::stereo),
    (
        StereoMode::MonoL,
        tr::editor::tabs::audio::stereo::mono_left,
    ),
    (
        StereoMode::MonoR,
        tr::editor::tabs::audio::stereo::mono_right,
    ),
];

/// `CURSOR_ANIMATION_STYLE_OPTIONS` (`:434-476`) -- the four presets plus the
/// `custom` value the physics sliders drop the picker into.
pub const CURSOR_STYLES: [(CursorAnimationStyle, Label, Label); 4] = [
    (
        CursorAnimationStyle::Slow,
        tr::editor::tabs::cursor::style::slow,
        tr::editor::tabs::cursor::style::slow_description,
    ),
    (
        CursorAnimationStyle::Smooth,
        tr::editor::tabs::cursor::style::smooth,
        tr::editor::tabs::cursor::style::smooth_description,
    ),
    (
        CursorAnimationStyle::Mellow,
        tr::editor::tabs::cursor::style::mellow,
        tr::editor::tabs::cursor::style::mellow_description,
    ),
    (
        CursorAnimationStyle::Fast,
        tr::editor::tabs::cursor::style::fast,
        tr::editor::tabs::cursor::style::fast_description,
    ),
];

/// `FONT_OPTIONS` (`text-style.tsx:12-16`).
pub const FONT_OPTIONS: [&str; 4] = [
    "Inter",
    "System Sans-Serif",
    "System Serif",
    "System Monospace",
];

/// The project keeps the English `FONT_OPTIONS` value; menus show it translated.
fn font_option_label(font: &str) -> SharedString {
    match font {
        "System Sans-Serif" => tr::editor::tabs::font::system_sans_serif().into(),
        "System Serif" => tr::editor::tabs::font::system_serif().into(),
        "System Monospace" => tr::editor::tabs::font::system_monospace().into(),
        other => SharedString::from(other.to_string()),
    }
}

/// `TEXT_WEIGHT_OPTIONS` (`text-style.tsx:36-40`).
pub const TEXT_WEIGHTS: [(u32, Label); 3] = [
    (400, tr::editor::tabs::weight::normal),
    (500, tr::editor::tabs::weight::medium),
    (700, tr::editor::tabs::weight::bold),
];

/// `KEYBOARD_POSITION_OPTIONS` (`text-style.tsx:28-35`).
/// Where the keys can sit, row by row as the position picker lays them out.
pub const KEYBOARD_POSITIONS: [(&str, Label); 9] = [
    ("top-left", tr::editor::tabs::position::top_left),
    ("top-center", tr::editor::tabs::position::top_center),
    ("top-right", tr::editor::tabs::position::top_right),
    ("middle-left", tr::editor::tabs::position::middle_left),
    ("center", tr::editor::tabs::position::center),
    ("middle-right", tr::editor::tabs::position::middle_right),
    ("bottom-left", tr::editor::tabs::position::bottom_left),
    ("bottom-center", tr::editor::tabs::position::bottom_center),
    ("bottom-right", tr::editor::tabs::position::bottom_right),
];

/// `CAPTION_POSITION_OPTIONS` (`text-style.tsx:18-26`) -- the keyboard's six
/// with `manual` in front.
pub const CAPTION_POSITIONS: [(&str, Label); 7] = [
    ("manual", tr::editor::tabs::position::manual),
    ("top-left", tr::editor::tabs::position::top_left),
    ("top-center", tr::editor::tabs::position::top_center),
    ("top-right", tr::editor::tabs::position::top_right),
    ("bottom-left", tr::editor::tabs::position::bottom_left),
    ("bottom-center", tr::editor::tabs::position::bottom_center),
    ("bottom-right", tr::editor::tabs::position::bottom_right),
];

/// `CAPTION_ANIMATION_OPTIONS` (`text-style.tsx:64-68`).
pub const CAPTION_ANIMATIONS: [(&str, Label); 3] = [
    ("none", tr::editor::tabs::captions::animation::none),
    ("bounce", tr::editor::tabs::captions::animation::bounce),
    ("pop", tr::editor::tabs::captions::animation::pop),
];

/// `CAPTION_HIGHLIGHT_STYLE_OPTIONS` (`text-style.tsx:70-73`).
pub const CAPTION_HIGHLIGHT_STYLES: [(&str, Label); 2] = [
    ("color", tr::editor::tabs::captions::highlight::color),
    ("pill", tr::editor::tabs::captions::highlight::pill),
];

/// One row of `MODEL_OPTIONS` (`CaptionsTab.tsx:72-78`).
pub struct CaptionModel {
    pub name: &'static str,
    pub label: Label,
    /// The engine identity the source shows in an info tooltip.
    pub model_name: &'static str,
    pub size: &'static str,
    pub description: Label,
}

pub static CAPTION_MODELS: &[CaptionModel] = &[
    CaptionModel {
        name: transcription::NANO_MODEL,
        label: || "Cohere Nano",
        model_name: "Cohere Transcribe 2.0 Nano · Metal",
        size: "486MB",
        description: tr::editor::tabs::captions::model::nano_description,
    },
    CaptionModel {
        name: "best",
        label: || "Parakeet",
        model_name: "parakeet-tdt-0.6b-v3 8-bit",
        size: "914MB",
        description: tr::editor::tabs::captions::model::parakeet_description,
    },
    CaptionModel {
        name: "best-max",
        label: tr::editor::tabs::captions::model::high_accuracy,
        model_name: "parakeet-tdt-0.6b-v3",
        size: "~2.4GB",
        description: tr::editor::tabs::captions::model::high_accuracy_description,
    },
    CaptionModel {
        name: "small",
        label: tr::editor::tabs::captions::model::small,
        model_name: "whisper.cpp small",
        size: "466MB",
        description: tr::editor::tabs::captions::model::small_description,
    },
    CaptionModel {
        name: "medium",
        label: tr::editor::tabs::captions::model::medium,
        model_name: "whisper.cpp medium",
        size: "1.5GB",
        description: tr::editor::tabs::captions::model::medium_description,
    },
];

impl CaptionModel {
    pub fn picker_label(&self, recommended: bool) -> String {
        let name = (self.label)();
        if recommended {
            format!(
                "{name} · {}",
                tr::editor::tabs::captions::model::recommended()
            )
        } else {
            name.to_string()
        }
    }
}

pub(crate) fn available_caption_models(
    language: &str,
) -> impl Iterator<Item = &'static CaptionModel> {
    CAPTION_MODELS
        .iter()
        .filter(move |model| transcription::model_supports_language(model.name, language))
}

fn resolve_caption_model(
    requested: Option<&str>,
    models: impl Iterator<Item = &'static CaptionModel>,
    downloaded: &HashSet<String>,
) -> &'static CaptionModel {
    let mut recommended = None;
    let mut installed = None;
    for model in models {
        if Some(model.name) == requested {
            return model;
        }
        recommended.get_or_insert(model);
        if downloaded.contains(model.name)
            && installed.is_none_or(|current: &CaptionModel| {
                current.name == "small" && model.name == "medium"
            })
        {
            installed = Some(model);
        }
    }
    installed
        .or(recommended)
        .expect("Whisper supports every caption language")
}

/// `LANGUAGE_OPTIONS` (`CaptionsTab.tsx:118-148`), de-duplicated: the array
/// repeats `ar`/`hi`/`bn`/`ta` at the end, and a Kobalte listbox keyed on the
/// code renders each once.
pub const CAPTION_LANGUAGES: [(&str, Label); 26] = [
    ("auto", tr::editor::tabs::captions::language::auto),
    ("en", tr::editor::tabs::captions::language::en),
    ("es", tr::editor::tabs::captions::language::es),
    ("fr", tr::editor::tabs::captions::language::fr),
    ("de", tr::editor::tabs::captions::language::de),
    ("it", tr::editor::tabs::captions::language::it),
    ("pt", tr::editor::tabs::captions::language::pt),
    ("nl", tr::editor::tabs::captions::language::nl),
    ("pl", tr::editor::tabs::captions::language::pl),
    ("ru", tr::editor::tabs::captions::language::ru),
    ("sk", tr::editor::tabs::captions::language::sk),
    ("tr", tr::editor::tabs::captions::language::tr),
    ("ja", tr::editor::tabs::captions::language::ja),
    ("ko", tr::editor::tabs::captions::language::ko),
    ("zh", tr::editor::tabs::captions::language::zh),
    ("ar", tr::editor::tabs::captions::language::ar),
    ("hi", tr::editor::tabs::captions::language::hi),
    ("bn", tr::editor::tabs::captions::language::bn),
    ("ta", tr::editor::tabs::captions::language::ta),
    ("te", tr::editor::tabs::captions::language::te),
    ("mr", tr::editor::tabs::captions::language::mr),
    ("gu", tr::editor::tabs::captions::language::gu),
    ("pa", tr::editor::tabs::captions::language::pa),
    ("ur", tr::editor::tabs::captions::language::ur),
    ("fa", tr::editor::tabs::captions::language::fa),
    ("he", tr::editor::tabs::captions::language::he),
];

/// `CAPTION_STYLE_PRESETS` (`store/captions.ts:57-160`).
pub struct CaptionPreset {
    pub id: &'static str,
    pub label: Label,
    pub description: Label,
    pub font: &'static str,
    pub font_weight: u32,
    pub size: u32,
    pub color: &'static str,
    pub background_color: &'static str,
    pub background_opacity: u32,
    pub outline: bool,
    pub outline_color: &'static str,
    pub highlight_color: &'static str,
    pub active_word_highlight: bool,
    pub highlight_style: &'static str,
    pub animation: &'static str,
    pub uppercase: bool,
    pub fade_duration: f32,
}

pub(crate) fn apply_caption_preset_settings(
    settings: &mut CaptionSettings,
    preset: &CaptionPreset,
) {
    settings.preset = preset.id.to_string();
    // A font the user picked themselves stays; only a preset's own face is
    // swapped for the new preset's.
    if CAPTION_PRESETS
        .iter()
        .any(|other| other.font == settings.font)
    {
        settings.font = preset.font.to_string();
    }
    settings.font_weight = preset.font_weight;
    settings.size = preset.size;
    settings.color = preset.color.to_string();
    settings.background_color = preset.background_color.to_string();
    settings.background_opacity = preset.background_opacity;
    settings.outline = preset.outline;
    settings.outline_color = preset.outline_color.to_string();
    settings.highlight_color = preset.highlight_color.to_string();
    settings.active_word_highlight = preset.active_word_highlight;
    settings.highlight_style = preset.highlight_style.to_string();
    settings.animation = preset.animation.to_string();
    settings.uppercase = preset.uppercase;
    settings.fade_duration = preset.fade_duration;
}

/// The key styles, each with the keys its tile shows.
static KEY_STYLES: [(&str, fn() -> &'static str, &[&str]); 5] = [
    (
        "classic",
        tr::editor::tabs::keyboard::style_classic,
        &["⌘", "K"],
    ),
    (
        "macos",
        tr::editor::tabs::keyboard::style_macos,
        &["⌘", "K"],
    ),
    (
        "windows",
        tr::editor::tabs::keyboard::style_windows,
        &["Ctrl", "K"],
    ),
    (
        "linux",
        tr::editor::tabs::keyboard::style_linux,
        &["Super", "K"],
    ),
    (
        "mechanical",
        tr::editor::tabs::keyboard::style_mechanical,
        &["⌘", "K"],
    ),
];

/// How the style tiles are set out: the three platform keyboards side by
/// side, then the desk keyboard and the plain label.
const KEY_STYLE_ROWS: [&[&str]; 2] = [&["macos", "windows", "linux"], &["mechanical", "classic"]];

static KEY_THEMES: [(&str, fn() -> &'static str); 3] = [
    ("light", tr::editor::tabs::keyboard::theme_light),
    ("dark", tr::editor::tabs::keyboard::theme_dark),
    ("retro", tr::editor::tabs::keyboard::theme_retro),
];

fn rgba(color: [f32; 4]) -> Hsla {
    gpui::Rgba {
        r: color[0],
        g: color[1],
        b: color[2],
        a: color[3],
    }
    .into()
}

/// A small key, painted like the renderer paints it: the gradient top, the
/// side as a solid lip under it, a fine border and a soft shadow.
pub(crate) fn key_chip(
    style: cap_rendering::keycaps::KeycapStyle,
    theme: cap_rendering::keycaps::KeycapTheme,
    label: &str,
    modifier: bool,
) -> gpui::Div {
    key_chip_sized(style, theme, label, modifier, 24.)
}

pub(crate) fn key_chip_sized(
    style: cap_rendering::keycaps::KeycapStyle,
    theme: cap_rendering::keycaps::KeycapTheme,
    label: &str,
    modifier: bool,
    height: f32,
) -> gpui::Div {
    #[allow(non_snake_case)]
    let HEIGHT = height;
    let geometry = style.geometry();
    let depth = (geometry.depth * HEIGHT).max(2.);
    if style.is_mechanical() {
        return mechanical_chip(theme.mechanical_palette(modifier), label, HEIGHT, depth);
    }
    let palette = theme.palette(modifier);
    div()
        .h(px(HEIGHT - depth))
        .min_w(px(HEIGHT - depth))
        .px(px(HEIGHT * 0.25))
        .mb(px(depth))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(geometry.radius * HEIGHT))
        .bg(gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(rgba(palette.top[0]), 0.),
            gpui::linear_color_stop(rgba(palette.top[1]), 1.),
        ))
        .border_1()
        .border_color(rgba(palette.border))
        .shadow(vec![
            gpui::BoxShadow {
                color: rgba(palette.side[1]),
                offset: gpui::point(px(0.), px(depth)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: false,
            },
            gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., palette.shadow * 0.7),
                offset: gpui::point(px(0.), px(depth + 1.)),
                blur_radius: px(3.),
                spread_radius: px(0.),
                inset: false,
            },
        ])
        .text_size(px(
            HEIGHT * if label.chars().count() > 1 { 0.4 } else { 0.46 }
        ))
        .text_color(rgba(palette.label))
        .child(label.to_string())
}

/// A mechanical key in small: the walls as the body, lit lighter at the back
/// than the deep front, and the top face set in from them.
fn mechanical_chip(
    palette: cap_rendering::keycaps::KeycapPalette,
    label: &str,
    height: f32,
    depth: f32,
) -> gpui::Div {
    let inset = (height * 0.1).max(2.);
    div()
        .h(px(height))
        .min_w(px(height))
        .pt(px((inset * 0.4).max(1.)))
        .px(px(inset))
        .pb(px(depth + inset * 0.45))
        .flex()
        .rounded(px(height * 0.11))
        .bg(gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(rgba(palette.side[0]), 0.),
            gpui::linear_color_stop(rgba(palette.side[1]), 1.),
        ))
        .border_1()
        .border_color(rgba(palette.border))
        .shadow(vec![gpui::BoxShadow {
            color: gpui::hsla(0., 0., 0., palette.shadow * 0.7),
            offset: gpui::point(px(0.), px(1.5)),
            blur_radius: px(3.),
            spread_radius: px(0.),
            inset: false,
        }])
        .child(
            div()
                .flex_1()
                .px(px(height * 0.16))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(height * 0.08))
                .bg(gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(rgba(palette.top[0]), 0.),
                    gpui::linear_color_stop(rgba(palette.top[1]), 1.),
                ))
                .shadow(vec![gpui::BoxShadow {
                    color: rgba(palette.highlight),
                    offset: gpui::point(px(0.), px(0.5)),
                    blur_radius: px(0.),
                    spread_radius: px(0.),
                    inset: true,
                }])
                .text_size(px(
                    height * if label.chars().count() > 1 { 0.34 } else { 0.4 }
                ))
                .text_color(rgba(palette.label))
                .child(label.to_string()),
        )
}

/// A tile's preview: its keys as keycaps, or the classic label.
fn key_preview(
    style: cap_rendering::keycaps::KeycapStyle,
    theme: cap_rendering::keycaps::KeycapTheme,
    keys: &[&str],
) -> gpui::AnyElement {
    if style == cap_rendering::keycaps::KeycapStyle::Classic {
        return div()
            .h(px(22.))
            .px(px(9.))
            .flex()
            .items_center()
            .rounded(px(11.))
            .bg(gpui::hsla(0., 0., 0., 0.9))
            .text_size(px(11.))
            .text_color(gpui::white())
            .child(keys.concat())
            .into_any_element();
    }
    div()
        .flex()
        .flex_row()
        .items_end()
        .gap(px(4.))
        .children(
            keys.iter()
                .enumerate()
                .map(|(index, key)| key_chip(style, theme, key, index + 1 < keys.len())),
        )
        .into_any_element()
}

/// What was pasted into Add Keystrokes as one line: a script's line breaks and
/// runs of spaces become single spaces.
pub(crate) fn key_prompt_text(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub static CAPTION_PRESETS: &[CaptionPreset] = &[
    // New captions start here: see `CaptionSettings::default`.
    CaptionPreset {
        id: "soft",
        label: tr::editor::tabs::captions::preset::soft,
        description: tr::editor::tabs::captions::preset::soft_description,
        font: "Inter",
        font_weight: 600,
        size: 54,
        color: "#FFFFFF",
        background_color: "#1C1C1F",
        background_opacity: 86,
        outline: false,
        outline_color: "#000000",
        highlight_color: "#FFFFFF",
        active_word_highlight: true,
        highlight_style: "color",
        animation: "pop",
        uppercase: false,
        fade_duration: 0.15,
    },
    CaptionPreset {
        id: "classic",
        label: tr::editor::tabs::captions::preset::classic,
        description: tr::editor::tabs::captions::preset::classic_description,
        font: "System Sans-Serif",
        font_weight: 700,
        size: 58,
        color: "#FFFFFF",
        background_color: "#000000",
        background_opacity: 90,
        outline: false,
        outline_color: "#000000",
        highlight_color: "#FFFFFF",
        active_word_highlight: true,
        highlight_style: "color",
        animation: "bounce",
        uppercase: false,
        fade_duration: 0.2,
    },
    CaptionPreset {
        id: "karaoke",
        label: tr::editor::tabs::captions::preset::karaoke,
        description: tr::editor::tabs::captions::preset::karaoke_description,
        font: "System Sans-Serif",
        font_weight: 700,
        size: 60,
        color: "#FFFFFF",
        background_color: "#000000",
        background_opacity: 35,
        outline: false,
        outline_color: "#000000",
        highlight_color: "#FFD400",
        active_word_highlight: true,
        highlight_style: "color",
        animation: "none",
        uppercase: false,
        fade_duration: 0.12,
    },
    CaptionPreset {
        id: "highlight",
        label: tr::editor::tabs::captions::preset::highlight,
        description: tr::editor::tabs::captions::preset::highlight_description,
        font: "System Sans-Serif",
        font_weight: 700,
        size: 62,
        color: "#FFFFFF",
        background_color: "#000000",
        background_opacity: 0,
        outline: true,
        outline_color: "#000000",
        highlight_color: "#7C3AED",
        active_word_highlight: true,
        highlight_style: "pill",
        animation: "bounce",
        uppercase: true,
        fade_duration: 0.12,
    },
    CaptionPreset {
        id: "pop",
        label: tr::editor::tabs::captions::preset::pop,
        description: tr::editor::tabs::captions::preset::pop_description,
        font: "System Sans-Serif",
        font_weight: 700,
        size: 64,
        color: "#FFFFFF",
        background_color: "#000000",
        background_opacity: 0,
        outline: true,
        outline_color: "#000000",
        highlight_color: "#FACC15",
        active_word_highlight: true,
        highlight_style: "color",
        animation: "pop",
        uppercase: true,
        fade_duration: 0.18,
    },
    CaptionPreset {
        id: "minimal",
        label: tr::editor::tabs::captions::preset::minimal,
        description: tr::editor::tabs::captions::preset::minimal_description,
        font: "System Sans-Serif",
        font_weight: 600,
        size: 54,
        color: "#FFFFFF",
        background_color: "#000000",
        background_opacity: 0,
        outline: true,
        outline_color: "#000000",
        highlight_color: "#FFFFFF",
        active_word_highlight: false,
        highlight_style: "color",
        animation: "none",
        uppercase: false,
        fade_duration: 0.25,
    },
];

/// `DEFAULT_CAMERA_SCALE_DURING_ZOOM` (`projectConfig.ts:27`).
pub const DEFAULT_CAMERA_SCALE_DURING_ZOOM: f32 = 0.7;

/// The camera tab's `ShadowSettings` fallback, and the background tab's -- the
/// UI's `{50, 18, 50}` rather than `ShadowConfiguration::default()`.
const UI_SHADOW_FALLBACK: ShadowConfiguration = ShadowConfiguration {
    size: 50.,
    opacity: 18.,
    blur: 50.,
};

// ---------------------------------------------------------------------------
// Sliders
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CameraSlider {
    Size,
    ZoomSize,
    Rounding,
    Shadow,
    ShadowSize,
    ShadowOpacity,
    ShadowBlur,
    KeyTolerance,
    KeySoftness,
    KeySpill,
}

impl CameraSlider {
    /// Whether this slider writes a field
    /// [`crate::editor_timeline::TimelineModel::build`] or
    /// [`crate::editor_timeline::TrackLanes::from_project`] reads. The match
    /// is exhaustive so a new slider has to make the choice explicitly.
    pub(crate) fn changes_timeline_model(self) -> bool {
        match self {
            Self::Size
            | Self::ZoomSize
            | Self::Rounding
            | Self::Shadow
            | Self::ShadowSize
            | Self::ShadowOpacity
            | Self::ShadowBlur
            | Self::KeyTolerance
            | Self::KeySoftness
            | Self::KeySpill => false,
        }
    }

    pub fn limits(self) -> (f32, f32, f32) {
        match self {
            // `minValue={20} maxValue={80} step={0.1}` (`:3204-3206`).
            Self::Size => (20., 80., 0.1),
            Self::ZoomSize => (10., 100., 0.1),
            // `ChromaKey`'s levels are fractions, shown as percentages.
            Self::KeyTolerance | Self::KeySoftness | Self::KeySpill => (0., 100., 1.),
            _ => (0., 100., 0.1),
        }
    }

    pub fn read(self, project: &ProjectConfiguration) -> f32 {
        let camera = &project.camera;
        let shadow = camera.advanced_shadow.as_ref();
        match self {
            Self::Size => camera.size,
            Self::ZoomSize => camera.scale_during_zoom * 100.,
            Self::Rounding => camera.rounding,
            Self::Shadow => camera.shadow,
            Self::ShadowSize => shadow.map_or(UI_SHADOW_FALLBACK.size, |s| s.size),
            Self::ShadowOpacity => shadow.map_or(UI_SHADOW_FALLBACK.opacity, |s| s.opacity),
            Self::ShadowBlur => shadow.map_or(UI_SHADOW_FALLBACK.blur, |s| s.blur),
            Self::KeyTolerance | Self::KeySoftness | Self::KeySpill => {
                let key = camera.chroma_key.unwrap_or_default().sanitized();
                100. * match self {
                    Self::KeyTolerance => key.tolerance,
                    Self::KeySoftness => key.softness,
                    _ => key.spill,
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioSlider {
    MicVolume,
    SystemVolume,
}

impl AudioSlider {
    /// Both audio sliders write levels [`TimelineModel::build`] reads; the
    /// lanes do not read audio levels. The match is exhaustive so a new
    /// slider has to make the choice explicitly.
    pub(crate) fn changes_timeline_model(self) -> bool {
        match self {
            Self::MicVolume | Self::SystemVolume => true,
        }
    }

    /// `minValue={-30} maxValue={10} step={0.1}` on both (`:787-791`,
    /// `:806-810`).
    pub fn limits(self) -> (f32, f32, f32) {
        (-30., 10., 0.1)
    }

    pub fn read(self, project: &ProjectConfiguration) -> f32 {
        match self {
            Self::MicVolume => project.audio.mic_volume_db,
            Self::SystemVolume => project.audio.system_volume_db,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CursorSlider {
    Size,
    Tilt,
    IdleDelay,
    Tension,
    Friction,
    Mass,
    RippleStrength,
    RippleSize,
    RippleDuration,
}

impl CursorSlider {
    /// Whether this slider writes a field
    /// [`crate::editor_timeline::TimelineModel::build`] or
    /// [`crate::editor_timeline::TrackLanes::from_project`] reads. The match
    /// is exhaustive so a new slider has to make the choice explicitly.
    pub(crate) fn changes_timeline_model(self) -> bool {
        match self {
            Self::Size
            | Self::Tilt
            | Self::IdleDelay
            | Self::Tension
            | Self::Friction
            | Self::Mass
            | Self::RippleStrength
            | Self::RippleSize
            | Self::RippleDuration => false,
        }
    }

    pub fn limits(self) -> (f32, f32, f32) {
        match self {
            Self::Size => (20., 300., 1.),
            Self::Tilt => (0., 1., 0.01),
            Self::IdleDelay => (0.5, 5., 0.1),
            Self::Tension => (1., 600., 1.),
            Self::Friction => (0., 200., 0.1),
            Self::Mass => (0.1, 15., 0.01),
            // Strength and size are stored as fractions and shown as
            // percentages; `CursorRippleConfig`'s own ranges, x100.
            Self::RippleStrength => (0., 100., 1.),
            Self::RippleSize => (25., 300., 1.),
            Self::RippleDuration => (
                CursorRippleConfig::DURATION_RANGE.0,
                CursorRippleConfig::DURATION_RANGE.1,
                0.05,
            ),
        }
    }

    pub fn read(self, project: &ProjectConfiguration) -> f32 {
        let cursor = &project.cursor;
        match self {
            Self::Size => cursor.size as f32,
            Self::Tilt => cursor.rotation_amount,
            Self::IdleDelay => cursor.hide_when_idle_delay,
            Self::Tension => cursor.tension,
            Self::Friction => cursor.friction,
            Self::Mass => cursor.mass,
            Self::RippleStrength => cursor.ripple.strength_clamped() * 100.,
            Self::RippleSize => cursor.ripple.size_clamped() * 100.,
            Self::RippleDuration => cursor.ripple.duration_clamped(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptionSlider {
    Size,
    BackgroundOpacity,
    FadeDuration,
    ManualX,
    ManualY,
}

/// Where Manual placement starts for a preset no caption was drawn at yet, as
/// fractions of the frame (`captionPositionCenter`, `CaptionsTab.tsx:362-378`).
pub fn caption_position_center(position: &str) -> (f32, f32) {
    match position {
        "top-left" => (0.05, 0.08),
        "top-center" | "top" => (0.5, 0.08),
        "top-right" => (0.95, 0.08),
        "bottom-left" => (0.05, 0.85),
        "bottom-right" => (0.95, 0.85),
        _ => (0.5, 0.85),
    }
}

pub fn caption_manual_center(settings: &CaptionSettings) -> (f32, f32) {
    settings.manual_position.map_or_else(
        || caption_position_center(&settings.position),
        |xy| (xy.x, xy.y),
    )
}

pub fn caption_percent_text(fraction: f32) -> String {
    ui::format_number((f64::from(fraction) * 1000.).round() / 10.)
}

pub fn reset_caption_manual_center(settings: &mut CaptionSettings) {
    let (x, y) = crate::editor_canvas::CAPTION_DEFAULT_CENTER;
    settings.position = "manual".to_string();
    settings.manual_position = Some(cap_project::XY::new(x as f32, y as f32));
}

pub fn caption_at_default_center(settings: &CaptionSettings) -> bool {
    let (x, y) = crate::editor_canvas::CAPTION_DEFAULT_CENTER;
    caption_manual_center(settings) == (x as f32, y as f32)
}

/// `STYLE_PRESET_KEYS` knocks the style preset to "custom"
/// (`CaptionsTab.tsx:157-172, 326-336`). Turning captions on, the export
/// toggle, placement and showing filler words are not style, so they keep
/// the preset.
fn caption_reason_customises_style(reason: &str) -> bool {
    !matches!(
        reason,
        "caption-enabled"
            | "caption-export"
            | "caption-position"
            | "caption-placement"
            | "caption-filler-words"
    )
}

pub fn set_caption_manual_center(settings: &mut CaptionSettings, x: Option<f32>, y: Option<f32>) {
    let (current_x, current_y) = caption_manual_center(settings);
    let fraction = |value: f32| (value / 100.).clamp(0., 1.);
    settings.position = "manual".to_string();
    settings.manual_position = Some(cap_project::XY::new(
        x.map_or(current_x, fraction),
        y.map_or(current_y, fraction),
    ));
}

/// Switching the caption position. Entering Manual from a preset seeds the
/// manual centre from that preset (`updateCaptionPosition`,
/// `CaptionsTab.tsx:380-394`); without it Manual drew bottom-centre and had
/// nothing to adjust. `on_screen` is the caption on the preview frame and
/// its centre; the renderer's last drawn caption is the fallback.
pub fn set_caption_position(
    settings: &mut CaptionSettings,
    position: &str,
    on_screen: Option<(cap_rendering::CaptionFrameBox, (f32, f32))>,
) {
    set_caption_position_from(settings, position, |preset| {
        on_screen
            .filter(|(caption, _)| caption.is_at(preset))
            .map(|(_, center)| center)
            .or_else(|| cap_rendering::last_caption_center(preset))
    });
}

/// [`set_caption_position`] with the drawn caption centre supplied: left and
/// right presets align the box's edge to a margin, so only the drawn box
/// says where its centre is.
fn set_caption_position_from(
    settings: &mut CaptionSettings,
    position: &str,
    drawn_center: impl FnOnce(&str) -> Option<(f32, f32)>,
) {
    if position == "manual" && settings.position != "manual" {
        let (x, y) = drawn_center(&settings.position)
            .unwrap_or_else(|| caption_position_center(&settings.position));
        settings.manual_position = Some(cap_project::XY::new(x, y));
    }
    settings.position = position.to_string();
}

impl CaptionSlider {
    /// Whether this slider writes a field
    /// [`crate::editor_timeline::TimelineModel::build`] or
    /// [`crate::editor_timeline::TrackLanes::from_project`] reads. The match
    /// is exhaustive so a new slider has to make the choice explicitly.
    pub(crate) fn changes_timeline_model(self) -> bool {
        match self {
            Self::Size | Self::BackgroundOpacity | Self::FadeDuration => false,
            Self::ManualX | Self::ManualY => false,
        }
    }

    pub fn limits(self) -> (f32, f32, f32) {
        match self {
            Self::Size => (12., 100., 1.),
            Self::BackgroundOpacity => (0., 100., 1.),
            // `value={[getSetting("fadeDuration") * 100]}` over 0..50.
            Self::FadeDuration => (0., 50., 1.),
            Self::ManualX | Self::ManualY => (0., 100., 1.),
        }
    }

    pub fn read(self, project: &ProjectConfiguration) -> f32 {
        let settings = caption_settings(project);
        match self {
            Self::Size => settings.size as f32,
            Self::BackgroundOpacity => settings.background_opacity as f32,
            Self::FadeDuration => settings.fade_duration * 100.,
            Self::ManualX => caption_manual_center(&settings).0 * 100.,
            Self::ManualY => caption_manual_center(&settings).1 * 100.,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyboardSlider {
    Size,
    BackgroundOpacity,
    FadeDuration,
    LingerDuration,
    GroupingThreshold,
}

impl KeyboardSlider {
    /// Whether this slider writes a field
    /// [`crate::editor_timeline::TimelineModel::build`] or
    /// [`crate::editor_timeline::TrackLanes::from_project`] reads. The match
    /// is exhaustive so a new slider has to make the choice explicitly.
    pub(crate) fn changes_timeline_model(self) -> bool {
        match self {
            Self::Size
            | Self::BackgroundOpacity
            | Self::FadeDuration
            | Self::LingerDuration
            | Self::GroupingThreshold => false,
        }
    }

    pub fn limits(self) -> (f32, f32, f32) {
        match self {
            Self::Size => (12., 100., 1.),
            Self::BackgroundOpacity => (0., 100., 1.),
            Self::FadeDuration => (0., 50., 1.),
            // `minValue={0} maxValue={300} step={5}` (`KeyboardTab.tsx:366-368`).
            Self::LingerDuration => (0., 300., 5.),
            // `minValue={50} maxValue={1000} step={10}` (`:380-382`).
            Self::GroupingThreshold => (50., 1000., 10.),
        }
    }

    pub fn read(self, project: &ProjectConfiguration) -> f32 {
        let settings = keyboard_settings(project);
        match self {
            Self::Size => settings.size as f32,
            Self::BackgroundOpacity => settings.background_opacity as f32,
            Self::FadeDuration => settings.fade_duration * 100.,
            Self::LingerDuration => settings.linger_duration * 100.,
            Self::GroupingThreshold => settings.grouping_threshold_ms as f32,
        }
    }
}

/// `project?.captions?.settings ?? defaultCaptionSettings`
/// (`CaptionsTab.tsx:315-319`).
pub fn caption_settings(project: &ProjectConfiguration) -> CaptionSettings {
    project
        .captions
        .as_ref()
        .map(|captions| captions.settings.clone())
        .unwrap_or_default()
}

/// `project?.keyboard?.settings ?? defaultKeyboardSettings`
/// (`KeyboardTab.tsx:39-48`).
pub fn keyboard_settings(project: &ProjectConfiguration) -> KeyboardSettings {
    project
        .keyboard
        .as_ref()
        .map(|keyboard| keyboard.settings.clone())
        .unwrap_or_default()
}

fn keyboard_generation_settings_fingerprint(
    settings: &KeyboardSettings,
) -> (u64, u32, bool, bool, bool) {
    (
        settings.grouping_threshold_ms.to_bits(),
        settings.linger_duration.to_bits(),
        settings.show_modifiers,
        settings.show_special_keys,
        settings.show_typing,
    )
}

/// `updateCaptionSetting` (`CaptionsTab.tsx:321-338`): a settings write is a
/// no-op when the project has no captions block at all, which is what the
/// source's `if (!project?.captions) return` says.
fn with_caption_settings(
    project: &mut ProjectConfiguration,
    change: impl FnOnce(&mut CaptionSettings),
) -> bool {
    let Some(captions) = project.captions.as_mut() else {
        return false;
    };
    change(&mut captions.settings);
    true
}

/// `updateSetting` (`KeyboardTab.tsx:50-61`): unlike captions, this one
/// *creates* the block from the defaults when it is missing.
fn with_keyboard_settings(
    project: &mut ProjectConfiguration,
    change: impl FnOnce(&mut KeyboardSettings),
) -> bool {
    let keyboard = project.keyboard.get_or_insert_with(KeyboardData::default);
    change(&mut keyboard.settings);
    true
}

// ---------------------------------------------------------------------------
// Menus
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarMenu {
    BackgroundCornerStyle,
    BackgroundPaddingMode,
    CameraBlur,
    CameraShape,
    CameraCornerStyle,
    AudioStereo,
    CaptionModel,
    CaptionLanguage,
    CaptionFont,
    CaptionHighlightStyle,
    CaptionPosition,
    CaptionAnimation,
    CaptionWeight,
    KeyboardFont,
    KeyboardWeight,
    /// The segment panels' own selects carry their segment index.
    ///
    /// `TextFontFamily` is `FontPicker` (`FontPicker.tsx`), which is the one
    /// select in the sidebar the source draws as a **combobox** rather than a
    /// `KSelect`: it lists every installed family, so it filters as you type.
    /// See the README's font-picker deviation.
    TextFontFamily(usize),
    TextWeight(usize),
    Camera3DEasing(usize),
}

pub struct OpenMenu {
    pub kind: SidebarMenu,
    pub state: ui::MenuState,
}

/// The timeline as keyboard generation saw it, to tell whether it changed.
fn project_timeline_fingerprint(project: &ProjectConfiguration) -> Option<Vec<u8>> {
    project
        .timeline
        .as_ref()
        .and_then(|timeline| serde_json::to_vec(timeline).ok())
}

/// Whether the recorded keys on the track (keys added by hand aside) are
/// exactly `generated`, so nothing the user changed would be lost.
fn recorded_keys_match(
    track: &[cap_project::KeyboardTrackSegment],
    generated: &[cap_project::KeyboardTrackSegment],
) -> bool {
    let recorded: Vec<_> = track
        .iter()
        .filter(|segment| !cap_project::is_manual_keyboard_segment(segment))
        .collect();
    recorded.len() == generated.len()
        && recorded
            .iter()
            .zip(generated)
            .all(|(a, b)| serde_json::to_value(a).ok() == serde_json::to_value(b).ok())
}

/// What a press on the empty keyboard lane does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum KeyLaneOffer {
    /// The recording has no key presses the settings could show: type some
    /// in by hand.
    #[default]
    AddByHand,
    /// The recording has keys the settings show, but none are on the track
    /// (deleted, or never generated): put them back.
    Recorded,
    /// Only typing was pressed, and showing shortcuts only hides it: show
    /// every key.
    Typing,
}

pub(crate) fn key_lane_offer(would_show: bool, typing_hidden: bool) -> KeyLaneOffer {
    if would_show {
        KeyLaneOffer::Recorded
    } else if typing_hidden {
        KeyLaneOffer::Typing
    } else {
        KeyLaneOffer::AddByHand
    }
}

/// Why generating found nothing to show: no keys pressed in the edit, or
/// keys but no shortcuts.
fn empty_generation_message(others_pressed: bool) -> &'static str {
    if others_pressed {
        tr::editor::tabs::keyboard::no_shortcuts()
    } else {
        tr::editor::tabs::keyboard::no_presses()
    }
}

impl EditorWindow {
    /// The rows a menu draws, with a check mark on the value in force.
    pub(crate) fn sidebar_menu_items(&self, kind: SidebarMenu) -> Vec<ui::MenuItem> {
        let snapshot = self.style_control_project();
        let project = &snapshot;
        let captions = caption_settings(project);
        let keyboard = keyboard_settings(project);
        match kind {
            SidebarMenu::BackgroundCornerStyle => CORNER_STYLES
                .iter()
                .map(|(style, label)| {
                    ui::MenuItem::new(label(), *style == project.background.rounding_type)
                })
                .collect(),
            SidebarMenu::BackgroundPaddingMode => PADDING_MODES
                .iter()
                .map(|(mode, label)| {
                    ui::MenuItem::new(label(), *mode == project.background.padding_mode)
                })
                .collect(),
            SidebarMenu::CameraBlur => CAMERA_BLUR_MODES
                .iter()
                .map(|(mode, label)| {
                    ui::MenuItem::new(label(), *mode == project.camera.background_blur.mode)
                })
                .collect(),
            SidebarMenu::CameraShape => CAMERA_SHAPES
                .iter()
                .map(|(shape, label)| {
                    ui::MenuItem::new(
                        label(),
                        std::mem::discriminant(shape)
                            == std::mem::discriminant(&project.camera.shape),
                    )
                })
                .collect(),
            SidebarMenu::CameraCornerStyle => CORNER_STYLES
                .iter()
                .map(|(style, label)| {
                    ui::MenuItem::new(label(), *style == project.camera.rounding_type)
                })
                .collect(),
            SidebarMenu::AudioStereo => STEREO_MODES
                .iter()
                .map(|(mode, label)| {
                    ui::MenuItem::new(label(), *mode == project.audio.mic_stereo_mode)
                })
                .collect(),
            SidebarMenu::CaptionModel => {
                let selected = self.selected_caption_model().name;
                available_caption_models(self.sidebar.caption_language)
                    .enumerate()
                    .map(|(index, model)| {
                        ui::MenuItem::new(
                            SharedString::from(format!(
                                "{} · {} · {}",
                                model.picker_label(index == 0),
                                crate::i18n::decimal(model.size),
                                (model.description)()
                            )),
                            model.name == selected,
                        )
                    })
                    .collect()
            }
            SidebarMenu::CaptionLanguage => CAPTION_LANGUAGES
                .iter()
                .map(|(code, label)| {
                    ui::MenuItem::new(label(), *code == self.sidebar.caption_language)
                })
                .collect(),
            SidebarMenu::CaptionFont => FONT_OPTIONS
                .iter()
                .map(|font| ui::MenuItem::new(font_option_label(font), *font == captions.font))
                .collect(),
            SidebarMenu::CaptionHighlightStyle => CAPTION_HIGHLIGHT_STYLES
                .iter()
                .map(|(value, label)| {
                    ui::MenuItem::new(label(), *value == captions.highlight_style)
                })
                .collect(),
            SidebarMenu::CaptionPosition => CAPTION_POSITIONS
                .iter()
                .map(|(value, label)| ui::MenuItem::new(label(), *value == captions.position))
                .collect(),
            SidebarMenu::CaptionAnimation => CAPTION_ANIMATIONS
                .iter()
                .map(|(value, label)| ui::MenuItem::new(label(), *value == captions.animation))
                .collect(),
            SidebarMenu::CaptionWeight => TEXT_WEIGHTS
                .iter()
                .map(|(weight, label)| ui::MenuItem::new(label(), *weight == captions.font_weight))
                .collect(),
            SidebarMenu::KeyboardFont => FONT_OPTIONS
                .iter()
                .map(|font| ui::MenuItem::new(font_option_label(font), *font == keyboard.font))
                .collect(),
            SidebarMenu::KeyboardWeight => TEXT_WEIGHTS
                .iter()
                .map(|(weight, label)| ui::MenuItem::new(label(), *weight == keyboard.font_weight))
                .collect(),
            SidebarMenu::TextFontFamily(index)
            | SidebarMenu::TextWeight(index)
            | SidebarMenu::Camera3DEasing(index) => self.panel_menu_items(kind, index),
        }
    }

    pub(crate) fn open_sidebar_menu(
        &mut self,
        kind: SidebarMenu,
        trigger_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A focused field would swallow the menu's arrows and Enter before the
        // root's `on_key_down` ever saw them -- its bindings sit deeper in the
        // dispatch path -- so opening a menu takes focus back, exactly as
        // clicking a `<button>` blurs a focused `<input>` in the webview.
        let focus = self.focus_handle_for_menu();
        window.focus(&focus, cx);
        let items = self.sidebar_menu_items(kind);
        self.sidebar.menu = Some(OpenMenu {
            kind,
            state: ui::MenuState::anchored(trigger_bounds, &items),
        });
        cx.notify();
    }

    /// Arrows / Home / End / Enter / Escape on an open menu. Returns whether
    /// the key was consumed, which is what keeps Escape from also clearing the
    /// timeline selection underneath.
    pub(crate) fn sidebar_menu_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(menu) = self.sidebar.menu.as_mut() else {
            return false;
        };
        let kind = menu.kind;
        match menu.state.on_key(key) {
            ui::MenuKey::Moved => {
                cx.notify();
                true
            }
            ui::MenuKey::Commit(index) => {
                self.choose_sidebar_menu(kind, index, window, cx);
                true
            }
            ui::MenuKey::Dismiss => {
                self.sidebar.menu = None;
                cx.notify();
                true
            }
            ui::MenuKey::Ignored => false,
        }
    }

    pub(crate) fn render_sidebar_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.sidebar.menu.as_ref()?;
        let kind = menu.kind;
        let items = self.sidebar_menu_items(kind);
        Some(
            ui::Menu::editor(&self.theme, "sidebar-menu", items, &menu.state)
                .on_select(cx.listener(move |this, index: &usize, window, cx| {
                    this.choose_sidebar_menu(kind, *index, window, cx);
                }))
                .on_dismiss(cx.listener(|this, _, _window, cx| {
                    this.sidebar.menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn choose_sidebar_menu(
        &mut self,
        kind: SidebarMenu,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar.menu = None;
        match kind {
            SidebarMenu::BackgroundCornerStyle => {
                let Some((style, _)) = CORNER_STYLES.get(index) else {
                    return;
                };
                let style = *style;
                self.edit_project("rounding-type", window, cx, move |project| {
                    if project.background.rounding_type == style {
                        return false;
                    }
                    project.background.rounding_type = style;
                    true
                });
            }
            SidebarMenu::BackgroundPaddingMode => {
                let Some((mode, _)) = PADDING_MODES.get(index) else {
                    return;
                };
                self.set_padding_mode(*mode, window, cx);
            }
            SidebarMenu::CameraBlur => {
                let Some((mode, _)) = CAMERA_BLUR_MODES.get(index) else {
                    return;
                };
                let mode = *mode;
                self.edit_project("camera-blur", window, cx, move |project| {
                    if project.camera.background_blur.mode == mode {
                        return false;
                    }
                    project.camera.background_blur = BackgroundBlurConfig { mode };
                    true
                });
            }
            SidebarMenu::CameraShape => {
                let Some((shape, _)) = CAMERA_SHAPES.get(index) else {
                    return;
                };
                let shape = *shape;
                self.edit_project("camera-shape", window, cx, move |project| {
                    project.camera.shape = shape;
                    true
                });
            }
            SidebarMenu::CameraCornerStyle => {
                let Some((style, _)) = CORNER_STYLES.get(index) else {
                    return;
                };
                let style = *style;
                self.edit_project("camera-corner-style", window, cx, move |project| {
                    if project.camera.rounding_type == style {
                        return false;
                    }
                    project.camera.rounding_type = style;
                    true
                });
            }
            SidebarMenu::AudioStereo => {
                let Some((mode, _)) = STEREO_MODES.get(index) else {
                    return;
                };
                let mode = mode.clone();
                self.edit_project("audio-stereo", window, cx, move |project| {
                    if project.audio.mic_stereo_mode == mode {
                        return false;
                    }
                    project.audio.mic_stereo_mode = mode;
                    true
                });
            }
            // The two transcription pickers are local UI state in the source
            // too (`createSignal` persisted to `localStorage`,
            // `CaptionsTab.tsx:622-641`), not project config; the store's
            // `gpui` section is this app's `localStorage`.
            SidebarMenu::CaptionModel => {
                if let Some(model) =
                    available_caption_models(self.sidebar.caption_language).nth(index)
                {
                    self.select_caption_model(model.name, cx);
                }
            }
            SidebarMenu::CaptionLanguage => {
                if let Some((code, _)) = CAPTION_LANGUAGES.get(index) {
                    self.sidebar.caption_language = code;
                    if !store::set_store_setting(
                        transcription::GPUI_STORE_SECTION,
                        transcription::SELECTED_LANGUAGE_KEY,
                        Value::String((*code).to_string()),
                    ) {
                        tracing::warn!("the store refused the transcription language write");
                    }
                    self.repaint_caption_download(cx);
                    cx.notify();
                }
            }
            SidebarMenu::CaptionFont => {
                let Some(font) = FONT_OPTIONS.get(index) else {
                    return;
                };
                let font = font.to_string();
                self.set_caption_setting("caption-font", window, cx, move |settings| {
                    settings.font = font
                });
            }
            SidebarMenu::CaptionHighlightStyle => {
                let Some((value, _)) = CAPTION_HIGHLIGHT_STYLES.get(index) else {
                    return;
                };
                let value = value.to_string();
                self.set_caption_setting("caption-highlight-style", window, cx, move |settings| {
                    settings.highlight_style = value
                });
            }
            SidebarMenu::CaptionPosition => {
                let Some((value, _)) = CAPTION_POSITIONS.get(index) else {
                    return;
                };
                let on_screen = self.frame_layout.and_then(|layout| {
                    let caption = layout.caption?;
                    let rect = crate::editor_canvas::norm_rect(caption.bounds, &layout);
                    Some((
                        caption,
                        ((rect.x + rect.w / 2.) as f32, (rect.y + rect.h / 2.) as f32),
                    ))
                });
                self.set_caption_setting("caption-position", window, cx, move |settings| {
                    set_caption_position(settings, value, on_screen)
                });
            }
            SidebarMenu::CaptionAnimation => {
                let Some((value, _)) = CAPTION_ANIMATIONS.get(index) else {
                    return;
                };
                let value = value.to_string();
                self.set_caption_setting("caption-animation", window, cx, move |settings| {
                    settings.animation = value
                });
            }
            SidebarMenu::CaptionWeight => {
                let Some((weight, _)) = TEXT_WEIGHTS.get(index) else {
                    return;
                };
                let weight = *weight;
                self.set_caption_setting("caption-weight", window, cx, move |settings| {
                    settings.font_weight = weight
                });
            }
            SidebarMenu::KeyboardFont => {
                let Some(font) = FONT_OPTIONS.get(index) else {
                    return;
                };
                let font = font.to_string();
                self.set_keyboard_setting("keyboard-font", window, cx, move |settings| {
                    settings.font = font
                });
            }
            SidebarMenu::KeyboardWeight => {
                let Some((weight, _)) = TEXT_WEIGHTS.get(index) else {
                    return;
                };
                let weight = *weight;
                self.set_keyboard_setting("keyboard-weight", window, cx, move |settings| {
                    settings.font_weight = weight
                });
            }
            SidebarMenu::TextFontFamily(segment)
            | SidebarMenu::TextWeight(segment)
            | SidebarMenu::Camera3DEasing(segment) => {
                self.choose_panel_menu(kind, segment, index, window, cx)
            }
        }
    }

    pub(crate) fn set_caption_setting(
        &mut self,
        reason: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut CaptionSettings),
    ) {
        self.set_caption_setting_inner(true, reason, window, cx, change);
    }

    fn set_caption_setting_inner(
        &mut self,
        rebuild_timeline: bool,
        reason: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut CaptionSettings),
    ) {
        let apply = |project: &mut ProjectConfiguration| {
            with_caption_settings(project, |settings| {
                change(settings);
                if caption_reason_customises_style(reason) {
                    settings.preset = "custom".to_string();
                }
            })
        };
        if rebuild_timeline {
            self.edit_project(reason, window, cx, apply);
        } else {
            self.edit_project_without_timeline(reason, window, cx, apply);
        }
    }

    pub(crate) fn set_caption_placement(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut CaptionSettings),
    ) {
        self.set_caption_setting_inner(false, "caption-placement", window, cx, change);
    }

    pub(crate) fn set_keyboard_setting(
        &mut self,
        reason: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut KeyboardSettings),
    ) {
        self.set_keyboard_setting_inner(true, reason, window, cx, change);
    }

    /// The keycap style the renderer draws for `settings`: an older project's
    /// `auto` resolves for the platform it was recorded on, and stays on its
    /// label when any key was coloured on its own.
    pub(crate) fn effective_key_style<'a>(&self, settings: &'a KeyboardSettings) -> &'a str {
        let platform = self.summary().and_then(|summary| summary.platform.as_ref());
        let styled_keys = settings.style == "auto"
            && self.project.timeline.as_ref().is_some_and(|timeline| {
                timeline.keyboard_segments.iter().any(|segment| {
                    segment.color_override.is_some() || segment.background_color_override.is_some()
                })
            });
        settings.effective_style_for(platform, styled_keys)
    }

    fn set_keyboard_setting_inner(
        &mut self,
        rebuild_timeline: bool,
        reason: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut KeyboardSettings),
    ) {
        // The first edit settles an older project's `auto` style on what it
        // draws now, so editing its label (say, back to the default colours)
        // can never flip it to keys mid-edit.
        let settled = keyboard_settings(&self.project);
        let settled =
            (settled.style == "auto").then(|| self.effective_key_style(&settled).to_string());
        let apply = |project: &mut ProjectConfiguration| {
            with_keyboard_settings(project, |settings| {
                if let Some(style) = settled {
                    settings.style = style;
                }
                change(settings);
            })
        };
        if rebuild_timeline {
            self.edit_project(reason, window, cx, apply);
        } else {
            self.edit_project_without_timeline(reason, window, cx, apply);
        }
    }
}

// ---------------------------------------------------------------------------
// The slider arms
// ---------------------------------------------------------------------------

impl EditorWindow {
    pub(crate) fn apply_camera_slider(
        &mut self,
        slider: CameraSlider,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_project_with_rebuild(
            slider.changes_timeline_model(),
            "camera-slider",
            window,
            cx,
            move |project| {
                let camera = &mut project.camera;
                match slider {
                    CameraSlider::Size => camera.size = value,
                    CameraSlider::ZoomSize => camera.scale_during_zoom = value / 100.,
                    CameraSlider::Rounding => camera.rounding = value,
                    CameraSlider::Shadow => camera.shadow = value,
                    // `...(project.camera.advancedShadow ?? {50, 18, 50})`
                    // (`:3253-3259`) -- the same UI fallback the background tab has.
                    CameraSlider::ShadowSize
                    | CameraSlider::ShadowOpacity
                    | CameraSlider::ShadowBlur => {
                        let mut shadow =
                            camera.advanced_shadow.clone().unwrap_or(UI_SHADOW_FALLBACK);
                        match slider {
                            CameraSlider::ShadowSize => shadow.size = value,
                            CameraSlider::ShadowOpacity => shadow.opacity = value,
                            _ => shadow.blur = value,
                        }
                        camera.advanced_shadow = Some(shadow);
                    }
                    CameraSlider::KeyTolerance
                    | CameraSlider::KeySoftness
                    | CameraSlider::KeySpill => {
                        let Some(key) = camera.chroma_key.as_mut() else {
                            return false;
                        };
                        let level = value / 100.;
                        match slider {
                            CameraSlider::KeyTolerance => key.tolerance = level,
                            CameraSlider::KeySoftness => key.softness = level,
                            _ => key.spill = level,
                        }
                    }
                }
                true
            },
        );
    }

    pub(crate) fn apply_audio_slider(
        &mut self,
        slider: AudioSlider,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_project_with_rebuild(
            slider.changes_timeline_model(),
            "audio-slider",
            window,
            cx,
            move |project| {
                match slider {
                    AudioSlider::MicVolume => project.audio.mic_volume_db = value,
                    AudioSlider::SystemVolume => project.audio.system_volume_db = value,
                }
                true
            },
        );
    }

    pub(crate) fn apply_cursor_slider(
        &mut self,
        slider: CursorSlider,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_project_with_rebuild(
            slider.changes_timeline_model(),
            "cursor-slider",
            window,
            cx,
            move |project| {
                let cursor = &mut project.cursor;
                match slider {
                    CursorSlider::Size => cursor.size = value.round() as u32,
                    CursorSlider::Tilt => cursor.rotation_amount = value,
                    // `clampIdleDelay`: `round(min(5, max(0.5, v)) * 10) / 10`
                    // (`:525-526`).
                    CursorSlider::IdleDelay => {
                        cursor.hide_when_idle_delay = (value.clamp(0.5, 5.) * 10.).round() / 10.
                    }
                    // `setCursorPhysics` (`:531-546`): write the field, then
                    // re-match the four presets and fall to `custom`.
                    CursorSlider::Tension | CursorSlider::Friction | CursorSlider::Mass => {
                        match slider {
                            CursorSlider::Tension => cursor.tension = value,
                            CursorSlider::Friction => cursor.friction = value,
                            _ => cursor.mass = value,
                        }
                        cursor.animation_style =
                            match_cursor_preset(cursor.tension, cursor.mass, cursor.friction)
                                .unwrap_or(CursorAnimationStyle::Custom);
                    }
                    CursorSlider::RippleStrength => cursor.ripple.strength = value / 100.,
                    CursorSlider::RippleSize => cursor.ripple.size = value / 100.,
                    CursorSlider::RippleDuration => cursor.ripple.duration = value,
                }
                true
            },
        );
    }

    pub(crate) fn apply_caption_slider(
        &mut self,
        slider: CaptionSlider,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reason = match slider {
            CaptionSlider::ManualX | CaptionSlider::ManualY => "caption-placement",
            CaptionSlider::Size
            | CaptionSlider::BackgroundOpacity
            | CaptionSlider::FadeDuration => "caption-slider",
        };
        self.set_caption_setting_inner(
            slider.changes_timeline_model(),
            reason,
            window,
            cx,
            move |settings| match slider {
                CaptionSlider::Size => settings.size = value.round() as u32,
                CaptionSlider::BackgroundOpacity => {
                    settings.background_opacity = value.round() as u32
                }
                CaptionSlider::FadeDuration => settings.fade_duration = value / 100.,
                CaptionSlider::ManualX => set_caption_manual_center(settings, Some(value), None),
                CaptionSlider::ManualY => set_caption_manual_center(settings, None, Some(value)),
            },
        );
    }

    pub(crate) fn apply_keyboard_slider(
        &mut self,
        slider: KeyboardSlider,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_keyboard_setting_inner(
            slider.changes_timeline_model(),
            "keyboard-slider",
            window,
            cx,
            move |settings| match slider {
                KeyboardSlider::Size => settings.size = value.round() as u32,
                KeyboardSlider::BackgroundOpacity => {
                    settings.background_opacity = value.round() as u32
                }
                KeyboardSlider::FadeDuration => settings.fade_duration = value / 100.,
                KeyboardSlider::LingerDuration => settings.linger_duration = value / 100.,
                KeyboardSlider::GroupingThreshold => {
                    settings.grouping_threshold_ms = f64::from(value)
                }
            },
        );
    }
}

/// `findCursorPreset` (`:477-504`): the four named presets, matched on all
/// three physics values. Anything else is `custom`.
pub fn match_cursor_preset(tension: f32, mass: f32, friction: f32) -> Option<CursorAnimationStyle> {
    CURSOR_STYLES.iter().find_map(|(style, _, _)| {
        let preset = style.preset()?;
        ((preset.tension - tension).abs() < f32::EPSILON
            && (preset.mass - mass).abs() < f32::EPSILON
            && (preset.friction - friction).abs() < f32::EPSILON)
            .then_some(*style)
    })
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

impl EditorWindow {
    /// A `<span class="text-gray-11 text-sm">` label over a control -- the
    /// `flex flex-col gap-2` pair the caption and keyboard tabs stack every
    /// row in.
    fn labelled(&self, label: &'static str, control: AnyElement) -> AnyElement {
        ui::Field::stacked(&self.theme, label)
            .child(control)
            .into_any_element()
    }

    /// The same pair on one row, for a control that fits beside its label.
    fn labelled_inline(&self, label: &'static str, control: AnyElement) -> AnyElement {
        ui::Field::inline(&self.theme, label)
            .child(div().w(px(180.)).child(control))
            .into_any_element()
    }

    /// The same pair at `text-xs`, which is what the segment panels and the
    /// text tab use.
    pub(crate) fn labelled_small(&self, label: &'static str, control: AnyElement) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(Hsla::from(self.theme.editor.text_2))
                    .child(label),
            )
            .child(control)
            .into_any_element()
    }

    pub(crate) fn menu_select(
        &self,
        kind: SidebarMenu,
        id: &'static str,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        ui::Select::plain(&self.theme, id, label)
            .stretch_label()
            .on_open(
                cx.listener(move |this, bounds: &Bounds<Pixels>, window, cx| {
                    this.open_sidebar_menu(kind, *bounds, window, cx);
                }),
            )
            .into_any_element()
    }

    /// The same, for a trigger whose element id has to carry a segment index
    /// so two panels' selects cannot collide.
    pub(crate) fn menu_select_owned(
        &self,
        kind: SidebarMenu,
        id: SharedString,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        ui::Select::plain(&self.theme, id, label)
            .stretch_label()
            .on_open(
                cx.listener(move |this, bounds: &Bounds<Pixels>, window, cx| {
                    this.open_sidebar_menu(kind, *bounds, window, cx);
                }),
            )
            .into_any_element()
    }

    // -- Camera --------------------------------------------------------------

    fn release_replaced_camera_picture(&self, picture: Option<&str>, cx: &mut gpui::App) {
        let Some(drawn) = picture.map(|relative| self.project_path.join(relative)) else {
            return;
        };
        let mut kept = self.camera_pictures_drawn.borrow_mut();
        if kept.last() == Some(&drawn) {
            return;
        }
        kept.retain(|path| *path != drawn);
        kept.push(drawn);
        let stale = kept.len().saturating_sub(2);
        let released: Vec<_> = kept.drain(..stale).collect();
        drop(kept);
        crate::screenshot_card::evict_images(released, cx);
    }

    /// `CameraConfig` (`ConfigSidebar.tsx:2978-3330`).
    fn render_camera_picture(&self, picture: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        use gpui::StyledImage as _;
        let theme = self.theme;
        let has_picture = picture.is_some();
        let thumbnail = match picture {
            Some(relative) => gpui::img(self.project_path.join(relative))
                .size(px(56.))
                .flex_none()
                .rounded(px(12.))
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size(px(56.))
                .flex_none()
                .rounded(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .bg(Hsla::from(theme.gray_3))
                .child(
                    svg()
                        .path("icons/image.svg")
                        .size(px(20.))
                        .text_color(Hsla::from(theme.gray_10)),
                )
                .into_any_element(),
        };
        ui::Field::section(&theme, tr::editor::tabs::camera::picture::title())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(thumbnail)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(Hsla::from(theme.gray_11))
                                    .child(if has_picture {
                                        tr::editor::tabs::camera::picture::shown()
                                    } else {
                                        tr::editor::tabs::camera::picture::empty()
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.))
                                    .child(
                                        ui::EditorButton::plain(&theme, "camera-picture-choose")
                                            .label(if has_picture {
                                                tr::editor::tabs::camera::picture::replace()
                                            } else {
                                                tr::editor::tabs::camera::picture::add()
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pick_camera_picture(window, cx);
                                            })),
                                    )
                                    .when(has_picture, |this| {
                                        this.child(
                                            ui::EditorButton::plain(
                                                &theme,
                                                "camera-picture-remove",
                                            )
                                            .label(tr::editor::tabs::camera::picture::remove())
                                            .on_click(
                                                cx.listener(|this, _, window, cx| {
                                                    this.edit_project(
                                                        "camera-picture",
                                                        window,
                                                        cx,
                                                        |project| {
                                                            project.camera_picture.take().is_some()
                                                        },
                                                    );
                                                }),
                                            ),
                                        )
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn pick_camera_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.picking_image {
            return;
        }
        self.end_field_edit(cx);
        self.close_color_picker(cx);
        self.sidebar.image_import_error = None;
        self.sidebar.picking_image = true;
        let project_path = self.project_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "linux")]
            let source = crate::platform::open_file_panel_async(
                &[(
                    tr::editor::window::image::filter(),
                    crate::camera_picture::EXTENSIONS,
                )],
                None,
                cx,
            )
            .await;
            #[cfg(not(target_os = "linux"))]
            let source = crate::import::pick_import_file(
                &[(
                    tr::editor::window::image::filter(),
                    crate::camera_picture::EXTENSIONS,
                )],
                cx,
            )
            .await;
            if this.update_in(cx, |_, _, _| ()).is_err() {
                return;
            }
            let imported = match source {
                Some(source) => {
                    this.update_in(cx, |this, _, cx| {
                        crate::library::release_fresh_blank(&this.project_path, cx);
                    })
                    .ok();
                    Some(
                        cx.background_executor()
                            .spawn(async move {
                                crate::camera_picture::import_into_project(&project_path, &source)
                            })
                            .await,
                    )
                }
                None => None,
            };
            this.update_in(cx, |this, window, cx| {
                this.sidebar.picking_image = false;
                match imported {
                    Some(Ok(relative)) => {
                        this.edit_project("camera-picture", window, cx, move |project| {
                            project.camera_picture = Some(relative);
                            project.camera.hide = false;
                            true
                        });
                    }
                    Some(Err(error)) => {
                        this.sidebar.image_import_error = Some(error);
                        cx.notify();
                    }
                    None => cx.notify(),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn render_camera_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        // A recording without a camera can take a picture in its place, unless
        // it has no picture to show it over.
        let no_camera = match self.summary() {
            Some(summary) => !summary.has_camera && self.is_audio_only(),
            None => true,
        };
        if no_camera {
            return crate::editor_side_panel::panel_empty_state(
                &theme,
                "icons/camera.svg",
                tr::editor::tabs::camera::empty_title(),
                tr::editor::tabs::camera::empty_description(),
            )
            .pt(px(40.))
            .into_any_element();
        }
        let camera = &self.project.camera;
        let manual = camera.manual_position;
        let recorded = self.summary().is_some_and(|summary| summary.has_camera);
        let picture = (!recorded)
            .then(|| self.project.camera_picture.clone())
            .flatten();
        self.release_replaced_camera_picture(picture.as_deref(), cx);
        if !recorded && picture.is_none() {
            return div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(self.render_camera_picture(None, cx))
                .into_any_element();
        }

        let shape_label = CAMERA_SHAPES
            .iter()
            .find(|(shape, _)| {
                std::mem::discriminant(shape) == std::mem::discriminant(&camera.shape)
            })
            .map_or(tr::editor::tabs::camera::shape::square(), |(_, label)| {
                label()
            });
        let blur_label = CAMERA_BLUR_MODES
            .iter()
            .find(|(mode, _)| *mode == camera.background_blur.mode)
            .map_or(tr::editor::tabs::camera::blur::off(), |(_, label)| label());
        let corner_label = CORNER_STYLES
            .iter()
            .find(|(style, _)| *style == camera.rounding_type)
            .map_or(tr::editor::tabs::corner::squircle(), |(_, label)| label());

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(picture.map(|picture| self.render_camera_picture(Some(picture), cx)))
            .child(
                ui::Field::section(&theme, tr::editor::tabs::camera::title()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .child(self.render_camera_position(cx))
                        .child(
                            ui::Subfield::plain(&theme, tr::editor::tabs::camera::hide()).child(
                                ui::Toggle::plain(&theme, "camera-hide", camera.hide).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        let next = !this.style_control_project().camera.hide;
                                        this.edit_project("camera-hide", window, cx, move |p| {
                                            p.camera.hide = next;
                                            true
                                        });
                                    }),
                                ),
                            ),
                        )
                        .child(
                            ui::Subfield::plain(&theme, tr::editor::tabs::camera::mirror()).child(
                                ui::Toggle::plain(&theme, "camera-mirror", camera.mirror).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        let next = !this.style_control_project().camera.mirror;
                                        this.edit_project("camera-mirror", window, cx, move |p| {
                                            p.camera.mirror = next;
                                            true
                                        });
                                    }),
                                ),
                            ),
                        )
                        // A picture is drawn as is: there is no background to
                        // blur or cut out.
                        .when(recorded, |this| {
                            this.child(
                                ui::Subfield::plain(&theme, tr::editor::tabs::camera::background())
                                    .child(div().w(px(160.)).child(self.menu_select(
                                        SidebarMenu::CameraBlur,
                                        "camera-blur",
                                        blur_label,
                                        cx,
                                    ))),
                            )
                        })
                        .child(
                            ui::Subfield::plain(&theme, tr::editor::tabs::camera::shape_label())
                                .child(div().w(px(160.)).child(self.menu_select(
                                    SidebarMenu::CameraShape,
                                    "camera-shape",
                                    shape_label,
                                    cx,
                                ))),
                        ),
                ),
            )
            .when(recorded, |panel| panel.child(self.render_green_screen(cx)))
            // `<div class="w-full border-t border-dashed border-gray-5" />`
            .child(dashed_divider(Hsla::from(theme.editor.line)))
            .child(self.slider_field(
                tr::editor::tabs::camera::size_label(),
                SliderKey::Camera(CameraSlider::Size),
                "%",
                cx,
            ))
            .child(self.slider_field(
                tr::editor::tabs::camera::size_during_zoom(),
                SliderKey::Camera(CameraSlider::ZoomSize),
                "%",
                cx,
            ))
            .child(
                ui::Subfield::plain(&theme, tr::editor::tabs::camera::keep_size_during_zoom())
                    .child(
                        ui::Toggle::plain(
                            &theme,
                            "camera-keep-size",
                            camera.scale_during_zoom >= 1.,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            // `keep ? 1 : DEFAULT_CAMERA_SCALE_DURING_ZOOM`.
                            let keep = this.style_control_project().camera.scale_during_zoom >= 1.;
                            let next = if keep {
                                DEFAULT_CAMERA_SCALE_DURING_ZOOM
                            } else {
                                1.
                            };
                            this.edit_project("camera-scale-zoom", window, cx, move |p| {
                                p.camera.scale_during_zoom = next;
                                true
                            });
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(self.slider_field(
                        tr::editor::tabs::camera::rounded_corners(),
                        SliderKey::Camera(CameraSlider::Rounding),
                        "%",
                        cx,
                    ))
                    .child(self.corner_style_select(
                        SidebarMenu::CameraCornerStyle,
                        "camera-corner-style",
                        corner_label,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(self.slider_field(
                        tr::editor::tabs::camera::shadow(),
                        SliderKey::Camera(CameraSlider::Shadow),
                        "%",
                        cx,
                    ))
                    .child(self.render_camera_shadow_settings(cx)),
            )
            // `<ColorCorrectionSection target="camera" />` (`:3324`).
            .children(
                self.sidebar
                    .style_target
                    .is_none()
                    .then(|| self.render_color_correction(GradeTarget::Camera, cx)),
            )
            .children(manual.map(|_| {
                // The custom-position reset row, shown only once the camera has
                // been dragged on the canvas (`:3054-3066`).
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(Hsla::from(theme.gray_11))
                            .child(tr::editor::tabs::camera::custom_position()),
                    )
                    .child(
                        ui::EditorButton::plain(&theme, "camera-position-reset")
                            .label(tr::editor::tabs::camera::reset())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit_project("camera-manual-position", window, cx, |p| {
                                    p.camera.manual_position = None;
                                    true
                                });
                            })),
                    )
                    .into_any_element()
            }))
            .into_any_element()
    }

    /// `CornerStyleSelect` (`:3331-3396`), now an inline row.
    fn corner_style_select(
        &self,
        kind: SidebarMenu,
        id: &'static str,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        ui::Field::inline(&self.theme, tr::editor::tabs::camera::corner_style())
            .child(
                div()
                    .w(px(150.))
                    .child(self.menu_select(kind, id, label, cx)),
            )
            .into_any_element()
    }

    /// The six-dot position grid (`:2996-3053`): a `h-30` card with a dot
    /// pinned into each corner and the two centres.
    fn render_camera_position(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let camera = &self.project.camera;
        // A camera dragged on the canvas has a manual position and none of the
        // six dots match (`:2982-2987`).
        let selected = camera.manual_position.is_none();
        let (x, y) = (&camera.position.x, &camera.position.y);

        let dots = [(0usize, 0usize), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)];
        let x_index = match x {
            CameraXPosition::Left => 0usize,
            CameraXPosition::Center => 1,
            CameraXPosition::Right => 2,
        };
        let y_index = match y {
            CameraYPosition::Top => 0usize,
            CameraYPosition::Bottom => 1,
        };

        let mut grid = div()
            .relative()
            .mt(px(12.))
            .w_full()
            // `h-30`
            .h(px(120.))
            .rounded(px(8.))
            .border_1()
            .border_color(Hsla::from(theme.editor.line))
            .bg(Hsla::from(theme.gray_2));

        for (item_x, item_y) in dots {
            let checked = selected && x_index == item_x && y_index == item_y;
            let mut dot = div()
                .id(SharedString::from(format!(
                    "camera-position-{item_x}-{item_y}"
                )))
                .absolute()
                // `size-6 rounded-md`, `bg-blue-9` selected, `bg-gray-5` not.
                .size(px(24.))
                .flex_none()
                .rounded(px(6.))
                .flex()
                .justify_center()
                .items_center()
                .bg(if checked {
                    Hsla::from(theme.blue_9)
                } else {
                    Hsla::from(theme.gray_5)
                })
                // `size-2 bg-solid-white rounded-full`
                .child(div().size(px(8.)).rounded_full().bg(gpui::white()));

            dot = match item_x {
                0 => dot.left(px(8.)),
                2 => dot.right(px(8.)),
                _ => dot.left(gpui::relative(0.5)).ml(px(-12.)),
            };
            dot = if item_y == 0 {
                dot.top(px(8.))
            } else {
                dot.bottom(px(8.))
            };

            grid = grid.child(dot.on_click(cx.listener(move |this, _, window, cx| {
                this.edit_project("camera-position", window, cx, move |project| {
                    project.camera.position = cap_project::CameraPosition {
                        x: match item_x {
                            0 => CameraXPosition::Left,
                            2 => CameraXPosition::Right,
                            _ => CameraXPosition::Center,
                        },
                        y: if item_y == 0 {
                            CameraYPosition::Top
                        } else {
                            CameraYPosition::Bottom
                        },
                    };
                    // The batch clears the manual override too (`:3011-3016`).
                    project.camera.manual_position = None;
                    true
                });
            })));
        }

        div()
            .flex()
            .flex_col()
            .child(ui::Subfield::plain(
                &theme,
                tr::editor::tabs::camera::position(),
            ))
            .child(grid)
            .into_any_element()
    }

    /// `ShadowSettings` on the camera tab -- the same component the background
    /// tab's shadow field uses, against `camera.advancedShadow`.
    fn render_camera_shadow_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let open = self.sidebar.camera_shadow_open.is_open();

        div()
            .flex()
            .flex_col()
            .child(crate::editor_sidebar::disclosure_row(
                &theme,
                "camera-shadow-advanced",
                tr::editor::tabs::camera::advanced_shadow(),
                open,
                cx.listener(|this, _, window, cx| {
                    this.sidebar.camera_shadow_open.toggle();
                    this.animate_collapsibles(window, cx);
                }),
            ))
            .child(collapsible(
                &self.sidebar.camera_shadow_open,
                div()
                    .flex()
                    .flex_col()
                    .pt(px(4.))
                    .child(self.slider_field(
                        tr::editor::tabs::camera::size_label(),
                        SliderKey::Camera(CameraSlider::ShadowSize),
                        "",
                        cx,
                    ))
                    .child(self.slider_field(
                        tr::editor::tabs::camera::shadow_opacity(),
                        SliderKey::Camera(CameraSlider::ShadowOpacity),
                        "",
                        cx,
                    ))
                    .child(self.slider_field(
                        tr::editor::tabs::camera::shadow_blur(),
                        SliderKey::Camera(CameraSlider::ShadowBlur),
                        "",
                        cx,
                    ))
                    .into_any_element(),
            ))
            .into_any_element()
    }

    // -- Audio ---------------------------------------------------------------

    /// The audio tab (`:942-1016`) and `SyncOffsetsConfig` (`:6081-6178`).
    pub(crate) fn render_audio_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let audio = &self.project.audio;
        let summary = self.summary();
        let muted = audio.mute;
        let has_microphone = summary.is_some_and(|summary| summary.has_microphone);
        let has_system_audio = summary.is_some_and(|summary| summary.has_system_audio);
        let stereo_mic = summary.is_some_and(|summary| summary.has_stereo_mic);
        let stereo_label = STEREO_MODES
            .iter()
            .find(|(mode, _)| *mode == audio.mic_stereo_mode)
            .map_or(tr::editor::tabs::audio::stereo::stereo(), |(_, label)| {
                label()
            });

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                ui::Field::section(&theme, tr::editor::tabs::audio::title()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(16.))
                        .child(
                            ui::Subfield::plain(&theme, tr::editor::tabs::audio::mute()).child(
                                ui::Toggle::plain(&theme, "audio-mute", audio.mute).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        let next = !this.project.audio.mute;
                                        this.edit_project("audio-mute", window, cx, move |p| {
                                            p.audio.mute = next;
                                            true
                                        });
                                    }),
                                ),
                            ),
                        )
                        // Only a two-channel microphone gets the stereo row
                        // (`:709-711`).
                        .children(stereo_mic.then(|| {
                            ui::Subfield::plain(&theme, tr::editor::tabs::audio::stereo_mode())
                                .child(div().w(px(160.)).child(self.menu_select(
                                    SidebarMenu::AudioStereo,
                                    "audio-stereo",
                                    stereo_label,
                                    cx,
                                )))
                                .into_any_element()
                        })),
                ),
            )
            .children(has_microphone.then(|| self.render_studio_sound_card(cx)))
            .children(has_microphone.then(|| self.render_voice_eq_card(cx)))
            .children(has_microphone.then(|| {
                self.slider_field_disabled(
                    tr::editor::tabs::audio::mic_volume(),
                    SliderKey::Audio(AudioSlider::MicVolume),
                    "db",
                    muted,
                    cx,
                )
                .into_any_element()
            }))
            .children(has_system_audio.then(|| {
                self.slider_field_disabled(
                    tr::editor::tabs::audio::system_volume(),
                    SliderKey::Audio(AudioSlider::SystemVolume),
                    "db",
                    muted,
                    cx,
                )
                .into_any_element()
            }))
            .children(self.render_sync_offsets(cx))
            .into_any_element()
    }

    /// The Studio Sound card: an icon tile that tints accent while the
    /// enhancement is on, the per-recording toggle, and under a hairline the
    /// store-backed default every new Studio recording starts from.
    fn render_studio_sound_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let isolation_options = [
            (
                cap_project::VoiceIsolation::Light,
                tr::editor::tabs::audio::isolation_light(),
                tr::editor::tabs::audio::isolation_light_description(),
            ),
            (
                cap_project::VoiceIsolation::Balanced,
                tr::editor::tabs::audio::isolation_balanced(),
                tr::editor::tabs::audio::isolation_balanced_description(),
            ),
            (
                cap_project::VoiceIsolation::Strong,
                tr::editor::tabs::audio::isolation_strong(),
                tr::editor::tabs::audio::isolation_strong_description(),
            ),
        ];
        let enabled = self.project.audio.improve;
        let enabled_by_default = self.sidebar.audio_enhancement_default;
        let line = Hsla::from(theme.editor.line);

        div()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .bg(Hsla::from(theme.editor.card_2))
            .p(px(14.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .size(px(30.))
                            .rounded(px(9.))
                            .bg(if enabled {
                                Theme::with_alpha(theme.editor.accent, 0.12)
                            } else {
                                Hsla::from(theme.editor.ctl)
                            })
                            .child(svg().path("icons/microphone.svg").size(px(16.)).text_color(
                                if enabled {
                                    Hsla::from(theme.editor.accent_ink)
                                } else {
                                    Hsla::from(theme.editor.text_2)
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(Hsla::from(theme.editor.text_1))
                                    .child("Studio Sound"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(Hsla::from(theme.editor.text_3))
                                    .child(tr::editor::tabs::audio::studio_sound_description()),
                            ),
                    )
                    .child(
                        ui::Toggle::plain(&theme, "audio-improve", enabled).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.edit_project("audio-improve", window, cx, move |project| {
                                    project.audio.improve = !enabled;
                                    true
                                });
                            },
                        )),
                    ),
            )
            .children(enabled.then(|| {
                div()
                    .mt(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        ui::SegmentedControl::editor(
                            &theme,
                            "voice-isolation",
                            isolation_options
                                .iter()
                                .map(|(value, label, _)| {
                                    ui::SegmentOption::new(
                                        *label,
                                        self.project.audio.isolation == *value,
                                    )
                                })
                                .collect(),
                        )
                        .stretch()
                        .on_select(cx.listener(
                            move |this, index: &usize, window, cx| {
                                let Some(&(isolation, _, _)) = isolation_options.get(*index) else {
                                    return;
                                };
                                this.edit_project("voice-isolation", window, cx, move |project| {
                                    if project.audio.isolation == isolation {
                                        return false;
                                    }
                                    project.audio.isolation = isolation;
                                    true
                                });
                                if this.sidebar.audio_enhancement_default {
                                    this.sidebar.audio_enhancement_error =
                                        if store::set_studio_sound_isolation(isolation) {
                                            None
                                        } else {
                                            Some(
                                                tr::editor::tabs::audio::studio_sound_save_failed()
                                                    .into(),
                                            )
                                        };
                                    cx.notify();
                                }
                            },
                        )),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(Hsla::from(theme.editor.text_3))
                            .child(
                                isolation_options
                                    .iter()
                                    .find(|(value, _, _)| *value == self.project.audio.isolation)
                                    .map(|(_, _, description)| *description)
                                    .unwrap_or_default(),
                            ),
                    )
            }))
            .child(
                div()
                    .mt(px(12.))
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(line)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(Hsla::from(theme.editor.text_2))
                            .child(tr::editor::tabs::audio::use_for_new()),
                    )
                    .child(
                        ui::Toggle::plain(&theme, "audio-improve-default", enabled_by_default)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = !enabled_by_default;
                                if store::set_studio_sound_defaults(
                                    next,
                                    this.project.audio.isolation,
                                ) {
                                    this.sidebar.audio_enhancement_default = next;
                                    this.sidebar.audio_enhancement_error = None;
                                } else {
                                    this.sidebar.audio_enhancement_error = Some(
                                        tr::editor::tabs::audio::studio_sound_save_failed().into(),
                                    );
                                }
                                cx.notify();
                            })),
                    ),
            )
            .children(self.sidebar.audio_enhancement_error.as_ref().map(|error| {
                div()
                    .mt(px(8.))
                    .text_size(px(12.))
                    .text_color(Hsla::from(theme.editor.playhead))
                    .child(error.clone())
                    .into_any_element()
            }))
            .into_any_element()
    }

    // -- Cursor --------------------------------------------------------------

    /// The cursor tab (`:820-1000`).
    pub(crate) fn render_cursor_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        if !self
            .summary()
            .is_some_and(|summary| summary.has_cursor_data)
        {
            return crate::editor_side_panel::panel_empty_state(
                &theme,
                "icons/cursor.svg",
                tr::editor::tabs::cursor::empty_title(),
                tr::editor::tabs::cursor::empty_description(),
            )
            .pt(px(40.))
            .into_any_element();
        }
        let cursor = &self.project.cursor;
        let hidden = cursor.hide;

        let mut body = div().flex().flex_col().gap(px(14.)).child(
            ui::Field::inline(&theme, tr::editor::tabs::cursor::show()).value(
                ui::Toggle::plain(&theme, "cursor-show", !hidden)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_project("cursor-hide", window, cx, move |p| {
                            p.cursor.hide = !hidden;
                            true
                        });
                    }))
                    .into_any_element(),
            ),
        );

        // `<Show when={!project.cursor.hide}>` -- everything else is behind it.
        if hidden {
            return body.into_any_element();
        }

        let style_index = CURSOR_STYLES
            .iter()
            .position(|(style, _, _)| *style == cursor.animation_style);
        let idle = cursor.hide_when_idle;

        body = body
            .child(
                ui::Field::stacked(&theme, tr::editor::tabs::cursor::style_label())
                    .child(self.render_cursor_style_picker(cx)),
            )
            .child(self.slider_field(
                tr::editor::tabs::cursor::size_label(),
                SliderKey::Cursor(CursorSlider::Size),
                "int",
                cx,
            ))
            .child(self.slider_field(
                tr::editor::tabs::cursor::tilt(),
                SliderKey::Cursor(CursorSlider::Tilt),
                "x100%",
                cx,
            ))
            .child(self.render_cursor_ripple(cx))
            .child(self.render_click_sounds(cx))
            .child(
                ui::Field::inline(&theme, tr::editor::tabs::cursor::hide_when_idle()).value(
                    ui::Toggle::plain(&theme, "cursor-idle", idle)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit_project("cursor-idle", window, cx, move |p| {
                                p.cursor.hide_when_idle = !idle;
                                true
                            });
                        }))
                        .into_any_element(),
                ),
            );

        if idle {
            // `<Subfield name=tr::editor::tabs::cursor::inactivity_delay() class="gap-4 items-center">`
            // with a `w-12 text-right` readout beside the slider (`:945-967`).
            let readout = format!("{:.1}s", cursor.hide_when_idle_delay);
            body = body.child(self.slider_field_readout(
                tr::editor::tabs::cursor::inactivity_delay(),
                SliderKey::Cursor(CursorSlider::IdleDelay),
                readout,
                cx,
            ));
        }

        let smooth = !cursor.raw;
        let mut body = body
            .child(
                ui::Field::section(&theme, tr::editor::tabs::cursor::movement_style())
                    .child(
                        ui::SegmentedControl::editor(
                            &theme,
                            "cursor-style",
                            CURSOR_STYLES
                                .iter()
                                .enumerate()
                                .map(|(index, (_, label, _))| {
                                    ui::SegmentOption::new(label(), style_index == Some(index))
                                })
                                .collect(),
                        )
                        .stretch()
                        .item_height(px(28.))
                        .on_select(cx.listener(|this, index: &usize, window, cx| {
                            let Some((style, _, _)) = CURSOR_STYLES.get(*index) else {
                                return;
                            };
                            let style = *style;
                            // `applyCursorStylePreset` (`:551-561`): the style and
                            // its three physics values, in one batch.
                            this.edit_project("cursor-style", window, cx, move |project| {
                                project.cursor.animation_style = style;
                                if let Some(preset) = style.preset() {
                                    project.cursor.tension = preset.tension;
                                    project.cursor.mass = preset.mass;
                                    project.cursor.friction = preset.friction;
                                }
                                true
                            });
                        }))
                        .into_any_element(),
                    )
                    .children(style_index.and_then(|index| CURSOR_STYLES.get(index)).map(
                        |(_, _, description)| {
                            div()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(Hsla::from(theme.editor.text_2))
                                .child(description())
                                .into_any_element()
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        ui::Field::inline(&theme, tr::editor::tabs::cursor::smooth_movement())
                            .value(
                                ui::Toggle::plain(&theme, "cursor-smooth", smooth)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.sidebar.cursor_physics_open.set_open(!smooth);
                                        this.animate_collapsibles(window, cx);
                                        this.edit_project("cursor-raw", window, cx, move |p| {
                                            p.cursor.raw = smooth;
                                            true
                                        });
                                    }))
                                    .into_any_element(),
                            ),
                    )
                    .child(collapsible(
                        &self.sidebar.cursor_physics_open,
                        div()
                            .flex()
                            .flex_col()
                            // `pt-4 pb-6`
                            .pt(px(4.))
                            .pb(px(8.))
                            .child(self.slider_field(
                                tr::editor::tabs::cursor::tension(),
                                SliderKey::Cursor(CursorSlider::Tension),
                                "int",
                                cx,
                            ))
                            .child(self.slider_field(
                                tr::editor::tabs::cursor::friction(),
                                SliderKey::Cursor(CursorSlider::Friction),
                                "",
                                cx,
                            ))
                            .child(self.slider_field(
                                tr::editor::tabs::cursor::mass(),
                                SliderKey::Cursor(CursorSlider::Mass),
                                "",
                                cx,
                            ))
                            .into_any_element(),
                    )),
            );

        if smooth {
            let hover = cursor.interaction_anchors && cursor.hover_anchors;
            body = body.child(
                ui::Field::inline(&theme, tr::editor::tabs::cursor::follow_hover()).value(
                    ui::Toggle::plain(&theme, "cursor-hover-anchors", hover)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let next = {
                                let cursor = &this.style_control_project().cursor;
                                !(cursor.interaction_anchors && cursor.hover_anchors)
                            };
                            this.edit_project("cursor-hover-anchors", window, cx, move |p| {
                                p.cursor.hover_anchors = next;
                                if next {
                                    p.cursor.interaction_anchors = true;
                                }
                                true
                            });
                        }))
                        .into_any_element(),
                ),
            );
        }

        // An explicit family forces the SVG assets, so the toggle would be
        // showing a setting the renderer is already overriding.
        if cursor.cursor_type().family().is_none() {
            body = body.child(
                ui::Field::inline(&theme, tr::editor::tabs::cursor::svg_cursors()).value(
                    ui::Toggle::plain(&theme, "cursor-svg", cursor.use_svg)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let next = !this.style_control_project().cursor.use_svg;
                            this.edit_project("cursor-svg", window, cx, move |p| {
                                p.cursor.use_svg = next;
                                true
                            });
                        }))
                        .into_any_element(),
                ),
            );
        }

        body.into_any_element()
    }

    // -- Keyboard ------------------------------------------------------------

    /// A setting that changes which recorded keys show takes effect at once
    /// while keys are on: the recording's keys are generated again, keys added
    /// by hand stay, and one undo puts back both the setting and the keys
    /// unless another edit came in between.
    /// Recorded keys the user has edited are kept as they are (see
    /// `generate_keyboard_segments`).
    /// What the empty keyboard lane offers. Settled off the main thread for
    /// the clips and key settings as they stand, after a timeline rebuild
    /// that leaves the shown keyboard lane empty, and only when those have
    /// changed since the last check.
    pub(crate) fn ensure_key_lane_offer(&mut self, cx: &mut Context<Self>) {
        let Some(timeline) = self.project.timeline.as_ref() else {
            return;
        };
        if !self.tracks.keyboard || !timeline.keyboard_segments.is_empty() {
            return;
        }
        let settings = keyboard_settings(&self.project);
        let Ok(key) = serde_json::to_vec(&(
            keyboard_generation_settings_fingerprint(&settings),
            settings.show_typing,
            &timeline.segments,
        )) else {
            return;
        };
        if self.key_lane_probe.as_deref() == Some(&key[..]) {
            return;
        }
        self.key_lane_probe = Some(key.clone());
        let timeline = timeline.clone();
        let path = self.project_path.clone();
        cx.spawn(async move |this, cx| {
            let offer = cx
                .background_executor()
                .spawn(async move {
                    let meta = RecordingMeta::load_for_project(&path).ok()?;
                    let (segments, others_pressed) =
                        cap_project::generate_project_keyboard_segments_reporting(
                            &meta, &timeline, &settings,
                        )
                        .ok()?;
                    Some(key_lane_offer(!segments.is_empty(), others_pressed))
                })
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                // A newer change asked again meanwhile; its answer stands.
                if this.key_lane_probe.as_deref() != Some(&key[..]) {
                    return;
                }
                if this.key_lane_offer != offer {
                    this.key_lane_offer = offer;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A press on the empty keyboard lane.
    pub(crate) fn key_lane_pressed(
        &mut self,
        at: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.key_lane_offer {
            KeyLaneOffer::Recorded => self.generate_keyboard_segments_clicked(window, cx),
            KeyLaneOffer::Typing => self.change_shown_keys(
                "keyboard-typing",
                |settings| settings.show_typing = true,
                window,
                cx,
            ),
            KeyLaneOffer::AddByHand => {
                // Add Keystrokes opens where the track was pressed.
                self.seek_to_time(at, cx);
                self.view.preview_time = None;
                self.open_key_prompt(at, window, cx);
            }
        }
    }

    pub(crate) fn change_shown_keys(
        &mut self,
        reason: &'static str,
        change: impl FnOnce(&mut KeyboardSettings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = keyboard_settings(&self.project);
        if !previous.enabled {
            self.set_keyboard_setting(reason, window, cx, change);
            return;
        }
        self.set_keyboard_setting(reason, window, cx, change);
        // The setting's undo step, which its regenerated keys join when they
        // land straight after it (see `finish_keyboard_refresh`).
        self.keyboard_refresh_step = Some(self.history.step());
        self.generate_keyboard_segments(Some(previous), window, cx);
        // Generation that could not start leaves nothing to wait for.
        self.finish_keyboard_refresh(false);
    }

    fn wait_out_gesture_then_generate(
        &mut self,
        unedited_from: Option<KeyboardSettings>,
        requested_on: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.generating_keyboard = true;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                let Ok(paused) = this.update(cx, |this, _| this.history.is_paused()) else {
                    return;
                };
                if !paused {
                    break;
                }
            }
            this.update_in(cx, |this, window, cx| {
                this.generating_keyboard = false;
                // The gesture may have edited the timeline after the wait
                // began (trimming a key, say); that edit stands over the run
                // that was asked for before it.
                if project_timeline_fingerprint(&this.project).as_deref() != Some(&requested_on[..])
                {
                    // A setting changed during the wait runs again only with
                    // its check against edited keys, which keeps the trim.
                    if std::mem::take(&mut this.keyboard_refresh_pending)
                        && unedited_from.is_some()
                        && keyboard_settings(&this.project).enabled
                    {
                        this.generate_keyboard_segments(unedited_from, window, cx);
                        return;
                    }
                    this.keyboard_generation_message =
                        Some(tr::editor::tabs::keyboard::changed_during_generation().into());
                    this.finish_keyboard_refresh(false);
                    cx.notify();
                    window.refresh();
                    return;
                }
                this.generate_keyboard_segments(unedited_from, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Joins regenerated keys to the setting change that asked for them, as
    /// one undo step, when they were recorded right after it. Any other edit
    /// in between keeps them as separate steps, so it is never undone with
    /// them.
    fn finish_keyboard_refresh(&mut self, recorded: bool) {
        if self.generating_keyboard {
            return;
        }
        if recorded && let Some(step) = self.keyboard_refresh_step {
            self.history.fold_step_after(step);
        }
        self.keyboard_refresh_step = None;
    }

    /// Turning keys on for a recording that has none on its timeline yet
    /// generates them, rather than leaving an empty track behind a button.
    pub(crate) fn generate_keyboard_segments_if_empty(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_recorded = self.project.timeline.as_ref().is_some_and(|timeline| {
            timeline
                .keyboard_segments
                .iter()
                .any(|segment| !cap_project::is_manual_keyboard_segment(segment))
        });
        if !has_recorded {
            self.generate_keyboard_segments_clicked(window, cx);
        }
    }

    pub(crate) fn generate_keyboard_segments_clicked(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.generate_keyboard_segments(None, window, cx);
    }

    /// Generates the recording's keys. With `unedited_from`, the settings in
    /// force before a change, the recorded keys on the track are replaced
    /// only if they are still what those settings generated: keys the user
    /// trimmed, split or deleted are kept, and a note says how to apply the
    /// change to them.
    fn generate_keyboard_segments(
        &mut self,
        unedited_from: Option<KeyboardSettings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.generating_keyboard {
            // A setting changed again while keys generate: run once more when
            // this finishes, against the track as it stands then.
            if unedited_from.is_some() {
                self.keyboard_refresh_pending = true;
            }
            return;
        }
        let Some(timeline) = self.project.timeline.clone() else {
            self.keyboard_generation_message =
                Some(tr::editor::tabs::keyboard::timeline_unavailable().into());
            cx.notify();
            return;
        };
        let Ok(timeline_fingerprint) = serde_json::to_vec(&timeline) else {
            self.keyboard_generation_message =
                Some(tr::editor::tabs::keyboard::timeline_unreadable().into());
            cx.notify();
            return;
        };
        let settings = keyboard_settings(&self.project);
        let settings_fingerprint = keyboard_generation_settings_fingerprint(&settings);
        // Generation can turn keys on; if they are switched on or off while it
        // runs, that later choice stands and the result is dropped.
        let enabled_before = settings.enabled;
        let path = self.project_path.clone();
        self.generating_keyboard = true;
        self.keyboard_generation_message = None;
        cx.notify();
        window.refresh();

        let retry_from = unedited_from.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let meta = RecordingMeta::load_for_project(&path)
                        .map_err(tr::editor::tabs::keyboard::load_failed)?;
                    if let Some(previous) = unedited_from {
                        let before = cap_project::generate_project_keyboard_segments_reporting(
                            &meta, &timeline, &previous,
                        )?
                        .0;
                        if !recorded_keys_match(&timeline.keyboard_segments, &before) {
                            return Ok(None);
                        }
                    }
                    cap_project::generate_project_keyboard_segments_reporting(
                        &meta, &timeline, &settings,
                    )
                    .map(Some)
                })
                .await;

            this.update_in(cx, |this, window, cx| {
                this.generating_keyboard = false;
                // A queued change runs again only while keys are still on; if
                // they were switched off meanwhile, that choice stands and this
                // run's own guard below drops its result.
                if std::mem::take(&mut this.keyboard_refresh_pending)
                    && keyboard_settings(&this.project).enabled
                {
                    this.generate_keyboard_segments(retry_from, window, cx);
                    return;
                }
                // A drag in progress holds history; keys landing now would join
                // its undo step. Generate again once the gesture has ended, but
                // only if it left the timeline alone: a drag that edits it
                // (trimming a key, say) makes this result stale, and the guard
                // below drops it without touching that edit.
                let timeline_untouched = project_timeline_fingerprint(&this.project).as_deref()
                    == Some(&timeline_fingerprint[..]);
                if this.history.is_paused() && timeline_untouched {
                    this.wait_out_gesture_then_generate(
                        retry_from,
                        timeline_fingerprint,
                        window,
                        cx,
                    );
                    return;
                }
                let mut apply = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    let (segments, others_pressed) = match result {
                        Ok(Some(result)) => result,
                        Ok(None) => {
                            this.keyboard_generation_message =
                                Some(tr::editor::tabs::keyboard::kept_edits().into());
                            cx.notify();
                            window.refresh();
                            return;
                        }
                        Err(error) => {
                            tracing::error!("keyboard generation failed: {error}");
                            this.keyboard_generation_message = Some(error);
                            cx.notify();
                            window.refresh();
                            return;
                        }
                    };
                    let timeline_unchanged = this
                        .project
                        .timeline
                        .as_ref()
                        .and_then(|timeline| serde_json::to_vec(timeline).ok())
                        .is_some_and(|fingerprint| fingerprint == timeline_fingerprint);
                    let settings_unchanged =
                        keyboard_generation_settings_fingerprint(&keyboard_settings(&this.project))
                            == settings_fingerprint;
                    if keyboard_settings(&this.project).enabled != enabled_before {
                        cx.notify();
                        return;
                    }
                    if !timeline_unchanged || !settings_unchanged {
                        this.keyboard_generation_message =
                            Some(tr::editor::tabs::keyboard::changed_during_generation().into());
                        cx.notify();
                        window.refresh();
                        return;
                    }
                    let has_segments = !segments.is_empty();
                    let already_empty = this
                        .project
                        .timeline
                        .as_ref()
                        .is_none_or(|timeline| timeline.keyboard_segments.is_empty());
                    if !has_segments && already_empty {
                        this.keyboard_generation_message =
                            Some(empty_generation_message(others_pressed).into());
                        cx.notify();
                        window.refresh();
                        return;
                    }

                    if has_segments {
                        this.tracks.keyboard = true;
                    }
                    this.edit_project("keyboard-generate", window, cx, move |project| {
                        if has_segments {
                            let keyboard =
                                project.keyboard.get_or_insert_with(KeyboardData::default);
                            keyboard.settings.enabled = true;
                        }
                        let Some(timeline) = project.timeline.as_mut() else {
                            return false;
                        };
                        // Keys added by hand are not the recording's to replace.
                        let mut segments = segments;
                        segments.extend(
                            timeline
                                .keyboard_segments
                                .iter()
                                .filter(|segment| cap_project::is_manual_keyboard_segment(segment))
                                .cloned(),
                        );
                        segments.sort_by(|a, b| a.start.total_cmp(&b.start));
                        timeline.keyboard_segments = segments;
                        true
                    });
                    if has_segments {
                        this.keyboard_generation_message = None;
                    } else {
                        if this.selection.as_ref().is_some_and(|selection| {
                            selection.track == crate::editor_timeline::TrackKind::Keyboard
                        }) {
                            this.set_selection(None, cx);
                        }
                        this.keyboard_generation_message =
                            Some(empty_generation_message(others_pressed).into());
                        cx.notify();
                        window.refresh();
                    }
                };
                let before = this.history.step();
                apply(this, window, cx);
                let after = this.history.step();
                this.finish_keyboard_refresh(after > before);
            })
            .ok();
        })
        .detach();
    }

    /// `KeyboardTab` (`KeyboardTab.tsx:128-553`).
    /// The key style tiles, then, for keycaps, the theme tiles. Each tile
    /// shows a small key in the renderer's own colours.
    fn render_key_style_picker(
        &self,
        settings: &KeyboardSettings,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use cap_rendering::keycaps::{KeycapStyle, KeycapTheme};
        let theme = self.theme;
        let effective = self.effective_key_style(settings).to_string();
        let style = KeycapStyle::from_setting_for(
            &effective,
            self.summary().and_then(|summary| summary.platform.as_ref()),
        );
        let key_theme = KeycapTheme::from_setting(&settings.theme);
        let tile_for = |&(value, label, keys): &(&'static str, fn() -> &'static str, &[&str])| {
            let tile_style = KeycapStyle::from_setting(value);
            self.key_choice_tile(
                SharedString::from(format!("keyboard-style-{value}")),
                label(),
                effective == value,
                key_preview(tile_style, key_theme, keys),
                // The timeline's key labels follow the style, so it rebuilds.
                cx.listener(move |this, _, window, cx| {
                    this.set_keyboard_setting("keyboard-style", window, cx, move |settings| {
                        settings.style = value.to_string()
                    });
                }),
            )
        };
        let row = |values: &[&str]| {
            div().flex().flex_row().gap(px(8.)).children(
                values
                    .iter()
                    .filter_map(|value| KEY_STYLES.iter().find(|(v, ..)| v == value))
                    .map(&tile_for),
            )
        };
        let keys = KEY_STYLES
            .iter()
            .find(|(value, ..)| *value == effective)
            .map_or(&["⌘", "K"][..], |(_, _, keys)| keys);
        let themes = KEY_THEMES.iter().map(|(value, label)| {
            let value = *value;
            self.key_choice_tile(
                SharedString::from(format!("keyboard-theme-{value}")),
                label(),
                settings.theme == value,
                key_preview(style, KeycapTheme::from_setting(value), keys),
                cx.listener(move |this, _, window, cx| {
                    this.set_keyboard_setting_inner(
                        false,
                        "keyboard-theme",
                        window,
                        cx,
                        move |settings| settings.theme = value.to_string(),
                    );
                }),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                ui::Field::section(&theme, tr::editor::tabs::keyboard::key_style()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .children(KEY_STYLE_ROWS.iter().map(|values| row(values))),
                ),
            )
            .when(style != KeycapStyle::Classic, |this| {
                this.child(
                    ui::Field::section(&theme, tr::editor::tabs::keyboard::key_theme())
                        .child(div().flex().flex_row().gap(px(8.)).children(themes)),
                )
            })
    }

    fn key_choice_tile(
        &self,
        id: SharedString,
        label: &'static str,
        selected: bool,
        preview: impl IntoElement,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        let editor = self.theme.editor;
        div()
            .id(id)
            .flex_1()
            .min_w_0()
            .h(px(78.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .rounded(px(12.))
            .map(|this| {
                if selected {
                    this.bg(editor.choice_selected_fill())
                        .shadow(editor.choice_selected_shadow())
                } else {
                    this.bg(editor.choice_fill())
                        .shadow(editor.choice_ring())
                        .cursor_pointer()
                        .hover(move |style| style.bg(editor.choice_hover_fill()))
                }
            })
            .on_click(on_click)
            .child(preview)
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(Hsla::from(if selected {
                        editor.text_1
                    } else {
                        editor.text_2
                    }))
                    .child(label),
            )
    }

    pub(crate) fn render_keyboard_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        // A blank project has no recording to take key presses from until one
        // is imported; its keys come from the composer and the track.
        let blank = self
            .summary()
            .is_some_and(|summary| summary.blank && !summary.has_keyboard_capture);
        let settings = keyboard_settings(&self.project);
        let enabled = settings.enabled;
        let has_segments = self
            .project
            .timeline
            .as_ref()
            .is_some_and(|timeline| !timeline.keyboard_segments.is_empty());
        let font_label = font_option_label(&settings.font);
        let position_label = KEYBOARD_POSITIONS
            .iter()
            .find(|(value, _)| *value == settings.position)
            .map_or(tr::editor::tabs::position::bottom_center(), |(_, label)| {
                label()
            });
        let weight_label = TEXT_WEIGHTS
            .iter()
            .find(|(weight, _)| *weight == settings.font_weight)
            .map_or(tr::editor::tabs::weight::normal(), |(_, label)| label());

        let classic = self.effective_key_style(&settings) == "classic";

        // `class={cx("space-y-4", !enabled && "opacity-50 pointer-events-none")}`
        let body = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .when(!enabled, |this| this.opacity(0.5))
            .child(self.render_key_style_picker(&settings, cx))
            .child(self.render_key_sounds(cx))
            .child(
                ui::Field::section(&theme, tr::editor::tabs::keyboard::font_settings()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        // Keycaps are set in each keyboard's own face, so the
                        // family and weight only apply to the classic label.
                        .when(classic, |this| {
                            this.child(self.labelled_inline(
                                tr::editor::tabs::keyboard::font_family(),
                                self.menu_select(
                                    SidebarMenu::KeyboardFont,
                                    "keyboard-font",
                                    font_label,
                                    cx,
                                ),
                            ))
                        })
                        .child(
                            self.slider_field(
                                tr::editor::tabs::keyboard::size_label(),
                                SliderKey::Keyboard(KeyboardSlider::Size),
                                "int",
                                cx,
                            )
                            .into_any_element(),
                        )
                        .when(classic, |this| {
                            this.child(self.labelled(
                                tr::editor::tabs::keyboard::text_color(),
                                self.render_hex_field(
                                    crate::editor_panels::FieldKey::KeyboardColor,
                                    &settings.color,
                                    cx,
                                ),
                            ))
                        }),
                ),
            )
            // Keycaps take their colours from the theme; the label's own
            // background only applies to the classic look.
            .when(classic, |this| {
                this.child(
                    ui::Field::section(&theme, tr::editor::tabs::keyboard::background_settings())
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(12.))
                                .child(self.labelled(
                                    tr::editor::tabs::keyboard::background_color(),
                                    self.render_hex_field(
                                        crate::editor_panels::FieldKey::KeyboardBackground,
                                        &settings.background_color,
                                        cx,
                                    ),
                                ))
                                .child(
                                    self.slider_field(
                                        tr::editor::tabs::keyboard::background_opacity(),
                                        SliderKey::Keyboard(KeyboardSlider::BackgroundOpacity),
                                        "",
                                        cx,
                                    )
                                    .into_any_element(),
                                ),
                        ),
                )
            })
            .child(
                ui::Field::section(&theme, tr::editor::tabs::keyboard::position())
                    .value_text(position_label)
                    .child(self.render_key_position_picker(&settings.position, cx)),
            )
            .when(
                classic && settings.font != cap_rendering::keycaps::OVERLAY_TEXT_FONT,
                |this| {
                    this.child(
                        ui::Field::inline(&theme, tr::editor::tabs::keyboard::font_weight()).child(
                            self.menu_select(
                                SidebarMenu::KeyboardWeight,
                                "keyboard-weight",
                                weight_label,
                                cx,
                            ),
                        ),
                    )
                },
            )
            .child(
                ui::Field::section(&theme, tr::editor::tabs::keyboard::animation()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(self.labelled_readout(
                            tr::editor::tabs::keyboard::fade_duration(),
                            SliderKey::Keyboard(KeyboardSlider::FadeDuration),
                            format!("{:.0}ms", settings.fade_duration * 1000.),
                            cx,
                        ))
                        .child(self.labelled_readout(
                            tr::editor::tabs::keyboard::linger_duration(),
                            SliderKey::Keyboard(KeyboardSlider::LingerDuration),
                            format!("{:.1}s", settings.linger_duration),
                            cx,
                        ))
                        // Grouping only joins typed letters into words.
                        .when(settings.show_typing, |this| {
                            this.child(self.labelled_readout(
                                tr::editor::tabs::keyboard::grouping_threshold(),
                                SliderKey::Keyboard(KeyboardSlider::GroupingThreshold),
                                format!("{:.0}ms", settings.grouping_threshold_ms),
                                cx,
                            ))
                        }),
                ),
            )
            .child(
                ui::Field::section(&theme, tr::editor::tabs::keyboard::behavior()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .when(settings.show_typing, |this| {
                            this.child(
                                ui::Subfield::plain(
                                    &theme,
                                    tr::editor::tabs::keyboard::show_modifiers(),
                                )
                                .child(
                                    ui::Toggle::plain(
                                        &theme,
                                        "keyboard-modifiers",
                                        settings.show_modifiers,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            let next =
                                                !keyboard_settings(&this.project).show_modifiers;
                                            this.change_shown_keys(
                                                "keyboard-modifiers",
                                                move |settings| settings.show_modifiers = next,
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                ),
                            )
                        })
                        .child(
                            ui::Subfield::plain(
                                &theme,
                                tr::editor::tabs::keyboard::show_special_keys(),
                            )
                            .child(
                                ui::Toggle::plain(
                                    &theme,
                                    "keyboard-special",
                                    settings.show_special_keys,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        let next =
                                            !keyboard_settings(&this.project).show_special_keys;
                                        this.change_shown_keys(
                                            "keyboard-special",
                                            move |settings| settings.show_special_keys = next,
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            ),
                        )
                        .child(
                            ui::Subfield::plain(&theme, tr::editor::tabs::keyboard::uppercase())
                                .child(
                                    ui::Toggle::plain(
                                        &theme,
                                        "keyboard-uppercase",
                                        settings.uppercase,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            let next = !keyboard_settings(&this.project).uppercase;
                                            this.set_keyboard_setting(
                                                "keyboard-uppercase",
                                                window,
                                                cx,
                                                move |settings| settings.uppercase = next,
                                            );
                                        },
                                    )),
                                ),
                        ),
                ),
            )
            .when(!blank, |this| {
                this.child(
                    div().pt(px(8.)).child(
                        ui::Button::editor(
                            &theme,
                            "keyboard-generate",
                            ui::ButtonVariant::Primary,
                            ui::ButtonSize::Md,
                        )
                        .label(if self.generating_keyboard {
                            tr::editor::tabs::keyboard::generating()
                        } else if has_segments {
                            tr::editor::tabs::keyboard::regenerate()
                        } else {
                            tr::editor::tabs::keyboard::generate()
                        })
                        .full_width()
                        .disabled(self.generating_keyboard || self.project.timeline.is_none())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.generate_keyboard_segments_clicked(window, cx);
                        })),
                    ),
                )
            })
            .children(self.keyboard_generation_message.as_ref().map(|message| {
                div()
                    .text_size(px(12.))
                    .text_color(Hsla::from(theme.editor.text_3))
                    .child(message.clone())
                    .into_any_element()
            }))
            .children((!has_segments && !blank).then(|| {
                div()
                    .py(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .items_center()
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(Hsla::from(theme.gray_11))
                            .child(tr::editor::tabs::keyboard::empty_title()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(Hsla::from(theme.editor.text_3))
                            .child(tr::editor::tabs::keyboard::empty_description()),
                    )
                    .into_any_element()
            }));

        // The whole tab is one `Field` with the master toggle in its header and
        // a `Beta` badge (`KeyboardTab.tsx:128-135`).
        ui::Field::section(&theme, tr::editor::tabs::keyboard::title())
            .badge(tr::editor::tabs::keyboard::beta())
            .value(
                ui::Toggle::plain(&theme, "keyboard-enabled", enabled)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let next = !enabled;
                        this.tracks.keyboard = next;
                        this.edit_project("keyboard-enabled", window, cx, move |project| {
                            let keyboard =
                                project.keyboard.get_or_insert_with(KeyboardData::default);
                            keyboard.settings.enabled = next;
                            true
                        });
                        if next {
                            this.generate_keyboard_segments_if_empty(window, cx);
                        }
                        if !next
                            && this.selection.as_ref().is_some_and(|s| {
                                s.track == crate::editor_timeline::TrackKind::Keyboard
                            })
                        {
                            this.set_selection(None, cx);
                        }
                    }))
                    .into_any_element(),
            )
            // What the keys show: shortcuts only, or everything typed too.
            // Up front, so it is clear the typing can be shown.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        ui::SegmentedControl::editor(
                            &theme,
                            "keyboard-show",
                            vec![
                                ui::SegmentOption::new(
                                    tr::editor::tabs::keyboard::show_shortcuts(),
                                    !settings.show_typing,
                                ),
                                ui::SegmentOption::new(
                                    tr::editor::tabs::keyboard::show_all_keys(),
                                    settings.show_typing,
                                ),
                            ],
                        )
                        .stretch()
                        .on_select(cx.listener(
                            |this, index: &usize, window, cx| {
                                let next = *index == 1;
                                if keyboard_settings(&this.project).show_typing == next {
                                    return;
                                }
                                this.change_shown_keys(
                                    "keyboard-typing",
                                    move |settings| settings.show_typing = next,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(Hsla::from(theme.editor.text_2))
                            .child(if settings.show_typing {
                                tr::editor::tabs::keyboard::show_all_keys_hint()
                            } else {
                                tr::editor::tabs::keyboard::show_shortcuts_hint()
                            }),
                    ),
            )
            // Typing keys onto the video opens its own panel.
            .child({
                let editor = theme.editor;
                div()
                    .id("keyboard-type-keys")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .h(px(34.))
                    .rounded(px(10.))
                    .bg(editor.choice_fill())
                    .shadow(editor.choice_ring())
                    .text_size(px(13.))
                    .text_color(Hsla::from(editor.text_1))
                    .cursor_pointer()
                    .hover(move |this| this.bg(editor.choice_hover_fill()))
                    .child(tr::editor::tabs::keyboard::type_keys_button())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let at = this.playhead;
                        this.open_key_prompt(at, window, cx);
                    }))
            })
            .children(Self::keystroke_permission_callout(&theme))
            .child(body)
            .into_any_element()
    }

    /// Where the keys sit, picked on a little frame: nine spots, the chosen
    /// one holding a key, so the choice reads as the video will.
    fn render_key_position_picker(&self, current: &str, cx: &mut Context<Self>) -> AnyElement {
        // The frame, at the video's own shape, as wide as the panel.
        const FRAME_HEIGHT: f32 = 132.;
        let theme = self.theme;
        let editor = theme.editor;
        // An older project's "above captions" sits where bottom-center does,
        // and lights that spot; clicking it still writes bottom-center.
        let stored = current.to_string();
        let current = match current {
            "top" => "top-center",
            "bottom" | "above-captions" => "bottom-center",
            "middle-center" => "center",
            other => other,
        };
        let rows = KEYBOARD_POSITIONS.chunks(3).map(|row| {
            div()
                .flex()
                .flex_1()
                .flex_row()
                .children(row.iter().map(|&(value, label)| {
                    let selected = value == current;
                    let align = |this: gpui::Div| match value.rsplit('-').next() {
                        Some("left") => this.justify_start(),
                        Some("right") => this.justify_end(),
                        _ => this.justify_center(),
                    };
                    let vertical = |this: gpui::Div| match value.split('-').next() {
                        Some("top") => this.items_start(),
                        Some("bottom") => this.items_end(),
                        _ => this.items_center(),
                    };
                    vertical(align(
                        div()
                            .flex()
                            .flex_1()
                            .p(px(7.))
                            .cursor_pointer()
                            .group(value),
                    ))
                    .id(SharedString::from(format!("keyboard-position-{value}")))
                    .tooltip(move |_window, cx| ui::Tooltip::new(&theme, label()).view(cx))
                    .child(if selected {
                        // The chosen spot holds a key, as the frame will.
                        div()
                            .h(px(12.))
                            .w(px(22.))
                            .rounded(px(3.))
                            .bg(Hsla::from(editor.accent))
                            .shadow(vec![gpui::BoxShadow {
                                color: gpui::hsla(0., 0., 0., 0.35),
                                offset: gpui::point(px(0.), px(1.5)),
                                blur_radius: px(0.),
                                spread_radius: px(0.),
                                inset: false,
                            }])
                            .into_any_element()
                    } else {
                        div()
                            .size(px(5.))
                            .rounded_full()
                            .bg(Hsla::from(editor.text_3))
                            .opacity(0.45)
                            .group_hover(value, |style| style.opacity(1.))
                            .into_any_element()
                    })
                    .when(stored != value, |this| {
                        let value = value.to_string();
                        this.on_click(cx.listener(move |this, _, window, cx| {
                            let value = value.clone();
                            this.set_keyboard_setting(
                                "keyboard-position",
                                window,
                                cx,
                                move |settings| settings.position = value,
                            );
                        }))
                    })
                }))
        });
        div()
            .w_full()
            .h(px(FRAME_HEIGHT))
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .bg(Hsla::from(editor.ctl))
            .shadow(editor.trough_ring())
            .children(rows)
            .into_any_element()
    }

    /// How a typed sentence shows: a key per word (the default, and the most
    /// like watching someone type), a key per keystroke, or whole.
    fn render_typing_split(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let current = keyboard_settings(&self.project).typing_split;
        let splits: [(&'static str, Label); 3] = [
            ("words", tr::editor::tabs::keyboard::split_words),
            ("keys", tr::editor::tabs::keyboard::split_keys),
            ("sentence", tr::editor::tabs::keyboard::split_sentence),
        ];
        ui::Field::inline(&theme, tr::editor::tabs::keyboard::show_as())
            .value(
                ui::SegmentedControl::editor(
                    &theme,
                    "keyboard-typing-split",
                    splits
                        .iter()
                        .map(|(value, label)| ui::SegmentOption::new(label(), *value == current))
                        .collect(),
                )
                .on_select(cx.listener(move |this, index: &usize, window, cx| {
                    let Some((value, _)) = splits.get(*index) else {
                        return;
                    };
                    let value = value.to_string();
                    this.set_keyboard_setting_inner(
                        false,
                        "keyboard-typing-split",
                        window,
                        cx,
                        move |settings| settings.typing_split = value,
                    );
                }))
                .into_any_element(),
            )
            .into_any_element()
    }

    /// The Add Keystrokes panel, in place of the sidebar while it is open: paste a
    /// sentence, a script or a transcript, or a shortcut like cmd+shift+p,
    /// and Add turns it into key presses on the timeline, typed out from
    /// where the panel was opened.
    pub(crate) fn render_key_prompt(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let Some(input) = self
            .field(crate::editor_panels::FieldKey::KeyComposer)
            .cloned()
        else {
            return div().into_any_element();
        };
        let typed = cap_project::manual_key_text(&key_prompt_text(input.read(cx).text()));
        let has_text = !typed.trim().is_empty();
        let split = keyboard_settings(&self.project).typing_split;
        let runs = cap_project::manual_key_runs(&typed, &split);
        let seconds = runs.last().map_or(0.0, |run| run.offset + run.length);
        let add_input = input.clone();
        div()
            .id("key-prompt")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(16.))
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        ui::EditorButton::plain(&theme, "key-prompt-close")
                            .left_icon("icons/x.svg")
                            .icon_size(px(14.))
                            .label(tr::common::cancel())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_key_prompt_from_button(window, cx);
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(Hsla::from(theme.editor.text_1))
                            .child(tr::editor::tabs::keyboard::type_keys()),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(Hsla::from(theme.editor.text_3))
                    .child(tr::editor::tabs::keyboard::type_keys_hint()),
            )
            .child(
                ui::TextInput::plain(&theme, "key-prompt-text", &input)
                    .flex(true)
                    .padding_x(px(12.))
                    .padding_y(px(10.))
                    .text_size(px(14.))
                    .height(px(150.))
                    .bg(Hsla::from(theme.gray_2))
                    .border(Hsla::from(theme.editor.line)),
            )
            .child(self.render_typing_split(cx))
            .when(has_text, |this| {
                this.child(
                    div()
                        .text_size(px(12.))
                        .text_color(Hsla::from(theme.editor.text_3))
                        .child(tr::editor::tabs::keyboard::type_keys_summary(format!(
                            "{seconds:.1}"
                        ))),
                )
            })
            .child(
                ui::Button::editor(
                    &theme,
                    "key-prompt-add",
                    ui::ButtonVariant::Blue,
                    ui::ButtonSize::Md,
                )
                .label(tr::editor::tabs::keyboard::add_to_timeline())
                .full_width()
                .disabled(!has_text)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let text = key_prompt_text(add_input.read(cx).text());
                    let at = this.key_prompt.unwrap_or(this.playhead);
                    if this.add_typed_keys(&text, at, window, cx) {
                        add_input.update(cx, |input, cx| input.set_text("", cx));
                        this.close_key_prompt_from_button(window, cx);
                    }
                })),
            )
            .into_any_element()
    }

    /// Opens Add Keystrokes, to add key presses from `at` on.
    pub(crate) fn open_key_prompt(&mut self, at: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.set_selection(None, cx);
        self.audio_picker = None;
        // The panel draws in the sidebar, which only Style shows.
        if self.panel_tab() != crate::editor_side_panel::PanelTab::Style {
            self.set_panel_tab(crate::editor_side_panel::PanelTab::Style, window, cx);
        }
        self.key_prompt = Some(at);
        self.ensure_field(crate::editor_panels::FieldKey::KeyComposer, window, cx);
        if let Some(input) = self
            .field(crate::editor_panels::FieldKey::KeyComposer)
            .cloned()
        {
            input.update(cx, |input, cx| input.focus_and_select_all(window, cx));
        }
        cx.notify();
    }

    /// Closes Add Keystrokes. Focus left on its text box or buttons, which are no
    /// longer drawn, would keep Space and every other editor shortcut off, so
    /// it goes back to the editor.
    pub(crate) fn close_key_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.key_prompt = None;
        if self
            .field(crate::editor_panels::FieldKey::KeyComposer)
            .is_some_and(|input| input.read(cx).is_focused(window))
        {
            self.focus_root(window, cx);
        }
        cx.notify();
    }

    /// Cancel and Add take focus when clicked, then go with the panel.
    fn close_key_prompt_from_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_key_prompt(window, cx);
        self.focus_root(window, cx);
    }

    /// From macOS 27.3 keystrokes need Input Monitoring (before, the
    /// Accessibility grant onboarding asks for). Without it a recording has no
    /// key presses to show, so the tab says why and walks through the fix.
    fn keystroke_permission_callout(theme: &crate::theme::Theme) -> Option<AnyElement> {
        if !crate::permission_help::keystrokes_missing() {
            return None;
        }
        Some(
            div()
                .id("keyboard-permission")
                .mb(px(4.))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .rounded(px(10.))
                .border_1()
                .border_color(Hsla::from(theme.gray_5))
                .bg(Hsla::from(theme.gray_3))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(Hsla::from(theme.gray_12))
                        .child(tr::editor::tabs::keyboard::permission_title()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(Hsla::from(theme.gray_10))
                        .child(tr::editor::tabs::keyboard::permission_body()),
                )
                .child(
                    div().pt(px(6.)).child(
                        ui::Button::plain(
                            theme,
                            "keyboard-permission-help",
                            ui::ButtonVariant::Dark,
                            ui::ButtonSize::Sm,
                        )
                        .label(tr::editor::tabs::keyboard::permission_action())
                        .on_click(|_, _, cx| {
                            cx.defer(|cx| {
                                crate::permission_help::show(
                                    crate::permission_help::Need::Keystrokes,
                                    cx,
                                )
                            })
                        }),
                    ),
                )
                .into_any_element(),
        )
    }

    /// A slider with a `text-xs text-right` readout underneath -- the shape the
    /// keyboard and caption tabs use for every duration.
    fn labelled_readout(
        &self,
        label: &'static str,
        slider: SliderKey,
        readout: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.slider_field_readout(label, slider, readout, cx)
            .into_any_element()
    }

    // -- Captions ------------------------------------------------------------

    /// `CaptionsTab` (`CaptionsTab.tsx:765-1561`).
    pub(crate) fn render_captions_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let settings = caption_settings(&self.project);
        let has_captions = self
            .project
            .timeline
            .as_ref()
            .is_some_and(|timeline| !timeline.caption_segments.is_empty())
            || self
                .project
                .captions
                .as_ref()
                .is_some_and(|captions| !captions.segments.is_empty());
        let can_show_captions = has_captions && !settings.enabled;

        self.ensure_captions_init(cx);
        let snapshot = transcription::ui_snapshot(&self.project_path);
        let model = self.caption_model_for(&snapshot);
        let recommended = available_caption_models(self.sidebar.caption_language)
            .next()
            .is_some_and(|first| first.name == model.name);

        let language_label = CAPTION_LANGUAGES
            .iter()
            .find(|(code, _)| *code == self.sidebar.caption_language)
            .map_or(
                tr::editor::tabs::captions::language::auto(),
                |(_, label)| label(),
            );
        let font_label = font_option_label(&settings.font);
        let position_label = CAPTION_POSITIONS
            .iter()
            .find(|(value, _)| *value == settings.position)
            .map_or(tr::editor::tabs::position::bottom_center(), |(_, label)| {
                label()
            });
        let animation_label = CAPTION_ANIMATIONS
            .iter()
            .find(|(value, _)| *value == settings.animation)
            .map_or(
                tr::editor::tabs::captions::animation::bounce(),
                |(_, label)| label(),
            );
        let highlight_label = CAPTION_HIGHLIGHT_STYLES
            .iter()
            .find(|(value, _)| *value == settings.highlight_style)
            .map_or(
                tr::editor::tabs::captions::highlight::color(),
                |(_, label)| label(),
            );
        let weight_label = TEXT_WEIGHTS
            .iter()
            .find(|(weight, _)| *weight == settings.font_weight)
            .map_or(tr::editor::tabs::weight::bold(), |(_, label)| label());

        let model_downloaded = snapshot.downloaded.contains(model.name);
        let active_download = snapshot
            .download
            .as_ref()
            .filter(|download| download.state == transcription::DownloadState::Downloading);
        let is_downloading = active_download.is_some();
        let download_percent = active_download.map_or(0_u32, |download| {
            download.progress.clamp(0.0, 100.0).round() as u32
        });
        let downloading_label = active_download
            .and_then(|download| {
                CAPTION_MODELS
                    .iter()
                    .find(|entry| entry.name == download.model)
            })
            .map_or((model.label)(), |entry| (entry.label)());
        let download_message = active_download
            .map(|download| download.message.clone())
            .filter(|message| !message.is_empty());
        let download_failure = snapshot
            .download
            .as_ref()
            .filter(|download| {
                download.state == transcription::DownloadState::Failed
                    && download.model == model.name
            })
            .map(|download| download.message.clone());
        let deleting = snapshot.deleting.as_deref() == Some(model.name);
        let any_deleting = snapshot.deleting.is_some();
        let generating = snapshot.generating;
        // `hasAudio` (`CaptionsTab.tsx:600-605`).
        let has_audio = self
            .summary()
            .is_some_and(|summary| summary.has_microphone || summary.has_system_audio);
        let error_color = Hsla::from(gpui::rgb(0xef4444));

        // The `KSelect.Trigger` with label, description and size
        // (`CaptionsTab.tsx:824-860`); the info tooltip carries the engine
        // identity the source puts behind the ⓘ button.
        let model_trigger = div()
            .id("caption-model")
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(self.panel_bg())
            .border_1()
            .border_color(Hsla::from(theme.editor.line))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(Hsla::from(theme.gray_12))
                            .truncate()
                            .child(model.picker_label(recommended)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(Hsla::from(theme.gray_11))
                            .truncate()
                            .child((model.description)()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.))
                    .text_color(Hsla::from(theme.editor.text_3))
                    .child(crate::i18n::decimal(model.size)),
            )
            .child(
                svg()
                    .path("icons/chevron-down.svg")
                    .size(px(16.))
                    .flex_shrink_0()
                    .text_color(Hsla::from(theme.gray_11)),
            )
            .tooltip({
                let model_name = SharedString::new_static(model.model_name);
                move |_window, cx| ui::Tooltip::new(&theme, model_name.clone()).view(cx)
            });
        let model_trigger = ui::Menu::trigger(
            model_trigger,
            cx.listener(|this, bounds: &Bounds<Pixels>, window, cx| {
                this.open_sidebar_menu(SidebarMenu::CaptionModel, *bounds, window, cx);
            }),
        );

        // The download / generate column (`CaptionsTab.tsx:936-1032`).
        let action = if model_downloaded {
            let mut column = div().flex().flex_col().gap(px(8.));
            if has_audio {
                column = column.child(
                    ui::Button::editor(
                        &theme,
                        "caption-generate",
                        if can_show_captions {
                            ui::ButtonVariant::Gray
                        } else {
                            ui::ButtonVariant::Primary
                        },
                        ui::ButtonSize::Md,
                    )
                    .label(if generating {
                        tr::editor::tabs::captions::generating()
                    } else if has_captions {
                        tr::editor::tabs::captions::regenerate()
                    } else {
                        tr::editor::tabs::captions::generate()
                    })
                    .full_width()
                    .disabled(generating || any_deleting)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.generate_transcript(true, window, cx);
                    })),
                );
            }
            column = column.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(
                                svg()
                                    .path("icons/check.svg")
                                    .size(px(14.))
                                    .flex_shrink_0()
                                    .text_color(Hsla::from(theme.editor.text_3)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(Hsla::from(theme.editor.text_3))
                                    .truncate()
                                    .child(SharedString::from(
                                        tr::editor::tabs::captions::model_downloaded(
                                            (model.label)(),
                                        ),
                                    )),
                            ),
                    )
                    .child(
                        ui::Button::editor(
                            &theme,
                            "caption-delete",
                            ui::ButtonVariant::Gray,
                            ui::ButtonSize::Sm,
                        )
                        .icon("icons/trash.svg")
                        .label(if deleting {
                            tr::editor::tabs::captions::deleting()
                        } else {
                            tr::editor::tabs::captions::delete()
                        })
                        .disabled(generating || is_downloading || deleting)
                        .on_click(cx.listener(
                            move |this, _, _window, cx| {
                                this.delete_caption_model(model.name, cx);
                            },
                        )),
                    ),
            );
            if let Some(error) = snapshot.generation_error.clone() {
                column = column.child(
                    div()
                        .text_size(px(12.))
                        .text_color(error_color)
                        .child(error),
                );
            } else if snapshot.no_speech {
                column = column.child(
                    div()
                        .id("caption-no-speech")
                        .text_size(px(12.))
                        .text_color(Hsla::from(theme.editor.text_3))
                        .child(SharedString::from(tr::editor::transcript::no_speech())),
                );
            } else if snapshot.refining {
                column = column.child(
                    div()
                        .id("caption-refining")
                        .text_size(px(12.))
                        .text_color(Hsla::from(theme.editor.text_3))
                        .child(SharedString::from(
                            tr::editor::tabs::captions::refining_word_timings(),
                        )),
                );
            }
            column
        } else {
            let download_button = ui::Button::editor(
                &theme,
                "caption-download",
                if can_show_captions {
                    ui::ButtonVariant::Gray
                } else {
                    ui::ButtonVariant::Primary
                },
                ui::ButtonSize::Md,
            )
            .full_width()
            .disabled(is_downloading)
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.start_caption_model_download(model.name, cx);
            }));
            let download_button = if is_downloading {
                download_button.label(tr::editor::tabs::captions::downloading(
                    downloading_label,
                    download_percent,
                ))
            } else {
                download_button
                    .icon("icons/download.svg")
                    .label(tr::editor::tabs::captions::download((model.label)()))
            };

            let mut column = div().flex().flex_col().gap(px(8.));
            if model.name == "best" && snapshot.recommended_outdated {
                column = column.child(
                    div()
                        .id("caption-model-updated")
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(Hsla::from(theme.gray_12))
                                .child(tr::editor::tabs::captions::model_updated()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(Hsla::from(theme.gray_11))
                                .child(tr::editor::tabs::captions::model_updated_description()),
                        ),
                );
            }
            column = column.child(download_button);
            if is_downloading {
                column = column
                    .child(
                        div()
                            .w_full()
                            .h(px(6.))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(Hsla::from(theme.gray_3))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(Hsla::from(theme.blue_9))
                                    .w(relative(download_percent as f32 / 100.)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(Hsla::from(theme.editor.text_3))
                            .child(download_message.unwrap_or_else(|| {
                                tr::editor::tabs::captions::keep_open().to_string()
                            })),
                    );
            }
            if let Some(failure) = download_failure {
                column = column.child(
                    div()
                        .text_size(px(12.))
                        .text_color(error_color)
                        .child(failure),
                );
            }
            column
        };

        let transcription = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .children(can_show_captions.then(|| {
                ui::Button::editor(
                    &theme,
                    "caption-show-existing",
                    ui::ButtonVariant::Primary,
                    ui::ButtonSize::Md,
                )
                .label(tr::editor::tabs::captions::show_existing())
                .full_width()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_track(TrackKind::Caption, true, window, cx);
                }))
            }))
            // The model's name, what it is for and its size, across the
            // panel rather than cut short beside its label.
            .child(
                ui::Field::stacked(&theme, tr::editor::tabs::captions::model_label())
                    .child(model_trigger),
            )
            .children((!transcription::supports_parakeet()).then(|| {
                div()
                    .text_size(px(12.))
                    .text_color(Hsla::from(theme.editor.text_3))
                    .child(tr::editor::tabs::captions::intel_unavailable())
            }))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(Hsla::from(theme.editor.text_3))
                    .child(tr::editor::tabs::captions::download_note()),
            )
            .child(
                ui::Subfield::plain(&theme, tr::editor::tabs::captions::language_label()).child(
                    div().w(px(200.)).child(self.menu_select(
                        SidebarMenu::CaptionLanguage,
                        "caption-language",
                        language_label,
                        cx,
                    )),
                ),
            )
            .child(div().pt(px(8.)).child(action));

        let style = div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .when(!has_captions, |this| this.opacity(0.5))
            .child(
                ui::Field::section(&theme, tr::editor::tabs::captions::style()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(self.render_style_presets_bar(
                            crate::style_presets::PresetKind::Captions,
                            &[0],
                            cx,
                        ))
                        .child(self.render_caption_presets(&settings, cx)),
                ),
            )
            .child(
                ui::Field::section(&theme, tr::editor::tabs::captions::font_settings()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(self.labelled_inline(
                            tr::editor::tabs::captions::font_family(),
                            self.menu_select(
                                SidebarMenu::CaptionFont,
                                "caption-font",
                                font_label,
                                cx,
                            ),
                        ))
                        .child(
                            self.slider_field(
                                tr::editor::tabs::captions::size_label(),
                                SliderKey::Caption(CaptionSlider::Size),
                                "",
                                cx,
                            )
                            .into_any_element(),
                        )
                        .child(
                            ui::Subfield::plain(&theme, tr::editor::tabs::captions::uppercase())
                                .child(
                                    ui::Toggle::plain(
                                        &theme,
                                        "caption-uppercase",
                                        settings.uppercase,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            let next = !caption_settings(&this.project).uppercase;
                                            this.set_caption_setting(
                                                "caption-uppercase",
                                                window,
                                                cx,
                                                move |settings| settings.uppercase = next,
                                            );
                                        },
                                    )),
                                ),
                        )
                        .children(
                            (settings.filler_language.as_deref() == Some("en")).then(|| {
                                ui::Subfield::plain(
                                    &theme,
                                    tr::editor::tabs::captions::show_filler_words(),
                                )
                                .child(
                                    ui::Toggle::plain(
                                        &theme,
                                        "caption-filler-words",
                                        settings.show_filler_words,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            let next =
                                                !caption_settings(&this.project).show_filler_words;
                                            this.set_caption_setting(
                                                "caption-filler-words",
                                                window,
                                                cx,
                                                move |settings| settings.show_filler_words = next,
                                            );
                                        },
                                    )),
                                )
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(
                                    ui::Subfield::plain(
                                        &theme,
                                        tr::editor::tabs::captions::active_word_highlight(),
                                    )
                                    .child(
                                        ui::Toggle::plain(
                                            &theme,
                                            "caption-active-word",
                                            settings.active_word_highlight,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                let next = !caption_settings(&this.project)
                                                    .active_word_highlight;
                                                this.set_caption_setting(
                                                    "caption-active-word",
                                                    window,
                                                    cx,
                                                    move |settings| {
                                                        settings.active_word_highlight = next
                                                    },
                                                );
                                            }),
                                        ),
                                    ),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(Hsla::from(theme.editor.text_3))
                                        .child(tr::editor::tabs::captions::highlight_note()),
                                ),
                        )
                        .children(settings.active_word_highlight.then(|| {
                            self.labelled_inline(
                                tr::editor::tabs::captions::highlight_style(),
                                self.menu_select(
                                    SidebarMenu::CaptionHighlightStyle,
                                    "caption-highlight-style",
                                    highlight_label,
                                    cx,
                                ),
                            )
                        }))
                        .child(self.labelled(
                            tr::editor::tabs::captions::text_color(),
                            self.render_hex_field(
                                crate::editor_panels::FieldKey::CaptionColor,
                                &settings.color,
                                cx,
                            ),
                        )),
                ),
            )
            .child(
                ui::Field::section(&theme, tr::editor::tabs::captions::background_settings())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(self.labelled(
                                tr::editor::tabs::captions::background_color(),
                                self.render_hex_field(
                                    crate::editor_panels::FieldKey::CaptionBackground,
                                    &settings.background_color,
                                    cx,
                                ),
                            ))
                            .child(
                                self.slider_field(
                                    tr::editor::tabs::captions::background_opacity(),
                                    SliderKey::Caption(CaptionSlider::BackgroundOpacity),
                                    "",
                                    cx,
                                )
                                .into_any_element(),
                            ),
                    ),
            )
            .child(
                ui::Field::inline(&theme, tr::editor::tabs::captions::position()).child(
                    self.menu_select(
                        SidebarMenu::CaptionPosition,
                        "caption-position",
                        position_label,
                        cx,
                    ),
                ),
            )
            .children((settings.position == "manual").then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(self.caption_position_row(
                        tr::editor::tabs::captions::horizontal_position(),
                        CaptionSlider::ManualX,
                        crate::editor_panels::FieldKey::CaptionManualX,
                        cx,
                    ))
                    .child(self.caption_position_row(
                        tr::editor::tabs::captions::vertical_position(),
                        CaptionSlider::ManualY,
                        crate::editor_panels::FieldKey::CaptionManualY,
                        cx,
                    ))
                    .child(
                        div().flex().flex_row().justify_end().child(
                            ui::Button::editor(
                                &theme,
                                "caption-reset-position",
                                ui::ButtonVariant::Gray,
                                ui::ButtonSize::Sm,
                            )
                            .label(tr::editor::tabs::captions::reset_position())
                            .disabled(caption_at_default_center(&settings))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.set_caption_placement(
                                        window,
                                        cx,
                                        reset_caption_manual_center,
                                    );
                                },
                            )),
                        ),
                    )
            }))
            .child(
                ui::Field::section(&theme, tr::editor::tabs::captions::animation_section()).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(self.labelled_inline(
                            tr::editor::tabs::captions::animation_style(),
                            self.menu_select(
                                SidebarMenu::CaptionAnimation,
                                "caption-animation",
                                animation_label,
                                cx,
                            ),
                        ))
                        .child(self.labelled(
                            tr::editor::tabs::captions::highlight_color(),
                            self.render_hex_field(
                                crate::editor_panels::FieldKey::CaptionHighlight,
                                &settings.highlight_color,
                                cx,
                            ),
                        ))
                        .child(self.labelled_readout(
                            tr::editor::tabs::captions::fade_duration(),
                            SliderKey::Caption(CaptionSlider::FadeDuration),
                            format!("{:.0}ms", settings.fade_duration * 1000.),
                            cx,
                        )),
                ),
            )
            // Inter ships at one weight, so it has no weight to pick.
            .when(
                settings.font != cap_rendering::keycaps::OVERLAY_TEXT_FONT,
                |this| {
                    this.child(
                        ui::Field::inline(&theme, tr::editor::tabs::captions::font_weight()).child(
                            self.menu_select(
                                SidebarMenu::CaptionWeight,
                                "caption-weight",
                                weight_label,
                                cx,
                            ),
                        ),
                    )
                },
            );

        // An extra flex ancestor here repeats intrinsic layout while scrolling.
        ui::Field::section(&theme, tr::editor::tabs::captions::title())
            .badge(tr::editor::tabs::captions::beta())
            .child(transcription)
            .child(style.mt(px(8.)).relative().child({
                // Where the block lands, for the Caption Style jump.
                let top = self.sidebar.caption_style_top.clone();
                gpui::canvas(
                    move |bounds, _, _| top.set(Some(bounds.origin.y)),
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size(px(1.))
            }))
            .into_any_element()
    }

    fn caption_position_row(
        &self,
        name: impl Into<SharedString>,
        slider: CaptionSlider,
        field: crate::editor_panels::FieldKey,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        ui::Field::inline(&self.theme, name)
            .child(self.slider_flex(SliderKey::Caption(slider), "%", cx))
            .value(self.render_number_field(field, "%", 56.))
            .into_any_element()
    }

    /// The five style presets (`CaptionsTab.tsx:1041-1075`), each previewing
    /// "Make it pop" in its own style with the third word emphasised.
    fn render_caption_presets(
        &self,
        settings: &CaptionSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let active = settings.preset.clone();

        let editor = theme.editor;
        let tile = |index: usize, preset: &CaptionPreset, cx: &mut Context<Self>| {
            let selected = active == preset.id;
            // Painted like the cursor, key and sound tiles.
            div()
                .id(SharedString::from(format!("caption-preset-{}", preset.id)))
                // Two across the column, however wide it is.
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .p(px(6.))
                .pb(px(9.))
                .rounded(px(12.))
                .map(|this| {
                    if selected {
                        this.bg(editor.choice_selected_fill())
                            .shadow(editor.choice_selected_shadow())
                    } else {
                        this.bg(editor.choice_fill())
                            .shadow(editor.choice_ring())
                            .cursor_pointer()
                            .hover(move |style| style.bg(editor.choice_hover_fill()))
                    }
                })
                .child(self.caption_preset_preview(preset))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(Hsla::from(if selected {
                            editor.text_1
                        } else {
                            editor.text_2
                        }))
                        .child((preset.label)()),
                )
                .tooltip({
                    let description = SharedString::from((preset.description)());
                    move |_window, cx| ui::Tooltip::new(&theme, description.clone()).view(cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.apply_caption_preset(index, window, cx);
                }))
                .into_any_element()
        };
        let presets: Vec<(usize, &CaptionPreset)> = CAPTION_PRESETS.iter().enumerate().collect();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(presets.chunks(2).map(|row| {
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .children(row.iter().map(|(index, preset)| tile(*index, preset, cx)))
                    // A lone last tile keeps its half of the row.
                    .when(row.len() == 1, |this| this.child(div().flex_1()))
            }))
            .into_any_element()
    }

    /// `CaptionPresetPreview` (`CaptionsTab.tsx:182-238`).
    fn caption_preset_preview(&self, preset: &CaptionPreset) -> AnyElement {
        let words = ["Make", "it", "pop"];
        let color = crate::editor_sidebar::hex_to_rgb(preset.color)
            .map(|rgba| gpui::rgba(u32::from_be_bytes(rgba)))
            .unwrap_or_else(|| gpui::rgba(0xffffffff));
        let highlight = crate::editor_sidebar::hex_to_rgb(preset.highlight_color)
            .map(|rgba| gpui::rgba(u32::from_be_bytes(rgba)))
            .unwrap_or_else(|| gpui::rgba(0xffffffff));
        let background = crate::editor_sidebar::hex_to_rgb(preset.background_color)
            .map(|rgba| {
                let mut colour = Hsla::from(gpui::rgba(u32::from_be_bytes(rgba)));
                colour.a = preset.background_opacity as f32 / 100.;
                colour
            })
            .unwrap_or_else(gpui::transparent_black);

        div()
            .h(px(48.))
            .w_full()
            .rounded(px(6.))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            // `background: linear-gradient(135deg, #4b4f57, #232427)`
            .bg(gpui::linear_gradient(
                135.,
                gpui::linear_color_stop(gpui::rgb(0x4b4f57), 0.),
                gpui::linear_color_stop(gpui::rgb(0x232427), 1.),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(4.))
                    .px(px(8.))
                    .py(px(4.))
                    .bg(background)
                    // The Soft card's shadow and light rim.
                    .when(preset.id == "soft", |this| {
                        this.rounded(px(5.))
                            .border_1()
                            .border_color(gpui::hsla(0., 0., 1., 0.14))
                            .shadow(vec![gpui::BoxShadow {
                                color: gpui::hsla(0., 0., 0., 0.45),
                                offset: gpui::point(px(0.), px(2.)),
                                blur_radius: px(6.),
                                spread_radius: px(0.),
                                inset: false,
                            }])
                    })
                    .children(words.into_iter().enumerate().map(|(index, word)| {
                        let emphasised = preset.active_word_highlight && index == 2;
                        let pill = emphasised && preset.highlight_style == "pill";
                        let coloured = emphasised && preset.highlight_style == "color";
                        let text = if preset.uppercase {
                            word.to_uppercase()
                        } else {
                            word.to_string()
                        };
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight(preset.font_weight as f32))
                            .text_color(if coloured {
                                Hsla::from(highlight)
                            } else {
                                Hsla::from(color)
                            })
                            .when(pill, |this| {
                                this.bg(Hsla::from(highlight)).rounded(px(4.)).px(px(4.))
                            })
                            .child(text)
                    })),
            )
            .into_any_element()
    }

    fn apply_caption_preset(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preset) = CAPTION_PRESETS.get(index) else {
            return;
        };
        self.edit_project("caption-preset", window, cx, move |project| {
            // Unlike the keyboard tab, the source's caption setters bail when
            // there is no captions block. `applyCaptionPreset` goes through the
            // same setter, so it does too.
            let Some(captions) = project.captions.as_mut() else {
                return false;
            };
            apply_caption_preset_settings(&mut captions.settings, preset);
            true
        });
    }

    // -- Transcription glue ---------------------------------------------------

    pub(crate) fn caption_model_for(
        &self,
        snapshot: &transcription::CaptionsUiSnapshot,
    ) -> &'static CaptionModel {
        resolve_caption_model(
            self.sidebar.caption_model,
            available_caption_models(self.sidebar.caption_language),
            &snapshot.downloaded,
        )
    }

    pub(crate) fn select_caption_model(&mut self, model: &'static str, cx: &mut Context<Self>) {
        self.sidebar.caption_model = Some(model);
        if !store::set_store_setting(
            transcription::GPUI_STORE_SECTION,
            transcription::SELECTED_MODEL_KEY,
            Value::String(model.to_string()),
        ) {
            tracing::warn!("the store refused the transcription model write");
        }
        self.repaint_caption_download(cx);
        cx.notify();
    }

    fn selected_caption_model(&self) -> &'static CaptionModel {
        self.caption_model_for(&transcription::ui_snapshot(&self.project_path))
    }

    /// The Captions tab's `onMount` (`CaptionsTab.tsx:557-615`): scan the
    /// model folder, restore the persisted model/language selection, and --
    /// when a download started by an earlier editor window is still streaming
    /// -- reattach the progress poller. Deferred out of render because it
    /// mutates the sidebar state, and keyed by entity so it runs once per
    /// window.
    pub(crate) fn ensure_captions_init(&self, cx: &mut Context<Self>) {
        static INITIALISED: LazyLock<Mutex<HashSet<EntityId>>> =
            LazyLock::new(|| Mutex::new(HashSet::new()));
        if !INITIALISED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(cx.entity().entity_id())
        {
            return;
        }

        let entity = cx.entity();
        cx.defer(move |cx: &mut gpui::App| {
            entity.update(cx, |this, cx| {
                transcription::refresh_downloaded_models();

                let section = store::store_section(transcription::GPUI_STORE_SECTION);
                if let Some(saved) = section
                    .get(transcription::SELECTED_MODEL_KEY)
                    .and_then(Value::as_str)
                    && let Some(saved_model) =
                        CAPTION_MODELS.iter().find(|model| model.name == saved)
                {
                    this.sidebar.caption_model = Some(saved_model.name);
                }
                if let Some(saved) = section
                    .get(transcription::SELECTED_LANGUAGE_KEY)
                    .and_then(Value::as_str)
                    && let Some((code, _)) =
                        CAPTION_LANGUAGES.iter().find(|(code, _)| *code == saved)
                {
                    this.sidebar.caption_language = code;
                }

                if transcription::download_active() {
                    this.spawn_caption_download_poll(cx);
                }
                cx.notify();
            });
        });
    }

    /// Repaints the tab while a download streams -- the stand-in for Tauri's
    /// `DownloadProgress` events plus the 1s status poll
    /// (`CaptionsTab.tsx:550-555`); the hub already carries the numbers.
    fn spawn_caption_download_poll(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let active = transcription::download_active();
                if this
                    .update(cx, |this, cx| this.repaint_caption_download(cx))
                    .is_err()
                {
                    break;
                }
                if !active {
                    break;
                }
            }
        })
        .detach();
    }

    /// One tick of [`Self::spawn_caption_download_poll`]. Only the captions
    /// tab reads the download, so only the sidebar is rebuilt.
    pub(crate) fn repaint_caption_download(&mut self, cx: &mut Context<Self>) {
        self.invalidate_sidebar(cx);
        if self.transcript.open {
            self.invalidate_transcript(cx);
        }
    }

    /// `downloadModel` (`CaptionsTab.tsx:643-690`). The download runs on the
    /// tokio runtime and survives this window; the poll task repaints.
    pub(crate) fn start_caption_model_download(
        &mut self,
        model: &'static str,
        cx: &mut Context<Self>,
    ) {
        if !transcription::begin_download(model) {
            return;
        }
        gpui_tokio::Tokio::spawn(cx, transcription::run_model_download(model.to_string())).detach();
        self.spawn_caption_download_poll(cx);
        cx.notify();
    }

    /// `deleteModel` (`CaptionsTab.tsx:692-713`).
    fn delete_caption_model(&mut self, model: &'static str, cx: &mut Context<Self>) {
        if !transcription::begin_delete(model) {
            return;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .spawn(async move { transcription::run_model_delete(model) })
                .await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// `generateCaptions` (`CaptionsTab.tsx:715-757`): transcribe on the
    /// tokio blocking pool, then apply the result through one `edit_project`
    /// write so a regenerate is a single undo entry. The transcript panel
    /// passes `show_captions: false`: transcribing to edit by text must not
    /// switch subtitles on.
    pub(crate) fn generate_transcript(
        &mut self,
        show_captions: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(summary) = self.summary() else {
            return;
        };
        let recording_durations = summary.clip_display_durations.clone();
        let recording_duration = summary.recording_duration;
        let timeline = self.project.timeline.clone();
        let transcribed_ranges =
            transcription_source_ranges(timeline.as_ref(), &recording_durations);
        let project_path = self.project_path.clone();
        let model = self.selected_caption_model().name;
        let language = self.sidebar.caption_language;

        if !transcription::begin_generation(&project_path) {
            return;
        }
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let task_path = project_path.clone();
            let task_durations = recording_durations.clone();
            let task = gpui_tokio::Tokio::spawn(cx, async move {
                tokio::task::spawn_blocking(move || {
                    transcription::transcribe_blocking(
                        &task_path,
                        model,
                        language,
                        timeline.as_ref(),
                        &task_durations,
                    )
                })
                .await
                .map_err(|error| format!("Transcription task panicked: {error}"))?
            });
            let result = match task.await {
                Ok(result) => result,
                Err(error) => Err(format!("Transcription task failed: {error}")),
            };

            let result = match result {
                Ok(transcript) => this
                    .update_in(cx, |this, window, cx| {
                        let current_ranges = transcription_source_ranges(
                            this.project.timeline.as_ref(),
                            &recording_durations,
                        );
                        if !transcription_ranges_cover(&transcribed_ranges, &current_ranges) {
                            return Err(
                                "The timeline changed during generation. Generate captions again."
                                    .to_string(),
                            );
                        }
                        this.apply_generated_captions(
                            transcript,
                            &recording_durations,
                            recording_duration,
                            show_captions,
                            window,
                            cx,
                        );
                        Ok(())
                    })
                    .unwrap_or(Ok(())),
                Err(error) => Err(error),
            };

            match result {
                Ok(()) => {
                    transcription::finish_generation(&project_path, None);
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.refine_caption_timings(window, cx);
                    });
                }
                Err(error) if error == transcription::NO_SPEECH => {
                    tracing::info!("caption generation heard no speech");
                    transcription::finish_generation_without_speech(&project_path);
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
                Err(error) => {
                    tracing::error!("caption generation failed: {error}");
                    transcription::finish_generation(
                        &project_path,
                        Some(tr::editor::tabs::captions::generate_failed(
                            transcription::caption_generation_error_message(&error),
                        )),
                    );
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
            }
        })
        .detach();
    }

    /// Runs a pending word-timing refinement for this project in the
    /// background, then swaps the refined times in. Started after a
    /// transcript is shown and again whenever the project opens, so an
    /// interrupted refinement resumes; a finished one leaves no request.
    pub(crate) fn refine_caption_timings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.project_ready() {
            return;
        }
        let project_path = self.project_path.clone();
        let Some(request) = transcription::refinement_request(&project_path) else {
            return;
        };
        let Some(input) = self
            .project
            .captions
            .as_ref()
            .filter(|captions| captions.source_timed && !captions.segments.is_empty())
            .map(|captions| captions.segments.clone())
        else {
            transcription::clear_refinement_request(&project_path);
            return;
        };
        let recording_durations = self.clip_display_durations.clone();
        let Some(stop) = transcription::begin_refinement(&project_path) else {
            return;
        };
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let task_path = project_path.clone();
            let task_request = request.clone();
            let task_stop = stop.clone();
            let task = gpui_tokio::Tokio::spawn(cx, async move {
                let runtime = tokio::runtime::Handle::current();
                tokio::task::spawn_blocking(move || {
                    std::thread::Builder::new()
                        .name("caption-refinement".to_string())
                        .spawn(move || {
                            transcription::lower_thread_priority();
                            transcription::refine_blocking(
                                &task_path,
                                &task_request,
                                &input,
                                &recording_durations,
                                Some(runtime),
                                &task_stop,
                            )
                        })
                        .map_err(|error| format!("Failed to start caption refinement: {error}"))?
                        .join()
                        .map_err(|_| "Caption refinement panicked".to_string())?
                })
                .await
                .map_err(|error| format!("Caption refinement task failed: {error}"))?
            });
            let result = match task.await {
                Ok(result) => result,
                Err(error) => Err(format!("Caption refinement failed: {error}")),
            };
            let stopped = stop.load(std::sync::atomic::Ordering::Relaxed);
            match result {
                Ok(Some(refined)) if !stopped => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if transcription::refinement_request(&project_path).as_ref()
                            == Some(&request)
                        {
                            this.land_caption_refinement(&refined, window, cx);
                            match this.flush_pending_saves(cx) {
                                Ok(()) => transcription::clear_refinement_request(&project_path),
                                Err(error) => tracing::warn!(
                                    "Keeping the caption refinement request until the project saves: {error}"
                                ),
                            }
                        }
                    });
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!("{error}");
                    if !stopped
                        && transcription::refinement_request(&project_path).as_ref()
                            == Some(&request)
                    {
                        transcription::clear_refinement_request(&project_path);
                    }
                }
            }
            transcription::finish_refinement(&project_path, &stop);
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// The success half of `generateCaptions` (`CaptionsTab.tsx:730-744`):
    /// `applyCaptionResultToProject` inside the project-write fan-out, then
    /// the caption track lane switched on.
    fn apply_generated_captions(
        &mut self,
        transcript: transcription::Transcript,
        recording_durations: &[f64],
        recording_duration: f64,
        show_captions: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let recording_durations = recording_durations.to_vec();
        let transcription::Transcript {
            segments,
            refinement,
        } = transcript;
        if let Err(error) = transcription::save_refinement_request(&self.project_path, &refinement)
        {
            tracing::warn!("{error}");
        }
        let language = refinement.language;
        let was_shown = self
            .project
            .captions
            .as_ref()
            .is_some_and(|captions| captions.settings.enabled);
        self.edit_project("caption-generate", window, cx, move |project| {
            let shown = project
                .captions
                .as_ref()
                .is_some_and(|captions| captions.settings.enabled);
            crate::style_presets::seed_default_captions(project);
            transcription::apply_caption_result(
                project,
                segments,
                &language,
                &recording_durations,
                recording_duration,
            );
            if !show_captions && let Some(captions) = project.captions.as_mut() {
                captions.settings.enabled = shown;
            }
            true
        });
        if show_captions {
            // `setEditorState("timeline", "tracks", "caption", true)`.
            self.tracks.caption = true;
        } else if !was_shown {
            self.transcript.offer_captions = true;
            self.invalidate_transcript(cx);
        }
        cx.notify();
    }

    // -- Sync offsets --------------------------------------------------------

    /// `SyncOffsetsConfig` (`:6081-6178`): per **recording** clip, not per
    /// timeline segment, which is why it lives with the audio settings rather
    /// than in a segment panel.
    fn render_sync_offsets(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let summary = self.summary()?;
        if !(summary.has_system_audio || summary.has_microphone || summary.has_camera) {
            return None;
        }
        let clips = summary.recording_clips.max(1);

        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(Hsla::from(theme.editor.text_2))
                                .child(tr::editor::tabs::sync::title()),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(Hsla::from(theme.editor.text_3))
                                .child(tr::editor::tabs::sync::description()),
                        ),
                )
                .children((0..clips).map(|clip| {
                    let auto = self
                        .project
                        .clips
                        .iter()
                        .find(|item| item.index as usize == clip)
                        .is_some_and(|item| item.offsets_auto_calculated);
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .children((clips > 1).then(|| {
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(Hsla::from(theme.editor.text_2))
                                .child(SharedString::from(tr::editor::tabs::sync::clip(clip + 1)))
                                .into_any_element()
                        }))
                        .children(auto.then(|| {
                            div()
                                .text_size(px(12.))
                                .text_color(Hsla::from(theme.editor.text_3))
                                .child(tr::editor::tabs::sync::auto_description())
                                .into_any_element()
                        }))
                        .children(summary.has_system_audio.then(|| {
                            self.render_offset_field(
                                clip,
                                OffsetKind::SystemAudio,
                                tr::editor::tabs::sync::system_audio(),
                                auto,
                                cx,
                            )
                        }))
                        .children(summary.has_microphone.then(|| {
                            self.render_offset_field(
                                clip,
                                OffsetKind::Mic,
                                tr::editor::tabs::sync::microphone(),
                                auto,
                                cx,
                            )
                        }))
                        .children(summary.has_camera.then(|| {
                            self.render_offset_field(
                                clip,
                                OffsetKind::Camera,
                                tr::editor::tabs::sync::camera(),
                                auto,
                                cx,
                            )
                        }))
                        .into_any_element()
                }))
                .into_any_element(),
        )
    }
}

/// Which of `ClipOffsets`' three a `SourceOffsetField` edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OffsetKind {
    SystemAudio,
    Mic,
    Camera,
}

impl OffsetKind {
    pub fn read(self, offsets: &cap_project::ClipOffsets) -> f32 {
        match self {
            Self::SystemAudio => offsets.system_audio,
            Self::Mic => offsets.mic,
            Self::Camera => offsets.camera,
        }
    }

    pub fn write(self, offsets: &mut cap_project::ClipOffsets, value: f32) {
        match self {
            Self::SystemAudio => offsets.system_audio = value,
            Self::Mic => offsets.mic = value,
            Self::Camera => offsets.camera = value,
        }
    }
}

/// The default caption block a project without one would need. Kept next to the
/// setters so the two stories -- "captions bail, keyboard creates" -- sit
/// together, and used by the test below that pins the asymmetry.
#[cfg(test)]
fn default_captions() -> CaptionsData {
    CaptionsData::default()
}

impl EditorWindow {
    /// `SourceOffsetField` (`ConfigSidebar.tsx:6179-6243`): a `NumberField`
    /// reading milliseconds, an `ms` label, and four nudge buttons.
    fn render_offset_field(
        &self,
        clip: usize,
        kind: OffsetKind,
        name: &'static str,
        auto: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let key = crate::editor_panels::FieldKey::SyncOffset(clip, kind);
        let current = self
            .project
            .clips
            .iter()
            .find(|item| item.index as usize == clip)
            .map_or(0., |item| f64::from(kind.read(&item.offsets)));

        let mut field = ui::Field::section(&theme, name);
        if auto {
            field = field.badge(tr::editor::tabs::sync::auto_synced());
        }

        field
            .child(
                // `flex flex-row justify-between items-center -mt-2 w-full`
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .mt(px(-8.))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_end()
                            .gap(px(4.))
                            .child(self.render_number_field(key, "ms", 80.)),
                    )
                    .child(div().flex().flex_row().gap(px(4.)).children(
                        [-100_i32, -10, 10, 100].map(|delta| {
                            div()
                                .id(SharedString::from(format!(
                                    "offset-{clip}-{kind:?}-{delta}"
                                )))
                                .px(px(4.))
                                .py(px(2.))
                                .rounded(px(2.))
                                .border_1()
                                .border_color(Hsla::from(theme.editor.line))
                                .bg(Hsla::from(theme.gray_1))
                                .text_size(px(12.))
                                .text_color(Hsla::from(theme.gray_11))
                                .child(SharedString::from(format!(
                                    "{}{}ms",
                                    if delta > 0 { "+" } else { "-" },
                                    delta.abs()
                                )))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    // `rawValue() + v`, in milliseconds.
                                    let next = (current * 1000.).round() + f64::from(delta);
                                    this.set_clip_offset(clip, kind, next, window, cx);
                                }))
                        }),
                    )),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded keys still as generated may be replaced; a deleted or
    /// trimmed one marks the track as edited. Keys added by hand never count.
    #[test]
    fn recorded_keys_count_as_edited_once_changed() {
        let key = |id: &str, start: f64, end: f64| -> cap_project::KeyboardTrackSegment {
            serde_json::from_value(serde_json::json!({
                "id": id, "start": start, "end": end, "displayText": "⌘C", "keys": []
            }))
            .unwrap()
        };
        let generated = vec![key("kb-1", 1.0, 2.0), key("kb-2", 3.0, 4.0)];
        let mut track = generated.clone();
        track.push(key("kb-manual-1", 5.0, 6.0));
        assert!(recorded_keys_match(&track, &generated));
        track.remove(1);
        assert!(!recorded_keys_match(&track, &generated));
        let mut trimmed = generated.clone();
        trimmed[0].end = 1.5;
        assert!(!recorded_keys_match(&trimmed, &generated));
    }

    /// The empty keyboard lane puts recorded keys back before it offers
    /// hidden typing, and offers typing keys in by hand only when the
    /// recording has nothing to show.
    #[test]
    fn the_empty_key_lane_offers_what_the_recording_has() {
        assert_eq!(key_lane_offer(true, false), KeyLaneOffer::Recorded);
        assert_eq!(key_lane_offer(false, true), KeyLaneOffer::Typing);
        assert_eq!(key_lane_offer(false, false), KeyLaneOffer::AddByHand);
    }

    #[test]
    fn an_empty_generation_says_whether_any_keys_were_pressed() {
        assert_eq!(
            empty_generation_message(true),
            tr::editor::tabs::keyboard::no_shortcuts()
        );
        assert_eq!(
            empty_generation_message(false),
            tr::editor::tabs::keyboard::no_presses()
        );
    }

    /// A left-aligned caption sits a margin in from the edge, its centre a
    /// half box width further in. Manual starts at that drawn centre, so
    /// switching does not move it.
    #[test]
    fn every_key_style_has_one_tile() {
        let mut laid_out: Vec<&str> = KEY_STYLE_ROWS
            .iter()
            .flat_map(|row| row.iter().copied())
            .collect();
        laid_out.sort_unstable();
        let mut styles: Vec<&str> = KEY_STYLES.iter().map(|(value, ..)| *value).collect();
        styles.sort_unstable();
        assert_eq!(laid_out, styles);
        // Every tile names a style the renderer draws as keys or the label.
        for value in styles {
            let style = cap_rendering::keycaps::KeycapStyle::from_setting(value);
            assert_eq!(
                style == cap_rendering::keycaps::KeycapStyle::Classic,
                value == "classic",
                "{value}"
            );
        }
    }

    #[test]
    fn manual_caption_position_starts_at_the_drawn_caption() {
        let mut settings = CaptionSettings {
            position: "bottom-left".into(),
            ..CaptionSettings::default()
        };
        set_caption_position_from(&mut settings, "manual", |position| {
            (position == "bottom-left").then_some((0.16, 0.86))
        });
        assert_eq!(
            settings.manual_position.map(|xy| (xy.x, xy.y)),
            Some((0.16, 0.86))
        );

        // Nothing drawn yet: the preset's table entry.
        let mut settings = CaptionSettings {
            position: "top-right".into(),
            ..CaptionSettings::default()
        };
        set_caption_position_from(&mut settings, "manual", |_| None);
        assert_eq!(
            settings.manual_position.map(|xy| (xy.x, xy.y)),
            Some((0.95, 0.08))
        );
    }

    /// The caption on the preview frame wins over the renderer's last drawn
    /// one when it was drawn for the preset being left.
    #[test]
    fn manual_caption_position_starts_at_the_caption_on_screen() {
        let mut settings = CaptionSettings {
            position: "bottom-left".into(),
            ..CaptionSettings::default()
        };
        let on_screen = cap_rendering::CaptionFrameBox::new([0.; 4], "bottom-left");
        set_caption_position(&mut settings, "manual", Some((on_screen, (0.21, 0.84))));
        assert_eq!(
            settings.manual_position.map(|xy| (xy.x, xy.y)),
            Some((0.21, 0.84))
        );
    }

    /// A 0.6.1 report: with the caption position set to Manual, the captions
    /// stayed bottom-centre and nothing could move them. Manual now starts
    /// where the preset drew them and the sliders move it.
    #[test]
    fn manual_caption_position_starts_at_the_preset_and_moves() {
        let mut settings = CaptionSettings {
            position: "top-center".into(),
            ..CaptionSettings::default()
        };
        set_caption_position_from(&mut settings, "manual", |_| None);
        assert_eq!(settings.position, "manual");
        assert_eq!(
            settings.manual_position.map(|xy| (xy.x, xy.y)),
            Some((0.5, 0.08))
        );

        set_caption_manual_center(&mut settings, Some(20.), None);
        set_caption_manual_center(&mut settings, None, Some(130.));
        assert_eq!(
            settings.manual_position.map(|xy| (xy.x, xy.y)),
            Some((0.2, 1.0))
        );
        let mut project = ProjectConfiguration::default();
        project.captions = Some(CaptionsData {
            settings: settings.clone(),
            ..CaptionsData::default()
        });
        assert_eq!(CaptionSlider::ManualX.read(&project), 20.);
        assert_eq!(CaptionSlider::ManualY.read(&project), 100.);

        // Picking Manual again keeps the adjusted spot.
        set_caption_position(&mut settings, "manual", None);
        assert_eq!(
            settings.manual_position.map(|xy| (xy.x, xy.y)),
            Some((0.2, 1.0))
        );

        // A slider on a preset switches it to Manual from the preset's spot.
        let mut preset = CaptionSettings {
            position: "bottom-right".into(),
            ..CaptionSettings::default()
        };
        set_caption_manual_center(&mut preset, None, Some(50.));
        assert_eq!(preset.position, "manual");
        assert_eq!(
            preset.manual_position.map(|xy| (xy.x, xy.y)),
            Some((0.95, 0.5))
        );
    }

    #[test]
    fn moving_the_captions_keeps_the_style_preset() {
        for reason in ["caption-position", "caption-placement"] {
            assert!(!caption_reason_customises_style(reason));
        }
        for reason in ["caption-slider", "caption-font", "caption-animation"] {
            assert!(caption_reason_customises_style(reason));
        }
    }

    #[test]
    fn reset_position_returns_manual_captions_to_bottom_centre() {
        let mut settings = CaptionSettings {
            position: "manual".into(),
            manual_position: Some(cap_project::XY::new(0.2, 0.3)),
            ..CaptionSettings::default()
        };
        assert!(!caption_at_default_center(&settings));
        reset_caption_manual_center(&mut settings);
        assert_eq!(settings.position, "manual");
        assert_eq!(
            settings.manual_position.map(|xy| (xy.x, xy.y)),
            Some((0.5, 0.85))
        );
        assert!(caption_at_default_center(&settings));

        let unset = CaptionSettings {
            position: "manual".into(),
            ..CaptionSettings::default()
        };
        assert!(caption_at_default_center(&unset));
    }

    /// The typed X and Y read back the way they were stored, to a tenth of
    /// a percent, including centres a drag left between whole numbers.
    #[test]
    fn manual_position_fields_read_a_tenth_of_a_percent() {
        assert_eq!(caption_percent_text(0.5), "50");
        assert_eq!(caption_percent_text(0.423_7), "42.4");
        assert_eq!(caption_percent_text(0.0), "0");
        assert_eq!(caption_percent_text(1.0), "100");
        assert_eq!(caption_percent_text(0.333_333_34), "33.3");

        let mut settings = CaptionSettings {
            position: "manual".into(),
            ..CaptionSettings::default()
        };
        set_caption_manual_center(&mut settings, Some(33.3), Some(150.));
        assert_eq!(
            caption_percent_text(caption_manual_center(&settings).0),
            "33.3"
        );
        assert_eq!(
            caption_percent_text(caption_manual_center(&settings).1),
            "100"
        );
    }

    #[test]
    fn every_tab_slider_has_the_range_its_call_site_declares() {
        assert_eq!(CameraSlider::Size.limits(), (20., 80., 0.1));
        assert_eq!(CameraSlider::ZoomSize.limits(), (10., 100., 0.1));
        assert_eq!(CameraSlider::ShadowBlur.limits(), (0., 100., 0.1));
        assert_eq!(AudioSlider::MicVolume.limits(), (-30., 10., 0.1));
        assert_eq!(CursorSlider::Size.limits(), (20., 300., 1.));
        assert_eq!(CursorSlider::IdleDelay.limits(), (0.5, 5., 0.1));
        assert_eq!(CursorSlider::Mass.limits(), (0.1, 15., 0.01));
        assert_eq!(KeyboardSlider::LingerDuration.limits(), (0., 300., 5.));
        assert_eq!(
            KeyboardSlider::GroupingThreshold.limits(),
            (50., 1000., 10.)
        );
        assert_eq!(CaptionSlider::FadeDuration.limits(), (0., 50., 1.));
    }

    #[test]
    fn camera_zoom_size_slider_shows_the_rendered_scale() {
        let mut project = ProjectConfiguration::default();
        assert_eq!(CameraSlider::ZoomSize.read(&project), 70.);
        project.camera.scale_during_zoom = 0.4;
        assert_eq!(CameraSlider::ZoomSize.read(&project), 40.);
        project.camera.scale_during_zoom = 1.;
        assert_eq!(CameraSlider::ZoomSize.read(&project), 100.);
    }

    #[test]
    fn the_percent_sliders_read_and_write_the_same_number() {
        // `value={[getSetting("fadeDuration") * 100]}` / `v[0] / 100`.
        let mut project = ProjectConfiguration {
            keyboard: Some(KeyboardData::default()),
            ..Default::default()
        };
        project.keyboard.as_mut().unwrap().settings.fade_duration = 0.15;
        assert!((KeyboardSlider::FadeDuration.read(&project) - 15.).abs() < 1e-4);
        project.keyboard.as_mut().unwrap().settings.linger_duration = 0.8;
        assert!((KeyboardSlider::LingerDuration.read(&project) - 80.).abs() < 1e-4);
    }

    #[test]
    fn the_physics_sliders_fall_back_to_custom_off_a_preset() {
        // Mellow's preset is `{470, 3, 70}`.
        assert_eq!(
            match_cursor_preset(470., 3., 70.),
            Some(CursorAnimationStyle::Mellow)
        );
        assert_eq!(match_cursor_preset(471., 3., 70.), None);
        // Every named style in the picker has a preset behind it.
        for (style, ..) in CURSOR_STYLES {
            assert!(style.preset().is_some(), "{style:?} has no preset");
        }
    }

    #[test]
    fn the_catalogues_match_the_source() {
        assert_eq!(CAPTION_PRESETS.len(), 6);
        assert_eq!(CAPTION_PRESETS[0].id, "soft");
        assert_eq!(CAPTION_PRESETS[1].id, "classic");
        assert_eq!(CAPTION_PRESETS[3].highlight_style, "pill");
        assert_eq!(CAPTION_POSITIONS[0].0, "manual");
        assert_eq!(KEYBOARD_POSITIONS.len(), 9);
        assert_eq!(KEYBOARD_POSITIONS[4].0, "center");
        assert_eq!(FONT_OPTIONS.len(), 4);
        for font in FONT_OPTIONS {
            assert_eq!(font_option_label(font).as_ref(), font);
        }
        assert_eq!(font_option_label("Inter").as_ref(), "Inter");
        assert_eq!(TEXT_WEIGHTS.len(), 3);
        assert_eq!(
            CAMERA_BLUR_MODES.len(),
            if cfg!(target_os = "macos") { 4 } else { 3 }
        );
        assert_eq!(
            CAPTION_MODELS.iter().map(|m| m.name).collect::<Vec<_>>(),
            [
                transcription::NANO_MODEL,
                "best",
                "best-max",
                "small",
                "medium"
            ]
        );
    }

    #[test]
    fn caption_preference_survives_language_and_hardware_fallbacks() {
        let nano = transcription::NANO_MODEL;
        let choose = |requested, supported: &[&str], installed: &[&str]| {
            resolve_caption_model(
                requested,
                CAPTION_MODELS
                    .iter()
                    .filter(|m| supported.contains(&m.name)),
                &installed.iter().map(|m| m.to_string()).collect(),
            )
            .name
        };
        let all = [nano, "best", "best-max", "small", "medium"];
        assert_eq!(choose(None, &all, &[]), nano);
        assert_eq!(choose(None, &all, &["best"]), "best");
        assert_eq!(choose(None, &all, &["best", nano]), nano);
        assert_eq!(choose(Some("best"), &all, &[nano]), "best");
        assert_eq!(choose(Some(nano), &all, &["best"]), nano);
        assert_eq!(choose(Some(nano), &all[1..], &[]), "best");
        assert_eq!(
            choose(Some("best"), &all[3..], &["medium", "small"]),
            "medium"
        );
        assert_eq!(choose(None, &all[3..], &[]), "small");
        assert_eq!(choose(Some("medium"), &all, &[nano]), "medium");
    }

    #[test]
    fn a_project_without_a_captions_block_refuses_a_settings_write() {
        // `if (!project?.captions) return` (`CaptionsTab.tsx:325`).
        let mut project = ProjectConfiguration::default();
        assert!(!with_caption_settings(&mut project, |settings| {
            settings.size = 99
        }));
        project.captions = Some(default_captions());
        assert!(with_caption_settings(&mut project, |settings| {
            settings.size = 99
        }));
        assert_eq!(caption_settings(&project).size, 99);
    }

    #[test]
    fn a_keyboard_settings_write_creates_the_block_it_needs() {
        // `if (!project?.keyboard) { setProject("keyboard", { settings: {...} }) }`
        let mut project = ProjectConfiguration::default();
        assert!(with_keyboard_settings(&mut project, |settings| {
            settings.size = 72
        }));
        assert_eq!(keyboard_settings(&project).size, 72);
        // The rest of the defaults come along, not just the written key.
        assert_eq!(keyboard_settings(&project).position, "top-center");
    }

    fn slider_model_project(timeline_segments: usize) -> ProjectConfiguration {
        let segments: Vec<serde_json::Value> = (0..timeline_segments)
            .map(|index| {
                serde_json::json!({
                    "recordingSegment": 0,
                    "timescale": 1.0,
                    "start": index as f64,
                    "end": index as f64 + 1.0,
                })
            })
            .collect();
        let config = serde_json::json!({
            "timeline": {
                "segments": segments,
                "transitions": [
                    {"segmentIndex": 1, "type": "cross-fade", "duration": 0.4}
                ],
                "zoomSegments": [
                    {"start": 0.0, "end": 1.0, "amount": 1.5, "mode": "auto"}
                ],
                "sceneSegments": [{"start": 0.0, "end": 1.0}],
                "maskSegments": [{
                    "start": 0.0,
                    "end": 1.0,
                    "track": 0,
                    "maskType": "sensitive",
                    "center": {"x": 0.5, "y": 0.5},
                    "size": {"x": 0.2, "y": 0.2}
                }],
                "textSegments": [{
                    "start": 0.0,
                    "end": 1.0,
                    "track": 0,
                    "content": "title"
                }],
                "captionSegments": [{
                    "id": "caption",
                    "start": 0.0,
                    "end": 1.0,
                    "text": "hi"
                }],
                "keyboardSegments": [{
                    "id": "keyboard",
                    "start": 0.0,
                    "end": 1.0,
                    "displayText": "A"
                }],
                "audioSegments": [{
                    "start": 0.0,
                    "end": 1.0,
                    "track": 0,
                    "path": "/tmp/none.mp3"
                }],
                "styleSegments": [{
                    "start": 0.0,
                    "end": 1.0,
                    "track": 0,
                    "enabled": true,
                    "name": "Style",
                    "overrides": {}
                }],
                "imageSegments": [{
                    "start": 0.0,
                    "end": 1.0,
                    "track": 0,
                    "enabled": true,
                    "path": "/tmp/none.png"
                }],
                "camera3dSegments": [{"start": 0.0, "end": 1.0}]
            },
            "captions": {"settings": {"enabled": true}, "segments": []},
            "keyboard": {"settings": {"enabled": true}}
        });
        serde_json::from_value(config).expect("the slider fixture parses")
    }

    fn animated_gradient_project() -> ProjectConfiguration {
        let mut project = slider_model_project(64);
        project.background.source = cap_project::BackgroundSource::AnimatedGradient {
            config: cap_project::AnimatedGradientConfig::default(),
        };
        project
    }

    fn gradient_source() -> cap_project::BackgroundSource {
        cap_project::BackgroundSource::Gradient {
            from: [0, 0, 0],
            to: [255, 255, 255],
            angle: 90,
            noise_intensity: Some(0.2),
            noise_scale: Some(1.0),
            animated: Some(false),
            animation_speed: Some(1.0),
        }
    }

    macro_rules! slider_case {
        ($name:literal, |$project:ident| $body:block) => {
            (
                $name,
                (|$project: &mut ProjectConfiguration| $body) as fn(&mut ProjectConfiguration),
            )
        };
        ($name:literal, |$project:ident| $body:expr) => {
            (
                $name,
                (|$project: &mut ProjectConfiguration| $body) as fn(&mut ProjectConfiguration),
            )
        };
    }

    fn slider_change_cases() -> Vec<(&'static str, fn(&mut ProjectConfiguration))> {
        vec![
            slider_case!("background.blur", |project| project.background.blur = 42.),
            slider_case!("background.padding", |project| {
                project.background.padding = 12.;
                project.background.source = cap_project::BackgroundSource::Color {
                    value: [255, 255, 255],
                    alpha: 255,
                };
            }),
            slider_case!("background.rounding", |project| {
                project.background.rounding = 18.;
                project.background.source = cap_project::BackgroundSource::Color {
                    value: [0, 0, 0],
                    alpha: 255,
                };
            }),
            slider_case!("background.motion_blur", |project| {
                project.cursor.motion_blur = 0.5;
                project.screen_motion_blur = 0.5;
            }),
            slider_case!("background.border.width", |project| {
                let mut border = project.background.border.clone().unwrap_or_default();
                border.width = 8.;
                project.background.border = Some(border);
            }),
            slider_case!("background.border.opacity", |project| {
                let mut border = project.background.border.clone().unwrap_or_default();
                border.opacity = 60.;
                project.background.border = Some(border);
            }),
            slider_case!("background.notch.width", |project| {
                let mut notch = project.background.notch.unwrap_or_default();
                notch.enabled = true;
                notch.width = Some(0.2);
                project.background.notch = Some(notch);
            }),
            slider_case!("background.notch.height", |project| {
                let mut notch = project.background.notch.unwrap_or_default();
                notch.enabled = true;
                notch.height = Some(0.05);
                project.background.notch = Some(notch);
            }),
            slider_case!("background.notch.x", |project| {
                let mut notch = project.background.notch.unwrap_or_default();
                notch.enabled = true;
                notch.x = Some(0.25);
                project.background.notch = Some(notch);
            }),
            slider_case!("background.shadow", |project| project.background.shadow =
                22.),
            slider_case!("background.advanced_shadow.size", |project| {
                project.background.advanced_shadow = Some(ShadowConfiguration {
                    size: 22.,
                    opacity: 50.,
                    blur: 4.,
                });
            }),
            slider_case!("background.advanced_shadow.opacity", |project| {
                project.background.advanced_shadow = Some(ShadowConfiguration {
                    size: 20.,
                    opacity: 80.,
                    blur: 4.,
                });
            }),
            slider_case!("background.advanced_shadow.blur", |project| {
                project.background.advanced_shadow = Some(ShadowConfiguration {
                    size: 20.,
                    opacity: 50.,
                    blur: 12.,
                });
            }),
            slider_case!("background.gradient.angle", |project| {
                project.background.source = gradient_source();
                if let cap_project::BackgroundSource::Gradient { angle, .. } =
                    &mut project.background.source
                {
                    *angle = 45;
                }
            }),
            slider_case!("background.gradient.noise_intensity", |project| {
                project.background.source = gradient_source();
                if let cap_project::BackgroundSource::Gradient {
                    noise_intensity, ..
                } = &mut project.background.source
                {
                    *noise_intensity = Some(0.8);
                }
            }),
            slider_case!("background.gradient.noise_scale", |project| {
                project.background.source = gradient_source();
                if let cap_project::BackgroundSource::Gradient { noise_scale, .. } =
                    &mut project.background.source
                {
                    *noise_scale = Some(2.0);
                }
            }),
            slider_case!("camera.size", |project| project.camera.size = 55.),
            slider_case!("camera.zoom_size", |project| project
                .camera
                .scale_during_zoom = 1.5),
            slider_case!("camera.rounding", |project| project.camera.rounding = 18.),
            slider_case!("camera.shadow", |project| project.camera.shadow = 30.),
            slider_case!("camera.advanced_shadow.size", |project| {
                project.camera.advanced_shadow = Some(ShadowConfiguration {
                    size: 22.,
                    opacity: 50.,
                    blur: 4.,
                });
            }),
            slider_case!("camera.advanced_shadow.opacity", |project| {
                project.camera.advanced_shadow = Some(ShadowConfiguration {
                    size: 20.,
                    opacity: 80.,
                    blur: 4.,
                });
            }),
            slider_case!("camera.advanced_shadow.blur", |project| {
                project.camera.advanced_shadow = Some(ShadowConfiguration {
                    size: 20.,
                    opacity: 50.,
                    blur: 12.,
                });
            }),
            slider_case!("camera.chroma_key.tolerance", |project| {
                project.camera.chroma_key = Some(cap_project::ChromaKey {
                    tolerance: 0.3,
                    ..Default::default()
                });
            }),
            slider_case!("camera.chroma_key.softness", |project| {
                project.camera.chroma_key = Some(cap_project::ChromaKey {
                    softness: 0.3,
                    ..Default::default()
                });
            }),
            slider_case!("camera.chroma_key.spill", |project| {
                project.camera.chroma_key = Some(cap_project::ChromaKey {
                    spill: 0.3,
                    ..Default::default()
                });
            }),
            slider_case!("cursor.size", |project| project.cursor.size = 2),
            slider_case!("cursor.rotation_amount", |project| project
                .cursor
                .rotation_amount =
                15.),
            slider_case!("cursor.hide_when_idle_delay", |project| project
                .cursor
                .hide_when_idle_delay =
                2.5),
            slider_case!("cursor.tension", |project| project.cursor.tension = 45.),
            slider_case!("cursor.friction", |project| project.cursor.friction = 45.),
            slider_case!("cursor.mass", |project| project.cursor.mass = 1.5),
            slider_case!("cursor.animation_style", |project| project
                .cursor
                .animation_style =
                CursorAnimationStyle::Custom),
            slider_case!("cursor.ripple.strength", |project| project
                .cursor
                .ripple
                .strength = 45.),
            slider_case!("cursor.ripple.size", |project| project.cursor.ripple.size =
                45.),
            slider_case!("cursor.ripple.duration", |project| project
                .cursor
                .ripple
                .duration = 900.),
            slider_case!("caption.size", |project| project
                .captions
                .as_mut()
                .unwrap()
                .settings
                .size = 72),
            slider_case!("caption.background_opacity", |project| project
                .captions
                .as_mut()
                .unwrap()
                .settings
                .background_opacity =
                80),
            slider_case!("caption.fade_duration", |project| project
                .captions
                .as_mut()
                .unwrap()
                .settings
                .fade_duration = 0.5),
            slider_case!("caption.preset", |project| project
                .captions
                .as_mut()
                .unwrap()
                .settings
                .preset = "custom".into()),
            slider_case!("keyboard.size", |project| project
                .keyboard
                .as_mut()
                .unwrap()
                .settings
                .size = 72),
            slider_case!("keyboard.background_opacity", |project| project
                .keyboard
                .as_mut()
                .unwrap()
                .settings
                .background_opacity =
                80),
            slider_case!("keyboard.fade_duration", |project| project
                .keyboard
                .as_mut()
                .unwrap()
                .settings
                .fade_duration = 0.5),
            slider_case!("keyboard.linger_duration", |project| project
                .keyboard
                .as_mut()
                .unwrap()
                .settings
                .linger_duration =
                1.5),
            slider_case!("keyboard.grouping_threshold_ms", |project| project
                .keyboard
                .as_mut()
                .unwrap()
                .settings
                .grouping_threshold_ms =
                750.),
        ]
    }
    fn assert_timeline_model_unchanged_in(
        mut project: ProjectConfiguration,
        name: &str,
        change: impl FnOnce(&mut ProjectConfiguration),
    ) {
        use crate::editor_timeline::{TimelineModel, TrackLanes};

        let lanes_before = TrackLanes::from_project(&project, true);
        let before = TimelineModel::build_with_lanes(&project, true, true, &lanes_before);
        change(&mut project);
        let lanes_after = TrackLanes::from_project(&project, true);
        assert_eq!(
            lanes_before, lanes_after,
            "{name} must not change the track lanes"
        );
        let after = TimelineModel::build_with_lanes(&project, true, true, &lanes_after);
        assert_eq!(
            format!("{before:?}"),
            format!("{after:?}"),
            "{name} must not change the timeline model"
        );
    }

    fn assert_timeline_model_unchanged(name: &str, change: impl FnOnce(&mut ProjectConfiguration)) {
        assert_timeline_model_unchanged_in(slider_model_project(64), name, change);
    }

    fn assert_timeline_model_changes_in(
        mut project: ProjectConfiguration,
        name: &str,
        change: impl FnOnce(&mut ProjectConfiguration),
    ) {
        use crate::editor_timeline::TimelineModel;

        let before = TimelineModel::build(&project, true, true);
        change(&mut project);
        let after = TimelineModel::build(&project, true, true);
        assert_ne!(
            format!("{before:?}"),
            format!("{after:?}"),
            "{name} must change the timeline model"
        );
    }

    fn assert_timeline_model_changes(name: &str, change: impl FnOnce(&mut ProjectConfiguration)) {
        assert_timeline_model_changes_in(slider_model_project(64), name, change);
    }

    #[test]
    fn slider_edits_do_not_change_the_timeline_model() {
        for (name, change) in slider_change_cases() {
            assert_timeline_model_unchanged(name, change);
        }

        for target in [GradeTarget::Screen, GradeTarget::Camera] {
            for slider in crate::editor_color::GradeSlider::ADJUST
                .iter()
                .copied()
                .chain(std::iter::once(crate::editor_color::GradeSlider::Grain))
            {
                let target_name = match target {
                    GradeTarget::Screen => "screen",
                    GradeTarget::Camera => "camera",
                };
                let name = format!("grade.{target_name}.{}", slider.label());
                assert_timeline_model_unchanged(&name, move |project| {
                    let grade = match target {
                        GradeTarget::Screen => &mut project.color_correction.screen,
                        GradeTarget::Camera => &mut project.color_correction.camera,
                    };
                    slider.write(grade, 0.5);
                    grade.preset = "custom".into();
                });
            }
        }

        for parameter in cap_project::AnimatedGradientParameter::ALL {
            let name = format!("animated_gradient.{}", parameter.control().label);
            assert_timeline_model_unchanged_in(
                animated_gradient_project(),
                &name,
                move |project| {
                    let current = {
                        let cap_project::BackgroundSource::AnimatedGradient { config } =
                            &project.background.source
                        else {
                            panic!("the fixture is an animated gradient");
                        };
                        parameter.get(config)
                    };
                    let control = parameter.control();
                    let next = if current + control.step <= control.max {
                        current + control.step
                    } else {
                        control.min + control.step
                    };
                    let cap_project::BackgroundSource::AnimatedGradient { config } =
                        &mut project.background.source
                    else {
                        panic!("the fixture is an animated gradient");
                    };
                    parameter.set(config, next);
                },
            );
        }

        assert_timeline_model_unchanged_in(
            animated_gradient_project(),
            "animated_gradient.stop_position",
            |project| {
                let cap_project::BackgroundSource::AnimatedGradient { config } =
                    &mut project.background.source
                else {
                    panic!("the fixture is an animated gradient");
                };
                config.color_stops[0].position = 75.0;
            },
        );
    }

    #[test]
    fn audio_levels_still_change_the_timeline_model() {
        assert_timeline_model_changes("audio.mic_volume_db", |project| {
            project.audio.mic_volume_db = 1.5;
        });
        assert_timeline_model_changes("audio.system_volume_db", |project| {
            project.audio.system_volume_db = 1.5;
        });
        let mut camera_project = slider_model_project(64);
        camera_project
            .timeline
            .as_mut()
            .unwrap()
            .scene_segments
            .clear();
        assert_timeline_model_changes_in(camera_project, "camera.hide", |project| {
            project.camera.hide = true;
        });
        assert_timeline_model_changes("captions.settings.enabled", |project| {
            project.captions.as_mut().unwrap().settings.enabled = false;
        });
        assert_timeline_model_changes("keyboard.settings.enabled", |project| {
            project.keyboard.as_mut().unwrap().settings.enabled = false;
        });
    }

    /// Pin every variant's classification, not just the project fields the
    /// slider happens to write. A new variant still fails to compile until it
    /// picks a side; this catches flipping an existing variant without
    /// updating the routing tests.
    #[test]
    fn slider_classification_is_pinned_per_variant() {
        use crate::editor_color::GradeSlider;
        use crate::editor_sidebar::BgSlider;

        for slider in [
            BgSlider::Blur,
            BgSlider::Padding,
            BgSlider::Rounding,
            BgSlider::MotionBlur,
            BgSlider::BorderWidth,
            BgSlider::BorderOpacity,
            BgSlider::NotchWidth,
            BgSlider::NotchHeight,
            BgSlider::NotchX,
            BgSlider::Shadow,
            BgSlider::ShadowSize,
            BgSlider::ShadowOpacity,
            BgSlider::ShadowBlur,
            BgSlider::GradientAngle,
            BgSlider::GradientNoise,
            BgSlider::GradientGrain,
        ] {
            assert!(
                !slider.changes_timeline_model(),
                "background {slider:?} must not rebuild the timeline"
            );
        }

        for slider in [
            CameraSlider::Size,
            CameraSlider::ZoomSize,
            CameraSlider::Rounding,
            CameraSlider::Shadow,
            CameraSlider::ShadowSize,
            CameraSlider::ShadowOpacity,
            CameraSlider::ShadowBlur,
            CameraSlider::KeyTolerance,
            CameraSlider::KeySoftness,
            CameraSlider::KeySpill,
        ] {
            assert!(
                !slider.changes_timeline_model(),
                "camera {slider:?} must not rebuild the timeline"
            );
        }

        for slider in [AudioSlider::MicVolume, AudioSlider::SystemVolume] {
            assert!(
                slider.changes_timeline_model(),
                "audio {slider:?} must rebuild the timeline"
            );
        }

        for slider in [
            CursorSlider::Size,
            CursorSlider::Tilt,
            CursorSlider::IdleDelay,
            CursorSlider::Tension,
            CursorSlider::Friction,
            CursorSlider::Mass,
            CursorSlider::RippleStrength,
            CursorSlider::RippleSize,
            CursorSlider::RippleDuration,
        ] {
            assert!(
                !slider.changes_timeline_model(),
                "cursor {slider:?} must not rebuild the timeline"
            );
        }

        for slider in [
            CaptionSlider::Size,
            CaptionSlider::BackgroundOpacity,
            CaptionSlider::FadeDuration,
            CaptionSlider::ManualX,
            CaptionSlider::ManualY,
        ] {
            assert!(
                !slider.changes_timeline_model(),
                "caption {slider:?} must not rebuild the timeline"
            );
        }

        for slider in [
            KeyboardSlider::Size,
            KeyboardSlider::BackgroundOpacity,
            KeyboardSlider::FadeDuration,
            KeyboardSlider::LingerDuration,
            KeyboardSlider::GroupingThreshold,
        ] {
            assert!(
                !slider.changes_timeline_model(),
                "keyboard {slider:?} must not rebuild the timeline"
            );
        }

        for slider in [
            GradeSlider::Grain,
            GradeSlider::Intensity,
            GradeSlider::Exposure,
            GradeSlider::Contrast,
            GradeSlider::Saturation,
            GradeSlider::Temperature,
            GradeSlider::Tint,
            GradeSlider::Fade,
            GradeSlider::SplitTone,
            GradeSlider::Vignette,
        ] {
            assert!(
                !slider.changes_timeline_model(),
                "grade {slider:?} must not rebuild the timeline"
            );
        }
    }

    /// Times the rebuild the new route skips; the rest of `project_changed`
    /// (history, publish, save, notify) is unchanged and not measured here.
    ///
    /// The fixture is a synthetic stress case: 2,000 contiguous clips plus
    /// every track kind, not a typical project. Quote these numbers only as
    /// the cost of the skipped `TimelineModel::build_with_lanes`.
    ///
    /// `cargo test --release --manifest-path apps/desktop-gpui/Cargo.toml --bin cap-gpui -- --ignored benchmark_slider_edit_skips_timeline_rebuild --nocapture`
    #[test]
    #[ignore = "manual slider edit benchmark"]
    fn benchmark_slider_edit_skips_timeline_rebuild() {
        use std::{hint::black_box, time::Instant};

        fn median(samples: &mut [f64]) -> f64 {
            assert!(samples.len() > 1, "median needs more than one sample");
            samples.sort_by(f64::total_cmp);
            let middle = samples.len() / 2;
            if samples.len() % 2 == 0 {
                (samples[middle - 1] + samples[middle]) / 2.
            } else {
                samples[middle]
            }
        }

        use crate::editor_timeline::{TimelineModel, TrackLanes};

        let project = slider_model_project(2_000);
        let lanes = TrackLanes::from_project(&project, true);

        // Warm caches and the allocator before sampling.
        for _ in 0..3 {
            drop(black_box(TimelineModel::build_with_lanes(
                &project, true, true, &lanes,
            )));
        }

        let mut samples = Vec::new();
        for _ in 0..10 {
            let started = Instant::now();
            for _ in 0..10 {
                drop(black_box(TimelineModel::build_with_lanes(
                    &project, true, true, &lanes,
                )));
            }
            samples.push(started.elapsed().as_secs_f64() * 1_000_000. / 10.);
        }

        let skipped = median(&mut samples);
        println!(
            "slider_edit timeline_segments=2000 samples=10 iterations_per_sample=10 \
             skipped_rebuild_us={skipped:.3}"
        );
    }

    // gpui's test windows have no platform window handle on macOS or Windows,
    // which the editor needs.
    #[cfg(target_os = "linux")]
    mod keyboard_gesture_wait {
        use super::*;

        fn editor_with_a_clip(
            cx: &mut gpui::TestAppContext,
        ) -> (
            gpui::Entity<EditorWindow>,
            &mut gpui::VisualTestContext,
            tempfile::TempDir,
        ) {
            let project = tempfile::tempdir().unwrap();
            let project_path = project.path().to_path_buf();
            let (editor, cx) = cx.add_window_view(move |window, cx| {
                EditorWindow::new(project_path.clone(), window, cx)
            });
            cx.run_until_parked();
            let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
                "timeline": {
                    "segments": [
                        { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                    ],
                    "zoomSegments": []
                }
            }))
            .unwrap();
            editor.update(cx, |editor, _| editor.project.timeline = config.timeline);
            (editor, cx, project)
        }

        /// Keys that finish generating during a drag wait for it to end. A
        /// trim made during that wait stands, and the run is dropped.
        #[gpui::test]
        fn a_trim_during_the_wait_keeps_its_edit(cx: &mut gpui::TestAppContext) {
            let (editor, cx, _project) = editor_with_a_clip(cx);
            editor.update_in(cx, |editor, window, cx| {
                let requested = project_timeline_fingerprint(&editor.project).unwrap();
                editor.history.pause();
                editor.wait_out_gesture_then_generate(None, requested, window, cx);
                editor.keyboard_refresh_step = Some(editor.history.step());
                editor.keyboard_refresh_pending = true;
                editor.project.timeline.as_mut().unwrap().segments[0].end = 8.0;
                let config = editor.project.clone();
                editor.history.resume(&config);
            });
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(150));
            cx.run_until_parked();
            let changed: String = tr::editor::tabs::keyboard::changed_during_generation().into();
            editor.read_with(cx, |editor, _| {
                assert!(!editor.generating_keyboard);
                assert_eq!(
                    editor.keyboard_generation_message.as_deref(),
                    Some(changed.as_str())
                );
                assert_eq!(
                    editor.project.timeline.as_ref().unwrap().segments[0].end,
                    8.0
                );
                assert!(!editor.keyboard_refresh_pending);
                assert_eq!(editor.keyboard_refresh_step, None);
            });
        }

        /// A drag that leaves the timeline alone still gets its keys once it
        /// ends.
        #[gpui::test]
        fn an_untouched_timeline_generates_after_the_gesture(cx: &mut gpui::TestAppContext) {
            let (editor, cx, _project) = editor_with_a_clip(cx);
            editor.update_in(cx, |editor, window, cx| {
                let requested = project_timeline_fingerprint(&editor.project).unwrap();
                editor.history.pause();
                editor.wait_out_gesture_then_generate(None, requested, window, cx);
                let config = editor.project.clone();
                editor.history.resume(&config);
            });
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(150));
            cx.run_until_parked();
            let changed: String = tr::editor::tabs::keyboard::changed_during_generation().into();
            editor.read_with(cx, |editor, _| {
                assert!(!editor.generating_keyboard);
                assert!(editor.keyboard_generation_message.is_some());
                assert_ne!(
                    editor.keyboard_generation_message.as_deref(),
                    Some(changed.as_str())
                );
            });
        }
    }

    #[gpui::test]
    fn the_camera_tab_keeps_only_its_last_two_pictures(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(project.path().join("content/images")).unwrap();
        let pictures = [
            "content/images/first.png",
            "content/images/second.png",
            "content/images/third.png",
        ];
        for relative in pictures {
            image::RgbImage::new(4, 4)
                .save(project.path().join(relative))
                .unwrap();
        }
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            EditorWindow::new(project_path.clone(), window, cx)
        });
        cx.run_until_parked();
        let source = |relative: &str| gpui::Resource::Path(project.path().join(relative).into());
        let show = |picture: Option<&str>, cx: &mut gpui::VisualTestContext| {
            editor.update(cx, |editor, cx| {
                editor.release_replaced_camera_picture(picture, cx);
            });
            if let Some(relative) = picture {
                cx.update(|_, cx| {
                    cx.fetch_asset::<gpui::ImgResourceLoader>(&source(relative));
                });
            }
            cx.run_until_parked();
        };
        let decoded = |relative: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                cx.peek_asset::<gpui::ImgResourceLoader>(&source(relative))
                    .is_some()
            })
        };

        show(Some(pictures[0]), cx);
        show(Some(pictures[1]), cx);
        assert!(decoded(pictures[0], cx), "Undo can show it at once");
        show(None, cx);
        show(Some(pictures[0]), cx);
        assert!(decoded(pictures[0], cx));
        assert!(decoded(pictures[1], cx));
        show(Some(pictures[2]), cx);
        assert!(!decoded(pictures[1], cx));
        assert!(decoded(pictures[0], cx));
        assert!(decoded(pictures[2], cx));
    }
}
