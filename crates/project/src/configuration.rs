use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    io::Write,
    ops::{Add, Div, Mul, Sub, SubAssign},
    path::Path,
    sync::{Arc, LazyLock, Mutex, Weak},
};

use cap_cursor_info::CursorFamily;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{AudioVisualsConfiguration, DisplayNotch};

#[cfg(test)]
mod clip_transition_tests;
mod markers;
#[cfg(test)]
mod style_resolution_tests;

pub use markers::{PlacedMarker, TimelineMarker};

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub enum AspectRatio {
    #[default]
    Wide,
    Vertical,
    Square,
    Classic,
    Tall,
    /// 5 : 4
    FiveByFour,
    /// 3 : 2
    ThreeByTwo,
    /// 4 : 5
    FourByFive,
}

/// Where a project file keeps a ratio an older Cap does not know: `aspectRatio`
/// holds the nearest one it does, so that version still opens the project.
const EXACT_ASPECT_RATIO_KEY: &str = "aspectRatioExact";

impl AspectRatio {
    /// One of the five ratios every Cap version can read.
    pub fn is_legacy(&self) -> bool {
        matches!(
            self,
            Self::Wide | Self::Vertical | Self::Square | Self::Classic | Self::Tall
        )
    }

    /// The nearest ratio an older Cap can read.
    pub fn legacy(&self) -> Self {
        match self {
            Self::FiveByFour | Self::ThreeByTwo => Self::Classic,
            Self::FourByFive => Self::Tall,
            other => other.clone(),
        }
    }
}

pub type Color = [u16; 3];

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum BackgroundSource {
    Wallpaper {
        path: Option<String>,
    },
    Image {
        path: Option<String>,
    },
    Color {
        value: Color,
        #[serde(default = "default_alpha")]
        alpha: u8,
    },
    Gradient {
        from: Color,
        to: Color,
        #[serde(default = "default_gradient_angle")]
        angle: u16,
        #[serde(default)]
        noise_intensity: Option<f32>,
        #[serde(default)]
        noise_scale: Option<f32>,
        #[serde(default)]
        animated: Option<bool>,
        #[serde(default)]
        animation_speed: Option<f32>,
    },
    AnimatedGradient {
        #[serde(deserialize_with = "crate::animated_gradient::deserialize_config")]
        config: crate::AnimatedGradientConfig,
    },
}

fn default_gradient_angle() -> u16 {
    90
}

fn default_alpha() -> u8 {
    u8::MAX
}

impl Default for BackgroundSource {
    fn default() -> Self {
        BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 255,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct XY<T> {
    pub x: T,
    pub y: T,
}

impl<T> XY<T> {
    pub const fn new(x: T, y: T) -> Self {
        Self { x, y }
    }

    pub fn map<U, F: Fn(T) -> U>(self, f: F) -> XY<U> {
        XY {
            x: f(self.x),
            y: f(self.y),
        }
    }
}

impl<T: Add<Output = T>> Add for XY<T> {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
        }
    }
}

impl<T: Sub<Output = T>> Sub for XY<T> {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
        }
    }
}

impl<T: Sub<Output = T> + Copy> Sub<T> for XY<T> {
    type Output = Self;

    fn sub(self, other: T) -> Self {
        Self {
            x: self.x - other,
            y: self.y - other,
        }
    }
}

impl<T: Mul<Output = T> + Copy> Mul<XY<T>> for XY<T> {
    type Output = Self;

    fn mul(self, other: Self) -> Self {
        Self {
            x: self.x * other.x,
            y: self.y * other.y,
        }
    }
}

impl<T: Mul<Output = T> + Copy> Mul<T> for XY<T> {
    type Output = Self;

    fn mul(self, other: T) -> Self {
        Self {
            x: self.x * other,
            y: self.y * other,
        }
    }
}

impl<T: Div<Output = T> + Copy> Div<T> for XY<T> {
    type Output = Self;

    fn div(self, other: T) -> Self {
        Self {
            x: self.x / other,
            y: self.y / other,
        }
    }
}

impl<T: Div<Output = T>> Div<XY<T>> for XY<T> {
    type Output = Self;

    fn div(self, other: XY<T>) -> Self {
        Self {
            x: self.x / other.x,
            y: self.y / other.y,
        }
    }
}

impl<T> SubAssign for XY<T>
where
    T: SubAssign + Copy,
{
    fn sub_assign(&mut self, rhs: Self) {
        self.x -= rhs.x;
        self.y -= rhs.y;
    }
}

impl From<XY<f32>> for XY<f64> {
    fn from(val: XY<f32>) -> Self {
        XY {
            x: val.x as f64,
            y: val.y as f64,
        }
    }
}

impl<T> From<(T, T)> for XY<T> {
    fn from(val: (T, T)) -> Self {
        XY { x: val.0, y: val.1 }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum CornerStyle {
    #[default]
    Squircle,
    Rounded,
}

/// How `BackgroundConfiguration::padding` turns into margins in auto aspect.
///
/// `Proportional` grows each side by the same fraction of its own length, so a
/// 16:9 screen gets wider side margins than top and bottom ones. `Even` puts
/// the same margin on every side, a fraction of the shorter side. Projects
/// saved without the field keep `Proportional`.
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum PaddingMode {
    #[default]
    Proportional,
    Even,
}

impl PaddingMode {
    pub fn is_proportional(&self) -> bool {
        *self == Self::Proportional
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Crop {
    pub position: XY<u32>,
    pub size: XY<u32>,
}

impl Crop {
    pub fn aspect_ratio(&self) -> f32 {
        self.size.x as f32 / self.size.y as f32
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct ShadowConfiguration {
    pub size: f32,
    pub opacity: f32,
    pub blur: f32,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BorderConfiguration {
    pub enabled: bool,
    pub width: f32,
    pub color: Color,
    pub opacity: f32,
}

/// Decorative frame drawn around the screen recording (browser window,
/// macOS window, MacBook bezel, ...). The video is inset inside the frame's
/// chrome; the framed card as a whole follows padding / position / zoom
/// exactly like the bare video does today.
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FrameStyle {
    /// No frame: the video renders bare, exactly as before this feature.
    #[default]
    None,
    /// A macOS window title bar with traffic-light buttons.
    MacOS,
    /// A Windows 11 window title bar with minimize/maximize/close controls.
    Windows,
    /// A browser toolbar: traffic lights plus a centered URL pill.
    Browser,
    /// A MacBook mockup: black bezel, aluminum body and deck.
    Macbook,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum FrameTheme {
    #[default]
    Dark,
    Light,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct FrameConfiguration {
    pub style: FrameStyle,
    pub theme: FrameTheme,
    /// Text shown in the browser style's URL pill.
    pub url: String,
    /// Text shown in the macOS window style's title bar.
    pub title: String,
}

impl Default for FrameConfiguration {
    fn default() -> Self {
        Self {
            style: FrameStyle::None,
            theme: FrameTheme::default(),
            url: "Cap.so".to_string(),
            title: String::new(),
        }
    }
}

impl FrameConfiguration {
    pub fn active_style(config: Option<&FrameConfiguration>) -> FrameStyle {
        config.map(|f| f.style).unwrap_or(FrameStyle::None)
    }

    pub fn is_active(&self) -> bool {
        self.style != FrameStyle::None
    }
}

/// Draws a MacBook notch over the recording. Nothing here is inferred from the
/// video: a finished recording carries no evidence of the panel it came from.
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotchConfiguration {
    pub enabled: bool,
    /// Manual placement, as fractions of the video. Each `None` falls back to
    /// the geometry measured at capture time, else [`DEFAULT_MACBOOK_NOTCH`].
    pub x: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
}

/// Notch of a 14" MacBook Pro, measured via `NSScreen` on a 1512x982pt display.
///
/// Only a starting point for placing one by hand on recordings that carry no
/// measurements of their own. The cutout is physically the same size across
/// MacBook models but the panels are not, so this reads a little wide on
/// 15"/16" machines until adjusted.
pub const DEFAULT_MACBOOK_NOTCH: DisplayNotch = DisplayNotch {
    x: 0.438_492_063_492_063_5,
    width: 0.122_354_497_354_497_35,
    height: 0.032_586_558_044_806_514,
};

impl NotchConfiguration {
    /// Notch rect to draw, in fractions of the recorded video, or `None` when
    /// the overlay is switched off.
    pub fn resolve(&self, recorded: Option<DisplayNotch>) -> Option<DisplayNotch> {
        if !self.enabled {
            return None;
        }

        let base = recorded.unwrap_or(DEFAULT_MACBOOK_NOTCH);

        let width = self.width.unwrap_or(base.width).clamp(0.0, 1.0);
        let height = self.height.unwrap_or(base.height).clamp(0.0, 1.0);
        if width <= 0.0 || height <= 0.0 {
            return None;
        }

        let x = self.x.unwrap_or(base.x).clamp(0.0, 1.0 - width);

        Some(DisplayNotch { x, width, height })
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct BackgroundConfiguration {
    pub source: BackgroundSource,
    pub blur: f64,
    pub padding: f64,
    /// Absent in every project saved before the setting existed, which keeps
    /// their framing. Skipped when proportional so those files round-trip
    /// unchanged.
    #[serde(skip_serializing_if = "PaddingMode::is_proportional")]
    pub padding_mode: PaddingMode,
    pub rounding: f64,
    pub rounding_type: CornerStyle,
    pub inset: u32,
    pub crop: Option<Crop>,
    /// Normalized (0-1) center of the display rect in output-frame space.
    /// `None` keeps the display centered. When a frame is active this is the
    /// center of the framed card (chrome included), not the bare video.
    pub display_position: Option<XY<f64>>,
    pub shadow: f32,
    pub advanced_shadow: Option<ShadowConfiguration>,
    pub border: Option<BorderConfiguration>,
    /// Decorative frame around the recording. `None` (or `FrameStyle::None`)
    /// renders the bare video exactly as before the feature existed.
    pub frame: Option<FrameConfiguration>,
    /// Redraws the recording device's physical notch over the capture. Distinct
    /// from `frame`: the decorative MacBook style is a mockup, this restores
    /// something the capture really did hide, and the two are independent.
    pub notch: Option<NotchConfiguration>,
}

impl Default for BorderConfiguration {
    fn default() -> Self {
        Self {
            enabled: false,
            width: 5.0,
            color: [255, 255, 255], // White
            opacity: 80.0,          // 80% opacity
        }
    }
}

impl Default for BackgroundConfiguration {
    fn default() -> Self {
        Self {
            source: BackgroundSource::default(),
            blur: 0.0,
            padding: 0.0,
            padding_mode: PaddingMode::default(),
            rounding: 0.0,
            rounding_type: CornerStyle::default(),
            inset: 0,
            crop: None,
            display_position: None,
            shadow: 73.6,
            advanced_shadow: Some(ShadowConfiguration::default()),
            border: None, // Border is disabled by default for backwards compatibility
            frame: None,  // No decorative frame by default
            notch: None,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub enum CameraXPosition {
    Left,
    Center,
    #[default]
    Right,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub enum CameraYPosition {
    Top,
    #[default]
    Bottom,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CameraPosition {
    pub x: CameraXPosition,
    pub y: CameraYPosition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type, Default)]
#[serde(rename_all = "camelCase")]
pub enum BackgroundBlurMode {
    #[default]
    Off,
    Light,
    Heavy,
    Remove,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct BackgroundBlurConfig {
    pub mode: BackgroundBlurMode,
}

impl BackgroundBlurConfig {
    pub fn removes_background(&self) -> bool {
        cfg!(target_os = "macos") && self.mode == BackgroundBlurMode::Remove
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.mode,
            BackgroundBlurMode::Light | BackgroundBlurMode::Heavy
        ) || self.removes_background()
    }
}

impl Default for BackgroundBlurConfig {
    fn default() -> Self {
        Self {
            mode: BackgroundBlurMode::Off,
        }
    }
}

/// Parametric color grade for a single layer (screen or camera). Every field
/// except `intensity` has 0 as its identity, so a default struct renders
/// exactly like no grade at all. Adjustment fields are normalized: -1..1 for
/// bipolar controls, 0..1 for unipolar ones.
#[derive(Type, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ColorCorrection {
    /// UI preset id ("none", "cinematic", ..., or "custom"). The renderer
    /// ignores this; the numeric fields below are the source of truth.
    pub preset: String,
    /// 0..1 master strength applied to every adjustment except `grain`,
    /// which has its own dedicated control.
    pub intensity: f32,
    /// -1..1, full scale is ±1.5 stops.
    pub exposure: f32,
    /// -1..1 around a mid-gray pivot.
    pub contrast: f32,
    /// -1..1; -1 is grayscale.
    pub saturation: f32,
    /// -1..1; positive warms, negative cools.
    pub temperature: f32,
    /// -1..1; positive shifts magenta, negative green.
    pub tint: f32,
    /// 0..1 lifted-blacks film fade.
    pub fade: f32,
    /// -1..1 teal-shadows/orange-highlights split toning (negative reverses).
    pub split_tone: f32,
    /// 0..1 edge darkening within the layer's own rect.
    pub vignette: f32,
    /// 0..1 animated film grain.
    pub grain: f32,
}

impl ColorCorrection {
    pub const PRESET_NONE: &'static str = "none";
}

impl Default for ColorCorrection {
    fn default() -> Self {
        Self {
            preset: Self::PRESET_NONE.to_string(),
            intensity: 1.0,
            exposure: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            temperature: 0.0,
            tint: 0.0,
            fade: 0.0,
            split_tone: 0.0,
            vignette: 0.0,
            grain: 0.0,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ColorCorrectionConfiguration {
    pub screen: ColorCorrection,
    pub camera: ColorCorrection,
    /// Whether the screen grade also covers the rendered cursor. On by
    /// default so the pointer reads as part of the graded footage; off keeps
    /// it crisp for legibility over vignettes and grain.
    pub grade_cursor: bool,
}

impl Default for ColorCorrectionConfiguration {
    fn default() -> Self {
        Self {
            screen: ColorCorrection::default(),
            camera: ColorCorrection::default(),
            grade_cursor: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", default)]
pub struct Camera {
    pub hide: bool,
    pub mirror: bool,
    pub position: CameraPosition,
    /// Normalized (0-1) center of the camera rect in output-frame space.
    /// Overrides `position` when set.
    pub manual_position: Option<XY<f64>>,
    pub size: f32,
    #[serde(alias = "zoom_size")]
    pub zoom_size: Option<f32>,
    pub rounding: f32,
    pub shadow: f32,
    #[serde(alias = "advanced_shadow")]
    pub advanced_shadow: Option<ShadowConfiguration>,
    pub shape: CameraShape,
    #[serde(alias = "rounding_type")]
    pub rounding_type: CornerStyle,
    #[serde(default = "Camera::default_scale_during_zoom")]
    pub scale_during_zoom: f32,
    #[serde(default)]
    pub background_blur: BackgroundBlurConfig,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type, Default)]
#[serde(rename_all = "camelCase")]
pub enum CameraShape {
    #[default]
    Square,
    Source,
}

impl Camera {
    pub fn default_zoom_size() -> f32 {
        60.0
    }

    fn default_rounding() -> f32 {
        100.0
    }

    fn default_scale_during_zoom() -> f32 {
        0.7
    }
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            hide: false,
            mirror: false,
            position: CameraPosition::default(),
            manual_position: None,
            size: 30.0,
            zoom_size: Some(Self::default_zoom_size()),
            rounding: Self::default_rounding(),
            shadow: 62.5,
            advanced_shadow: Some(ShadowConfiguration {
                size: 33.9,
                opacity: 44.2,
                blur: 10.5,
            }),
            shape: CameraShape::Square,
            rounding_type: CornerStyle::default(),
            scale_during_zoom: Self::default_scale_during_zoom(),
            background_blur: BackgroundBlurConfig::default(),
        }
    }
}

impl Default for ShadowConfiguration {
    fn default() -> Self {
        Self {
            size: 14.4,
            opacity: 68.1,
            blur: 3.8,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub enum StereoMode {
    #[default]
    Stereo,
    MonoL,
    MonoR,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum VoiceIsolation {
    Light,
    #[default]
    Balanced,
    Strong,
}

impl VoiceIsolation {
    pub fn strength(self) -> f32 {
        match self {
            Self::Light => 0.7,
            Self::Balanced => 0.9,
            Self::Strong => 0.98,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioConfiguration {
    pub mute: bool,
    pub improve: bool,
    pub isolation: VoiceIsolation,
    pub mic_volume_db: f32,
    pub mic_stereo_mode: StereoMode,
    pub system_volume_db: f32,
}

impl Default for AudioConfiguration {
    fn default() -> Self {
        Self {
            mute: false,
            improve: false,
            isolation: VoiceIsolation::default(),
            mic_volume_db: 0.0,
            mic_stereo_mode: StereoMode::default(),
            system_volume_db: 0.0,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum VoiceEqPreset {
    #[default]
    Natural,
    Clear,
    Warm,
    Bright,
    Broadcast,
    Custom,
}

impl VoiceEqPreset {
    pub const ALL: [Self; 5] = [
        Self::Natural,
        Self::Clear,
        Self::Warm,
        Self::Bright,
        Self::Broadcast,
    ];
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum VoiceDeclick {
    #[default]
    Off,
    Light,
    Strong,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VoiceEqBand {
    pub hz: f32,
    pub gain_db: f32,
    #[serde(default = "VoiceEqBand::default_q")]
    pub q: f32,
}

impl VoiceEqBand {
    const fn new(hz: f32, gain_db: f32, q: f32) -> Self {
        Self { hz, gain_db, q }
    }

    fn default_q() -> f32 {
        1.0
    }

    fn sanitized(self, kind: VoiceEqBandKind, fallback: Self) -> Self {
        Self {
            hz: clamp_finite(self.hz, kind.hz_range(), fallback.hz),
            gain_db: clamp_finite(self.gain_db, VoiceEq::GAIN_RANGE, fallback.gain_db),
            q: clamp_finite(self.q, VoiceEq::Q_RANGE, fallback.q),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VoiceEqBandKind {
    Low,
    LowMid,
    HighMid,
    High,
}

impl VoiceEqBandKind {
    pub const ALL: [Self; 4] = [Self::Low, Self::LowMid, Self::HighMid, Self::High];

    pub fn hz_range(self) -> (f32, f32) {
        match self {
            Self::Low => (40.0, 600.0),
            Self::LowMid => (100.0, 2_000.0),
            Self::HighMid => (600.0, 10_000.0),
            Self::High => (2_000.0, 16_000.0),
        }
    }

    pub fn is_shelf(self) -> bool {
        matches!(self, Self::Low | Self::High)
    }
}

/// `enabled` bypasses the EQ without losing it; de-click runs on its own
/// switch.
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceEq {
    pub enabled: bool,
    pub preset: VoiceEqPreset,
    pub high_pass: bool,
    pub high_pass_hz: f32,
    pub low: VoiceEqBand,
    pub low_mid: VoiceEqBand,
    pub high_mid: VoiceEqBand,
    pub high: VoiceEqBand,
    pub declick: VoiceDeclick,
}

impl Default for VoiceEq {
    fn default() -> Self {
        Self::from_preset(VoiceEqPreset::Natural)
    }
}

impl VoiceEq {
    pub const GAIN_RANGE: (f32, f32) = (-12.0, 12.0);
    pub const Q_RANGE: (f32, f32) = (0.3, 4.0);
    pub const HIGH_PASS_RANGE: (f32, f32) = (20.0, 300.0);

    pub fn from_preset(preset: VoiceEqPreset) -> Self {
        let (high_pass_hz, low, low_mid, high_mid, high) = match preset {
            VoiceEqPreset::Natural | VoiceEqPreset::Custom => (
                80.0,
                VoiceEqBand::new(150.0, 0.0, 0.7),
                VoiceEqBand::new(300.0, -2.0, 1.0),
                VoiceEqBand::new(3_500.0, 1.5, 0.8),
                VoiceEqBand::new(10_000.0, 0.0, 0.7),
            ),
            VoiceEqPreset::Clear => (
                90.0,
                VoiceEqBand::new(150.0, -1.5, 0.7),
                VoiceEqBand::new(320.0, -3.0, 1.2),
                VoiceEqBand::new(3_500.0, 3.5, 0.9),
                VoiceEqBand::new(10_000.0, 2.0, 0.7),
            ),
            VoiceEqPreset::Warm => (
                70.0,
                VoiceEqBand::new(160.0, 3.0, 0.7),
                VoiceEqBand::new(400.0, -1.0, 1.0),
                VoiceEqBand::new(3_000.0, 1.0, 0.8),
                VoiceEqBand::new(9_000.0, -2.0, 0.7),
            ),
            VoiceEqPreset::Bright => (
                100.0,
                VoiceEqBand::new(180.0, -2.0, 0.7),
                VoiceEqBand::new(350.0, -2.0, 1.0),
                VoiceEqBand::new(4_500.0, 3.0, 0.8),
                VoiceEqBand::new(10_000.0, 4.5, 0.7),
            ),
            VoiceEqPreset::Broadcast => (
                80.0,
                VoiceEqBand::new(110.0, 3.5, 0.7),
                VoiceEqBand::new(380.0, -3.5, 1.4),
                VoiceEqBand::new(2_800.0, 3.0, 1.0),
                VoiceEqBand::new(9_000.0, 2.5, 0.7),
            ),
        };
        Self {
            enabled: true,
            preset,
            high_pass: true,
            high_pass_hz,
            low,
            low_mid,
            high_mid,
            high,
            declick: VoiceDeclick::Off,
        }
    }

    pub fn with_preset(self, preset: VoiceEqPreset) -> Self {
        Self {
            enabled: self.enabled,
            declick: self.declick,
            ..Self::from_preset(preset)
        }
    }

    pub fn band(&self, kind: VoiceEqBandKind) -> VoiceEqBand {
        match kind {
            VoiceEqBandKind::Low => self.low,
            VoiceEqBandKind::LowMid => self.low_mid,
            VoiceEqBandKind::HighMid => self.high_mid,
            VoiceEqBandKind::High => self.high,
        }
    }

    pub fn band_mut(&mut self, kind: VoiceEqBandKind) -> &mut VoiceEqBand {
        match kind {
            VoiceEqBandKind::Low => &mut self.low,
            VoiceEqBandKind::LowMid => &mut self.low_mid,
            VoiceEqBandKind::HighMid => &mut self.high_mid,
            VoiceEqBandKind::High => &mut self.high,
        }
    }

    pub fn sanitized(&self) -> Self {
        let fallback = Self::from_preset(self.preset);
        let mut clean = *self;
        clean.high_pass_hz = clamp_finite(
            self.high_pass_hz,
            Self::HIGH_PASS_RANGE,
            fallback.high_pass_hz,
        );
        for kind in VoiceEqBandKind::ALL {
            *clean.band_mut(kind) = self.band(kind).sanitized(kind, fallback.band(kind));
        }
        clean
    }

    pub fn shapes_tone(&self) -> bool {
        self.enabled
            && (self.high_pass
                || VoiceEqBandKind::ALL
                    .iter()
                    .any(|kind| self.sanitized().band(*kind).gain_db.abs() >= 0.01))
    }

    pub fn is_active(&self) -> bool {
        self.shapes_tone() || self.declick != VoiceDeclick::Off
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CursorType {
    #[default]
    Auto,
    // Legacy, unused by the renderer; kept so old configs keep loading.
    Pointer,
    Circle,
    #[serde(rename = "macos")]
    MacOS,
    #[serde(rename = "tahoe")]
    MacOSTahoe,
    Windows,
}

impl CursorType {
    /// The asset family an explicit selection forces; `None` renders exactly
    /// what was recorded.
    pub fn family(&self) -> Option<CursorFamily> {
        match self {
            Self::MacOS => Some(CursorFamily::MacOS),
            Self::MacOSTahoe => Some(CursorFamily::MacOSTahoe),
            Self::Windows => Some(CursorFamily::Windows),
            Self::Auto | Self::Pointer | Self::Circle => None,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CursorRippleConfig {
    pub enabled: bool,
    pub color: Color,
    pub strength: f32,
    pub size: f32,
    pub duration: f32,
}

impl Default for CursorRippleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            color: [71, 133, 255],
            strength: Self::DEFAULT_STRENGTH,
            size: Self::DEFAULT_SIZE,
            duration: Self::DEFAULT_DURATION,
        }
    }
}

impl CursorRippleConfig {
    pub const DEFAULT_STRENGTH: f32 = 0.7;
    pub const DEFAULT_SIZE: f32 = 1.0;
    pub const DEFAULT_DURATION: f32 = 0.6;

    pub const STRENGTH_RANGE: (f32, f32) = (0.0, 1.0);
    pub const SIZE_RANGE: (f32, f32) = (0.25, 3.0);
    pub const DURATION_RANGE: (f32, f32) = (0.2, 1.5);

    pub fn strength_clamped(&self) -> f32 {
        clamp_finite(self.strength, Self::STRENGTH_RANGE, Self::DEFAULT_STRENGTH)
    }

    pub fn size_clamped(&self) -> f32 {
        clamp_finite(self.size, Self::SIZE_RANGE, Self::DEFAULT_SIZE)
    }

    pub fn duration_clamped(&self) -> f32 {
        clamp_finite(self.duration, Self::DURATION_RANGE, Self::DEFAULT_DURATION)
    }
}

fn clamp_finite(value: f32, range: (f32, f32), fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(range.0, range.1)
    } else {
        fallback
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CursorAnimationStyle {
    Slow,
    Smooth,
    #[default]
    #[serde(alias = "regular", alias = "quick", alias = "rapid")]
    Mellow,
    Fast,
    Custom,
}

/// How the smoothed cursor follows the recorded pointer.
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CursorFollow {
    /// The spring samples the pointer ahead by its own lag, so the cursor
    /// sits on the pointer while it moves.
    #[default]
    OnPointer,
    /// The spring chases the pointer without that lead, so on a free glide
    /// the cursor trails it by the spring's own lag and settles softly. Ahead
    /// of each press, release, drag sample and shape or hover change the
    /// target runs ahead in time (and the spring speeds up if that is not
    /// enough) so the cursor still meets the pointer there.
    Trailing,
}

/// How the cursor reacts to a mouse button.
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CursorPressAnimation {
    /// Shrinks to 80% over the 130 ms before a press and grows back over the
    /// 130 ms after the release.
    #[default]
    Quick,
    /// Eases to 90% on the cursor's own spring once a press is up to 500 ms
    /// away, holds there while a button is down, and springs back to full
    /// size as the release comes up.
    Held,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct CursorSmoothingPreset {
    pub tension: f32,
    pub mass: f32,
    pub friction: f32,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ClickSpringConfig {
    pub tension: f32,
    pub mass: f32,
    pub friction: f32,
}

impl Default for ClickSpringConfig {
    fn default() -> Self {
        Self {
            tension: 530.0,
            mass: 1.0,
            friction: 40.0,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScreenMovementSpring {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
    /// Starts each zoom-in this far ahead of its segment so the zoom has
    /// landed when the segment begins. Off unless chosen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start_zooms_early: bool,
}

impl Default for ScreenMovementSpring {
    fn default() -> Self {
        Self {
            stiffness: 200.0,
            damping: 40.0,
            mass: 2.25,
            start_zooms_early: false,
        }
    }
}

/// Export and paused-preview enhancement of the screen recording: debanding
/// and an edge-aware upscale of magnified content.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenEnhancement {
    pub enabled: bool,
    pub strength: f32,
}

impl ScreenEnhancement {
    pub const DEFAULT_STRENGTH: f32 = 0.5;

    pub const fn on() -> Self {
        Self {
            enabled: true,
            strength: Self::DEFAULT_STRENGTH,
        }
    }

    pub fn effective_strength(&self) -> f32 {
        if self.enabled && self.strength.is_finite() {
            self.strength.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

impl Default for ScreenEnhancement {
    fn default() -> Self {
        Self {
            enabled: false,
            strength: Self::DEFAULT_STRENGTH,
        }
    }
}

impl ScreenMovementSpring {
    /// How far ahead of its segment an early zoom starts moving.
    pub const EARLY_START_SECS: f64 = 0.35;

    /// New projects' zoom motion: critically damped, reaching 50% of a zoom
    /// in 123 ms and 90% in 290 ms, with no overshoot.
    pub const NEW_PROJECT: Self = Self {
        stiffness: 286.0,
        damping: 42.2,
        mass: 1.5,
        start_zooms_early: false,
    };
}

impl CursorAnimationStyle {
    pub fn preset(self) -> Option<CursorSmoothingPreset> {
        match self {
            Self::Slow => Some(CursorSmoothingPreset {
                tension: 200.0,
                mass: 2.25,
                friction: 40.0,
            }),
            Self::Smooth => Some(CursorSmoothingPreset {
                tension: 80.0,
                mass: 2.5,
                friction: 28.0,
            }),
            Self::Mellow => Some(CursorSmoothingPreset {
                tension: 470.0,
                mass: 3.0,
                friction: 70.0,
            }),
            Self::Fast => Some(CursorSmoothingPreset {
                tension: 380.0,
                mass: 1.0,
                friction: 30.0,
            }),
            Self::Custom => None,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct CursorConfiguration {
    pub hide: bool,
    pub hide_when_idle: bool,
    pub hide_when_idle_delay: f32,
    pub size: u32,
    r#type: CursorType,
    pub animation_style: CursorAnimationStyle,
    pub tension: f32,
    pub mass: f32,
    pub friction: f32,
    pub raw: bool,
    pub motion_blur: f32,
    pub use_svg: bool,
    #[serde(default = "CursorConfiguration::default_rotation_amount")]
    pub rotation_amount: f32,
    #[serde(default)]
    pub base_rotation: f32,
    #[serde(default)]
    pub click_spring: Option<ClickSpringConfig>,
    #[serde(default)]
    pub stop_movement_in_last_seconds: Option<f32>,
    #[serde(default)]
    pub ripple: CursorRippleConfig,
    /// The cursor meets the recorded pointer at presses, releases, drags and
    /// shape changes. New projects turn it on; configs saved without the field
    /// keep the plain spring they were made with.
    #[serde(default)]
    pub interaction_anchors: bool,
    /// Also meet the pointer where the UI under it visibly reacts, found by
    /// analysing the screen video in the background while the editor is open
    /// and idle. New projects turn it on; configs saved without the field
    /// keep it off.
    #[serde(default)]
    pub hover_anchors: bool,
    pub click_sounds: bool,
    pub click_sound_type: ClickSoundType,
    pub click_sound_volume: f32,
    /// Configs saved without the field keep the cursor on the pointer.
    #[serde(default)]
    pub follow: CursorFollow,
    /// Configs saved without the field keep the quick press animation.
    #[serde(default)]
    pub press_animation: CursorPressAnimation,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum ClickSoundType {
    #[default]
    Mouse,
    Trackpad,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum KeySoundType {
    #[default]
    Mechanical,
    Deep,
    Laptop,
    Typewriter,
}

pub const DEFAULT_INPUT_SOUND_VOLUME: f32 = 0.6;

impl Default for CursorConfiguration {
    fn default() -> Self {
        let animation_style = CursorAnimationStyle::default();
        let mut config = Self {
            hide: false,
            hide_when_idle: false,
            hide_when_idle_delay: Self::default_hide_when_idle_delay(),
            size: 100,
            r#type: CursorType::default(),
            animation_style,
            tension: 470.0,
            mass: 3.0,
            friction: 70.0,
            raw: false,
            // Matches default_screen_motion_blur (the editor drives both
            // fields with one slider, and load() re-couples them).
            motion_blur: 1.0,
            use_svg: true,
            rotation_amount: Self::default_rotation_amount(),
            base_rotation: 0.0,
            click_spring: None,
            stop_movement_in_last_seconds: None,
            ripple: CursorRippleConfig::default(),
            interaction_anchors: true,
            hover_anchors: true,
            click_sounds: false,
            click_sound_type: ClickSoundType::default(),
            click_sound_volume: DEFAULT_INPUT_SOUND_VOLUME,
            follow: CursorFollow::OnPointer,
            press_animation: CursorPressAnimation::Quick,
        };

        if let Some(preset) = animation_style.preset() {
            config.tension = preset.tension;
            config.mass = preset.mass;
            config.friction = preset.friction;
        }

        config
    }
}
impl CursorConfiguration {
    fn default_hide_when_idle_delay() -> f32 {
        2.0
    }

    fn default_rotation_amount() -> f32 {
        0.15
    }

    pub fn cursor_type(&self) -> &CursorType {
        &self.r#type
    }
    pub fn with_size(mut self, size: u32) -> Self {
        self.size = size;
        self
    }

    pub fn set_cursor_type(&mut self, cursor_type: CursorType) {
        self.r#type = cursor_type;
    }

    pub fn click_spring_config(&self) -> ClickSpringConfig {
        self.click_spring.unwrap_or_default()
    }

    /// New projects' cursor size: the arrow stands about 49 pt tall on a
    /// 982 pt tall display.
    pub const NEW_PROJECT_SIZE: u32 = 127;

    /// New projects' cursor spring: quick to respond, lightly damped, and
    /// kept from overshooting by the trailing follow's clamp.
    pub const NEW_PROJECT_SPRING: CursorSmoothingPreset = CursorSmoothingPreset {
        tension: 125.0,
        mass: 1.5,
        friction: 12.0,
    };

    /// The cursor new projects start with: larger, trailing the pointer on a
    /// soft spring, and holding a gentle press while a button is down.
    pub fn for_new_project() -> Self {
        let spring = Self::NEW_PROJECT_SPRING;
        Self {
            size: Self::NEW_PROJECT_SIZE,
            animation_style: CursorAnimationStyle::Custom,
            tension: spring.tension,
            mass: spring.mass,
            friction: spring.friction,
            follow: CursorFollow::Trailing,
            press_animation: CursorPressAnimation::Held,
            ..Self::default()
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct HotkeysConfiguration {
    show: bool,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TimelineSegment {
    #[serde(default, rename = "recordingSegment")]
    pub recording_clip: u32,
    #[serde(deserialize_with = "deserialize_timescale")]
    pub timescale: f64,
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_audio_mode: Option<ClipSpeedAudioMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_cursor: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_eq: Option<VoiceEq>,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ClipSpeedAudioMode {
    #[default]
    Mute,
    MaintainPitch,
    MatchSpeed,
}

// Real clips end at or within rounding of their recording's end. One that
// runs on far past it (a damaged project) would make export render billions
// of frames and the editor precompute zoom for all of them.
pub const MAX_CLIP_OVERRUN_SECS: f64 = 60.0;

/// Pulls back the end of any timeline clip that runs more than a minute past
/// its recording segment (`recording_durations[i]`, in seconds).
pub fn clamp_timeline_to_sources(project: &mut ProjectConfiguration, recording_durations: &[f64]) {
    let Some(timeline) = project.timeline.as_mut() else {
        return;
    };
    for segment in &mut timeline.segments {
        let Some(&duration) = recording_durations.get(segment.recording_clip as usize) else {
            continue;
        };
        if duration.is_finite() && duration > 0.0 && segment.end > duration + MAX_CLIP_OVERRUN_SECS
        {
            segment.end = duration.max(segment.start);
        }
    }
}

// Clip speeds are 0.25x to 8x in the editor. A damaged project's zero,
// non-finite or vanishingly small speed stretches the clip toward infinite
// duration and hangs playback and export, so it reads as normal speed.
const MIN_TIMESCALE: f64 = 0.01;

fn deserialize_timescale<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<f64, D::Error> {
    let timescale = f64::deserialize(deserializer)?;
    Ok(if timescale.is_finite() && timescale >= MIN_TIMESCALE {
        timescale
    } else {
        1.0
    })
}

impl TimelineSegment {
    pub fn hides_cursor(&self) -> bool {
        self.hide_cursor.unwrap_or(false)
    }

    pub fn active_voice_eq(&self) -> Option<VoiceEq> {
        self.voice_eq
            .filter(VoiceEq::is_active)
            .map(|voice_eq| voice_eq.sanitized())
    }

    /// Whether this clip's own audio is silent: a clip at normal speed only
    /// when muted outright, a sped-up or slowed one unless its audio was
    /// kept, and any clip whose speed is outside what audio can follow.
    pub fn speed_audio_muted(&self) -> bool {
        if !self.timescale.is_finite() || !(0.25..=8.0).contains(&self.timescale) {
            return true;
        }
        if (self.timescale - 1.0).abs() < f64::EPSILON {
            self.speed_audio_mode == Some(ClipSpeedAudioMode::Mute)
        } else {
            self.speed_audio_mode.unwrap_or_default() == ClipSpeedAudioMode::Mute
        }
    }

    pub fn volume(&self) -> f64 {
        self.volume
            .filter(|volume| volume.is_finite())
            .unwrap_or(1.0)
            .clamp(0.0, 2.0)
    }

    fn interpolate_time(&self, tick: f64) -> Option<f64> {
        if tick > self.duration() {
            None
        } else {
            Some(self.start + tick * self.timescale)
        }
    }

    /// in seconds
    pub fn duration(&self) -> f64 {
        (self.end - self.start) / self.timescale
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, Copy)]
#[serde(rename_all = "kebab-case")]
pub enum GlideDirection {
    #[default]
    None,
    Left,
    Right,
    Up,
    Down,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ZoomSegment {
    pub start: f64,
    pub end: f64,
    pub amount: f64,
    pub mode: ZoomMode,
    #[serde(default)]
    pub glide_direction: GlideDirection,
    #[serde(default = "ZoomSegment::default_glide_speed")]
    pub glide_speed: f64,
    #[serde(default)]
    pub instant_animation: bool,
    #[serde(default = "ZoomSegment::default_edge_snap_ratio")]
    pub edge_snap_ratio: f64,
    /// How fast the camera moves into this zoom, as a multiple of the
    /// project's zoom spring: 0.5 takes twice as long, 2.0 half as long.
    /// Written only when it differs from 1.0, so default segments save
    /// exactly as before.
    #[serde(
        default = "ZoomSegment::default_transition_speed",
        deserialize_with = "ZoomSegment::read_transition_speed",
        skip_serializing_if = "ZoomSegment::is_default_transition_speed"
    )]
    pub in_speed: f64,
    /// The same for the move back out to the full frame.
    #[serde(
        default = "ZoomSegment::default_transition_speed",
        deserialize_with = "ZoomSegment::read_transition_speed",
        skip_serializing_if = "ZoomSegment::is_default_transition_speed"
    )]
    pub out_speed: f64,
    /// Cuts into the zoom with no transition. `instant_animation` is both
    /// sides at once and is what released versions read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub instant_in: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub instant_out: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub separate_transition_speeds: bool,
}

/// The move into a zoom segment or the move back out of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomSide {
    In,
    Out,
}

impl ZoomSegment {
    pub const TRANSITION_SPEED_SLOW: f64 = 0.5;
    pub const TRANSITION_SPEED_NORMAL: f64 = 1.0;
    pub const TRANSITION_SPEED_FAST: f64 = 2.0;
    pub const TRANSITION_SPEED_MIN: f64 = 0.25;
    pub const TRANSITION_SPEED_MAX: f64 = 4.0;
    /// A stored speed this close to normal plays as normal. A file carrying
    /// 1.0000001 is not asking for a speed, and one zoom with a speed changes
    /// how every pair of zooms in the project meets.
    const TRANSITION_SPEED_NORMAL_WITHIN: f64 = 1e-4;

    pub fn default_transition_speed() -> f64 {
        Self::TRANSITION_SPEED_NORMAL
    }

    // serde_json writes a non-finite number as `null`, which a plain f64
    // field then refuses to read and the whole project fails to open. Such a
    // speed plays as normal, so it is left out of the file instead.
    fn is_default_transition_speed(speed: &f64) -> bool {
        !speed.is_finite() || *speed == Self::TRANSITION_SPEED_NORMAL
    }

    fn read_transition_speed<'de, D>(deserializer: D) -> Result<f64, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Ok(lenient_option(deserializer)?.unwrap_or(Self::TRANSITION_SPEED_NORMAL))
    }

    fn effective_transition_speed(speed: f64) -> f64 {
        if !speed.is_finite()
            || (speed - Self::TRANSITION_SPEED_NORMAL).abs() < Self::TRANSITION_SPEED_NORMAL_WITHIN
        {
            return Self::TRANSITION_SPEED_NORMAL;
        }
        speed.clamp(Self::TRANSITION_SPEED_MIN, Self::TRANSITION_SPEED_MAX)
    }

    pub fn transition_speed(&self, side: ZoomSide) -> f64 {
        Self::effective_transition_speed(match side {
            ZoomSide::In => self.in_speed,
            ZoomSide::Out => self.out_speed,
        })
    }

    /// Both sides cut, the way released versions play `instant_animation`.
    pub fn cuts_both_sides(&self) -> bool {
        self.instant_animation || (self.instant_in && self.instant_out)
    }

    pub fn cuts(&self, side: ZoomSide) -> bool {
        self.instant_animation
            || match side {
                ZoomSide::In => self.instant_in,
                ZoomSide::Out => self.instant_out,
            }
    }

    /// Sets one side to cut or to ease. Both sides cutting is always stored
    /// as `instant_animation` alone, so it plays the same in every version
    /// and one choice never has two stored forms.
    pub fn set_cut(&mut self, side: ZoomSide, cut: bool) {
        let (cut_in, cut_out) = match side {
            ZoomSide::In => (cut, self.cuts(ZoomSide::Out)),
            ZoomSide::Out => (self.cuts(ZoomSide::In), cut),
        };
        self.instant_animation = cut_in && cut_out;
        self.instant_in = cut_in && !cut_out;
        self.instant_out = cut_out && !cut_in;
    }

    pub fn transition_speeds_separate(&self) -> bool {
        self.separate_transition_speeds
            || self.transition_speed(ZoomSide::In) != self.transition_speed(ZoomSide::Out)
            || self.cuts(ZoomSide::In) != self.cuts(ZoomSide::Out)
    }

    pub fn set_transition_speeds_separate(&mut self, separate: bool) -> bool {
        if self.separate_transition_speeds == separate
            && self.transition_speeds_separate() == separate
        {
            return false;
        }
        self.separate_transition_speeds = separate;
        if !separate {
            self.set_transition_speed(ZoomSide::Out, self.transition_speed(ZoomSide::In));
            self.set_cut(ZoomSide::Out, self.cuts(ZoomSide::In));
        }
        true
    }

    pub fn set_transition_speed(&mut self, side: ZoomSide, speed: f64) {
        match side {
            ZoomSide::In => self.in_speed = speed,
            ZoomSide::Out => self.out_speed = speed,
        }
    }

    fn default_glide_speed() -> f64 {
        0.5
    }

    fn default_edge_snap_ratio() -> f64 {
        0.25
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum ZoomMode {
    Auto,
    Manual { x: f32, y: f32 },
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase")]
pub enum MaskKind {
    Sensitive,
    Highlight,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaskEffectContract {
    pub blur_encoding_offset: f64,
    pub solid_encoding_offset: f64,
    pub default_amount: f64,
    pub min_amount: f64,
    pub max_amount: f64,
}

static MASK_EFFECT_CONTRACT: LazyLock<MaskEffectContract> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../mask-effects.json"))
        .expect("embedded mask effect contract must be valid JSON")
});

pub fn mask_effect_contract() -> &'static MaskEffectContract {
    &MASK_EFFECT_CONTRACT
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MaskScalarKeyframe {
    pub time: f64,
    pub value: f64,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MaskVectorKeyframe {
    pub time: f64,
    pub x: f64,
    pub y: f64,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct MaskKeyframes {
    #[serde(default)]
    pub position: Vec<MaskVectorKeyframe>,
    #[serde(default)]
    pub size: Vec<MaskVectorKeyframe>,
    #[serde(default)]
    pub intensity: Vec<MaskScalarKeyframe>,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct MaskSegment {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub track: u32,
    #[serde(default = "MaskSegment::default_enabled")]
    pub enabled: bool,
    pub mask_type: MaskKind,
    pub center: XY<f64>,
    pub size: XY<f64>,
    #[serde(default)]
    pub feather: f64,
    #[serde(default = "MaskSegment::default_opacity")]
    pub opacity: f64,
    #[serde(default = "MaskSegment::default_pixelation")]
    pub pixelation: f64,
    #[serde(default)]
    pub darkness: f64,
    #[serde(default = "MaskSegment::default_fade_duration")]
    pub fade_duration: f64,
    #[serde(default)]
    pub keyframes: MaskKeyframes,
}

impl MaskSegment {
    fn default_enabled() -> bool {
        true
    }

    fn default_opacity() -> f64 {
        1.0
    }

    fn default_pixelation() -> f64 {
        mask_effect_contract().default_amount
    }

    fn default_fade_duration() -> f64 {
        0.15
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TextAlign {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TextAnimation {
    None,
    #[default]
    Fade,
    SlideUp,
    SlideDown,
    SlideLeft,
    SlideRight,
    Pop,
    Zoom,
    Bounce,
    Wipe,
    Words,
    Letters,
    Tracking,
    Typewriter,
}

/// How a text segment's optional background hugs the text.
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TextBackgroundStyle {
    /// One rounded rectangle behind the whole block.
    #[default]
    Box,
    /// A capsule: half-height radius and wider side padding.
    Pill,
    /// A marker stroke per laid-out line, hugging each line's ink.
    Highlight,
}

/// How a text segment shares the frame with the display recording. The
/// variants name where the TEXT sits; the display card makes room for it.
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TextLayout {
    /// Text draws over the untouched display (the original behavior).
    #[default]
    Overlay,
    /// The display card shrinks and fades away; text owns the frame.
    Fullscreen,
    /// Text in the left half, display card contained in the right half.
    SplitLeft,
    /// Text in the right half, display card contained in the left half.
    SplitRight,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TextSegment {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub track: u32,
    #[serde(default = "TextSegment::default_enabled")]
    pub enabled: bool,
    #[serde(default = "TextSegment::default_content")]
    pub content: String,
    #[serde(default = "TextSegment::default_center")]
    pub center: XY<f64>,
    #[serde(default = "TextSegment::default_size")]
    pub size: XY<f64>,
    #[serde(default = "TextSegment::default_font_family")]
    pub font_family: String,
    #[serde(default = "TextSegment::default_font_size")]
    pub font_size: f32,
    #[serde(default = "TextSegment::default_font_weight")]
    pub font_weight: f32,
    #[serde(default)]
    pub italic: bool,
    #[serde(default = "TextSegment::default_color")]
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    #[serde(default)]
    pub background_style: TextBackgroundStyle,
    #[serde(default)]
    pub uppercase: bool,
    /// Outline px at the 1080p reference height, like `font_size`; 0 disables.
    #[serde(default)]
    pub stroke_width: f32,
    #[serde(default = "TextSegment::default_stroke_color")]
    pub stroke_color: String,
    /// Second colour of a horizontal gradient that starts at `color`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gradient_color: Option<String>,
    /// 0..1 soft halo strength in the text colour.
    #[serde(default)]
    pub glow: f32,
    /// Legacy symmetric fade. Superseded by the animation fields below; kept
    /// so configs written by new builds still fade in old builds. The
    /// `text_anim_version` migration seeds the animation durations from it.
    #[serde(default = "TextSegment::default_fade_duration")]
    pub fade_duration: f64,
    #[serde(default)]
    pub align: TextAlign,
    /// Px at the 1080p reference height, like `font_size`.
    #[serde(default)]
    pub letter_spacing: f32,
    #[serde(default = "TextSegment::default_line_height")]
    pub line_height: f32,
    #[serde(default = "TextSegment::default_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub shadow: f32,
    #[serde(default)]
    pub animation_in: TextAnimation,
    #[serde(default)]
    pub animation_out: TextAnimation,
    #[serde(default = "TextSegment::default_fade_duration")]
    pub animation_in_duration: f64,
    #[serde(default = "TextSegment::default_fade_duration")]
    pub animation_out_duration: f64,
    #[serde(default)]
    pub layout: TextLayout,
    /// Seconds the display card takes to morph aside (and back) at the
    /// segment edges when `layout` is not `Overlay`.
    #[serde(default = "TextSegment::default_layout_transition")]
    pub layout_transition: f64,
}

impl TextSegment {
    fn default_enabled() -> bool {
        true
    }

    fn default_content() -> String {
        "Text".to_string()
    }

    fn default_center() -> XY<f64> {
        XY::new(0.5, 0.5)
    }

    fn default_size() -> XY<f64> {
        XY::new(0.35, 0.2)
    }

    fn default_font_family() -> String {
        "sans-serif".to_string()
    }

    fn default_font_size() -> f32 {
        48.0
    }

    fn default_font_weight() -> f32 {
        700.0
    }

    fn default_color() -> String {
        "#ffffff".to_string()
    }

    fn default_stroke_color() -> String {
        "#000000".to_string()
    }

    fn default_fade_duration() -> f64 {
        0.15
    }

    fn default_line_height() -> f32 {
        1.2
    }

    fn default_opacity() -> f32 {
        1.0
    }

    fn default_layout_transition() -> f64 {
        0.5
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub enum SceneMode {
    #[default]
    Default,
    CameraOnly,
    HideCamera,
    SplitScreen,
    /// Like [`SceneMode::SplitScreen`], but the screen and camera render as
    /// padded, rounded, shadowed cards floating over the background instead
    /// of full-bleed halves. Shares [`SplitLayout`] for per-pane pan/zoom.
    Floating,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct SplitLayout {
    pub screen_zoom: f64,
    pub screen_position: XY<f64>,
    pub camera_zoom: f64,
    pub camera_position: XY<f64>,
}

impl Default for SplitLayout {
    fn default() -> Self {
        Self {
            screen_zoom: 1.0,
            screen_position: XY::new(0.5, 0.5),
            camera_zoom: 1.0,
            camera_position: XY::new(0.5, 0.5),
        }
    }
}

fn default_scene_transition() -> f64 {
    0.3
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SceneSegment {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub mode: SceneMode,
    #[serde(default)]
    pub split_layout: Option<SplitLayout>,
    #[serde(default = "default_scene_transition")]
    pub transition_in: f64,
    #[serde(default = "default_scene_transition")]
    pub transition_out: f64,
}

// Shots cut straight into the pose; easing in and out is opt-in.
fn default_camera3d_transition() -> f64 {
    0.0
}

/// A 3D camera pose for the composed content plane. Angles are degrees.
///
/// Geometry: the content plane's longest side spans 2 world units, centered at
/// the origin facing +Z. `tilt_x`/`tilt_y`/`roll` orbit the CAMERA (Euler YXZ,
/// roll innermost); `rotate_x`/`rotate_y` rotate the CONTENT plane itself.
/// `zoom` is the camera DISTANCE in world units (larger = further = smaller on
/// screen); `fov` is the vertical field of view with no size compensation, so
/// apparent size ∝ 1 / (zoom · tan(fov/2)). `pan_x`/`pan_y` truck the camera in
/// its own plane (world units; +x moves the subject right, +y up).
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Camera3DProperties {
    /// Camera orbit pitch.
    #[serde(default)]
    pub tilt_x: f64,
    /// Camera orbit yaw.
    #[serde(default)]
    pub tilt_y: f64,
    /// Camera roll (innermost camera rotation).
    #[serde(default)]
    pub roll: f64,
    /// Content plane pitch.
    #[serde(default)]
    pub rotate_x: f64,
    /// Content plane yaw.
    #[serde(default)]
    pub rotate_y: f64,
    #[serde(default = "Camera3DProperties::default_fov")]
    pub fov: f64,
    /// Camera distance in world units.
    #[serde(default = "Camera3DProperties::default_zoom")]
    pub zoom: f64,
    #[serde(default)]
    pub pan_x: f64,
    #[serde(default)]
    pub pan_y: f64,
}

impl Camera3DProperties {
    fn default_fov() -> f64 {
        45.0
    }

    fn default_zoom() -> f64 {
        2.0
    }
}

impl Default for Camera3DProperties {
    fn default() -> Self {
        Self {
            tilt_x: 0.0,
            tilt_y: 0.0,
            roll: 0.0,
            rotate_x: 0.0,
            rotate_y: 0.0,
            fov: Self::default_fov(),
            zoom: Self::default_zoom(),
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Camera3DBlurMode {
    #[default]
    None,
    Radial,
    Directional,
    TiltShift,
}

/// Screen-space focus blur applied over the composed frame while a 3d segment
/// is active (a UV-mask variable blur, not a depth-of-field). `strength` is a
/// blur radius in pixels at 1080p output height; the renderer scales it with
/// output size so preview and export match.
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Camera3DBlur {
    #[serde(default)]
    pub mode: Camera3DBlurMode,
    #[serde(default)]
    pub strength: f64,
    /// Widens and flattens the sharp-to-blurred transition (0..1).
    #[serde(default)]
    pub falloff: f64,
    /// Focus center in screen UV (radial mode).
    #[serde(default = "Camera3DBlur::default_focus_x")]
    pub focus_x: f64,
    #[serde(default = "Camera3DBlur::default_focus_y")]
    pub focus_y: f64,
    /// Sharp region size: radius (radial) or band width (tilt-shift).
    #[serde(default = "Camera3DBlur::default_focus_size")]
    pub focus_size: f64,
    /// Degrees; blur direction (directional) or band angle (tilt-shift).
    #[serde(default)]
    pub angle: f64,
    /// Where the directional blur begins along its axis (0..1).
    #[serde(default = "Camera3DBlur::default_dir_position")]
    pub dir_position: f64,
    /// Swaps the gaussian kernel for a ring-disc bokeh kernel with highlight
    /// gain. Strength is capped at 20 while enabled.
    #[serde(default)]
    pub bokeh: bool,
}

impl Camera3DBlur {
    fn default_focus_x() -> f64 {
        0.37
    }

    fn default_focus_y() -> f64 {
        0.5
    }

    fn default_focus_size() -> f64 {
        0.5
    }

    fn default_dir_position() -> f64 {
        0.5
    }
}

impl Default for Camera3DBlur {
    fn default() -> Self {
        Self {
            mode: Camera3DBlurMode::None,
            strength: 0.0,
            falloff: 0.0,
            focus_x: Self::default_focus_x(),
            focus_y: Self::default_focus_y(),
            focus_size: Self::default_focus_size(),
            angle: 0.0,
            dir_position: Self::default_dir_position(),
            bokeh: false,
        }
    }
}

/// One scalar keyframe on a per-property track. Interpolation between two
/// keyframes is a linear value lerp with time remapped by a cubic bezier whose
/// P1 comes from the left keyframe's `out_easing` and P2 from the right one's
/// `in_easing` (a split-handle model). Absent handles default to cubic
/// ease-in-out: P1 [0.65, 0], P2 [0.35, 1].
#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Camera3DKeyframe {
    /// Seconds relative to the segment start.
    pub time: f64,
    pub value: f64,
    /// Bezier P1 for the track segment leaving this keyframe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_easing: Option<[f64; 2]>,
    /// Bezier P2 for the track segment entering this keyframe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_easing: Option<[f64; 2]>,
}

/// Per-property keyframe tracks. A property with an empty track holds the
/// segment's base value; each track holds independently before its first and
/// after its last keyframe.
#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Camera3DTracks {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tilt_x: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tilt_y: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roll: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rotate_x: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rotate_y: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fov: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zoom: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pan_x: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pan_y: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blur_strength: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blur_falloff: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blur_focus_size: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blur_focus_x: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blur_focus_y: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blur_angle: Vec<Camera3DKeyframe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blur_dir_position: Vec<Camera3DKeyframe>,
}

impl Camera3DTracks {
    /// Every track, for whole-timeline operations like time remapping.
    pub fn all_tracks_mut(&mut self) -> [&mut Vec<Camera3DKeyframe>; 16] {
        [
            &mut self.tilt_x,
            &mut self.tilt_y,
            &mut self.roll,
            &mut self.rotate_x,
            &mut self.rotate_y,
            &mut self.fov,
            &mut self.zoom,
            &mut self.pan_x,
            &mut self.pan_y,
            &mut self.blur_strength,
            &mut self.blur_falloff,
            &mut self.blur_focus_size,
            &mut self.blur_focus_x,
            &mut self.blur_focus_y,
            &mut self.blur_angle,
            &mut self.blur_dir_position,
        ]
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Camera3DSegment {
    pub start: f64,
    pub end: f64,
    #[serde(default = "Camera3DSegment::default_enabled")]
    pub enabled: bool,
    /// Base pose; per-property tracks override individual values.
    #[serde(default)]
    pub properties: Camera3DProperties,
    #[serde(default)]
    pub blur: Camera3DBlur,
    #[serde(default)]
    pub tracks: Camera3DTracks,
    /// Seconds to ease from the flat frame into the pose at the segment start.
    #[serde(default = "default_camera3d_transition")]
    pub transition_in: f64,
    /// Seconds to ease back to the flat frame before the segment end.
    #[serde(default = "default_camera3d_transition")]
    pub transition_out: f64,
}

impl Camera3DSegment {
    fn default_enabled() -> bool {
        true
    }
}

/// A timeline-positioned audio clip (background music or imported audio).
///
/// Unlike the recording's mic/system audio (which is keyed to recording clips),
/// these segments live in output/timeline time exactly like zoom/text/mask
/// segments. `path` is resolved relative to the project directory so projects
/// stay portable when moved.
#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AudioTrackSegment {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub track: u32,
    pub path: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "AudioTrackSegment::default_enabled")]
    pub enabled: bool,
    /// Offset into the source audio file (seconds) at which playback begins.
    #[serde(default)]
    pub trim_start: f64,
    #[serde(default)]
    pub volume_db: f32,
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
    /// Source duration in seconds, persisted so the UI can clamp resizing
    /// without re-decoding the file.
    #[serde(default)]
    pub duration: Option<f64>,
}

impl AudioTrackSegment {
    fn default_enabled() -> bool {
        true
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct StyleOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundConfiguration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<Camera>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<CursorConfiguration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera_only_padding: Option<f64>,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct StyleSegment {
    pub start: f64,
    pub end: f64,
    pub track: u32,
    pub enabled: bool,
    pub name: String,
    pub overrides: StyleOverrides,
}

impl Default for StyleSegment {
    fn default() -> Self {
        Self {
            start: 0.0,
            end: 0.0,
            track: 0,
            enabled: true,
            name: "Style".to_string(),
            overrides: StyleOverrides::default(),
        }
    }
}

impl StyleSegment {
    pub fn is_active_at(&self, time: f64) -> bool {
        self.enabled && is_timeline_interval_active(self.start, self.end, time)
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct ImageSegment {
    pub start: f64,
    pub end: f64,
    pub track: u32,
    pub enabled: bool,
    pub path: String,
    pub name: String,
    pub center: XY<f64>,
    pub size: XY<f64>,
    pub opacity: f32,
    pub rotation: f32,
    pub rounding: f32,
    pub flip_x: bool,
    pub flip_y: bool,
    pub lock_aspect: bool,
}

impl Default for ImageSegment {
    fn default() -> Self {
        Self {
            start: 0.0,
            end: 0.0,
            track: 0,
            enabled: true,
            path: String::new(),
            name: "Image".to_string(),
            center: XY::new(0.5, 0.5),
            size: XY::new(0.3, 0.3),
            opacity: 1.0,
            rotation: 0.0,
            rounding: 0.0,
            flip_x: false,
            flip_y: false,
            lock_aspect: true,
        }
    }
}

impl ImageSegment {
    pub fn is_active_at(&self, time: f64) -> bool {
        self.enabled && is_timeline_interval_active(self.start, self.end, time)
    }
}

fn is_timeline_interval_active(start: f64, end: f64, time: f64) -> bool {
    time.is_finite()
        && start.is_finite()
        && end.is_finite()
        && start >= 0.0
        && end > start
        && time >= start
        && time < end
}

pub const MIN_CLIP_TRANSITION_DURATION: f64 = 0.05;
/// How long the cursor takes to fade out after entering a clip that hides it
/// (and to fade back in before leaving the hidden run).
pub const CLIP_CURSOR_FADE_SECS: f64 = 0.3;

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum ClipTransitionType {
    #[default]
    CrossFade,
    FadeThroughBlack,
    FadeThroughWhite,
    PushLeft,
    PushRight,
    PushUp,
    PushDown,
    WipeLeft,
    WipeRight,
    WipeUp,
    WipeDown,
    Zoom,
}

impl ClipTransitionType {
    pub const ALL: [Self; 12] = [
        Self::CrossFade,
        Self::FadeThroughBlack,
        Self::FadeThroughWhite,
        Self::PushLeft,
        Self::PushRight,
        Self::PushUp,
        Self::PushDown,
        Self::WipeLeft,
        Self::WipeRight,
        Self::WipeUp,
        Self::WipeDown,
        Self::Zoom,
    ];

    pub fn wire_name(self) -> &'static str {
        match self {
            Self::CrossFade => "cross-fade",
            Self::FadeThroughBlack => "fade-through-black",
            Self::FadeThroughWhite => "fade-through-white",
            Self::PushLeft => "push-left",
            Self::PushRight => "push-right",
            Self::PushUp => "push-up",
            Self::PushDown => "push-down",
            Self::WipeLeft => "wipe-left",
            Self::WipeRight => "wipe-right",
            Self::WipeUp => "wipe-up",
            Self::WipeDown => "wipe-down",
            Self::Zoom => "zoom",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.wire_name() == name)
    }

    /// The kind written to the `type` field, which 0.6.2 and earlier read
    /// and reject anything but these two. A dip keeps dipping there so its
    /// audio matches; every other kind plays as a crossfade.
    pub fn legacy_fallback(self) -> Self {
        match self {
            Self::FadeThroughBlack | Self::FadeThroughWhite => Self::FadeThroughBlack,
            _ => Self::CrossFade,
        }
    }

    /// Dips pass through silence (and a solid colour); every other kind
    /// blends the two clips' audio with an equal-power crossfade.
    pub fn dips(self) -> bool {
        matches!(self, Self::FadeThroughBlack | Self::FadeThroughWhite)
    }
}

/// A transition on the boundary between `segments[segment_index - 1]` and
/// `segments[segment_index]`. The two clips overlap by `duration` output
/// seconds, so every transition shortens the timeline by its duration.
///
/// On disk, `type` only ever holds a kind 0.6.2 understands and `effect`
/// carries the real kind when it differs, so projects stay loadable there.
#[derive(Type, Clone, Copy, Debug, PartialEq)]
pub struct ClipTransition {
    pub segment_index: u32,
    pub kind: ClipTransitionType,
    pub duration: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ClipTransitionOut {
    segment_index: u32,
    #[serde(rename = "type")]
    legacy_kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    effect: Option<&'static str>,
    duration: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClipTransitionIn {
    segment_index: u32,
    #[serde(rename = "type", default)]
    legacy_kind: Option<String>,
    #[serde(default)]
    effect: Option<String>,
    duration: f64,
}

impl Serialize for ClipTransition {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let legacy = self.kind.legacy_fallback();
        ClipTransitionOut {
            segment_index: self.segment_index,
            legacy_kind: legacy.wire_name(),
            effect: (legacy != self.kind).then(|| self.kind.wire_name()),
            duration: self.duration,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ClipTransition {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = ClipTransitionIn::deserialize(deserializer)?;
        let parse = |name: Option<&str>| name.and_then(ClipTransitionType::from_wire_name);
        let kind = parse(wire.effect.as_deref())
            .or_else(|| parse(wire.legacy_kind.as_deref()))
            .unwrap_or_default();
        Ok(Self {
            segment_index: wire.segment_index,
            kind,
            duration: wire.duration,
        })
    }
}

fn deserialize_clip_transitions<'de, D>(deserializer: D) -> Result<Vec<ClipTransition>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let transitions = Vec::<ClipTransition>::deserialize(deserializer)?;
    let mut by_segment = BTreeMap::new();
    for transition in transitions {
        by_segment.insert(transition.segment_index, transition);
    }
    Ok(by_segment.into_values().collect())
}

fn deserialize_scene_segments<'de, D>(deserializer: D) -> Result<Vec<SceneSegment>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let mut segments = Vec::<SceneSegment>::deserialize(deserializer)?;
    segments.sort_by(|left, right| left.start.total_cmp(&right.start));
    Ok(segments)
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TimelineConfiguration {
    pub segments: Vec<TimelineSegment>,
    #[serde(
        default,
        deserialize_with = "deserialize_clip_transitions",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub transitions: Vec<ClipTransition>,
    pub zoom_segments: Vec<ZoomSegment>,
    #[serde(default, deserialize_with = "deserialize_scene_segments")]
    pub scene_segments: Vec<SceneSegment>,
    #[serde(default)]
    pub mask_segments: Vec<MaskSegment>,
    #[serde(default)]
    pub text_segments: Vec<TextSegment>,
    #[serde(default)]
    pub caption_segments: Vec<CaptionTrackSegment>,
    #[serde(default)]
    pub keyboard_segments: Vec<crate::KeyboardTrackSegment>,
    #[serde(default)]
    pub audio_segments: Vec<AudioTrackSegment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub style_segments: Vec<StyleSegment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_segments: Vec<ImageSegment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shape_segments: Vec<crate::ShapeSegment>,
    // Explicit rename: the digit boundary makes rename_all's camelCase output
    // easy to second-guess, and the editor TypeScript hardcodes this name.
    #[serde(default, rename = "camera3dSegments")]
    pub camera3d_segments: Vec<Camera3DSegment>,
}

#[derive(Clone, Copy, Debug)]
pub struct TimelineSource<'a> {
    pub source_time: f64,
    pub segment_index: usize,
    pub segment: &'a TimelineSegment,
}

#[derive(Clone, Copy, Debug)]
pub enum TimelineFrameMapping<'a> {
    Single {
        source: TimelineSource<'a>,
        output_end: f64,
    },
    Transition {
        outgoing: TimelineSource<'a>,
        incoming: TimelineSource<'a>,
        kind: ClipTransitionType,
        progress: f64,
        duration: f64,
        output_end: f64,
    },
    /// The recording clock is paused under a fullscreen text segment: the
    /// frozen `source` frame stands until `output_end` (the hold's end in
    /// output time). Video shows the frozen frame (hidden behind the takeover
    /// anyway); audio renders silence.
    Hold {
        source: TimelineSource<'a>,
        output_end: f64,
    },
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CaptionTrackSegment {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default)]
    pub words: Vec<CaptionWord>,
    #[serde(default)]
    pub fade_duration_override: Option<f32>,
    #[serde(default)]
    pub linger_duration_override: Option<f32>,
    #[serde(default)]
    pub position_override: Option<String>,
    #[serde(default)]
    pub color_override: Option<String>,
    #[serde(default)]
    pub background_color_override: Option<String>,
    #[serde(default)]
    pub font_size_override: Option<u32>,
}

/// How far a hold's start may sit from the clips' end, after float rounding,
/// and still count as a closing title.
pub(crate) const CLOSING_HOLD_TOLERANCE: f64 = 1e-9;

fn valid_track_interval(start: f64, end: f64) -> bool {
    start >= 0.0 && end > start && end * 1000.0 <= f64::from(u32::MAX)
}

impl TimelineConfiguration {
    pub fn effective_transition(&self, segment_index: usize) -> Option<ClipTransition> {
        if segment_index == 0 || segment_index >= self.segments.len() {
            return None;
        }

        let transitions = self.sorted_transitions();
        let transition_position = transitions
            .partition_point(|transition| transition.segment_index as usize <= segment_index);
        let transition = transitions.get(transition_position.checked_sub(1)?)?;
        self.validated_transition(segment_index, transition)
    }

    fn sorted_transitions(&self) -> &[ClipTransition] {
        debug_assert!(self.transitions.is_sorted_by_key(|t| t.segment_index));
        &self.transitions
    }

    fn outgoing_transitions(&self) -> impl Iterator<Item = Option<ClipTransition>> + '_ {
        let mut remaining = self.sorted_transitions();
        (0..self.segments.len()).map(move |index| {
            let mut candidate = None;
            while let Some((transition, rest)) = remaining.split_first()
                && transition.segment_index as usize <= index + 1
            {
                candidate = Some(transition);
                remaining = rest;
            }
            self.validated_transition(index + 1, candidate?)
        })
    }

    fn validated_transition(
        &self,
        segment_index: usize,
        transition: &ClipTransition,
    ) -> Option<ClipTransition> {
        if transition.segment_index as usize != segment_index
            || segment_index >= self.segments.len()
        {
            return None;
        }
        if !transition.duration.is_finite() || transition.duration <= 0.0 {
            return None;
        }

        let maximum = self.segments[segment_index - 1]
            .duration()
            .min(self.segments[segment_index].duration())
            / 2.0;
        if !maximum.is_finite() || maximum < MIN_CLIP_TRANSITION_DURATION {
            return None;
        }

        Some(ClipTransition {
            duration: transition
                .duration
                .clamp(MIN_CLIP_TRANSITION_DURATION, maximum),
            ..*transition
        })
    }

    pub fn has_invalid_fullscreen_holds(&self) -> bool {
        self.text_segments.iter().any(|segment| {
            segment.enabled
                && segment.layout == TextLayout::Fullscreen
                && !valid_track_interval(segment.start, segment.end)
        })
    }

    /// Output-time windows where a fullscreen text segment pauses the
    /// recording clock, sorted and merged. Empty for every project without
    /// fullscreen text — the mapping below then short-circuits to the exact
    /// pre-hold arithmetic. A title after the clips runs over the empty
    /// canvas without holding a frame. A title exactly at the end still holds.
    pub fn hold_windows(&self) -> Vec<(f64, f64)> {
        if self.text_segments.is_empty() {
            return Vec::new();
        }
        self.hold_windows_until(|| self.clips_duration())
    }

    fn hold_windows_until(&self, clips_end: impl FnOnce() -> f64) -> Vec<(f64, f64)> {
        let is_hold = |s: &TextSegment| {
            s.enabled && s.layout == TextLayout::Fullscreen && valid_track_interval(s.start, s.end)
        };
        if let [title] = self.text_segments.as_slice() {
            if !is_hold(title) || title.start > clips_end() + CLOSING_HOLD_TOLERANCE {
                return Vec::new();
            }
            return vec![(title.start, title.end)];
        }
        let mut windows: Vec<(f64, f64)> = self
            .text_segments
            .iter()
            .filter(|s| is_hold(s))
            .map(|s| (s.start, s.end))
            .collect();
        if windows.is_empty() {
            return windows;
        }
        windows.sort_by(|a, b| a.0.total_cmp(&b.0));
        windows.dedup_by(|next, previous| {
            if next.0 <= previous.1 {
                previous.1 = previous.1.max(next.1);
                true
            } else {
                false
            }
        });
        let clips_end = clips_end();
        let mut held = 0.0;
        for (index, &(start, end)) in windows.iter().enumerate() {
            if start - held > clips_end + CLOSING_HOLD_TOLERANCE {
                windows.truncate(index);
                break;
            }
            held += end - start;
        }
        windows
    }

    /// Total output seconds inserted by fullscreen text holds.
    pub fn held_duration(&self) -> f64 {
        self.held_duration_until(|| self.clips_duration())
    }

    fn held_duration_until(&self, clips_end: impl FnOnce() -> f64) -> f64 {
        self.hold_windows_until(clips_end)
            .iter()
            .map(|(start, end)| end - start)
            .sum()
    }

    pub fn get_frame_mapping(&self, frame_time: f64) -> Option<TimelineFrameMapping<'_>> {
        if self.text_segments.is_empty() {
            return self.get_frame_mapping_unheld(frame_time);
        }
        let holds = self.hold_windows();
        if holds.is_empty() {
            return self.get_frame_mapping_unheld(frame_time);
        }

        if let Some((hold_start, hold_end)) = active_hold_window(&holds, frame_time) {
            let effective = hold_start - held_time_before(&holds, hold_start);
            let source = match self.get_frame_mapping_unheld(effective) {
                Some(
                    TimelineFrameMapping::Single { source, .. }
                    | TimelineFrameMapping::Hold { source, .. },
                ) => source,
                Some(TimelineFrameMapping::Transition { incoming, .. }) => incoming,
                // A closing title starts at the clips' exclusive end, so it holds their last instant.
                None if (effective - self.clips_duration()).abs() <= CLOSING_HOLD_TOLERANCE => {
                    self.last_source()?
                }
                None => return None,
            };
            return Some(TimelineFrameMapping::Hold {
                source,
                output_end: hold_end,
            });
        }

        let effective = frame_time - held_time_before(&holds, frame_time);
        let next_hold_start = holds
            .iter()
            .map(|(start, _)| *start)
            .find(|start| *start > frame_time);
        // The base mapping's output_end is in the un-held (gapless) domain;
        // put it back into output time and stop at the next hold so consumers
        // (audio chunking) never render contiguous recording samples across a
        // pause.
        let clamp_end = |output_end: f64| {
            let output_end = effective_to_output(&holds, output_end);
            next_hold_start.map_or(output_end, |hold| output_end.min(hold))
        };
        Some(match self.get_frame_mapping_unheld(effective)? {
            TimelineFrameMapping::Single { source, output_end } => TimelineFrameMapping::Single {
                source,
                output_end: clamp_end(output_end),
            },
            TimelineFrameMapping::Transition {
                outgoing,
                incoming,
                kind,
                progress,
                duration,
                output_end,
            } => TimelineFrameMapping::Transition {
                outgoing,
                incoming,
                kind,
                progress,
                duration,
                output_end: clamp_end(output_end),
            },
            hold @ TimelineFrameMapping::Hold { .. } => hold,
        })
    }

    fn last_source(&self) -> Option<TimelineSource<'_>> {
        let (segment_index, segment) = self
            .segments
            .iter()
            .enumerate()
            .rfind(|(_, segment)| segment.duration() > 0.0)?;
        Some(TimelineSource {
            source_time: segment.end.next_down(),
            segment_index,
            segment,
        })
    }

    fn get_frame_mapping_unheld(&self, frame_time: f64) -> Option<TimelineFrameMapping<'_>> {
        if self.transitions.is_empty() {
            return self.get_segment_time_without_transitions(frame_time).map(
                |(source_time, segment, segment_index, output_end)| TimelineFrameMapping::Single {
                    source: TimelineSource {
                        source_time,
                        segment_index,
                        segment,
                    },
                    output_end,
                },
            );
        }

        let mut segment_start = 0.0;
        let mut incoming: Option<ClipTransition> = None;

        for (segment_index, (segment, next_transition)) in self
            .segments
            .iter()
            .zip(self.outgoing_transitions())
            .enumerate()
        {
            let incoming_duration = incoming.as_ref().map_or(0.0, |value| value.duration);

            if let Some(transition) = incoming {
                let output_end = segment_start + transition.duration;
                if frame_time >= segment_start && frame_time < output_end {
                    let elapsed = frame_time - segment_start;
                    let outgoing_segment = &self.segments[segment_index - 1];
                    let outgoing_time = outgoing_segment.interpolate_time(
                        outgoing_segment.duration() - transition.duration + elapsed,
                    )?;
                    let incoming_time = segment.interpolate_time(elapsed)?;

                    return Some(TimelineFrameMapping::Transition {
                        outgoing: TimelineSource {
                            source_time: outgoing_time,
                            segment_index: segment_index - 1,
                            segment: outgoing_segment,
                        },
                        incoming: TimelineSource {
                            source_time: incoming_time,
                            segment_index,
                            segment,
                        },
                        kind: transition.kind,
                        progress: (elapsed / transition.duration).clamp(0.0, 1.0),
                        duration: transition.duration,
                        output_end,
                    });
                }
            }

            let next_duration = next_transition.as_ref().map_or(0.0, |value| value.duration);
            let single_start = segment_start + incoming_duration;
            let output_end = segment_start + (segment.duration() - next_duration);

            if frame_time >= single_start && frame_time < output_end {
                let source_time = segment.interpolate_time(frame_time - segment_start)?;
                return Some(TimelineFrameMapping::Single {
                    source: TimelineSource {
                        source_time,
                        segment_index,
                        segment,
                    },
                    output_end,
                });
            }

            segment_start = output_end;
            incoming = next_transition;
        }

        None
    }

    pub fn get_segment_time(&self, frame_time: f64) -> Option<(f64, &TimelineSegment)> {
        match self.get_frame_mapping(frame_time)? {
            TimelineFrameMapping::Single { source, .. }
            | TimelineFrameMapping::Hold { source, .. } => {
                Some((source.source_time, source.segment))
            }
            TimelineFrameMapping::Transition { incoming, .. } => {
                Some((incoming.source_time, incoming.segment))
            }
        }
    }

    fn get_segment_time_without_transitions(
        &self,
        frame_time: f64,
    ) -> Option<(f64, &TimelineSegment, usize, f64)> {
        let mut accum_duration = 0.0;

        for (segment_index, segment) in self.segments.iter().enumerate() {
            if frame_time < accum_duration + segment.duration() {
                return segment
                    .interpolate_time(frame_time - accum_duration)
                    .map(|time| {
                        (
                            time,
                            segment,
                            segment_index,
                            accum_duration + segment.duration(),
                        )
                    });
            }

            accum_duration += segment.duration();
        }

        None
    }

    pub fn duration(&self) -> f64 {
        let mut end = self.video_duration();
        let mut include = |start: f64, stop: f64| {
            if valid_track_interval(start, stop) {
                end = end.max(stop);
            }
        };
        for segment in &self.audio_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.image_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.text_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.style_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.shape_segments {
            include(segment.start, segment.end);
        }
        for segment in &self.mask_segments {
            include(segment.start, segment.end);
        }
        end
    }

    pub fn video_duration(&self) -> f64 {
        let clips_end = self.clips_duration();
        if self.text_segments.is_empty() {
            return clips_end;
        }
        clips_end + self.held_duration_until(|| clips_end)
    }

    /// Output seconds covered by the clips, without fullscreen text holds.
    fn clips_duration(&self) -> f64 {
        let segment_duration: f64 = self.segments.iter().map(TimelineSegment::duration).sum();
        if self.transitions.is_empty() {
            segment_duration
        } else {
            segment_duration
                - self
                    .outgoing_transitions()
                    .flatten()
                    .map(|transition| transition.duration)
                    .sum::<f64>()
        }
    }

    /// Gapless-time windows covered by clips that hide the cursor, with
    /// touching windows merged so a run of hidden clips fades once at each
    /// end rather than at every boundary. A window opens where its clip's
    /// incoming transition starts and closes where the next transition
    /// starts, matching the frame mapping above.
    fn hidden_cursor_windows(&self) -> (Vec<(f64, f64)>, f64) {
        let mut windows: Vec<(f64, f64)> = Vec::new();
        let mut segment_start = 0.0;
        for (segment, transition) in self.segments.iter().zip(self.outgoing_transitions()) {
            let next_duration = transition.map_or(0.0, |transition| transition.duration);
            let end = segment_start + segment.duration() - next_duration;
            if segment.hides_cursor() {
                match windows.last_mut() {
                    Some(last) if (last.1 - segment_start).abs() < 1e-9 => last.1 = end,
                    _ => windows.push((segment_start, end)),
                }
            }
            segment_start = end;
        }
        (windows, segment_start)
    }

    /// 0..1 multiplier for the cursor (and its click ripples) at an output
    /// time: 1 on ordinary clips, 0 inside a clip that hides the cursor, with
    /// a [`CLIP_CURSOR_FADE_SECS`] smoothstep ramp just inside each end of the
    /// hidden run. The ramp is skipped at the timeline's own start and end so
    /// the cursor never blinks in for a hidden first or last clip.
    pub fn cursor_visibility_at(&self, output_time: f64) -> f64 {
        self.cursor_visibility().map_or(1.0, |visibility| {
            visibility.at(output_time, &self.hold_windows())
        })
    }

    pub(crate) fn cursor_visibility(&self) -> Option<CursorVisibility> {
        self.segments
            .iter()
            .any(TimelineSegment::hides_cursor)
            .then(|| {
                let (windows, total) = self.hidden_cursor_windows();
                CursorVisibility { windows, total }
            })
    }
}

pub(crate) struct CursorVisibility {
    windows: Vec<(f64, f64)>,
    total: f64,
}

impl CursorVisibility {
    pub(crate) fn at(&self, output_time: f64, holds: &[(f64, f64)]) -> f64 {
        let time = output_time - held_time_before(holds, output_time);
        for &(start, end) in &self.windows {
            if time < start || time >= end {
                continue;
            }
            let from_start = if start <= 1e-9 {
                f64::INFINITY
            } else {
                time - start
            };
            let from_end = if end >= self.total - 1e-9 {
                f64::INFINITY
            } else {
                end - time
            };
            let edge = from_start.min(from_end);
            if edge >= CLIP_CURSOR_FADE_SECS {
                return 0.0;
            }
            let t = (edge / CLIP_CURSOR_FADE_SECS).clamp(0.0, 1.0);
            return 1.0 - t * t * (3.0 - 2.0 * t);
        }
        1.0
    }
}

pub(crate) fn active_hold_window(windows: &[(f64, f64)], time: f64) -> Option<(f64, f64)> {
    windows
        .iter()
        .find(|(start, end)| time >= *start && time < *end)
        .copied()
}

pub(crate) fn held_time_before(windows: &[(f64, f64)], time: f64) -> f64 {
    windows
        .iter()
        .map(|(start, end)| (time.min(*end) - start).max(0.0))
        .sum()
}

/// Inverse of the held-output -> gapless transform: places a gapless
/// timestamp back into output time, landing after every hold it passed.
fn effective_to_output(windows: &[(f64, f64)], effective: f64) -> f64 {
    let mut output = effective;
    for (start, end) in windows {
        if output >= *start {
            output += end - start;
        } else {
            break;
        }
    }
    output
}

pub const WALLPAPERS_PATH: &str = "assets/backgrounds/macOS";

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CaptionWord {
    pub text: String,
    pub start: f32,
    pub end: f32,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CaptionSegment {
    pub id: String,
    pub start: f32,
    pub end: f32,
    pub text: String,
    #[serde(default)]
    pub words: Vec<CaptionWord>,
    /// The recording clip this caption belongs to, set only when its times
    /// cannot say: a caption in a clip's held tail (an edited late-audio clip
    /// trimmed past its media end, see `migrate_late_audio_alignment`) sits
    /// where the shared source clock starts the next clip, and a part of a
    /// caption that migration cut where two clips meet may round across the
    /// boundary. Such a caption is shown only through this clip's timeline
    /// segments.
    #[serde(
        rename = "recordingSegment",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub recording_clip: Option<u32>,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum CaptionPosition {
    TopLeft,
    TopCenter,
    TopRight,
    #[default]
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct CaptionSettings {
    pub enabled: bool,
    /// New captions start in the Soft style; a project saved without one of
    /// these fields keeps the Classic value it was drawn with.
    #[serde(default = "CaptionSettings::legacy_font")]
    pub font: String,
    #[serde(default = "CaptionSettings::legacy_size")]
    pub size: u32,
    pub color: String,
    #[serde(
        alias = "backgroundColor",
        default = "CaptionSettings::legacy_background_color"
    )]
    pub background_color: String,
    #[serde(
        alias = "backgroundOpacity",
        default = "CaptionSettings::legacy_background_opacity"
    )]
    pub background_opacity: u32,
    pub position: String,
    pub italic: bool,
    #[serde(alias = "fontWeight", default = "CaptionSettings::default_font_weight")]
    pub font_weight: u32,
    pub outline: bool,
    #[serde(alias = "outlineColor")]
    pub outline_color: String,
    #[serde(alias = "exportWithSubtitles")]
    pub export_with_subtitles: bool,
    #[serde(alias = "highlightColor")]
    pub highlight_color: String,
    #[serde(alias = "fadeDuration")]
    pub fade_duration: f32,
    #[serde(alias = "lingerDuration")]
    pub linger_duration: f32,
    #[serde(alias = "wordTransitionDuration")]
    pub word_transition_duration: f32,
    /// New captions highlight the spoken word; a project saved before this
    /// setting existed keeps its captions unhighlighted.
    #[serde(
        alias = "activeWordHighlight",
        default = "CaptionSettings::legacy_active_word_highlight"
    )]
    pub active_word_highlight: bool,
    #[serde(alias = "manualPosition")]
    pub manual_position: Option<XY<f32>>,
    #[serde(default = "CaptionSettings::default_preset")]
    pub preset: String,
    #[serde(default = "CaptionSettings::default_animation")]
    pub animation: String,
    #[serde(alias = "highlightStyle")]
    pub highlight_style: String,
    pub uppercase: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub show_filler_words: bool,
    /// The language whose hesitation fillers these captions hide, set when
    /// they are generated: only English is supported, and captions from
    /// before it existed hide nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filler_language: Option<String>,
}

impl CaptionSettings {
    pub fn hides_fillers(&self) -> bool {
        !self.show_filler_words && self.filler_language.as_deref() == Some("en")
    }
}

impl CaptionSettings {
    fn default_highlight_color() -> String {
        "#FFFFFF".to_string()
    }

    fn default_font_weight() -> u32 {
        700
    }

    fn default_fade_duration() -> f32 {
        0.15
    }

    fn default_linger_duration() -> f32 {
        0.4
    }

    fn default_word_transition_duration() -> f32 {
        0.25
    }

    fn legacy_active_word_highlight() -> bool {
        false
    }

    fn legacy_font() -> String {
        "System Sans-Serif".to_string()
    }

    /// Captions saved without a size had the old default.
    fn legacy_size() -> u32 {
        24
    }

    fn legacy_background_color() -> String {
        "#000000".to_string()
    }

    fn legacy_background_opacity() -> u32 {
        90
    }

    fn default_preset() -> String {
        "classic".to_string()
    }

    fn default_animation() -> String {
        "bounce".to_string()
    }

    fn default_highlight_style() -> String {
        "color".to_string()
    }
}

impl Default for CaptionSettings {
    fn default() -> Self {
        // The Soft preset: the keycaps' charcoal, Inter and a gentle pop.
        Self {
            enabled: false,
            font: "Inter".to_string(),
            size: 54,
            color: "#FFFFFF".to_string(),
            background_color: "#1C1C1F".to_string(),
            background_opacity: 86,
            position: "bottom-center".to_string(),
            italic: false,
            font_weight: 600,
            outline: false,
            outline_color: "#000000".to_string(),
            export_with_subtitles: false,
            highlight_color: Self::default_highlight_color(),
            fade_duration: Self::default_fade_duration(),
            linger_duration: Self::default_linger_duration(),
            word_transition_duration: Self::default_word_transition_duration(),
            active_word_highlight: true,
            manual_position: None,
            preset: "soft".to_string(),
            animation: "pop".to_string(),
            highlight_style: Self::default_highlight_style(),
            uppercase: false,
            show_filler_words: false,
            filler_language: None,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CaptionsData {
    pub segments: Vec<CaptionSegment>,
    pub settings: CaptionSettings,
    /// When true, `segments` are stored in source/recording time and the
    /// rendered `timeline.caption_segments` are derived by projecting them
    /// through the current edit list, so captions stay aligned to their spoken
    /// content as clips are trimmed, deleted, reordered, or inserted. Legacy
    /// projects (false) stored segments in already-edited output time and are
    /// migrated to source time on first load.
    #[serde(default)]
    pub source_timed: bool,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct KeyboardSettings {
    pub enabled: bool,
    pub font: String,
    pub size: u32,
    pub color: String,
    pub background_color: String,
    pub background_opacity: u32,
    /// New overlays sit at the top; one saved without a position keeps
    /// the bottom it was drawn at.
    #[serde(default = "KeyboardSettings::legacy_position")]
    pub position: String,
    pub font_weight: u32,
    pub fade_duration: f32,
    pub linger_duration: f32,
    pub grouping_threshold_ms: f64,
    pub show_modifiers: bool,
    pub show_special_keys: bool,
    pub uppercase: bool,
    /// How key presses are drawn: `classic` (one rounded label), keycaps
    /// shaped like a `macos`, `windows` or `linux` keyboard, or `auto`, which
    /// a project saved before keycaps existed reads as: see
    /// [`KeyboardSettings::effective_style`].
    #[serde(default = "KeyboardSettings::legacy_style")]
    pub style: String,
    /// The keycaps' colours: `light`, `dark` or `retro`.
    #[serde(default = "KeyboardSettings::default_theme")]
    pub theme: String,
    /// Whether typed text shows, or only shortcuts. New projects show
    /// shortcuts only; a project saved before the choice existed keeps its
    /// typing.
    #[serde(default = "KeyboardSettings::legacy_show_typing")]
    pub show_typing: bool,
    /// How the Keyboard tab's composer shows a sentence: `words`, each word
    /// typed out on its own key, `keys`, every keystroke on its own, or
    /// `sentence`, the whole of it on one key.
    pub typing_split: String,
    pub key_sounds: bool,
    pub key_sound_type: KeySoundType,
    pub key_sound_volume: f32,
}

impl KeyboardSettings {
    fn legacy_position() -> String {
        "bottom-center".to_string()
    }

    fn legacy_show_typing() -> bool {
        true
    }

    fn legacy_style() -> String {
        "auto".to_string()
    }

    /// The style to draw, on the platform this process runs on. See
    /// [`KeyboardSettings::effective_style_for`], which every renderer uses.
    pub fn effective_style(&self) -> &str {
        self.effective_style_for(None, false)
    }

    /// The style to draw. `auto` gives an older project the keys of the
    /// platform it was recorded on (this machine's when that is unknown) when
    /// its label was never styled, and keeps the classic label for one whose
    /// colours or font were chosen, globally or on any key (`styled_keys`).
    /// Read every frame, so it allocates nothing.
    pub fn effective_style_for(
        &self,
        platform: Option<&crate::Platform>,
        styled_keys: bool,
    ) -> &str {
        if self.style != "auto" {
            return &self.style;
        }
        let untouched = self.color.eq_ignore_ascii_case(DEFAULT_KEYBOARD_COLOR)
            && self
                .background_color
                .eq_ignore_ascii_case(DEFAULT_KEYBOARD_BACKGROUND)
            && self.background_opacity == DEFAULT_KEYBOARD_BACKGROUND_OPACITY
            && self.font == DEFAULT_KEYBOARD_FONT
            && self.font_weight == DEFAULT_KEYBOARD_FONT_WEIGHT
            && !styled_keys;
        if untouched {
            Self::platform_style_name_for(platform)
        } else {
            "classic"
        }
    }

    /// The colours a project saved before keycaps had a theme was drawn in.
    fn default_theme() -> String {
        "dark".to_string()
    }

    /// Whether keys added from now on start light. The desktop app sets this
    /// from its appearance, so a Mac in light mode gets light keys.
    pub fn set_new_keys_light(light: bool) {
        NEW_KEYS_LIGHT.store(light, std::sync::atomic::Ordering::Relaxed);
    }

    fn new_theme() -> String {
        if NEW_KEYS_LIGHT.load(std::sync::atomic::Ordering::Relaxed) {
            "light".to_string()
        } else {
            Self::default_theme()
        }
    }

    /// The keycap style a new project starts with: the keyboard of the
    /// platform it was made on.
    pub fn platform_style() -> String {
        Self::platform_style_name().to_string()
    }

    fn platform_style_name_for(platform: Option<&crate::Platform>) -> &'static str {
        match platform {
            Some(crate::Platform::MacOS) => "macos",
            Some(crate::Platform::Windows) => "windows",
            Some(crate::Platform::Linux) => "linux",
            None => Self::platform_style_name(),
        }
    }

    fn platform_style_name() -> &'static str {
        if cfg!(target_os = "macos") {
            "macos"
        } else if cfg!(target_os = "windows") {
            "windows"
        } else {
            "linux"
        }
    }
}

static NEW_KEYS_LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const DEFAULT_KEYBOARD_FONT: &str = "System Sans-Serif";
const DEFAULT_KEYBOARD_COLOR: &str = "#FFFFFF";
const DEFAULT_KEYBOARD_BACKGROUND: &str = "#000000";
const DEFAULT_KEYBOARD_BACKGROUND_OPACITY: u32 = 95;
const DEFAULT_KEYBOARD_FONT_WEIGHT: u32 = 400;

impl Default for KeyboardSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            font: DEFAULT_KEYBOARD_FONT.to_string(),
            // Keys an eighth of the frame tall.
            size: 62,
            color: DEFAULT_KEYBOARD_COLOR.to_string(),
            background_color: DEFAULT_KEYBOARD_BACKGROUND.to_string(),
            background_opacity: DEFAULT_KEYBOARD_BACKGROUND_OPACITY,
            position: "top-center".to_string(),
            font_weight: DEFAULT_KEYBOARD_FONT_WEIGHT,
            fade_duration: 0.15,
            linger_duration: 1.5,
            grouping_threshold_ms: 500.0,
            show_modifiers: true,
            show_special_keys: false,
            uppercase: false,
            style: Self::platform_style(),
            theme: Self::new_theme(),
            show_typing: false,
            typing_split: "words".to_string(),
            key_sounds: false,
            key_sound_type: KeySoundType::default(),
            key_sound_volume: DEFAULT_INPUT_SOUND_VOLUME,
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardData {
    pub settings: KeyboardSettings,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, Default)]
pub struct ClipOffsets {
    #[serde(default)]
    pub camera: f32,
    #[serde(default)]
    pub mic: f32,
    #[serde(default)]
    pub system_audio: f32,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ClipConfiguration {
    pub index: u32,
    pub offsets: ClipOffsets,
    /// Whether `offsets` were computed automatically (recording start-time
    /// alignment + device sync calibration) rather than entered by the user.
    /// Cleared by the editor UI once the user edits an offset.
    #[serde(default)]
    pub offsets_auto_calculated: bool,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum AnnotationType {
    Arrow,
    Circle,
    Rectangle,
    Text,
    Mask,
    Draw,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum MaskType {
    Blur,
    Pixelate,
}

#[derive(Debug, PartialEq)]
pub enum AnnotationValidationError {
    MaskTypeMissing {
        id: String,
    },
    MaskLevelMissing {
        id: String,
    },
    MaskLevelInvalid {
        id: String,
        level: f64,
    },
    MaskDataNotAllowed {
        id: String,
        annotation_type: AnnotationType,
    },
}

impl fmt::Display for AnnotationValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MaskTypeMissing { id } => {
                write!(f, "annotation {id} of type mask is missing maskType")
            }
            Self::MaskLevelMissing { id } => {
                write!(f, "annotation {id} of type mask is missing maskLevel")
            }
            Self::MaskLevelInvalid { id, level } => {
                write!(f, "annotation {id} has invalid maskLevel {level}")
            }
            Self::MaskDataNotAllowed {
                id,
                annotation_type,
            } => write!(
                f,
                "annotation {id} with type {annotation_type:?} cannot include mask data"
            ),
        }
    }
}

impl std::error::Error for AnnotationValidationError {}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Annotation {
    pub id: String,
    #[serde(rename = "type")]
    pub annotation_type: AnnotationType,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub stroke_color: String,
    pub stroke_width: f64,
    pub fill_color: String,
    pub opacity: f64,
    pub rotation: f64,
    pub text: Option<String>,
    #[serde(default)]
    pub mask_type: Option<MaskType>,
    #[serde(default)]
    pub mask_level: Option<f64>,
    #[serde(default)]
    pub points: Option<Vec<[f64; 2]>>,
    // Older builds reject a whole project when an annotation `type` is
    // unknown, so new tools keep one of the six original types and carry the
    // rest here, where older builds ignore it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub style: Option<AnnotationStyle>,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AnnotationKind {
    Line,
    FilledRectangle,
    Highlighter,
    Spotlight,
    Counter,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ArrowStyle {
    Standard,
    Fancy,
    Curved,
    Double,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TextStyle {
    Standard,
    Rounded,
    Outlined,
    Mono,
    Box,
    MonoBox,
    RoundedBox,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RedactStyle {
    Pixelate,
    SecureBlur,
    SmoothBlur,
    BlackOut,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SpotlightShape {
    Rectangle,
    RoundedRectangle,
    Ellipse,
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CounterStyle {
    Numbers,
    UpperLetters,
    Roman,
    LowerLetters,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationStyle {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub kind: Option<AnnotationKind>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub arrow_style: Option<ArrowStyle>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub bend: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub text_style: Option<TextStyle>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub redact_style: Option<RedactStyle>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub spotlight_shape: Option<SpotlightShape>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub counter_style: Option<CounterStyle>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub counter_start: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_option"
    )]
    pub shadow: Option<bool>,
}

fn lenient_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

impl Annotation {
    pub fn validate(&self) -> Result<(), AnnotationValidationError> {
        match self.annotation_type {
            AnnotationType::Mask => {
                if self.mask_type.is_none() {
                    return Err(AnnotationValidationError::MaskTypeMissing {
                        id: self.id.clone(),
                    });
                }

                let level =
                    self.mask_level
                        .ok_or_else(|| AnnotationValidationError::MaskLevelMissing {
                            id: self.id.clone(),
                        })?;

                if !level.is_finite() || level <= 0.0 {
                    return Err(AnnotationValidationError::MaskLevelInvalid {
                        id: self.id.clone(),
                        level,
                    });
                }

                Ok(())
            }
            _ => {
                if self.mask_type.is_some() || self.mask_level.is_some() {
                    return Err(AnnotationValidationError::MaskDataNotAllowed {
                        id: self.id.clone(),
                        annotation_type: self.annotation_type,
                    });
                }

                Ok(())
            }
        }
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum OverlayTrackKind {
    Mask,
    Image,
    Text,
    Shape,
}

impl OverlayTrackKind {
    /// Kinds every shipped build can parse. 0.6.2 and earlier fail to load a
    /// project whose `overlayOrder` names any other kind, so newer kinds are
    /// kept out of that field.
    pub fn is_legacy(self) -> bool {
        !matches!(self, Self::Shape)
    }
}

#[derive(Type, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct OverlayTrack {
    pub kind: OverlayTrackKind,
    pub track: u32,
}

#[derive(Type, Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectConfiguration {
    pub aspect_ratio: Option<AspectRatio>,
    pub background: BackgroundConfiguration,
    pub camera: Camera,
    pub audio: AudioConfiguration,
    pub cursor: CursorConfiguration,
    pub hotkeys: HotkeysConfiguration,
    pub timeline: Option<TimelineConfiguration>,
    /// The saved stacking order, restricted to [`OverlayTrackKind::is_legacy`]
    /// kinds so older builds can still open the project. Read and write the
    /// order through [`ProjectConfiguration::overlay_order`] and
    /// [`ProjectConfiguration::set_overlay_order`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlay_order: Vec<OverlayTrack>,
    /// The full saved stacking order whenever it includes a newer track kind.
    /// Builds that do not know this field drop it, and fall back to
    /// `overlay_order`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlay_order_with_shapes: Vec<OverlayTrack>,
    pub captions: Option<CaptionsData>,
    pub keyboard: Option<KeyboardData>,
    pub clips: Vec<ClipConfiguration>,
    pub annotations: Vec<Annotation>,
    #[serde(skip_serializing)]
    pub hidden_text_segments: Vec<usize>,
    #[serde(default = "ProjectConfiguration::default_screen_motion_blur")]
    pub screen_motion_blur: f32,
    #[serde(default)]
    pub screen_movement_spring: ScreenMovementSpring,
    /// Set for one render by the export page's option or the editor's preview
    /// toggle; never read from or written to a project file.
    #[serde(skip)]
    pub screen_enhancement: ScreenEnhancement,
    /// Per-layer cinematic color grades. Field-level default keeps old
    /// project files (and old saved presets) deserializing to the identity
    /// grade.
    #[serde(default)]
    pub color_correction: ColorCorrectionConfiguration,
    /// How clip audio offsets, markers and caption words of a segment with a
    /// late audio track are timed. 0 (legacy): against the late audio start,
    /// which also set where the segment's video began. 1: against the screen
    /// and camera start (`MultipleSegment::latest_start_time`); legacy configs
    /// are migrated by `migrate_late_audio_alignment` when the recording is
    /// opened. The field-level default keeps old files at 0 while
    /// `Default::default()` produces the current version.
    #[serde(default)]
    pub clip_alignment_version: u32,
    /// How text segment font sizes are interpreted. 0 (legacy): the renderer
    /// multiplied `font_size` by `size.y / 0.2`, coupling glyph size to the
    /// box. 1: `font_size` alone determines glyph size (1080p-relative);
    /// legacy configs are migrated on load by baking the box factor into
    /// `font_size`. The field-level default keeps old files at 0 while
    /// `Default::default()` produces the current version.
    #[serde(default)]
    pub text_size_version: u32,
    /// 0 (legacy): text segments animate with the single symmetric
    /// `fade_duration`. 1: the enter/exit animation fields drive timing;
    /// legacy configs are migrated on load by seeding both animation
    /// durations from `fade_duration`.
    #[serde(default)]
    pub text_anim_version: u32,
    /// Which rules generate auto zoom segments, see
    /// [`crate::auto_zoom::auto_zoom_segments`]. Absent (0) keeps the
    /// original rules; new projects start on
    /// [`crate::auto_zoom::AUTO_ZOOM_VERSION`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub auto_zoom_version: u32,
    /// Only new projects carry it, and the editor's first open clears it, so
    /// saved projects can never have zooms generated over them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_zoom_pending: bool,
    /// How the screen follows the cursor while zoomed and how motion blur
    /// spreads its taps. Absent (0) keeps the original follow, where an auto
    /// zoom frames the middle of the cursor's bounding box, and a fixed
    /// 21-tap blur kernel. [`SCREEN_MOTION_VERSION`] frames where the cursor
    /// spent its time and blurs along the full path each pixel travelled
    /// since the last frame. New projects start on it. Which way blur runs
    /// and where a zoom blur converges do not depend on it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub screen_motion_version: u32,
    #[serde(
        default,
        deserialize_with = "markers::deserialize_markers",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub markers: Vec<TimelineMarker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_visuals: Option<Box<AudioVisualsConfiguration>>,
    /// A still picture, relative to the project, shown where the camera would
    /// be in a recording that has no camera track. It sits outside `camera`
    /// so presets and style segments, which copy `camera` whole, never carry
    /// one project's picture into another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_picture: Option<String>,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

pub const TEXT_SIZE_VERSION: u32 = 1;
pub const TEXT_ANIM_VERSION: u32 = 1;
pub const CLIP_ALIGNMENT_VERSION: u32 = 1;

/// The keys [`ProjectConfiguration::load`] migrates on presence, read in a pass
/// that skips every value instead of building a JSON tree of a file that can
/// hold a whole transcript. A key counts as present even when it is null.
#[derive(Deserialize)]
struct MigrationKeys {
    #[serde(rename = "screenMotionBlur", default, deserialize_with = "key_present")]
    screen_motion_blur: bool,
    #[serde(default)]
    camera: Option<LegacyCameraKeys>,
    #[serde(rename = "aspectRatioExact", default)]
    aspect_ratio_exact: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct LegacyCameraKeys {
    #[serde(default, deserialize_with = "key_present")]
    zoom_size: bool,
    #[serde(default, deserialize_with = "key_present")]
    advanced_shadow: bool,
    #[serde(default, deserialize_with = "key_present")]
    rounding_type: bool,
}

fn key_present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    serde::de::IgnoredAny::deserialize(deserializer).map(|_| true)
}

impl Default for ProjectConfiguration {
    fn default() -> Self {
        Self {
            aspect_ratio: Default::default(),
            background: Default::default(),
            camera: Default::default(),
            audio: Default::default(),
            cursor: Default::default(),
            hotkeys: Default::default(),
            timeline: Default::default(),
            overlay_order: Vec::new(),
            overlay_order_with_shapes: Vec::new(),
            captions: Default::default(),
            keyboard: Default::default(),
            clips: Default::default(),
            annotations: Default::default(),
            hidden_text_segments: Default::default(),
            screen_motion_blur: Self::default_screen_motion_blur(),
            screen_movement_spring: Default::default(),
            screen_enhancement: Default::default(),
            color_correction: Default::default(),
            clip_alignment_version: CLIP_ALIGNMENT_VERSION,
            text_size_version: TEXT_SIZE_VERSION,
            text_anim_version: TEXT_ANIM_VERSION,
            auto_zoom_version: 0,
            auto_zoom_pending: false,
            screen_motion_version: 0,
            markers: Vec::new(),
            audio_visuals: None,
            camera_picture: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StyleSelection {
    pub background: Option<usize>,
    pub camera: Option<usize>,
    pub cursor: Option<usize>,
    pub camera_only_padding: Option<usize>,
}

impl StyleSelection {
    fn indices(self) -> [Option<usize>; 3] {
        [self.background, self.camera, self.cursor]
    }

    fn is_unstyled(self) -> bool {
        self.background.is_none() && self.camera.is_none() && self.cursor.is_none()
    }
}

#[derive(Debug, Default)]
pub struct StyleIndex {
    starts: Vec<f64>,
    selections: Vec<StyleSelection>,
    reveals_camera_at_start: bool,
    has_enabled_visible_cursor: bool,
    reveals_non_raw_cursor_at_start: bool,
    cursor_overrides_at_start: Vec<usize>,
}

type StyleKey = (u32, u64, usize);

fn normalized_start_bits(start: f64) -> u64 {
    if start == 0.0 {
        0.0f64.to_bits()
    } else {
        start.to_bits()
    }
}

fn style_key(track: u32, start: f64, index: usize) -> StyleKey {
    (track, normalized_start_bits(start), index)
}

impl StyleIndex {
    pub fn from_project(project: &ProjectConfiguration) -> Self {
        let segments = project
            .timeline
            .as_ref()
            .map_or(&[][..], |timeline| timeline.style_segments.as_slice());
        Self::from_segments(segments)
    }

    pub fn from_segments(segments: &[StyleSegment]) -> Self {
        let mut index = Self::default();
        let mut coords: Vec<f64> = Vec::new();
        let mut events: Vec<(f64, bool, usize)> = Vec::new();
        for (segment_index, segment) in segments.iter().enumerate() {
            if segment.enabled
                && segment.start.is_finite()
                && segment.end.is_finite()
                && segment.start >= 0.0
                && segment.end > segment.start
            {
                let start = if segment.start == 0.0 {
                    0.0
                } else {
                    segment.start
                };
                let end = segment.end;
                coords.push(start);
                coords.push(end);
                events.push((start, true, segment_index));
                events.push((end, false, segment_index));
            }
            if segment.enabled
                && segment
                    .overrides
                    .cursor
                    .as_ref()
                    .is_some_and(|cursor| !cursor.hide)
            {
                index.has_enabled_visible_cursor = true;
            }
            if segment.is_active_at(segment.start) {
                if segment
                    .overrides
                    .camera
                    .as_ref()
                    .is_some_and(|camera| !camera.hide)
                {
                    index.reveals_camera_at_start = true;
                }
                if let Some(cursor) = segment.overrides.cursor.as_ref() {
                    index.cursor_overrides_at_start.push(segment_index);
                    index.reveals_non_raw_cursor_at_start |= !cursor.raw;
                }
            }
        }
        if events.is_empty() {
            return index;
        }
        coords.push(0.0);
        coords.sort_by(f64::total_cmp);
        coords.dedup();
        events.sort_by(|left, right| left.0.total_cmp(&right.0));

        let mut background = BTreeSet::<StyleKey>::new();
        let mut camera = BTreeSet::<StyleKey>::new();
        let mut cursor = BTreeSet::<StyleKey>::new();
        let mut padding = BTreeSet::<StyleKey>::new();
        let mut event_index = 0;
        for &coord in &coords {
            while event_index < events.len() && events[event_index].0.total_cmp(&coord).is_eq() {
                let (_, is_start, segment_index) = events[event_index];
                let segment = &segments[segment_index];
                let key = style_key(segment.track, segment.start, segment_index);
                let update = |set: &mut BTreeSet<StyleKey>, present: bool, key: StyleKey| match (
                    present, is_start,
                ) {
                    (true, true) => {
                        set.insert(key);
                    }
                    (true, false) => {
                        set.remove(&key);
                    }
                    _ => {}
                };
                update(&mut background, segment.overrides.background.is_some(), key);
                update(&mut camera, segment.overrides.camera.is_some(), key);
                update(&mut cursor, segment.overrides.cursor.is_some(), key);
                update(
                    &mut padding,
                    segment
                        .overrides
                        .camera_only_padding
                        .is_some_and(f64::is_finite),
                    key,
                );
                event_index += 1;
            }
            let winner = |set: &BTreeSet<StyleKey>| set.last().map(|&(_, _, segment)| segment);
            index.selections.push(StyleSelection {
                background: winner(&background),
                camera: winner(&camera),
                cursor: winner(&cursor),
                camera_only_padding: winner(&padding),
            });
        }
        index.starts = coords;
        index
    }

    pub fn selection_at(&self, time: f64) -> StyleSelection {
        if self.starts.is_empty() || !time.is_finite() || time < 0.0 {
            return StyleSelection::default();
        }
        let next = self.starts.partition_point(|&start| start <= time);
        next.checked_sub(1)
            .and_then(|index| self.selections.get(index))
            .copied()
            .unwrap_or_default()
    }

    pub fn reveals_camera_at_start(&self) -> bool {
        self.reveals_camera_at_start
    }

    pub fn has_enabled_visible_cursor(&self) -> bool {
        self.has_enabled_visible_cursor
    }

    pub fn reveals_non_raw_cursor_at_start(&self) -> bool {
        self.reveals_non_raw_cursor_at_start
    }

    pub fn cursor_overrides_at_start(&self) -> &[usize] {
        &self.cursor_overrides_at_start
    }
}

struct StyleSnapshotEntry {
    source: Weak<ProjectConfiguration>,
    index: Arc<StyleIndex>,
    generation: u64,
}

#[derive(Default)]
struct StyleSnapshotRegistry {
    next_generation: u64,
    entries: HashMap<usize, StyleSnapshotEntry>,
}

static STYLE_SNAPSHOTS: LazyLock<Mutex<StyleSnapshotRegistry>> =
    LazyLock::new(|| Mutex::new(StyleSnapshotRegistry::default()));

const MAX_STYLE_SNAPSHOTS: usize = 128;

pub fn register_project_snapshot(project: &Arc<ProjectConfiguration>) -> Arc<StyleIndex> {
    let key = Arc::as_ptr(project) as usize;
    {
        let registry = STYLE_SNAPSHOTS.lock().unwrap();
        if let Some(entry) = registry.entries.get(&key)
            && entry
                .source
                .upgrade()
                .is_some_and(|existing| Arc::ptr_eq(&existing, project))
        {
            return Arc::clone(&entry.index);
        }
    }
    let index = Arc::new(StyleIndex::from_project(project));
    let mut registry = STYLE_SNAPSHOTS.lock().unwrap();
    if let Some(entry) = registry.entries.get(&key)
        && entry
            .source
            .upgrade()
            .is_some_and(|existing| Arc::ptr_eq(&existing, project))
    {
        return Arc::clone(&entry.index);
    }
    registry.next_generation = registry.next_generation.wrapping_add(1);
    let generation = registry.next_generation;
    if registry.entries.len() >= MAX_STYLE_SNAPSHOTS {
        registry
            .entries
            .retain(|_, entry| entry.source.strong_count() > 0);
        while registry.entries.len() >= MAX_STYLE_SNAPSHOTS {
            let Some(oldest) = registry
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.generation)
                .map(|(&key, _)| key)
            else {
                break;
            };
            registry.entries.remove(&oldest);
        }
    }
    registry.entries.insert(
        key,
        StyleSnapshotEntry {
            source: Arc::downgrade(project),
            index: Arc::clone(&index),
            generation,
        },
    );
    index
}

fn snapshot_arc(project: &ProjectConfiguration) -> Option<Arc<ProjectConfiguration>> {
    let key = project as *const ProjectConfiguration as usize;
    let registry = STYLE_SNAPSHOTS.lock().unwrap();
    let entry = registry.entries.get(&key)?;
    let source = entry.source.upgrade()?;
    std::ptr::eq(Arc::as_ptr(&source), project).then_some(source)
}

pub fn project_snapshot(project: &ProjectConfiguration) -> Option<Arc<ProjectConfiguration>> {
    snapshot_arc(project)
}

fn snapshot_index(project: &ProjectConfiguration) -> Option<Arc<StyleIndex>> {
    let key = project as *const ProjectConfiguration as usize;
    let registry = STYLE_SNAPSHOTS.lock().unwrap();
    let entry = registry.entries.get(&key)?;
    let source = entry.source.upgrade()?;
    std::ptr::eq(Arc::as_ptr(&source), project).then(|| Arc::clone(&entry.index))
}

#[derive(Clone, Copy, Debug)]
pub struct StyleView<'a> {
    base: &'a ProjectConfiguration,
    selection: StyleSelection,
}

impl<'a> StyleView<'a> {
    pub fn new(base: &'a ProjectConfiguration, selection: StyleSelection) -> Self {
        Self { base, selection }
    }

    pub fn base(self) -> &'a ProjectConfiguration {
        self.base
    }

    pub fn selection(self) -> StyleSelection {
        self.selection
    }

    pub fn is_unstyled(self) -> bool {
        self.selection.is_unstyled()
    }

    fn segment_override<T>(
        self,
        segment_index: Option<usize>,
        select: impl Fn(&'a StyleOverrides) -> Option<&'a T>,
    ) -> Option<&'a T> {
        let segment_index = segment_index?;
        let timeline = self.base.timeline.as_ref();
        let selected = timeline
            .and_then(|timeline| timeline.style_segments.get(segment_index))
            .and_then(|segment| select(&segment.overrides));
        debug_assert!(
            selected.is_some(),
            "style selection {segment_index} must resolve to an override"
        );
        selected
    }

    pub fn background(self) -> &'a BackgroundConfiguration {
        self.segment_override(self.selection.background, |overrides| {
            overrides.background.as_ref()
        })
        .unwrap_or(&self.base.background)
    }

    pub fn camera(self) -> &'a Camera {
        self.segment_override(self.selection.camera, |overrides| overrides.camera.as_ref())
            .unwrap_or(&self.base.camera)
    }

    pub fn cursor(self) -> &'a CursorConfiguration {
        self.segment_override(self.selection.cursor, |overrides| overrides.cursor.as_ref())
            .unwrap_or(&self.base.cursor)
    }

    pub fn cursor_only_padding(self) -> f64 {
        self.segment_override(self.selection.camera_only_padding, |overrides| {
            overrides
                .camera_only_padding
                .as_ref()
                .filter(|padding| padding.is_finite())
        })
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 40.0)
    }

    pub fn to_owned_configuration(self) -> ProjectConfiguration {
        let mut configuration = self.base.clone();
        if !self.is_unstyled() {
            configuration.background = self.background().clone();
            configuration.camera = self.camera().clone();
            configuration.cursor = self.cursor().clone();
        }
        configuration
    }
}

#[derive(Clone, Debug)]
pub struct StyledProject {
    base: Arc<ProjectConfiguration>,
    selection: StyleSelection,
}

impl StyledProject {
    pub fn new(base: Arc<ProjectConfiguration>, selection: StyleSelection) -> Self {
        Self { base, selection }
    }

    pub fn base(&self) -> &ProjectConfiguration {
        &self.base
    }

    pub fn base_arc(&self) -> &Arc<ProjectConfiguration> {
        &self.base
    }

    pub fn selection(&self) -> StyleSelection {
        self.selection
    }

    pub fn view(&self) -> StyleView<'_> {
        StyleView::new(&self.base, self.selection)
    }

    pub fn background(&self) -> &BackgroundConfiguration {
        self.view().background()
    }

    pub fn camera(&self) -> &Camera {
        self.view().camera()
    }

    pub fn cursor(&self) -> &CursorConfiguration {
        self.view().cursor()
    }

    pub fn config_mut(&mut self) -> &mut ProjectConfiguration {
        self.selection = StyleSelection::default();
        Arc::make_mut(&mut self.base)
    }
}

impl std::ops::Deref for StyledProject {
    type Target = ProjectConfiguration;

    fn deref(&self) -> &ProjectConfiguration {
        &self.base
    }
}

impl std::ops::Deref for StyleView<'_> {
    type Target = ProjectConfiguration;

    fn deref(&self) -> &ProjectConfiguration {
        self.base
    }
}

#[derive(Debug, Default)]
pub struct ProjectStyleCache {
    cached: Mutex<ProjectStyleCacheState>,
}

#[derive(Debug, Default)]
struct ProjectStyleCacheState {
    source: Option<Weak<ProjectConfiguration>>,
    index: Option<Arc<StyleIndex>>,
    snapshot: Vec<CachedStyle>,
}

#[derive(Debug)]
struct CachedStyle {
    styles: [Option<usize>; 3],
    project: Arc<ProjectConfiguration>,
}

impl ProjectStyleCache {
    fn source_matches(
        source: &Option<Weak<ProjectConfiguration>>,
        project: &Arc<ProjectConfiguration>,
    ) -> bool {
        source.as_ref().is_some_and(|cached| {
            cached
                .upgrade()
                .is_some_and(|source| Arc::ptr_eq(&source, project))
        })
    }

    pub fn style_index(&self, project: &Arc<ProjectConfiguration>) -> Arc<StyleIndex> {
        {
            let cached = self.cached.lock().unwrap();
            if Self::source_matches(&cached.source, project)
                && let Some(index) = cached.index.as_ref()
            {
                return Arc::clone(index);
            }
        }
        let index = register_project_snapshot(project);
        let mut cached = self.cached.lock().unwrap();
        if Self::source_matches(&cached.source, project) {
            if let Some(existing) = cached.index.as_ref() {
                return Arc::clone(existing);
            }
            cached.index = Some(Arc::clone(&index));
        } else {
            cached.source = Some(Arc::downgrade(project));
            cached.index = Some(Arc::clone(&index));
            cached.snapshot.clear();
        }
        index
    }

    pub fn resolve_view<'a>(
        &self,
        project: &'a Arc<ProjectConfiguration>,
        time: f64,
    ) -> StyleView<'a> {
        let index = self.style_index(project);
        StyleView::new(project, index.selection_at(time))
    }

    pub fn resolve(
        &self,
        project: &Arc<ProjectConfiguration>,
        time: f64,
    ) -> Arc<ProjectConfiguration> {
        let index = self.style_index(project);
        let selection = index.selection_at(time);
        let styles = selection.indices();
        if styles == [None; 3] {
            return Arc::clone(project);
        }
        {
            let cached = self.cached.lock().unwrap();
            if Self::source_matches(&cached.source, project)
                && let Some(entry) = cached.snapshot.iter().find(|entry| entry.styles == styles)
            {
                return Arc::clone(&entry.project);
            }
        }

        let resolved = Arc::new(StyleView::new(project, selection).to_owned_configuration());
        let mut cached = self.cached.lock().unwrap();
        if Self::source_matches(&cached.source, project) {
            if let Some(entry) = cached.snapshot.iter().find(|entry| entry.styles == styles) {
                return Arc::clone(&entry.project);
            }
            if cached.snapshot.len() >= 32 {
                cached.snapshot.remove(0);
            }
            cached.snapshot.push(CachedStyle {
                styles,
                project: Arc::clone(&resolved),
            });
        } else {
            cached.source = Some(Arc::downgrade(project));
            cached.index = Some(index);
            cached.snapshot.clear();
            cached.snapshot.push(CachedStyle {
                styles,
                project: Arc::clone(&resolved),
            });
        }
        resolved
    }
}

/// The screen motion rules new projects start on, see
/// [`ProjectConfiguration::screen_motion_version`].
pub const SCREEN_MOTION_VERSION: u32 = 1;

/// Rounding a new project gets when its background first gains padding: a
/// tighter corner than older projects' 7.5, about 30 px on a 1080p screen.
pub const NEW_PROJECT_ROUNDING: f64 = 5.5;

impl ProjectConfiguration {
    /// Where a new recording or import starts. Differs from `Default` (which
    /// is what an older project missing a field reads as) only in framing
    /// and motion: even padding, a lighter and softer card shadow, the
    /// new-project zoom spring, the newer auto zoom rules and the new-project
    /// cursor. At zero padding both padding modes lay out
    /// identically and the card fills the frame, so neither shows until the
    /// card has room around it.
    pub fn for_new_project() -> Self {
        let mut config = Self::default();
        config.background.padding_mode = PaddingMode::Even;
        config.background.shadow = 50.0;
        config.background.advanced_shadow = Some(ShadowConfiguration {
            size: 0.0,
            opacity: 62.4,
            blur: 46.7,
        });
        config.screen_movement_spring = ScreenMovementSpring::NEW_PROJECT;
        config.cursor = CursorConfiguration::for_new_project();
        config.auto_zoom_version = crate::auto_zoom::AUTO_ZOOM_VERSION;
        config.auto_zoom_pending = true;
        config.screen_motion_version = SCREEN_MOTION_VERSION;
        config
    }

    pub fn with_preset(&self, mut preset: Self) -> Self {
        let settings = preset.captions.take().map(|captions| captions.settings);
        preset.captions = match (self.captions.clone(), settings) {
            (Some(mut captions), settings) => {
                let filler_language = captions.settings.filler_language.take();
                captions.settings = CaptionSettings {
                    filler_language,
                    ..settings.unwrap_or_default()
                };
                Some(captions)
            }
            (None, Some(settings)) => Some(CaptionsData {
                settings: CaptionSettings {
                    filler_language: None,
                    ..settings
                },
                ..Default::default()
            }),
            (None, None) => None,
        };
        preset.timeline = self.timeline.clone();
        preset.clip_alignment_version = self.clip_alignment_version;
        preset.text_size_version = self.text_size_version;
        preset.text_anim_version = self.text_anim_version;
        preset.auto_zoom_version = self.auto_zoom_version;
        preset.auto_zoom_pending = self.auto_zoom_pending;
        preset.screen_motion_version = self.screen_motion_version;
        preset.overlay_order = self.overlay_order.clone();
        preset.overlay_order_with_shapes = self.overlay_order_with_shapes.clone();
        preset.clips = self.clips.clone();
        preset.markers = self.markers.clone();
        preset.camera_picture = self.camera_picture.clone();
        preset
    }

    /// The saved overlay stacking order, top first.
    pub fn overlay_order(&self) -> &[OverlayTrack] {
        if self.overlay_order_with_shapes.is_empty() {
            &self.overlay_order
        } else {
            &self.overlay_order_with_shapes
        }
    }

    pub fn has_overlay_order(&self) -> bool {
        !self.overlay_order().is_empty()
    }

    /// Saves `order`, writing the newer kinds only to the field older builds
    /// ignore.
    pub fn set_overlay_order(&mut self, order: Vec<OverlayTrack>) {
        if order.iter().all(|track| track.kind.is_legacy()) {
            self.overlay_order = order;
            self.overlay_order_with_shapes.clear();
        } else {
            self.overlay_order = order
                .iter()
                .copied()
                .filter(|track| track.kind.is_legacy())
                .collect();
            self.overlay_order_with_shapes = order;
        }
    }

    pub fn resolved_overlay_order(&self, available: &[OverlayTrack]) -> Vec<OverlayTrack> {
        let saved = self.overlay_order();
        let mut ordered = Vec::with_capacity(available.len());
        for track in available {
            if !saved.contains(track) && !ordered.contains(track) {
                ordered.push(*track);
            }
        }
        for track in saved {
            if available.contains(track) && !ordered.contains(track) {
                ordered.push(*track);
            }
        }
        ordered
    }

    pub fn overlay_tracks(&self) -> Vec<OverlayTrack> {
        let Some(timeline) = &self.timeline else {
            return Vec::new();
        };
        let mut available = Vec::new();
        for (kind, mut tracks) in [
            (
                OverlayTrackKind::Text,
                timeline
                    .text_segments
                    .iter()
                    .map(|segment| segment.track)
                    .collect::<Vec<_>>(),
            ),
            (
                OverlayTrackKind::Shape,
                timeline
                    .shape_segments
                    .iter()
                    .map(|segment| segment.track)
                    .collect::<Vec<_>>(),
            ),
            (
                OverlayTrackKind::Image,
                timeline
                    .image_segments
                    .iter()
                    .map(|segment| segment.track)
                    .collect::<Vec<_>>(),
            ),
            (
                OverlayTrackKind::Mask,
                timeline
                    .mask_segments
                    .iter()
                    .map(|segment| segment.track)
                    .collect::<Vec<_>>(),
            ),
        ] {
            tracks.sort_unstable();
            tracks.dedup();
            available.extend(
                tracks
                    .into_iter()
                    .rev()
                    .map(|track| OverlayTrack { kind, track }),
            );
        }
        self.resolved_overlay_order(&available)
    }

    #[cfg(test)]
    fn style_override_at<T>(
        &self,
        time: f64,
        select: impl Fn(&StyleOverrides) -> Option<&T>,
    ) -> Option<&T> {
        self.timeline
            .as_ref()?
            .style_segments
            .iter()
            .enumerate()
            .filter(|(_, segment)| segment.is_active_at(time))
            .filter_map(|(index, segment)| {
                select(&segment.overrides).map(|value| (index, segment, value))
            })
            .max_by(|(left_index, left, _), (right_index, right, _)| {
                left.track
                    .cmp(&right.track)
                    .then_with(|| {
                        left.start
                            .partial_cmp(&right.start)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| left_index.cmp(right_index))
            })
            .map(|(_, _, value)| value)
    }

    pub fn style_index(&self) -> Arc<StyleIndex> {
        snapshot_index(self).unwrap_or_else(|| Arc::new(StyleIndex::from_project(self)))
    }

    fn selection_wins(segments: &[StyleSegment], candidate: usize, current: usize) -> bool {
        let candidate = &segments[candidate];
        let current = &segments[current];
        candidate.track > current.track
            || (candidate.track == current.track && candidate.start >= current.start)
    }

    fn linear_selection_at(&self, time: f64) -> StyleSelection {
        let mut selection = StyleSelection::default();
        let Some(timeline) = &self.timeline else {
            return selection;
        };
        let segments = timeline.style_segments.as_slice();
        for (index, segment) in segments.iter().enumerate() {
            if !segment.is_active_at(time) {
                continue;
            }
            let wins = |current: Option<usize>| {
                current.is_none_or(|previous| Self::selection_wins(segments, index, previous))
            };
            if segment.overrides.background.is_some() && wins(selection.background) {
                selection.background = Some(index);
            }
            if segment.overrides.camera.is_some() && wins(selection.camera) {
                selection.camera = Some(index);
            }
            if segment.overrides.cursor.is_some() && wins(selection.cursor) {
                selection.cursor = Some(index);
            }
            if segment
                .overrides
                .camera_only_padding
                .is_some_and(f64::is_finite)
                && wins(selection.camera_only_padding)
            {
                selection.camera_only_padding = Some(index);
            }
        }
        selection
    }

    fn style_selection_at(&self, time: f64) -> StyleSelection {
        if let Some(index) = snapshot_index(self) {
            index.selection_at(time)
        } else {
            self.linear_selection_at(time)
        }
    }

    pub fn style_selection_at_with_index(&self, time: f64, index: &StyleIndex) -> StyleSelection {
        index.selection_at(time)
    }

    pub fn style_view_at(&self, time: f64) -> StyleView<'_> {
        StyleView::new(self, self.style_selection_at(time))
    }

    pub fn style_view_at_with_index(&self, time: f64, index: &StyleIndex) -> StyleView<'_> {
        StyleView::new(self, index.selection_at(time))
    }

    fn selected_override<'a, T>(
        &'a self,
        segment: Option<usize>,
        select: impl Fn(&'a StyleOverrides) -> Option<&'a T>,
    ) -> Option<&'a T> {
        let segment = segment?;
        let selected = self
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.style_segments.get(segment))
            .and_then(|segment| select(&segment.overrides));
        debug_assert!(
            selected.is_some(),
            "style selection {segment} must resolve to an override"
        );
        selected
    }

    pub fn cursor_at(&self, time: f64) -> &CursorConfiguration {
        if let Some(index) = snapshot_index(self) {
            return self.cursor_at_with_index(time, &index);
        }
        self.cursor_for_selection(self.linear_selection_at(time))
    }

    pub fn cursor_at_with_index(&self, time: f64, index: &StyleIndex) -> &CursorConfiguration {
        self.cursor_for_selection(index.selection_at(time))
    }

    fn cursor_for_selection(&self, selection: StyleSelection) -> &CursorConfiguration {
        self.selected_override(selection.cursor, |overrides| overrides.cursor.as_ref())
            .unwrap_or(&self.cursor)
    }

    fn style_indices_at(&self, time: f64) -> [Option<usize>; 3] {
        self.style_selection_at(time).indices()
    }

    pub fn style_at(&self, time: f64) -> Cow<'_, Self> {
        let Some(timeline) = &self.timeline else {
            return Cow::Borrowed(self);
        };
        let [background, camera, cursor] = self.style_indices_at(time);
        if background.is_none() && camera.is_none() && cursor.is_none() {
            return Cow::Borrowed(self);
        }
        let mut configuration = self.clone();
        if let Some(background) = background
            .and_then(|index| timeline.style_segments[index].overrides.background.as_ref())
        {
            configuration.background = background.clone();
        }
        if let Some(camera) =
            camera.and_then(|index| timeline.style_segments[index].overrides.camera.as_ref())
        {
            configuration.camera = camera.clone();
        }
        if let Some(cursor) =
            cursor.and_then(|index| timeline.style_segments[index].overrides.cursor.as_ref())
        {
            configuration.cursor = cursor.clone();
        }
        Cow::Owned(configuration)
    }

    pub fn camera_only_padding_at(&self, time: f64) -> f64 {
        if let Some(index) = snapshot_index(self) {
            return self.camera_only_padding_at_with_index(time, &index);
        }
        let selection = self.linear_selection_at(time);
        self.padding_for_selection(selection)
    }

    pub fn camera_only_padding_at_with_index(&self, time: f64, index: &StyleIndex) -> f64 {
        self.padding_for_selection(index.selection_at(time))
    }

    fn padding_for_selection(&self, selection: StyleSelection) -> f64 {
        self.selected_override(selection.camera_only_padding, |overrides| {
            overrides
                .camera_only_padding
                .as_ref()
                .filter(|padding| padding.is_finite())
        })
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 40.0)
    }

    pub fn requires_camera(&self) -> bool {
        if !self.camera.hide {
            return true;
        }
        if let Some(index) = snapshot_index(self) {
            return index.reveals_camera_at_start();
        }
        self.timeline.as_ref().is_some_and(|timeline| {
            timeline.style_segments.iter().any(|segment| {
                segment.is_active_at(segment.start)
                    && segment
                        .overrides
                        .camera
                        .as_ref()
                        .is_some_and(|camera| !camera.hide)
            })
        })
    }

    pub fn requires_camera_with_index(&self, index: &StyleIndex) -> bool {
        !self.camera.hide || index.reveals_camera_at_start()
    }

    pub fn has_enabled_visible_cursor_override(&self) -> bool {
        if let Some(index) = snapshot_index(self) {
            return index.has_enabled_visible_cursor();
        }
        self.timeline.as_ref().is_some_and(|timeline| {
            timeline.style_segments.iter().any(|segment| {
                segment.enabled
                    && segment
                        .overrides
                        .cursor
                        .as_ref()
                        .is_some_and(|cursor| !cursor.hide)
            })
        })
    }

    pub fn has_enabled_visible_cursor_override_with_index(&self, index: &StyleIndex) -> bool {
        index.has_enabled_visible_cursor()
    }

    pub fn reveals_non_raw_cursor_at_start(&self) -> bool {
        if let Some(index) = snapshot_index(self) {
            return index.reveals_non_raw_cursor_at_start();
        }
        self.timeline.as_ref().is_some_and(|timeline| {
            timeline.style_segments.iter().any(|segment| {
                segment.is_active_at(segment.start)
                    && segment
                        .overrides
                        .cursor
                        .as_ref()
                        .is_some_and(|cursor| !cursor.raw)
            })
        })
    }

    pub fn reveals_non_raw_cursor_at_start_with_index(&self, index: &StyleIndex) -> bool {
        index.reveals_non_raw_cursor_at_start()
    }
    pub fn any_cursor_override_active_at_start(
        &self,
        mut predicate: impl FnMut(&CursorConfiguration) -> bool,
    ) -> bool {
        if let Some(index) = snapshot_index(self) {
            return self.timeline.as_ref().is_some_and(|timeline| {
                index
                    .cursor_overrides_at_start()
                    .iter()
                    .filter_map(|&segment_index| timeline.style_segments.get(segment_index))
                    .filter_map(|segment| segment.overrides.cursor.as_ref())
                    .any(&mut predicate)
            });
        }
        self.timeline.as_ref().is_some_and(|timeline| {
            timeline
                .style_segments
                .iter()
                .filter(|segment| segment.is_active_at(segment.start))
                .filter_map(|segment| segment.overrides.cursor.as_ref())
                .any(predicate)
        })
    }

    fn default_screen_motion_blur() -> f32 {
        // With length-based blur semantics (amount scales the smear length,
        // output fully blurred) 1.0 gives the natural out-of-the-box look.
        1.0
    }

    pub fn validate(&self) -> Result<(), AnnotationValidationError> {
        for annotation in &self.annotations {
            annotation.validate()?;
        }

        Ok(())
    }

    pub fn load(project_path: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        Self::read_file(project_path.as_ref(), true)
    }

    pub fn load_read_only(project_path: &Path) -> std::io::Result<Self> {
        Self::read_file(project_path, false)
    }

    pub(crate) fn read_file(project_path: &Path, allow_writes: bool) -> std::io::Result<Self> {
        let config_path = project_path.join("project-config.json");
        let keep_unreadable = |bytes: &[u8]| {
            if allow_writes {
                keep_unreadable_config(&config_path, bytes);
            }
        };
        let config_str = String::from_utf8(std::fs::read(&config_path)?).map_err(|error| {
            keep_unreadable(error.as_bytes());
            std::io::Error::new(std::io::ErrorKind::InvalidData, error.utf8_error())
        })?;
        let migration_keys = serde_json::from_str::<MigrationKeys>(&config_str).ok();
        let missing_screen_motion_blur = migration_keys
            .as_ref()
            .is_some_and(|keys| !keys.screen_motion_blur);
        let needs_camera_migration = migration_keys
            .as_ref()
            .and_then(|keys| keys.camera.as_ref())
            .is_some_and(|camera| {
                camera.zoom_size || camera.advanced_shadow || camera.rounding_type
            });
        let mut config: Self = serde_json::from_str(&config_str).map_err(|error| {
            keep_unreadable(config_str.as_bytes());
            std::io::Error::new(std::io::ErrorKind::InvalidData, error)
        })?;
        if let Some(exact) = migration_keys
            .as_ref()
            .and_then(|keys| keys.aspect_ratio_exact.clone())
            .and_then(|value| serde_json::from_value::<AspectRatio>(value).ok())
        {
            config.aspect_ratio = Some(exact);
        }
        let cursor_motion_blur = config.cursor.motion_blur.clamp(0.0, 1.0);
        let screen_motion_blur = config.screen_motion_blur.clamp(0.0, 1.0);
        let needs_motion_blur_clamp = (config.cursor.motion_blur - cursor_motion_blur).abs()
            > f32::EPSILON
            || (config.screen_motion_blur - screen_motion_blur).abs() > f32::EPSILON;
        let needs_screen_motion_blur_migration = missing_screen_motion_blur
            || (screen_motion_blur - cursor_motion_blur).abs() > f32::EPSILON;
        config.cursor.motion_blur = cursor_motion_blur;
        if needs_screen_motion_blur_migration {
            config.screen_motion_blur = config.cursor.motion_blur;
        } else {
            config.screen_motion_blur = screen_motion_blur;
        }

        // Legacy text configs coupled glyph size to the box: the renderer
        // multiplied font_size by size.y / 0.2. Bake that factor into
        // font_size so the new decoupled law renders them identically.
        let mut needs_text_size_migration = false;
        if config.text_size_version == 0 {
            if let Some(timeline) = config.timeline.as_mut() {
                for segment in &mut timeline.text_segments {
                    let scale = (segment.size.y / 0.2).clamp(0.25, 4.0) as f32;
                    let migrated = (segment.font_size * scale).clamp(1.0, 480.0);
                    if (migrated - segment.font_size).abs() > f32::EPSILON {
                        segment.font_size = migrated;
                        needs_text_size_migration = true;
                    }
                }
            }
            config.text_size_version = TEXT_SIZE_VERSION;
        }

        if config.text_anim_version == 0 {
            if let Some(timeline) = config.timeline.as_mut() {
                for segment in &mut timeline.text_segments {
                    let fade = segment.fade_duration.max(0.0);
                    segment.animation_in_duration = fade;
                    segment.animation_out_duration = fade;
                    if fade == 0.0 {
                        segment.animation_in = TextAnimation::None;
                        segment.animation_out = TextAnimation::None;
                    }
                }
            }
            config.text_anim_version = TEXT_ANIM_VERSION;
        }

        // Auto-calculated camera offsets used to repeat the camera decoder's
        // start-time alignment, playing the camera ahead by the same amount.
        // The correct automatic value is always 0; user-entered offsets stay.
        let mut needs_clip_offset_repair = false;
        for clip in &mut config.clips {
            if clip.offsets_auto_calculated && clip.offsets.camera != 0.0 {
                clip.offsets.camera = 0.0;
                needs_clip_offset_repair = true;
            }
        }

        config.validate().map_err(|error| {
            keep_unreadable(config_str.as_bytes());
            std::io::Error::new(std::io::ErrorKind::InvalidData, error)
        })?;

        if allow_writes
            && (needs_camera_migration
                || needs_motion_blur_clamp
                || needs_screen_motion_blur_migration
                || needs_text_size_migration
                || needs_clip_offset_repair)
        {
            match config.write(project_path) {
                Ok(_) => {
                    eprintln!("Updated project-config.json migrated settings");
                }
                Err(error) => {
                    eprintln!("Failed to migrate project-config.json: {error}");
                }
            }
        }

        Ok(config)
    }

    /// The project file's JSON. A ratio older versions do not know goes in
    /// `aspectRatioExact`, with its nearest known ratio in `aspectRatio`.
    pub fn to_file_json(&self) -> Result<String, serde_json::Error> {
        match &self.aspect_ratio {
            Some(ratio) if !ratio.is_legacy() => {
                let mut value = serde_json::to_value(self)?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("aspectRatio".into(), serde_json::to_value(ratio.legacy())?);
                    object.insert(EXACT_ASPECT_RATIO_KEY.into(), serde_json::to_value(ratio)?);
                }
                serde_json::to_string_pretty(&value)
            }
            _ => serde_json::to_string_pretty(self),
        }
    }

    pub fn write(&self, project_path: impl AsRef<Path>) -> Result<(), std::io::Error> {
        self.validate()
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;

        let project_path = project_path.as_ref();
        let config_path = project_path.join("project-config.json");
        let temp_path = tempfile::TempPath::from_path(
            project_path.join(format!(".project-config-{}.json.tmp", uuid::Uuid::new_v4())),
        );
        let config = self.to_file_json()?;
        let mut file = std::fs::File::create(&temp_path)?;
        file.write_all(config.as_bytes())?;
        file.sync_all()?;
        drop(file);

        std::fs::rename(&temp_path, &config_path)
    }

    pub fn get_segment_time(&self, frame_time: f64) -> Option<(f64, &TimelineSegment)> {
        self.timeline
            .as_ref()
            .and_then(|t| t.get_segment_time(frame_time))
    }

    pub fn cursor_visibility_at(&self, output_time: f64) -> f64 {
        self.timeline
            .as_ref()
            .map_or(1.0, |timeline| timeline.cursor_visibility_at(output_time))
    }
}

pub const SLOW_SMOOTHING_SAMPLES: usize = 24;
pub const REGULAR_SMOOTHING_SAMPLES: usize = 16;
pub const FAST_SMOOTHING_SAMPLES: usize = 10;

pub const SLOW_VELOCITY_THRESHOLD: f64 = 0.003;
pub const REGULAR_VELOCITY_THRESHOLD: f64 = 0.008;
pub const FAST_VELOCITY_THRESHOLD: f64 = 0.015;

#[cfg(test)]
mod notch_tests {
    use super::*;

    const RECORDED: DisplayNotch = DisplayNotch {
        x: 0.4,
        width: 0.2,
        height: 0.04,
    };

    fn enabled() -> NotchConfiguration {
        NotchConfiguration {
            enabled: true,
            ..Default::default()
        }
    }

    #[test]
    fn disabled_by_default() {
        assert_eq!(NotchConfiguration::default().resolve(Some(RECORDED)), None);
    }

    #[test]
    fn prefers_geometry_measured_at_capture_time() {
        assert_eq!(enabled().resolve(Some(RECORDED)), Some(RECORDED));
    }

    /// Recordings the recorder could not measure still get a notch on request;
    /// it just starts from the stock MacBook rect for the user to adjust.
    #[test]
    fn unmeasured_recordings_start_from_the_default_rect() {
        assert_eq!(enabled().resolve(None), Some(DEFAULT_MACBOOK_NOTCH));
    }

    /// Each field falls back independently, so resizing without repositioning
    /// leaves the notch where it was measured. Keeping the notch centred as it
    /// resizes is the editor's job, which lets its sliders show the real value.
    #[test]
    fn each_field_falls_back_on_its_own() {
        let resolved = NotchConfiguration {
            enabled: true,
            x: None,
            width: Some(0.1),
            height: Some(0.02),
        }
        .resolve(Some(RECORDED))
        .unwrap();

        assert_eq!(resolved.width, 0.1);
        assert_eq!(resolved.height, 0.02);
        assert_eq!(resolved.x, RECORDED.x);
    }

    #[test]
    fn explicit_x_overrides_the_centring() {
        let resolved = NotchConfiguration {
            enabled: true,
            x: Some(0.1),
            width: Some(0.2),
            height: None,
        }
        .resolve(Some(RECORDED))
        .unwrap();

        assert_eq!(resolved.x, 0.1);
    }

    #[test]
    fn placement_stays_inside_the_video() {
        let resolved = NotchConfiguration {
            enabled: true,
            x: Some(0.95),
            width: Some(0.2),
            height: None,
        }
        .resolve(Some(RECORDED))
        .unwrap();

        assert!(resolved.x + resolved.width <= 1.0, "{resolved:?}");
    }

    #[test]
    fn zero_sized_override_draws_nothing() {
        let config = NotchConfiguration {
            enabled: true,
            x: None,
            width: Some(0.0),
            height: None,
        };

        assert_eq!(config.resolve(Some(RECORDED)), None);
    }
}

/// Callers fall back to a default configuration when the file cannot be
/// read (written by a newer Cap, edited by hand) and save over it on the next
/// edit. A copy named after its contents keeps the original recoverable.
fn write_new_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(contents)
        .and_then(|()| file.sync_all())
        .inspect_err(|_| {
            let _ = std::fs::remove_file(path);
        })
}

fn keep_unreadable_config(config_path: &Path, contents: &[u8]) {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    contents.hash(&mut hasher);
    let backup = config_path.with_file_name(format!(
        "project-config.json.unreadable-{:016x}",
        hasher.finish()
    ));
    if backup.symlink_metadata().is_ok() {
        return;
    }
    // A fresh exclusively created file, never a predictable path that a
    // project folder from elsewhere could already hold as a symlink.
    let result = config_path
        .parent()
        .ok_or_else(|| std::io::Error::other("project config has no folder"))
        .and_then(tempfile::NamedTempFile::new_in)
        .and_then(|mut staged| {
            staged.write_all(contents)?;
            match staged.persist_noclobber(&backup) {
                Ok(_) => Ok(()),
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    Err(error.error)
                }
                // exFAT on macOS and some network volumes refuse the
                // no-replace move. Claim the name with O_EXCL instead, which
                // also never follows or replaces an existing entry.
                Err(_) => write_new_file(&backup, contents),
            }
        });
    match result {
        Ok(()) => {
            tracing::warn!(path = %backup.display(), "kept a copy of an unreadable project config")
        }
        Err(error) => {
            tracing::warn!(path = %backup.display(), %error, "could not keep a copy of an unreadable project config");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn new_ratios_degrade_for_older_versions_and_come_back_for_new_ones() {
        // The ratio enum as every earlier Cap version has it.
        #[derive(Deserialize, Debug, PartialEq)]
        #[serde(rename_all = "camelCase")]
        enum OldAspectRatio {
            Wide,
            Vertical,
            Square,
            Classic,
            Tall,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        #[derive(Default)]
        struct OldConfig {
            aspect_ratio: Option<OldAspectRatio>,
        }

        for (ratio, old) in [
            (AspectRatio::FiveByFour, OldAspectRatio::Classic),
            (AspectRatio::ThreeByTwo, OldAspectRatio::Classic),
            (AspectRatio::FourByFive, OldAspectRatio::Tall),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut config = ProjectConfiguration::default();
            config.aspect_ratio = Some(ratio.clone());
            config.write(dir.path()).unwrap();
            let file = std::fs::read_to_string(dir.path().join("project-config.json")).unwrap();
            let older: OldConfig = serde_json::from_str(&file).unwrap();
            assert_eq!(older.aspect_ratio, Some(old), "{ratio:?}");
            let reloaded = ProjectConfiguration::load(dir.path()).unwrap();
            assert_eq!(
                serde_json::to_value(&reloaded.aspect_ratio).unwrap(),
                serde_json::to_value(Some(&ratio)).unwrap()
            );
        }

        let mut classic = ProjectConfiguration::default();
        classic.aspect_ratio = Some(AspectRatio::Classic);
        assert_eq!(
            classic.to_file_json().unwrap(),
            serde_json::to_string_pretty(&classic).unwrap(),
            "known ratios write exactly as before"
        );
        assert!(!classic.to_file_json().unwrap().contains("aspectRatioExact"));
    }

    #[test]
    fn aspect_ratios_keep_their_names_and_add_three() {
        let names = [
            (AspectRatio::Wide, "wide"),
            (AspectRatio::Vertical, "vertical"),
            (AspectRatio::Square, "square"),
            (AspectRatio::Classic, "classic"),
            (AspectRatio::Tall, "tall"),
            (AspectRatio::FiveByFour, "fiveByFour"),
            (AspectRatio::ThreeByTwo, "threeByTwo"),
            (AspectRatio::FourByFive, "fourByFive"),
        ];
        for (ratio, name) in names {
            assert_eq!(
                serde_json::to_value(&ratio).unwrap(),
                Value::String(name.into())
            );
            let back: AspectRatio = serde_json::from_value(Value::String(name.into())).unwrap();
            assert_eq!(
                serde_json::to_value(&back).unwrap(),
                Value::String(name.into())
            );
        }
    }

    #[test]
    fn new_projects_use_the_newer_screen_motion_and_saved_ones_keep_theirs() {
        assert_eq!(
            ProjectConfiguration::for_new_project().screen_motion_version,
            SCREEN_MOTION_VERSION
        );
        let saved: ProjectConfiguration = serde_json::from_str("{}").unwrap();
        assert_eq!(saved.screen_motion_version, 0);
        let written = serde_json::to_value(&saved).unwrap();
        assert!(written.get("screenMotionVersion").is_none());
        let fresh = serde_json::to_value(ProjectConfiguration::for_new_project()).unwrap();
        assert_eq!(fresh["screenMotionVersion"], 1);
        let reloaded: ProjectConfiguration = serde_json::from_value(fresh).unwrap();
        assert_eq!(reloaded.screen_motion_version, 1);
        let styled = saved.with_preset(ProjectConfiguration::for_new_project());
        assert_eq!(styled.screen_motion_version, 0);
    }

    #[test]
    fn an_unreadable_config_is_kept_before_callers_fall_back_to_defaults() {
        let project = tempfile::tempdir().unwrap();
        let config_path = project.path().join("project-config.json");
        let unreadable = r#"{"aspectRatio":"ultrawide","timeline":{"segments":[]}}"#;
        std::fs::write(&config_path, unreadable).unwrap();
        let backups = || {
            let mut names: Vec<String> = std::fs::read_dir(project.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.starts_with("project-config.json.unreadable-"))
                .collect();
            names.sort();
            names
        };

        for _ in 0..2 {
            let error = ProjectConfiguration::load(project.path()).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        }
        let kept = backups();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(
            std::fs::read_to_string(project.path().join(&kept[0])).unwrap(),
            unreadable
        );

        ProjectConfiguration::default()
            .write(project.path())
            .unwrap();
        ProjectConfiguration::load(project.path()).unwrap();
        assert_eq!(backups(), kept);
        // exFAT on macOS adds `._` AppleDouble files next to each one.
        let files = std::fs::read_dir(project.path())
            .unwrap()
            .filter(|entry| {
                !entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("._")
            })
            .count();
        assert_eq!(files, 2);
    }

    #[test]
    fn a_config_that_is_not_utf8_is_kept_too() {
        let project = tempfile::tempdir().unwrap();
        let unreadable = b"{\"aspectRatio\":\"wide\xff\"}".to_vec();
        std::fs::write(project.path().join("project-config.json"), &unreadable).unwrap();

        let error = ProjectConfiguration::load(project.path()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        let kept: Vec<_> = std::fs::read_dir(project.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("project-config.json.unreadable-")
            })
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(std::fs::read(&kept[0]).unwrap(), unreadable);
    }

    #[cfg(unix)]
    #[test]
    fn the_exclusive_fallback_never_replaces_or_follows_an_existing_entry() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, "keep me").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&victim, &link).unwrap();

        assert!(write_new_file(&link, b"copy").is_err());
        assert!(write_new_file(&victim, b"copy").is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");

        let fresh = dir.path().join("fresh");
        write_new_file(&fresh, b"copy").unwrap();
        assert_eq!(std::fs::read(&fresh).unwrap(), b"copy");
    }

    #[cfg(unix)]
    #[test]
    fn keeping_a_copy_never_writes_through_a_symlink_in_the_project() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim.txt");
        std::fs::write(&victim, "keep me").unwrap();
        for name in ["project-config.json.tmp", "project-config.tmp"] {
            std::os::unix::fs::symlink(&victim, project.path().join(name)).unwrap();
        }
        std::fs::write(
            project.path().join("project-config.json"),
            "{\"aspectRatio\":1}",
        )
        .unwrap();

        ProjectConfiguration::load(project.path()).unwrap_err();

        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
    }

    #[test]
    fn new_projects_use_the_newer_auto_zoom_rules_and_saved_ones_keep_theirs() {
        assert_eq!(
            ProjectConfiguration::for_new_project().auto_zoom_version,
            crate::auto_zoom::AUTO_ZOOM_VERSION
        );
        let saved: ProjectConfiguration = serde_json::from_str("{}").unwrap();
        assert_eq!(saved.auto_zoom_version, 0);
        let written = serde_json::to_value(&saved).unwrap();
        assert!(written.get("autoZoomVersion").is_none());
        let fresh = serde_json::to_value(ProjectConfiguration::for_new_project()).unwrap();
        assert_eq!(fresh["autoZoomVersion"], 1);
        let reloaded: ProjectConfiguration = serde_json::from_value(fresh).unwrap();
        assert_eq!(reloaded.auto_zoom_version, 1);
        let styled = saved.with_preset(ProjectConfiguration::for_new_project());
        assert_eq!(styled.auto_zoom_version, 0);
    }

    #[test]
    fn only_new_projects_wait_for_their_first_auto_zoom() {
        assert!(ProjectConfiguration::for_new_project().auto_zoom_pending);
        let saved: ProjectConfiguration = serde_json::from_str("{}").unwrap();
        assert!(!saved.auto_zoom_pending);
        assert!(
            serde_json::to_value(&saved)
                .unwrap()
                .get("autoZoomPending")
                .is_none()
        );
        let fresh = serde_json::to_value(ProjectConfiguration::for_new_project()).unwrap();
        assert_eq!(fresh["autoZoomPending"], true);
        assert!(
            !saved
                .with_preset(ProjectConfiguration::for_new_project())
                .auto_zoom_pending
        );
    }

    #[test]
    fn new_projects_get_the_larger_trailing_cursor_and_saved_ones_keep_theirs() {
        let fresh = ProjectConfiguration::for_new_project().cursor;
        assert_eq!(fresh.size, CursorConfiguration::NEW_PROJECT_SIZE);
        assert_eq!(fresh.follow, CursorFollow::Trailing);
        assert_eq!(fresh.press_animation, CursorPressAnimation::Held);
        assert_eq!(fresh.animation_style, CursorAnimationStyle::Custom);
        assert_eq!(
            (fresh.tension, fresh.mass, fresh.friction),
            (125.0, 1.5, 12.0)
        );
        assert!(fresh.interaction_anchors);

        let defaults = CursorConfiguration::default();
        assert_eq!(defaults.size, 100);
        assert_eq!(defaults.follow, CursorFollow::OnPointer);
        assert_eq!(defaults.press_animation, CursorPressAnimation::Quick);

        let saved: ProjectConfiguration = serde_json::from_str(
            r#"{"cursor":{"size":100,"animationStyle":"mellow","tension":470.0,"mass":3.0,"friction":70.0}}"#,
        )
        .unwrap();
        assert_eq!(saved.cursor.size, 100);
        assert_eq!(saved.cursor.follow, CursorFollow::OnPointer);
        assert_eq!(saved.cursor.press_animation, CursorPressAnimation::Quick);

        let written = serde_json::to_value(&fresh).unwrap();
        assert_eq!(written["follow"], "trailing");
        assert_eq!(written["pressAnimation"], "held");
        let reloaded: CursorConfiguration = serde_json::from_value(written).unwrap();
        assert_eq!(reloaded.follow, CursorFollow::Trailing);
        assert_eq!(reloaded.press_animation, CursorPressAnimation::Held);
        assert_eq!(reloaded.size, CursorConfiguration::NEW_PROJECT_SIZE);
    }

    #[test]
    fn interaction_anchors_are_on_for_new_projects_and_off_for_saved_ones() {
        assert!(ProjectConfiguration::default().cursor.interaction_anchors);
        assert!(ProjectConfiguration::default().cursor.hover_anchors);
        assert!(ProjectConfiguration::for_new_project().cursor.hover_anchors);

        let saved: ProjectConfiguration =
            serde_json::from_str(r#"{"cursor":{"tension":470.0,"mass":3.0,"friction":70.0}}"#)
                .unwrap();
        assert!(!saved.cursor.interaction_anchors);
        assert!(!saved.cursor.hover_anchors);

        let round_trip: ProjectConfiguration =
            serde_json::from_value(serde_json::to_value(ProjectConfiguration::default()).unwrap())
                .unwrap();
        assert!(round_trip.cursor.interaction_anchors);
        assert!(round_trip.cursor.hover_anchors);

        let turned_off: ProjectConfiguration =
            serde_json::from_str(r#"{"cursor":{"interactionAnchors":true,"hoverAnchors":false}}"#)
                .unwrap();
        assert!(!turned_off.cursor.hover_anchors);
    }

    #[test]
    fn filler_settings_are_off_for_old_projects_and_only_written_when_set() {
        let legacy: CaptionSettings =
            serde_json::from_str(r#"{"enabled":true,"uppercase":true}"#).unwrap();
        assert!(!legacy.show_filler_words);
        let written = serde_json::to_value(&legacy).unwrap();
        assert!(written.get("showFillerWords").is_none());

        assert!(written.get("fillerLanguage").is_none());
        assert!(!legacy.hides_fillers());

        let english = CaptionSettings {
            filler_language: Some("en".into()),
            ..legacy.clone()
        };
        assert!(english.hides_fillers());
        let shown = CaptionSettings {
            show_filler_words: true,
            ..english
        };
        assert!(!shown.hides_fillers());
        let written = serde_json::to_value(&shown).unwrap();
        assert_eq!(written["showFillerWords"], Value::Bool(true));
        assert_eq!(written["fillerLanguage"], Value::from("en"));
        let restored: CaptionSettings = serde_json::from_value(written).unwrap();
        assert!(restored.show_filler_words);
        assert_eq!(restored.filler_language.as_deref(), Some("en"));
        assert!(restored.uppercase);
    }

    #[test]
    fn padding_mode_is_proportional_for_saved_projects_and_only_written_when_even() {
        let saved: BackgroundConfiguration =
            serde_json::from_str(r#"{"padding":10.0,"rounding":7.5}"#).unwrap();
        assert_eq!(saved.padding_mode, PaddingMode::Proportional);
        let written = serde_json::to_value(&saved).unwrap();
        assert!(written.get("paddingMode").is_none());

        let project = ProjectConfiguration::default();
        let bytes = serde_json::to_vec(&project).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("paddingMode"));

        let mut even = saved.clone();
        even.padding_mode = PaddingMode::Even;
        let written = serde_json::to_value(&even).unwrap();
        assert_eq!(written["paddingMode"], "even");
        let restored: BackgroundConfiguration = serde_json::from_value(written).unwrap();
        assert_eq!(restored.padding_mode, PaddingMode::Even);
    }

    #[test]
    fn screen_enhancement_is_never_saved_or_loaded_with_the_project() {
        let config = ProjectConfiguration {
            screen_enhancement: ScreenEnhancement::on(),
            ..ProjectConfiguration::default()
        };
        let written = serde_json::to_value(&config).unwrap();
        assert!(written.get("screenEnhancement").is_none());
        assert_eq!(
            written,
            serde_json::to_value(ProjectConfiguration::default()).unwrap()
        );

        let mut saved = written;
        saved["screenEnhancement"] = serde_json::json!({"enabled": true, "strength": 1.0});
        let loaded: ProjectConfiguration = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded.screen_enhancement, ScreenEnhancement::default());
        assert!(
            !ProjectConfiguration::for_new_project()
                .screen_enhancement
                .enabled
        );
    }

    #[test]
    fn new_projects_pad_evenly_and_differ_from_default_only_in_framing_and_motion() {
        let fresh = ProjectConfiguration::for_new_project();
        assert_eq!(fresh.background.padding_mode, PaddingMode::Even);
        assert_eq!(fresh.background.padding, 0.0);
        assert_eq!(fresh.background.rounding, 0.0);

        let mut framing_reset = serde_json::to_value(&fresh).unwrap();
        let default = serde_json::to_value(ProjectConfiguration::default()).unwrap();
        for key in ["paddingMode", "shadow", "advancedShadow"] {
            framing_reset["background"][key] = default["background"][key].clone();
        }
        framing_reset["background"]
            .as_object_mut()
            .unwrap()
            .remove("paddingMode");
        framing_reset["screenMovementSpring"] = default["screenMovementSpring"].clone();
        framing_reset["cursor"] = default["cursor"].clone();
        framing_reset
            .as_object_mut()
            .unwrap()
            .remove("autoZoomVersion");
        framing_reset
            .as_object_mut()
            .unwrap()
            .remove("autoZoomPending");
        framing_reset
            .as_object_mut()
            .unwrap()
            .remove("screenMotionVersion");
        assert_eq!(framing_reset, default);
    }

    #[test]
    fn zoom_spring_keeps_saved_values_and_only_writes_early_start_when_on() {
        let saved: ProjectConfiguration = serde_json::from_str(
            r#"{"screenMovementSpring":{"stiffness":200.0,"damping":40.0,"mass":2.25}}"#,
        )
        .unwrap();
        assert_eq!(
            saved.screen_movement_spring,
            ScreenMovementSpring::default()
        );
        let written = serde_json::to_value(saved.screen_movement_spring).unwrap();
        assert!(written.get("startZoomsEarly").is_none());

        let early = ScreenMovementSpring {
            start_zooms_early: true,
            ..ScreenMovementSpring::NEW_PROJECT
        };
        let written = serde_json::to_value(early).unwrap();
        assert_eq!(written["startZoomsEarly"], true);
        assert_eq!(
            serde_json::from_value::<ScreenMovementSpring>(written).unwrap(),
            early
        );
        assert_eq!(
            ProjectConfiguration::for_new_project().screen_movement_spring,
            ScreenMovementSpring::NEW_PROJECT
        );
    }

    #[test]
    fn studio_sound_defaults_old_projects_to_balanced_and_round_trips_tiers() {
        let legacy: AudioConfiguration =
            serde_json::from_str(r#"{"improve":true,"micVolumeDb":-3.0}"#).unwrap();
        assert!(legacy.improve);
        assert_eq!(legacy.isolation, VoiceIsolation::Balanced);
        assert_eq!(legacy.mic_volume_db, -3.0);
        for isolation in [
            VoiceIsolation::Light,
            VoiceIsolation::Balanced,
            VoiceIsolation::Strong,
        ] {
            let audio = AudioConfiguration {
                isolation,
                ..legacy.clone()
            };
            let restored: AudioConfiguration =
                serde_json::from_slice(&serde_json::to_vec(&audio).unwrap()).unwrap();
            assert_eq!(audio, restored);
        }
    }

    #[test]
    fn camera_background_removal_round_trips_without_rewriting_framing() {
        let camera: Camera = serde_json::from_value(serde_json::json!({
            "backgroundBlur": { "mode": "remove" },
            "rounding": 100.0,
            "shadow": 65.0,
            "shape": "square"
        }))
        .unwrap();
        let round_trip: Camera =
            serde_json::from_slice(&serde_json::to_vec(&camera).unwrap()).unwrap();
        assert_eq!(round_trip.background_blur.mode, BackgroundBlurMode::Remove);
        assert_eq!(round_trip.rounding, 100.0);
        assert_eq!(round_trip.shadow, 65.0);
        assert!(matches!(round_trip.shape, CameraShape::Square));
        let legacy: Camera = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.background_blur.mode, BackgroundBlurMode::Off);
        assert_eq!(
            round_trip.background_blur.is_active(),
            cfg!(target_os = "macos")
        );
    }

    fn timeline_with_transitions(transitions: Vec<ClipTransition>) -> TimelineConfiguration {
        TimelineConfiguration {
            segments: vec![
                TimelineSegment {
                    recording_clip: 0,
                    timescale: 1.0,
                    start: 0.0,
                    end: 4.0,
                    name: None,
                    speed_audio_mode: None,
                    volume: None,
                    hide_cursor: None,
                    voice_eq: None,
                },
                TimelineSegment {
                    recording_clip: 1,
                    timescale: 1.0,
                    start: 10.0,
                    end: 16.0,
                    name: None,
                    speed_audio_mode: None,
                    volume: None,
                    hide_cursor: None,
                    voice_eq: None,
                },
            ],
            transitions,
            zoom_segments: Vec::new(),
            scene_segments: Vec::new(),
            mask_segments: Vec::new(),
            text_segments: Vec::new(),
            caption_segments: Vec::new(),
            keyboard_segments: Vec::new(),
            audio_segments: Vec::new(),
            style_segments: Vec::new(),
            image_segments: Vec::new(),
            shape_segments: Vec::new(),
            camera3d_segments: Vec::new(),
        }
    }

    fn project_with_styles(style_segments: Vec<StyleSegment>) -> ProjectConfiguration {
        ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                style_segments,
                ..timeline_with_transitions(Vec::new())
            }),
            ..Default::default()
        }
    }

    #[test]
    fn legacy_project_json_defaults_to_no_style_or_image_segments() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "timescale": 1.0, "start": 0.0, "end": 4.0 }],
                "zoomSegments": []
            }
        }))
        .unwrap();

        let timeline = config.timeline.as_ref().unwrap();
        assert!(timeline.style_segments.is_empty());
        assert!(timeline.image_segments.is_empty());
        assert_eq!(timeline.duration(), 4.0);
        assert!(matches!(config.style_at(2.0), Cow::Borrowed(_)));
        assert_eq!(config.camera_only_padding_at(2.0), 0.0);

        let json = serde_json::to_value(&config).unwrap();
        assert!(json["timeline"].get("styleSegments").is_none());
        assert!(json["timeline"].get("imageSegments").is_none());
    }

    #[test]
    fn style_and_image_serde_defaults_match_model_defaults() {
        let style: StyleSegment = serde_json::from_str("{}").unwrap();
        let style_json = serde_json::to_value(&style).unwrap();
        assert_eq!(
            style_json,
            serde_json::json!({
                "start": 0.0, "end": 0.0, "track": 0, "enabled": true,
                "name": "Style", "overrides": {}
            })
        );
        assert_eq!(
            style_json,
            serde_json::to_value(StyleSegment::default()).unwrap()
        );
        assert!(style.overrides.background.is_none());
        assert!(style.overrides.camera.is_none());
        assert!(style.overrides.cursor.is_none());
        assert!(style.overrides.camera_only_padding.is_none());

        let image: ImageSegment = serde_json::from_str("{}").unwrap();
        let image_json = serde_json::to_value(&image).unwrap();
        assert_eq!(
            image_json,
            serde_json::json!({
                "start": 0.0, "end": 0.0, "track": 0, "enabled": true,
                "path": "", "name": "Image", "center": { "x": 0.5, "y": 0.5 },
                "size": { "x": 0.3, "y": 0.3 }, "opacity": 1.0,
                "rotation": 0.0, "rounding": 0.0, "flipX": false,
                "flipY": false, "lockAspect": true
            })
        );
        assert_eq!(
            image_json,
            serde_json::to_value(ImageSegment::default()).unwrap()
        );
        assert!(!style.is_active_at(0.0));
        assert!(!image.is_active_at(0.0));
    }

    #[test]
    fn style_and_image_segments_round_trip_all_fields() {
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [], "zoomSegments": [],
                "styleSegments": [{
                    "start": 1.0, "end": 4.0, "track": 2, "enabled": false,
                    "name": "Focus", "overrides": {
                        "background": { "padding": 17.0 },
                        "camera": { "hide": true, "size": 45.0 },
                        "cursor": { "hide": true, "size": 150 },
                        "cameraOnlyPadding": 12.0
                    }
                }],
                "imageSegments": [{
                    "start": 2.0, "end": 5.0, "track": 3, "enabled": false,
                    "path": "content/images/logo.png", "name": "Logo",
                    "center": { "x": 0.25, "y": 0.75 },
                    "size": { "x": 0.4, "y": 0.2 }, "opacity": 0.5,
                    "rotation": 45.0, "rounding": 25.0, "flipX": true,
                    "flipY": true, "lockAspect": false
                }]
            }
        }))
        .unwrap();
        let json = serde_json::to_value(&config).unwrap();
        let reloaded: ProjectConfiguration =
            serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(serde_json::to_value(&reloaded).unwrap(), json);

        let timeline = reloaded.timeline.as_ref().unwrap();
        let style = &timeline.style_segments[0];
        assert_eq!((style.start, style.end, style.track), (1.0, 4.0, 2));
        assert!(!style.enabled);
        assert_eq!(style.name, "Focus");
        assert_eq!(style.overrides.background.as_ref().unwrap().padding, 17.0);
        let camera = style.overrides.camera.as_ref().unwrap();
        assert!(camera.hide);
        assert_eq!(camera.size, 45.0);
        let cursor = style.overrides.cursor.as_ref().unwrap();
        assert!(cursor.hide);
        assert_eq!(cursor.size, 150);
        assert_eq!(style.overrides.camera_only_padding, Some(12.0));

        let image = &timeline.image_segments[0];
        assert_eq!((image.start, image.end, image.track), (2.0, 5.0, 3));
        assert!(!image.enabled);
        assert_eq!(image.path, "content/images/logo.png");
        assert_eq!(image.name, "Logo");
        assert_eq!(image.center, XY::new(0.25, 0.75));
        assert_eq!(image.size, XY::new(0.4, 0.2));
        assert_eq!(image.opacity, 0.5);
        assert_eq!(image.rotation, 45.0);
        assert_eq!(image.rounding, 25.0);
        assert!(image.flip_x);
        assert!(image.flip_y);
        assert!(!image.lock_aspect);
        assert_eq!(
            json["timeline"]["styleSegments"][0]["overrides"]["cameraOnlyPadding"],
            12.0
        );
        assert_eq!(json["timeline"]["imageSegments"][0]["lockAspect"], false);
    }

    #[test]
    fn styles_respect_boundaries_disabled_clips_and_group_inheritance() {
        let style = StyleSegment {
            start: 1.0,
            end: 3.0,
            overrides: StyleOverrides {
                background: Some(BackgroundConfiguration {
                    padding: 20.0,
                    ..Default::default()
                }),
                camera_only_padding: Some(15.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut disabled = style.clone();
        disabled.track = 10;
        disabled.enabled = false;
        disabled.overrides.background.as_mut().unwrap().padding = 99.0;
        disabled.overrides.camera_only_padding = Some(39.0);
        let mut config = project_with_styles(vec![style, disabled]);
        config.background.padding = 5.0;
        config.background.shadow = 12.0;
        config.camera.size = 55.0;
        config.cursor.size = 175;
        let original = serde_json::to_value(&config).unwrap();

        for time in [0.0, 0.999, 3.0, 4.0] {
            assert!(matches!(config.style_at(time), Cow::Borrowed(_)));
            assert_eq!(config.camera_only_padding_at(time), 0.0);
        }
        for time in [1.0, 2.0, 2.999] {
            let resolved = config.style_at(time);
            assert!(matches!(resolved, Cow::Owned(_)));
            assert_eq!(resolved.background.padding, 20.0);
            assert_eq!(
                resolved.background.shadow,
                BackgroundConfiguration::default().shadow
            );
            assert_eq!(resolved.camera.size, 55.0);
            assert_eq!(resolved.cursor.size, 175);
            assert_eq!(resolved.camera_only_padding_at(time), 15.0);
            let mut expected = original.clone();
            expected["background"] = serde_json::to_value(&resolved.background).unwrap();
            assert_eq!(serde_json::to_value(resolved.as_ref()).unwrap(), expected);
        }
        assert_eq!(serde_json::to_value(&config).unwrap(), original);
    }

    #[test]
    fn styles_use_track_then_start_then_original_index_precedence() {
        let make_style =
            |track, start, padding, camera_size: Option<f32>, cursor_size: Option<u32>| {
                StyleSegment {
                    start,
                    end: 6.0,
                    track,
                    overrides: StyleOverrides {
                        background: Some(BackgroundConfiguration {
                            padding,
                            ..Default::default()
                        }),
                        camera: camera_size.map(|size| Camera {
                            size,
                            ..Default::default()
                        }),
                        cursor: cursor_size.map(|size| CursorConfiguration {
                            size,
                            ..Default::default()
                        }),
                        camera_only_padding: Some(padding),
                    },
                    ..Default::default()
                }
            };
        let config = project_with_styles(vec![
            make_style(2, 2.0, 20.0, Some(20.0), None),
            make_style(0, 4.0, 39.0, Some(39.0), Some(190)),
            make_style(2, 1.0, 10.0, None, None),
            make_style(2, 2.0, 30.0, None, None),
            make_style(2, 0.0, 5.0, Some(5.0), None),
        ]);
        let original = serde_json::to_value(&config).unwrap();
        for (time, padding, camera_size, cursor_size) in [
            (0.0, 5.0, 5.0, 100),
            (1.0, 10.0, 5.0, 100),
            (2.0, 30.0, 20.0, 100),
            (4.0, 30.0, 20.0, 190),
        ] {
            let resolved = config.style_at(time);
            assert_eq!(resolved.background.padding, padding);
            assert_eq!(resolved.camera.size, camera_size);
            assert_eq!(resolved.cursor.size, cursor_size);
            assert_eq!(config.camera_only_padding_at(time), padding);
            let expected_cursor = if time >= 4.0 {
                config.timeline.as_ref().unwrap().style_segments[1]
                    .overrides
                    .cursor
                    .as_ref()
                    .unwrap()
            } else {
                &config.cursor
            };
            assert!(std::ptr::eq(config.cursor_at(time), expected_cursor));
        }
        assert!(matches!(config.style_at(6.0), Cow::Borrowed(_)));
        assert!(std::ptr::eq(config.cursor_at(6.0), &config.cursor));
        assert_eq!(serde_json::to_value(&config).unwrap(), original);
    }

    #[test]
    fn style_precedence_treats_signed_zero_start_times_as_equal() {
        let config = project_with_styles(
            [(0.0, 10.0), (-0.0, 20.0)]
                .into_iter()
                .map(|(start, padding)| StyleSegment {
                    start,
                    end: 5.0,
                    overrides: StyleOverrides {
                        background: Some(BackgroundConfiguration {
                            padding,
                            ..Default::default()
                        }),
                        camera_only_padding: Some(padding),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .collect(),
        );
        assert_eq!(config.style_at(0.0).background.padding, 20.0);
        assert_eq!(config.camera_only_padding_at(0.0), 20.0);
    }

    #[test]
    fn styles_borrow_the_base_when_no_configuration_group_is_overridden() {
        let without_timeline = ProjectConfiguration::default();
        assert!(matches!(without_timeline.style_at(1.0), Cow::Borrowed(_)));
        assert_eq!(without_timeline.camera_only_padding_at(1.0), 0.0);

        let config = project_with_styles(vec![
            StyleSegment {
                end: 5.0,
                ..Default::default()
            },
            StyleSegment {
                end: 5.0,
                overrides: StyleOverrides {
                    camera_only_padding: Some(15.0),
                    ..Default::default()
                },
                ..Default::default()
            },
        ]);
        let Cow::Borrowed(resolved) = config.style_at(1.0) else {
            panic!("Empty and padding-only styles must preserve the borrowed configuration");
        };
        assert!(std::ptr::eq(resolved, &config));
        assert_eq!(config.camera_only_padding_at(1.0), 15.0);
    }

    #[test]
    fn requires_camera_includes_a_style_that_reveals_a_hidden_base() {
        let config = ProjectConfiguration {
            camera: Camera {
                hide: true,
                ..Default::default()
            },
            ..project_with_styles(vec![StyleSegment {
                start: 10.0,
                end: 20.0,
                overrides: StyleOverrides {
                    camera: Some(Camera::default()),
                    ..Default::default()
                },
                ..Default::default()
            }])
        };

        assert!(config.requires_camera());
        assert!(config.camera.hide);
        assert!(config.style_at(0.0).camera.hide);
        assert!(!config.style_at(10.0).camera.hide);
    }

    #[test]
    fn requires_camera_ignores_disabled_and_invalid_revealing_styles() {
        for (start, end, enabled) in [
            (1.0, 5.0, false),
            (-1.0, 5.0, true),
            (1.0, 1.0, true),
            (5.0, 1.0, true),
            (f64::NAN, 5.0, true),
            (1.0, f64::NAN, true),
            (f64::NEG_INFINITY, 5.0, true),
            (1.0, f64::INFINITY, true),
        ] {
            let config = ProjectConfiguration {
                camera: Camera {
                    hide: true,
                    ..Default::default()
                },
                ..project_with_styles(vec![StyleSegment {
                    start,
                    end,
                    enabled,
                    overrides: StyleOverrides {
                        camera: Some(Camera::default()),
                        ..Default::default()
                    },
                    ..Default::default()
                }])
            };

            assert!(
                !config.requires_camera(),
                "{start}..{end}, enabled={enabled}"
            );
        }
    }

    #[test]
    fn requires_camera_inherits_the_base_without_a_revealing_style() {
        let mut config = ProjectConfiguration::default();
        assert!(config.requires_camera());
        config.camera.hide = true;
        assert!(!config.requires_camera());

        config.timeline = project_with_styles(vec![
            StyleSegment {
                end: 5.0,
                overrides: StyleOverrides {
                    background: Some(BackgroundConfiguration::default()),
                    ..Default::default()
                },
                ..Default::default()
            },
            StyleSegment {
                end: 5.0,
                overrides: StyleOverrides {
                    camera: Some(Camera {
                        hide: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ..Default::default()
            },
        ])
        .timeline;
        assert!(!config.requires_camera());
        config.camera.hide = false;
        assert!(config.requires_camera());
    }

    #[test]
    fn camera_only_padding_clamps_finite_values_and_inherits_past_invalid_values() {
        for (padding, expected) in [
            (None, 12.0),
            (Some(f64::NAN), 12.0),
            (Some(f64::INFINITY), 12.0),
            (Some(f64::NEG_INFINITY), 12.0),
            (Some(-10.0), 0.0),
            (Some(0.0), 0.0),
            (Some(25.0), 25.0),
            (Some(40.0), 40.0),
            (Some(60.0), 40.0),
        ] {
            let config = project_with_styles(vec![
                StyleSegment {
                    end: 5.0,
                    track: 1,
                    overrides: StyleOverrides {
                        camera_only_padding: padding,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                StyleSegment {
                    end: 5.0,
                    overrides: StyleOverrides {
                        camera_only_padding: Some(12.0),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ]);
            assert_eq!(config.camera_only_padding_at(1.0), expected);
            assert!(matches!(config.style_at(1.0), Cow::Borrowed(_)));
        }
    }

    #[test]
    fn style_and_image_segments_ignore_invalid_intervals_and_query_times() {
        for (start, end) in [
            (f64::NAN, 3.0),
            (0.0, f64::NAN),
            (0.0, f64::INFINITY),
            (f64::NEG_INFINITY, 3.0),
            (f64::INFINITY, f64::INFINITY),
            (-1.0, 3.0),
            (3.0, 2.0),
            (2.0, 2.0),
            (0.0, -1.0),
            (0.0, f64::NEG_INFINITY),
        ] {
            let config = project_with_styles(vec![StyleSegment {
                start,
                end,
                overrides: StyleOverrides {
                    background: Some(BackgroundConfiguration::default()),
                    camera_only_padding: Some(20.0),
                    ..Default::default()
                },
                ..Default::default()
            }]);
            let image = ImageSegment {
                start,
                end,
                ..Default::default()
            };
            for time in [
                -1.0,
                0.0,
                1.0,
                2.0,
                3.0,
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ] {
                assert!(matches!(config.style_at(time), Cow::Borrowed(_)));
                assert_eq!(config.camera_only_padding_at(time), 0.0);
                assert!(!image.is_active_at(time));
            }
        }

        let config = project_with_styles(vec![StyleSegment {
            end: 5.0,
            overrides: StyleOverrides {
                camera: Some(Camera::default()),
                camera_only_padding: Some(20.0),
                ..Default::default()
            },
            ..Default::default()
        }]);
        let mut image = ImageSegment {
            end: 5.0,
            ..Default::default()
        };
        for time in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(matches!(config.style_at(time), Cow::Borrowed(_)));
            assert_eq!(config.camera_only_padding_at(time), 0.0);
            assert!(!image.is_active_at(time));
        }
        assert!(image.is_active_at(0.0));
        assert!(image.is_active_at(4.999));
        assert!(!image.is_active_at(5.0));
        image.enabled = false;
        assert!(!image.is_active_at(1.0));
    }

    fn fullscreen_text(start: f64, end: f64) -> TextSegment {
        TextSegment {
            start,
            end,
            track: 0,
            enabled: true,
            content: "Title".to_string(),
            center: XY::new(0.5, 0.5),
            size: XY::new(0.35, 0.2),
            font_family: "sans-serif".to_string(),
            font_size: 48.0,
            font_weight: 700.0,
            italic: false,
            color: "#ffffff".to_string(),
            background_color: None,
            background_style: TextBackgroundStyle::Box,
            uppercase: false,
            stroke_width: 0.0,
            stroke_color: "#000000".to_string(),
            gradient_color: None,
            glow: 0.0,
            fade_duration: 0.15,
            align: TextAlign::Center,
            letter_spacing: 0.0,
            line_height: 1.2,
            opacity: 1.0,
            shadow: 0.0,
            animation_in: TextAnimation::Fade,
            animation_out: TextAnimation::Fade,
            animation_in_duration: 0.15,
            animation_out_duration: 0.15,
            layout: TextLayout::Fullscreen,
            layout_transition: 0.5,
        }
    }

    #[test]
    fn fullscreen_text_inserts_output_time() {
        let mut timeline = timeline_with_transitions(Vec::new());
        timeline.text_segments = vec![fullscreen_text(2.0, 5.0)];

        assert_eq!(timeline.duration(), 13.0);

        // Before the hold: unchanged mapping, but the chunk ends at the hold.
        assert!(matches!(
            timeline.get_frame_mapping(1.0),
            Some(TimelineFrameMapping::Single { source, output_end })
                if source.source_time == 1.0 && output_end == 2.0
        ));

        // Inside the hold: frozen at the recording instant where it started.
        assert!(matches!(
            timeline.get_frame_mapping(3.5),
            Some(TimelineFrameMapping::Hold { source, output_end })
                if source.source_time == 2.0 && output_end == 5.0
        ));
        let (frozen, _) = timeline.get_segment_time(3.5).unwrap();
        assert_eq!(frozen, 2.0);

        // After the hold: resumes exactly where it paused.
        let (resumed, _) = timeline.get_segment_time(5.0).unwrap();
        assert_eq!(resumed, 2.0);
        let (later, segment) = timeline.get_segment_time(7.5).unwrap();
        assert_eq!(later, 10.5);
        assert_eq!(segment.recording_clip, 1);
    }

    #[test]
    fn fullscreen_outro_maps_every_frame_to_the_last_clip() {
        for transitions in [
            Vec::new(),
            vec![ClipTransition {
                segment_index: 1,
                kind: ClipTransitionType::CrossFade,
                duration: 1.0,
            }],
        ] {
            let mut timeline = timeline_with_transitions(transitions);
            timeline.segments[1].timescale = 2.0;
            timeline.text_segments = vec![fullscreen_text(1.0, 3.0)];
            let outro_start = timeline.duration();
            let outro_end = outro_start + 3.0;
            timeline
                .text_segments
                .push(fullscreen_text(outro_start, outro_end));
            let timeline: TimelineConfiguration =
                serde_json::from_value(serde_json::to_value(&timeline).unwrap()).unwrap();

            assert_eq!(timeline.duration(), outro_end);
            for frame in 0..(outro_end * 30.0) as u32 {
                let time = f64::from(frame) / 30.0;
                let mapping = timeline.get_frame_mapping(time);
                assert!(mapping.is_some(), "no source at output time {time}");
                if time >= outro_start {
                    assert!(matches!(
                        mapping,
                        Some(TimelineFrameMapping::Hold { source, output_end })
                            if source.segment.recording_clip == 1
                                && source.source_time > 16.0 - 1e-12
                                && source.source_time < 16.0
                                && output_end == outro_end
                    ));
                }
            }
            assert!(timeline.get_frame_mapping(outro_end).is_none());
        }
    }

    #[test]
    fn closing_title_after_an_intro_maps_despite_rounding() {
        let mut timeline = timeline_with_transitions(Vec::new());
        timeline.segments.truncate(1);
        timeline.segments[0].end = 1.2;
        timeline.text_segments = vec![fullscreen_text(0.0, 3.0), fullscreen_text(4.2, 6.2)];
        for time in [4.2, 5.0, 6.1] {
            assert!(matches!(
                timeline.get_frame_mapping(time),
                Some(TimelineFrameMapping::Hold { source, output_end })
                    if source.segment_index == 0 && source.source_time < 1.2 && output_end == 6.2
            ));
        }
    }

    #[test]
    fn titles_after_the_video_extend_the_canvas_without_holding_a_frame() {
        let mut timeline = timeline_with_transitions(Vec::new());
        timeline.segments.truncate(1);
        timeline.segments[0].end = 3.2;
        timeline.text_segments = vec![
            fullscreen_text(1.0, 2.0),
            fullscreen_text(4.2, 5.0),
            fullscreen_text(6.4, 7.4),
            fullscreen_text(9.0, 9.5),
        ];

        assert_eq!(timeline.hold_windows(), vec![(1.0, 2.0), (4.2, 5.0)]);
        assert_eq!(timeline.video_duration(), 5.0);
        assert_eq!(timeline.duration(), 9.5);
        for frame in 0..150 {
            let time = f64::from(frame) / 30.0;
            assert!(
                timeline.get_frame_mapping(time).is_some(),
                "no source at output time {time}"
            );
        }
        assert!(timeline.get_frame_mapping(5.0).is_none());

        timeline.segments[0].end = 2.0;
        assert_eq!(timeline.hold_windows(), vec![(1.0, 2.0)]);
        assert_eq!(timeline.video_duration(), 3.0);
        assert_eq!(timeline.duration(), 9.5);
    }

    #[test]
    fn independent_tracks_extend_the_project_without_stretching_video() {
        let mut timeline = timeline_with_transitions(Vec::new());
        timeline.audio_segments.push(
            serde_json::from_value(serde_json::json!({
                "start": 9.0, "end": 13.0, "path": "voice.wav"
            }))
            .unwrap(),
        );
        timeline.image_segments.push(ImageSegment {
            start: 14.0,
            end: 16.0,
            ..Default::default()
        });
        timeline.style_segments.push(StyleSegment {
            start: 12.0,
            end: 18.0,
            ..Default::default()
        });
        assert_eq!(timeline.video_duration(), 10.0);
        assert_eq!(timeline.duration(), 18.0);
        assert!(timeline.get_segment_time(10.0).is_none());
        assert!(timeline.get_frame_mapping(15.0).is_none());
        timeline.style_segments.clear();
        assert_eq!(timeline.duration(), 16.0);
        timeline.image_segments.clear();
        assert_eq!(timeline.duration(), 13.0);
        timeline.audio_segments[0].end = 1_000_000_000.0;
        timeline
            .text_segments
            .push(fullscreen_text(1., 1_000_000_000.0));
        assert_eq!(timeline.duration(), 10.0);
        timeline.audio_segments[0].end = f64::INFINITY;
        assert_eq!(timeline.duration(), 10.0);
        timeline.audio_segments[0].end = 20.0;
        timeline.audio_segments[0].start = 21.0;
        assert_eq!(timeline.duration(), 10.0);
    }

    #[test]
    fn fullscreen_title_does_not_create_a_source_for_an_empty_timeline() {
        let mut timeline = timeline_with_transitions(Vec::new());
        timeline.text_segments = vec![fullscreen_text(0.0, 3.0)];
        timeline.segments.truncate(1);
        timeline.segments[0].end = 0.0;
        assert!(timeline.get_frame_mapping(1.0).is_none());
        timeline.segments.clear();
        assert!(timeline.get_frame_mapping(1.0).is_none());
    }

    #[test]
    fn overlay_and_disabled_texts_do_not_hold() {
        let mut timeline = timeline_with_transitions(Vec::new());
        let mut overlay = fullscreen_text(2.0, 5.0);
        overlay.layout = TextLayout::Overlay;
        let mut disabled = fullscreen_text(6.0, 8.0);
        disabled.enabled = false;
        timeline.text_segments = vec![overlay, disabled];

        assert_eq!(timeline.duration(), 10.0);
        assert!(timeline.hold_windows().is_empty());
        let (time, _) = timeline.get_segment_time(4.5).unwrap();
        assert_eq!(time, 10.5);
    }

    #[test]
    fn overlapping_fullscreen_texts_merge_into_one_hold() {
        let mut timeline = timeline_with_transitions(Vec::new());
        timeline.text_segments = vec![fullscreen_text(2.0, 5.0), fullscreen_text(4.0, 6.0)];

        assert_eq!(timeline.hold_windows(), vec![(2.0, 6.0)]);
        assert_eq!(timeline.duration(), 14.0);
        let (frozen, _) = timeline.get_segment_time(5.5).unwrap();
        assert_eq!(frozen, 2.0);
        let (after, _) = timeline.get_segment_time(6.5).unwrap();
        assert_eq!(after, 2.5);
    }

    #[test]
    fn fullscreen_holds_merge_unsorted_nested_and_touching_windows() {
        let mut timeline = timeline_with_transitions(Vec::new());
        timeline.text_segments = vec![
            fullscreen_text(8.0, 9.0),
            fullscreen_text(4.0, 6.0),
            fullscreen_text(3.0, 4.0),
            fullscreen_text(2.0, 5.0),
            fullscreen_text(6.0, 7.0),
            fullscreen_text(1.0, 1.0),
            fullscreen_text(10.0, 9.0),
        ];

        assert_eq!(timeline.hold_windows(), vec![(2.0, 7.0), (8.0, 9.0)]);
        assert_eq!(timeline.held_duration(), 6.0);
        assert_eq!(timeline.text_segments[0].start, 8.0);
        assert_eq!(timeline.text_segments[3].end, 5.0);
    }

    #[test]
    fn video_duration_counts_merged_and_closing_titles_after_transition_overlap() {
        let mut timeline = timeline_with_transitions(vec![ClipTransition {
            segment_index: 1,
            kind: ClipTransitionType::CrossFade,
            duration: 1.0,
        }]);
        timeline.text_segments = vec![fullscreen_text(10.0, 12.0)];
        assert_eq!(timeline.held_duration().to_bits(), (-0.0_f64).to_bits());
        assert_eq!(timeline.video_duration(), 9.0);
        timeline.text_segments = vec![
            fullscreen_text(14.0, 16.0),
            fullscreen_text(11.0, 12.5),
            fullscreen_text(1.0, 2.0),
            fullscreen_text(0.0, 1.5),
        ];
        assert_eq!(timeline.hold_windows(), vec![(0.0, 2.0), (11.0, 12.5)]);
        assert_eq!(timeline.held_duration(), 3.5);
        assert_eq!(timeline.video_duration(), 12.5);
        assert_eq!(timeline.duration(), 16.0);
    }

    #[test]
    fn holds_compose_with_transitions() {
        let mut timeline = timeline_with_transitions(vec![ClipTransition {
            segment_index: 1,
            kind: ClipTransitionType::CrossFade,
            duration: 1.0,
        }]);
        timeline.text_segments = vec![fullscreen_text(1.0, 2.0)];

        assert_eq!(timeline.duration(), 10.0);
        // 6.0 output = 5.0 effective = 2.0s into the second clip (whose
        // output start is 3.0 after the 1s cross-fade overlap).
        let (time, segment) = timeline.get_segment_time(6.0).unwrap();
        assert_eq!(segment.recording_clip, 1);
        assert_eq!(time, 12.0);
    }

    #[test]
    fn timeline_without_transitions_keeps_legacy_mapping() {
        let timeline = timeline_with_transitions(Vec::new());

        assert_eq!(timeline.duration(), 10.0);
        let (time, segment) = timeline.get_segment_time(4.5).unwrap();
        assert_eq!(time, 10.5);
        assert_eq!(segment.recording_clip, 1);
        assert!(matches!(
            timeline.get_frame_mapping(4.5),
            Some(TimelineFrameMapping::Single { source, output_end: 10.0 })
                if source.segment_index == 1 && source.source_time == 10.5
        ));
        assert!(
            serde_json::to_value(&timeline)
                .unwrap()
                .get("transitions")
                .is_none()
        );
    }

    #[test]
    fn timeline_maps_both_sources_inside_transition() {
        let timeline = timeline_with_transitions(vec![ClipTransition {
            segment_index: 1,
            kind: ClipTransitionType::CrossFade,
            duration: 1.0,
        }]);

        assert_eq!(timeline.duration(), 9.0);
        assert_eq!(
            serde_json::to_value(&timeline).unwrap()["transitions"][0]["type"],
            "cross-fade"
        );
        assert!(matches!(
            timeline.get_frame_mapping(3.5),
            Some(TimelineFrameMapping::Transition {
                outgoing,
                incoming,
                kind: ClipTransitionType::CrossFade,
                progress,
                duration: 1.0,
                output_end: 4.0,
            }) if outgoing.segment_index == 0
                && outgoing.source_time == 3.5
                && incoming.segment_index == 1
                && incoming.source_time == 10.5
                && progress == 0.5
        ));
    }

    #[test]
    fn every_frame_maps_across_transitions_at_rounding_boundaries() {
        let mut timeline = timeline_with_transitions(
            [1, 2]
                .into_iter()
                .map(|segment_index| ClipTransition {
                    segment_index,
                    kind: ClipTransitionType::CrossFade,
                    duration: 0.5,
                })
                .collect(),
        );
        let template = timeline.segments[0].clone();
        timeline.segments = [(0.0, 3.1), (4.1, 5.5), (6.5, 10.5)]
            .into_iter()
            .enumerate()
            .map(|(index, (start, end))| TimelineSegment {
                recording_clip: index as u32,
                start,
                end,
                timescale: 1.0,
                ..template.clone()
            })
            .collect();

        let frames = (timeline.duration() * 30.0).floor() as u32;
        let unmapped = (0..frames)
            .filter(|frame| timeline.get_segment_time(*frame as f64 / 30.0).is_none())
            .collect::<Vec<_>>();
        assert_eq!(unmapped, Vec::<u32>::new());
    }

    #[test]
    fn outgoing_transitions_match_random_access_at_every_boundary() {
        let mut timeline = timeline_with_transitions(Vec::new());
        timeline.segments.resize(9, timeline.segments[0].clone());
        for (segment_index, duration) in [
            (0, 0.5),
            (1, 0.75),
            (1, 0.25),
            (3, 0.5),
            (3, f64::NAN),
            (6, 99.0),
            (8, 0.25),
            (9, 1.0),
            (u32::MAX, 0.5),
        ] {
            timeline.transitions.push(ClipTransition {
                segment_index,
                duration,
                kind: ClipTransitionType::CrossFade,
            });
            assert!(timeline.outgoing_transitions().eq(
                (1..=timeline.segments.len()).map(|index| timeline.effective_transition(index))
            ));
        }
    }

    #[test]
    fn adjacent_transition_mapping_matches_independent_clip_offsets() {
        let mut timeline = timeline_with_transitions(Vec::new());
        let template = timeline.segments[0].clone();
        timeline.segments = (0..8)
            .map(|index| {
                let timescale = [0.5, 1.0, 2.0][index % 3];
                TimelineSegment {
                    recording_clip: index as u32,
                    start: index as f64 * 10.0,
                    end: index as f64 * 10.0 + 4.0 * timescale,
                    timescale,
                    ..template.clone()
                }
            })
            .collect();
        timeline.transitions = [1.0, 0.5, 999.0, f64::NAN, 0.0, 1.0, f64::INFINITY, 1.5, 1.0]
            .into_iter()
            .enumerate()
            .map(|(index, duration)| ClipTransition {
                segment_index: index as u32,
                duration,
                kind: if index % 2 == 0 {
                    ClipTransitionType::CrossFade
                } else {
                    ClipTransitionType::FadeThroughBlack
                },
            })
            .collect();
        let offsets = crate::caption_timing::clip_timeline_offsets(&timeline);
        for (index, segment) in timeline.segments.iter().enumerate() {
            let start = offsets[index];
            let incoming = timeline.effective_transition(index);
            let next = timeline.effective_transition(index + 1);
            let single_start = start + incoming.map_or(0.0, |transition| transition.duration);
            let end =
                start + segment.duration() - next.map_or(0.0, |transition| transition.duration);
            for time in [single_start, (single_start + end) / 2.0, end.next_down()] {
                let Some(TimelineFrameMapping::Single { source, output_end }) =
                    timeline.get_frame_mapping(time)
                else {
                    panic!("expected single source at {time}");
                };
                assert_eq!(source.segment_index, index);
                assert!(std::ptr::eq(source.segment, segment));
                assert_eq!(
                    source.source_time.to_bits(),
                    (segment.start + (time - start) * segment.timescale).to_bits()
                );
                assert_eq!(output_end.to_bits(), end.to_bits());
            }
            if let Some(expected) = incoming {
                for elapsed in [0.0, expected.duration / 2.0, expected.duration.next_down()] {
                    let time = start + elapsed;
                    if time >= start + expected.duration {
                        continue;
                    }
                    let Some(TimelineFrameMapping::Transition {
                        outgoing,
                        incoming,
                        kind,
                        progress,
                        duration,
                        output_end,
                    }) = timeline.get_frame_mapping(time)
                    else {
                        panic!("expected transition at {time}");
                    };
                    let previous = &timeline.segments[index - 1];
                    let elapsed = time - start;
                    assert_eq!(
                        (outgoing.segment_index, incoming.segment_index),
                        (index - 1, index)
                    );
                    assert!(std::ptr::eq(outgoing.segment, previous));
                    assert!(std::ptr::eq(incoming.segment, segment));
                    assert_eq!(
                        outgoing.source_time.to_bits(),
                        (previous.end - (expected.duration - elapsed) * previous.timescale)
                            .to_bits()
                    );
                    assert_eq!(
                        incoming.source_time.to_bits(),
                        (segment.start + elapsed * segment.timescale).to_bits()
                    );
                    assert_eq!(kind, expected.kind);
                    assert_eq!(duration.to_bits(), expected.duration.to_bits());
                    assert_eq!(progress.to_bits(), (elapsed / duration).to_bits());
                    assert_eq!(output_end.to_bits(), (start + duration).to_bits());
                }
            }
        }
        for time in [-1.0, timeline.duration(), f64::INFINITY, f64::NAN] {
            assert!(timeline.get_frame_mapping(time).is_none());
        }
    }

    #[test]
    fn timeline_segment_volume_is_backward_compatible_and_bounded() {
        let mut segment: TimelineSegment = serde_json::from_value(serde_json::json!({
            "recordingSegment": 0,
            "timescale": 1.0,
            "start": 0.0,
            "end": 4.0
        }))
        .unwrap();
        assert_eq!(segment.volume(), 1.0);
        assert!(
            serde_json::to_value(&segment)
                .unwrap()
                .get("volume")
                .is_none()
        );
        segment.volume = Some(0.35);
        let saved = serde_json::to_string(&segment).unwrap();
        let restored: TimelineSegment = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.volume(), 0.35);
        for (volume, expected) in [
            (-1.0, 0.0),
            (0.0, 0.0),
            (2.0, 2.0),
            (3.0, 2.0),
            (f64::NAN, 1.0),
            (f64::INFINITY, 1.0),
        ] {
            segment.volume = Some(volume);
            assert_eq!(segment.volume(), expected);
        }
    }

    #[test]
    fn voice_eq_is_absent_until_set_and_survives_partial_or_out_of_range_values() {
        let mut segment: TimelineSegment = serde_json::from_value(serde_json::json!({
            "recordingSegment": 0,
            "timescale": 1.0,
            "start": 0.0,
            "end": 4.0
        }))
        .unwrap();
        assert!(segment.voice_eq.is_none());
        assert!(segment.active_voice_eq().is_none());
        assert!(
            serde_json::to_value(&segment)
                .unwrap()
                .get("voiceEq")
                .is_none()
        );

        segment.voice_eq = Some(VoiceEq {
            enabled: false,
            ..VoiceEq::from_preset(VoiceEqPreset::Warm)
        });
        assert!(segment.active_voice_eq().is_none());
        segment.voice_eq = Some(VoiceEq {
            declick: VoiceDeclick::Light,
            ..VoiceEq::from_preset(VoiceEqPreset::Warm)
        });
        let saved = serde_json::to_string(&segment).unwrap();
        let restored: TimelineSegment = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.voice_eq, segment.voice_eq);
        assert_eq!(restored.active_voice_eq(), segment.voice_eq);

        let partial: TimelineSegment = serde_json::from_value(serde_json::json!({
            "timescale": 1.0,
            "start": 0.0,
            "end": 4.0,
            "voiceEq": { "declick": "strong", "enabled": false }
        }))
        .unwrap();
        assert_eq!(
            partial.voice_eq,
            Some(VoiceEq {
                enabled: false,
                declick: VoiceDeclick::Strong,
                ..VoiceEq::default()
            })
        );
        assert!(partial.active_voice_eq().is_some());

        let damaged: TimelineSegment = serde_json::from_value(serde_json::json!({
            "timescale": 1.0,
            "start": 0.0,
            "end": 4.0,
            "voiceEq": {
                "highPassHz": 1e9,
                "low": { "hz": -5.0, "gainDb": 400.0 },
                "highMid": { "hz": 3500.0, "gainDb": -90.0, "q": 0.0 }
            }
        }))
        .unwrap();
        let active = damaged.active_voice_eq().unwrap();
        assert_eq!(active.high_pass_hz, VoiceEq::HIGH_PASS_RANGE.1);
        assert_eq!(active.low.hz, VoiceEqBandKind::Low.hz_range().0);
        assert_eq!(active.low.gain_db, VoiceEq::GAIN_RANGE.1);
        assert_eq!(active.high_mid.gain_db, VoiceEq::GAIN_RANGE.0);
        assert_eq!(active.high_mid.q, VoiceEq::Q_RANGE.0);
    }

    #[test]
    fn timeline_segment_speed_audio_mode_is_backward_compatible() {
        let legacy: TimelineSegment = serde_json::from_value(serde_json::json!({
            "recordingSegment": 0,
            "timescale": 2.0,
            "start": 0.0,
            "end": 4.0
        }))
        .unwrap();
        assert_eq!(legacy.speed_audio_mode, None);

        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("speedAudioMode").is_none());

        let maintain_pitch: TimelineSegment = serde_json::from_value(serde_json::json!({
            "recordingSegment": 0,
            "timescale": 2.0,
            "start": 0.0,
            "end": 4.0,
            "speedAudioMode": "maintainPitch"
        }))
        .unwrap();
        assert_eq!(
            maintain_pitch.speed_audio_mode,
            Some(ClipSpeedAudioMode::MaintainPitch)
        );
    }

    #[test]
    fn timeline_clamps_transition_to_half_the_shorter_clip() {
        let timeline = timeline_with_transitions(vec![ClipTransition {
            segment_index: 1,
            kind: ClipTransitionType::FadeThroughBlack,
            duration: 9.0,
        }]);

        let transition = timeline.effective_transition(1).unwrap();
        assert_eq!(transition.duration, 2.0);
        assert_eq!(timeline.duration(), 8.0);
    }

    #[test]
    fn legacy_timeline_json_defaults_to_no_transitions() {
        let timeline: TimelineConfiguration = serde_json::from_value(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 4.0 }
            ],
            "zoomSegments": []
        }))
        .unwrap();

        assert!(timeline.transitions.is_empty());
        assert_eq!(timeline.duration(), 4.0);
    }

    /// The editor TypeScript hardcodes these field names; the serialized
    /// form is a compatibility contract, not an implementation detail.
    #[test]
    fn camera3d_segments_serialize_with_stable_field_names() {
        let mut timeline = timeline_with_transitions(Vec::new());
        timeline.camera3d_segments = vec![Camera3DSegment {
            start: 1.0,
            end: 3.0,
            enabled: true,
            properties: Camera3DProperties {
                tilt_x: -28.0,
                tilt_y: 26.0,
                roll: 5.0,
                zoom: 1.59,
                pan_x: 0.37,
                pan_y: -0.15,
                ..Default::default()
            },
            blur: Camera3DBlur {
                mode: Camera3DBlurMode::Radial,
                strength: 19.0,
                falloff: 0.62,
                bokeh: true,
                ..Default::default()
            },
            tracks: Camera3DTracks {
                zoom: vec![
                    Camera3DKeyframe {
                        time: 0.0,
                        value: 0.715,
                        out_easing: Some([0.0, 0.0]),
                        in_easing: None,
                    },
                    Camera3DKeyframe {
                        time: 2.0,
                        value: 2.1,
                        out_easing: None,
                        in_easing: Some([1.0, 1.0]),
                    },
                ],
                ..Default::default()
            },
            transition_in: 0.3,
            transition_out: 0.3,
        }];

        let json = serde_json::to_value(&timeline).unwrap();
        let segment = &json["camera3dSegments"][0];
        assert_eq!(segment["start"], 1.0);
        assert_eq!(segment["properties"]["tiltX"], -28.0);
        assert_eq!(segment["properties"]["tiltY"], 26.0);
        assert_eq!(segment["properties"]["panX"], 0.37);
        assert_eq!(segment["properties"]["fov"], 45.0);
        assert_eq!(segment["properties"]["rotateX"], 0.0);
        assert_eq!(segment["blur"]["mode"], "radial");
        assert_eq!(segment["blur"]["strength"], 19.0);
        assert_eq!(segment["blur"]["focusX"], 0.37);
        assert_eq!(segment["blur"]["dirPosition"], 0.5);
        assert_eq!(segment["blur"]["bokeh"], true);
        assert_eq!(segment["tracks"]["zoom"][0]["time"], 0.0);
        assert_eq!(segment["tracks"]["zoom"][0]["value"], 0.715);
        assert_eq!(segment["tracks"]["zoom"][0]["outEasing"][1], 0.0);
        assert!(segment["tracks"]["zoom"][0].get("inEasing").is_none());
        assert!(segment["tracks"].get("tiltX").is_none());
        assert_eq!(segment["transitionIn"], 0.3);
        assert_eq!(
            serde_json::to_value(Camera3DBlurMode::TiltShift).unwrap(),
            serde_json::json!("tiltShift")
        );

        // Old configs without the field still load, and the loaded form
        // round-trips.
        let legacy: TimelineConfiguration = serde_json::from_value(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 4.0 }
            ],
            "zoomSegments": []
        }))
        .unwrap();
        assert!(legacy.camera3d_segments.is_empty());

        let reloaded: TimelineConfiguration = serde_json::from_value(json).unwrap();
        assert_eq!(reloaded.camera3d_segments.len(), 1);
        assert_eq!(reloaded.camera3d_segments[0].tracks.zoom.len(), 2);
        assert_eq!(
            reloaded.camera3d_segments[0].tracks.zoom[0].out_easing,
            Some([0.0, 0.0])
        );
        assert_eq!(
            reloaded.camera3d_segments[0].blur.mode,
            Camera3DBlurMode::Radial
        );
    }

    fn clip(start: f64, end: f64, hide_cursor: bool) -> TimelineSegment {
        TimelineSegment {
            recording_clip: 0,
            timescale: 1.0,
            start,
            end,
            name: None,
            speed_audio_mode: None,
            volume: None,
            hide_cursor: hide_cursor.then_some(true),
            voice_eq: None,
        }
    }

    fn cursor_timeline(segments: Vec<TimelineSegment>) -> TimelineConfiguration {
        TimelineConfiguration {
            segments,
            ..timeline_with_transitions(Vec::new())
        }
    }

    #[test]
    fn hide_cursor_is_omitted_from_json_unless_set() {
        let visible = serde_json::to_value(clip(0.0, 1.0, false)).unwrap();
        assert!(visible.get("hideCursor").is_none());
        let hidden = serde_json::to_value(clip(0.0, 1.0, true)).unwrap();
        assert_eq!(hidden["hideCursor"], serde_json::Value::Bool(true));
        let legacy: TimelineSegment =
            serde_json::from_str(r#"{"timescale":1.0,"start":0.0,"end":1.0}"#).unwrap();
        assert!(!legacy.hides_cursor());
    }

    #[test]
    fn cursor_visibility_is_full_without_hidden_clips() {
        let timeline = cursor_timeline(vec![clip(0.0, 4.0, false), clip(4.0, 8.0, false)]);
        for time in [0.0, 3.9, 4.0, 7.9] {
            assert_eq!(timeline.cursor_visibility_at(time), 1.0);
        }
    }

    #[test]
    fn cursor_fades_at_both_edges_of_a_hidden_middle_clip() {
        let timeline = cursor_timeline(vec![
            clip(0.0, 4.0, false),
            clip(4.0, 8.0, true),
            clip(8.0, 12.0, false),
        ]);
        assert_eq!(timeline.cursor_visibility_at(3.99), 1.0);
        assert_eq!(timeline.cursor_visibility_at(4.0), 1.0);
        let half = timeline.cursor_visibility_at(4.0 + CLIP_CURSOR_FADE_SECS / 2.0);
        assert!((half - 0.5).abs() < 1e-9, "{half}");
        assert_eq!(
            timeline.cursor_visibility_at(4.0 + CLIP_CURSOR_FADE_SECS),
            0.0
        );
        assert_eq!(timeline.cursor_visibility_at(6.0), 0.0);
        let back = timeline.cursor_visibility_at(8.0 - CLIP_CURSOR_FADE_SECS / 2.0);
        assert!((back - 0.5).abs() < 1e-9, "{back}");
        assert_eq!(timeline.cursor_visibility_at(8.0), 1.0);
        assert_eq!(timeline.cursor_visibility_at(10.0), 1.0);
    }

    #[test]
    fn cursor_never_fades_in_at_the_timeline_ends() {
        let timeline = cursor_timeline(vec![clip(0.0, 4.0, true), clip(4.0, 8.0, true)]);
        assert_eq!(timeline.cursor_visibility_at(0.0), 0.0);
        assert_eq!(timeline.cursor_visibility_at(0.1), 0.0);
        assert_eq!(timeline.cursor_visibility_at(4.0), 0.0);
        assert_eq!(timeline.cursor_visibility_at(7.95), 0.0);
    }

    #[test]
    fn adjacent_hidden_clips_fade_as_one_run() {
        let timeline = cursor_timeline(vec![
            clip(0.0, 2.0, false),
            clip(2.0, 4.0, true),
            clip(4.0, 6.0, true),
            clip(6.0, 8.0, false),
        ]);
        assert_eq!(timeline.cursor_visibility_at(3.9), 0.0);
        assert_eq!(timeline.cursor_visibility_at(4.0), 0.0);
        assert_eq!(timeline.cursor_visibility_at(4.1), 0.0);
        assert!(timeline.cursor_visibility_at(5.9) > 0.0);
    }

    #[test]
    fn cursor_visibility_follows_held_output_time() {
        let mut timeline = cursor_timeline(vec![clip(0.0, 4.0, false), clip(4.0, 8.0, true)]);
        timeline.text_segments = vec![fullscreen_text(1.0, 3.0)];
        assert_eq!(timeline.cursor_visibility_at(5.0), 1.0);
        assert_eq!(timeline.cursor_visibility_at(6.0), 1.0);
        assert_eq!(
            timeline.cursor_visibility_at(6.0 + CLIP_CURSOR_FADE_SECS),
            0.0
        );
    }

    #[test]
    fn transition_json_is_normalized_by_segment_index() {
        let timeline: TimelineConfiguration = serde_json::from_value(serde_json::json!({
            "segments": [
                { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 4.0 },
                { "recordingSegment": 0, "timescale": 1.0, "start": 4.0, "end": 8.0 },
                { "recordingSegment": 0, "timescale": 1.0, "start": 8.0, "end": 12.0 }
            ],
            "transitions": [
                { "segmentIndex": 2, "type": "cross-fade", "duration": 0.5 },
                { "segmentIndex": 1, "type": "cross-fade", "duration": 0.25 },
                { "segmentIndex": 2, "type": "fade-through-black", "duration": 1.0 }
            ],
            "zoomSegments": []
        }))
        .unwrap();

        assert_eq!(timeline.transitions.len(), 2);
        assert_eq!(timeline.transitions[0].segment_index, 1);
        assert_eq!(timeline.transitions[1].segment_index, 2);
        assert_eq!(
            timeline.transitions[1].kind,
            ClipTransitionType::FadeThroughBlack
        );
    }

    fn write_config_with_motion_blur_values(
        project_path: &std::path::Path,
        cursor_motion_blur: f64,
        screen_motion_blur: Option<f64>,
    ) {
        let mut value = serde_json::to_value(ProjectConfiguration::default()).unwrap();
        let object = value.as_object_mut().unwrap();
        match screen_motion_blur {
            Some(value) => {
                object.insert("screenMotionBlur".to_string(), Value::from(value));
            }
            None => {
                object.remove("screenMotionBlur");
            }
        }
        object
            .get_mut("cursor")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("motionBlur".to_string(), Value::from(cursor_motion_blur));

        std::fs::write(
            project_path.join("project-config.json"),
            serde_json::to_string(&value).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn default_motion_blur_is_full() {
        // 1.0 is the natural default under length-based blur semantics; the
        // two fields must agree because the editor drives them with one
        // slider and load() re-couples them.
        let config = ProjectConfiguration::default();

        assert_eq!(config.cursor.motion_blur, 1.0);
        assert_eq!(config.screen_motion_blur, 1.0);
    }

    #[test]
    fn mask_without_pixelation_uses_a_visible_safe_default() {
        let segment: MaskSegment = serde_json::from_value(serde_json::json!({
            "start": 0.0,
            "end": 1.0,
            "maskType": "sensitive",
            "center": { "x": 0.5, "y": 0.5 },
            "size": { "x": 0.25, "y": 0.25 }
        }))
        .unwrap();

        assert_eq!(segment.pixelation, 16.0);
    }

    #[test]
    fn load_uses_cursor_motion_blur_when_screen_motion_blur_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        write_config_with_motion_blur_values(dir.path(), 0.0, None);

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        assert_eq!(config.cursor.motion_blur, 0.0);
        assert_eq!(config.screen_motion_blur, 0.0);
    }

    #[test]
    fn load_uses_cursor_motion_blur_when_screen_motion_blur_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        write_config_with_motion_blur_values(dir.path(), 0.0, Some(1.0));

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        assert_eq!(config.cursor.motion_blur, 0.0);
        assert_eq!(config.screen_motion_blur, 0.0);
    }

    #[test]
    fn load_rewrites_a_missing_screen_motion_blur_and_null_legacy_camera_keys() {
        let dir = tempfile::tempdir().unwrap();
        write_config_with_motion_blur_values(dir.path(), 1.0, None);
        ProjectConfiguration::load(dir.path()).unwrap();
        let written = std::fs::read_to_string(dir.path().join("project-config.json")).unwrap();
        assert!(written.contains("\"screenMotionBlur\""));

        for (legacy_key, key, null) in [
            ("zoom_size", "zoomSize", true),
            ("zoom_size", "zoomSize", false),
            ("advanced_shadow", "advancedShadow", false),
            ("rounding_type", "roundingType", false),
        ] {
            let mut value = serde_json::to_value(ProjectConfiguration::default()).unwrap();
            let camera = value["camera"].as_object_mut().unwrap();
            let current = camera.remove(key).unwrap();
            camera.insert(
                legacy_key.to_string(),
                if null { Value::Null } else { current },
            );
            let path = dir.path().join("project-config.json");
            std::fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();

            ProjectConfiguration::load(dir.path()).unwrap();

            let written: Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert!(
                !written["camera"]
                    .as_object()
                    .unwrap()
                    .contains_key(legacy_key),
                "{legacy_key} (null: {null}) was not migrated"
            );
        }
    }

    #[test]
    #[ignore]
    fn benchmark_load_with_long_transcript() {
        use std::time::Instant;

        for (transcript, segments) in [("30 min", 600_u32), ("60 min", 1200)] {
            let captions: Vec<_> = (0..segments)
                .map(|i| {
                    let start = f64::from(i) * 3.0;
                    serde_json::json!({
                        "id": format!("caption-{i}"),
                        "start": start,
                        "end": start + 2.5,
                        "text": "the quick brown fox jumps over the lazy dog",
                        "words": (0..8).map(|w| serde_json::json!({
                            "text": format!("word{w}"),
                            "start": start + f64::from(w) * 0.3,
                            "end": start + f64::from(w) * 0.3 + 0.25,
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect();
            let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
                "timeline": {
                    "segments": [{"recordingClip": 0, "start": 0.0, "end": f64::from(segments) * 3.0, "timescale": 1.0}],
                    "zoomSegments": [],
                    "captionSegments": captions,
                },
                "captions": {"segments": captions, "settings": {}},
            }))
            .unwrap();
            let dir = tempfile::tempdir().unwrap();
            config.write(dir.path()).unwrap();
            let bytes = std::fs::metadata(dir.path().join("project-config.json"))
                .unwrap()
                .len();
            let mut runs: Vec<f64> = (0..21)
                .map(|_| {
                    let start = Instant::now();
                    ProjectConfiguration::load(dir.path()).unwrap();
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            runs.sort_by(f64::total_cmp);
            println!(
                "{}",
                serde_json::json!({"transcript": transcript, "bytes": bytes, "median_ms": runs[10]})
            );
        }
    }

    #[test]
    fn load_resets_auto_calculated_camera_offsets_and_keeps_user_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let config = ProjectConfiguration {
            clips: vec![
                ClipConfiguration {
                    index: 0,
                    offsets: ClipOffsets {
                        camera: 1.0,
                        mic: 0.25,
                        system_audio: 0.5,
                    },
                    offsets_auto_calculated: true,
                },
                ClipConfiguration {
                    index: 1,
                    offsets: ClipOffsets {
                        camera: -0.2,
                        mic: 0.1,
                        system_audio: 0.0,
                    },
                    offsets_auto_calculated: false,
                },
            ],
            ..Default::default()
        };
        config.write(dir.path()).unwrap();

        let loaded = ProjectConfiguration::load(dir.path()).unwrap();
        let written: ProjectConfiguration = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("project-config.json")).unwrap(),
        )
        .unwrap();

        for clips in [&loaded.clips, &written.clips] {
            assert_eq!(
                [
                    clips[0].offsets.camera,
                    clips[0].offsets.mic,
                    clips[0].offsets.system_audio
                ],
                [0.0, 0.25, 0.5]
            );
            assert!(clips[0].offsets_auto_calculated);
            assert_eq!(
                [
                    clips[1].offsets.camera,
                    clips[1].offsets.mic,
                    clips[1].offsets.system_audio
                ],
                [-0.2, 0.1, 0.0]
            );
            assert!(!clips[1].offsets_auto_calculated);
        }
    }

    #[test]
    fn load_caps_motion_blur_to_slider_range() {
        let dir = tempfile::tempdir().unwrap();
        write_config_with_motion_blur_values(dir.path(), 2.0, Some(2.0));

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        assert_eq!(config.cursor.motion_blur, 1.0);
        assert_eq!(config.screen_motion_blur, 1.0);
    }

    #[test]
    fn load_without_manual_positions_defaults_to_none() {
        let dir = tempfile::tempdir().unwrap();

        let mut value = serde_json::to_value(ProjectConfiguration::default()).unwrap();
        let object = value.as_object_mut().unwrap();
        object
            .get_mut("camera")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("manualPosition");
        object
            .get_mut("background")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("displayPosition");
        std::fs::write(
            dir.path().join("project-config.json"),
            serde_json::to_string(&value).unwrap(),
        )
        .unwrap();

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        assert!(config.camera.manual_position.is_none());
        assert!(config.background.display_position.is_none());
    }

    #[test]
    fn manual_positions_round_trip() {
        let dir = tempfile::tempdir().unwrap();

        let mut config = ProjectConfiguration::default();
        config.camera.manual_position = Some(XY::new(0.25, 0.75));
        config.background.display_position = Some(XY::new(0.5, 0.4));
        std::fs::write(
            dir.path().join("project-config.json"),
            serde_json::to_string(&config).unwrap(),
        )
        .unwrap();

        let loaded = ProjectConfiguration::load(dir.path()).unwrap();

        assert_eq!(loaded.camera.manual_position, Some(XY::new(0.25, 0.75)));
        assert_eq!(loaded.background.display_position, Some(XY::new(0.5, 0.4)));
    }

    #[test]
    fn older_captions_keep_their_classic_look_and_new_ones_start_soft() {
        let older: CaptionSettings = serde_json::from_value(serde_json::json!({
            "enabled": true,
            "color": "#FFFFFF",
            "position": "bottom-center"
        }))
        .unwrap();
        assert_eq!(older.font, "System Sans-Serif");
        assert_eq!(older.size, 24);
        assert_eq!(older.background_color, "#000000");
        assert_eq!(older.background_opacity, 90);
        assert_eq!(older.font_weight, 700);
        assert_eq!(older.preset, "classic");
        assert_eq!(older.animation, "bounce");
        assert!(!older.active_word_highlight);

        let new = CaptionSettings::default();
        assert_eq!(new.preset, "soft");
        assert_eq!(new.font, "Inter");
        let saved: CaptionSettings =
            serde_json::from_value(serde_json::to_value(&new).unwrap()).unwrap();
        assert_eq!(saved.preset, "soft");
        assert_eq!(saved.font, "Inter");
        assert_eq!(saved.size, new.size);
    }

    #[test]
    fn new_keys_start_in_the_apps_appearance_and_older_ones_stay_dark() {
        let older = serde_json::json!({
            "enabled": true, "font": "System Sans-Serif", "size": 50,
            "color": "#ffffff", "backgroundColor": "#000000", "backgroundOpacity": 95,
            "position": "bottom-center", "fontWeight": 400, "fadeDuration": 0.15,
            "lingerDuration": 0.8, "groupingThresholdMs": 500.0, "showModifiers": true,
            "showSpecialKeys": true, "uppercase": false
        });
        KeyboardSettings::set_new_keys_light(true);
        let light = KeyboardSettings::default();
        let saved: KeyboardSettings = serde_json::from_value(older.clone()).unwrap();
        KeyboardSettings::set_new_keys_light(false);
        assert_eq!(light.theme, "light");
        assert_eq!(saved.theme, "dark");
        assert_eq!(KeyboardSettings::default().theme, "dark");
    }

    #[test]
    fn an_older_keyboard_overlay_gets_keys_unless_its_label_was_styled() {
        let old: KeyboardSettings = serde_json::from_value(serde_json::json!({
            "enabled": true, "font": "System Sans-Serif", "size": 50,
            "color": "#ffffff", "backgroundColor": "#000000", "backgroundOpacity": 95,
            "position": "bottom-center", "fontWeight": 400, "fadeDuration": 0.15,
            "lingerDuration": 0.8, "groupingThresholdMs": 500.0, "showModifiers": true,
            "showSpecialKeys": true, "uppercase": false
        }))
        .unwrap();
        assert_eq!(old.style, "auto");
        assert!(old.show_typing);
        assert_eq!(old.effective_style(), KeyboardSettings::platform_style());
        let styled = KeyboardSettings {
            background_color: "#2255FF".into(),
            ..old.clone()
        };
        assert_eq!(styled.effective_style(), "classic");
        let bold = KeyboardSettings {
            font_weight: 700,
            ..old.clone()
        };
        assert_eq!(bold.effective_style(), "classic");
        let chosen = KeyboardSettings {
            style: "windows".into(),
            ..styled
        };
        assert_eq!(chosen.effective_style(), "windows");
        // The renderer resolves `auto` for the platform the recording was
        // made on, wherever it runs, and keeps the label when any key was
        // coloured on its own.
        for (platform, style) in [
            (crate::Platform::MacOS, "macos"),
            (crate::Platform::Windows, "windows"),
            (crate::Platform::Linux, "linux"),
        ] {
            assert_eq!(old.effective_style_for(Some(&platform), false), style);
            assert_eq!(old.effective_style_for(Some(&platform), true), "classic");
        }
    }

    #[test]
    fn manual_caption_position_loads_from_old_projects_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();

        let mut value = serde_json::to_value(ProjectConfiguration::default()).unwrap();
        value["captions"] = serde_json::json!({
            "segments": [],
            "settings": { "enabled": true, "position": "manual" },
        });
        std::fs::write(
            dir.path().join("project-config.json"),
            serde_json::to_string(&value).unwrap(),
        )
        .unwrap();
        let old = ProjectConfiguration::load(dir.path()).unwrap();
        let settings = &old.captions.as_ref().unwrap().settings;
        assert_eq!(settings.position, "manual");
        assert_eq!(settings.manual_position, None);

        value["captions"]["settings"]["manualPosition"] = serde_json::json!({ "x": 0.3, "y": 0.2 });
        std::fs::write(
            dir.path().join("project-config.json"),
            serde_json::to_string(&value).unwrap(),
        )
        .unwrap();
        let tauri = ProjectConfiguration::load(dir.path()).unwrap();
        assert_eq!(
            tauri.captions.as_ref().unwrap().settings.manual_position,
            Some(XY::new(0.3, 0.2))
        );

        let mut config = tauri;
        config.captions.as_mut().unwrap().settings.manual_position =
            Some(XY::new(0.423_7, 0.123_4));
        let saved = serde_json::to_value(&config).unwrap();
        assert_eq!(
            saved["captions"]["settings"]["manualPosition"],
            serde_json::json!({ "x": 0.423_7_f32, "y": 0.123_4_f32 })
        );
        std::fs::write(
            dir.path().join("project-config.json"),
            serde_json::to_string(&config).unwrap(),
        )
        .unwrap();
        let reopened = ProjectConfiguration::load(dir.path()).unwrap();
        assert_eq!(
            reopened.captions.as_ref().unwrap().settings.manual_position,
            Some(XY::new(0.423_7, 0.123_4))
        );
    }

    fn write_config_with_text_segment(
        project_path: &std::path::Path,
        font_size: f32,
        size_y: f64,
        text_size_version: Option<u32>,
    ) {
        let config = ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: Vec::new(),
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: vec![TextSegment {
                    start: 0.0,
                    end: 1.0,
                    track: 0,
                    enabled: true,
                    content: "Text".to_string(),
                    center: XY::new(0.5, 0.5),
                    size: XY::new(0.35, size_y),
                    font_family: "sans-serif".to_string(),
                    font_size,
                    font_weight: 700.0,
                    italic: false,
                    color: "#ffffff".to_string(),
                    background_color: None,
                    background_style: TextBackgroundStyle::Box,
                    uppercase: false,
                    stroke_width: 0.0,
                    stroke_color: "#000000".to_string(),
                    gradient_color: None,
                    glow: 0.0,
                    fade_duration: 0.15,
                    align: TextAlign::Center,
                    letter_spacing: 0.0,
                    line_height: 1.2,
                    opacity: 1.0,
                    shadow: 0.0,
                    animation_in: TextAnimation::Fade,
                    animation_out: TextAnimation::Fade,
                    animation_in_duration: 0.15,
                    animation_out_duration: 0.15,
                    layout: TextLayout::Overlay,
                    layout_transition: 0.5,
                }],
                caption_segments: Vec::new(),
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                style_segments: Vec::new(),
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
                camera3d_segments: Vec::new(),
            }),
            ..Default::default()
        };

        let mut value = serde_json::to_value(&config).unwrap();
        let object = value.as_object_mut().unwrap();
        match text_size_version {
            Some(version) => {
                object.insert("textSizeVersion".to_string(), Value::from(version));
            }
            None => {
                object.remove("textSizeVersion");
            }
        }
        std::fs::write(
            project_path.join("project-config.json"),
            serde_json::to_string(&value).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn legacy_text_segment_bakes_box_scale_into_font_size() {
        let dir = tempfile::tempdir().unwrap();
        // Legacy renderer drew this at 96 * (0.4 / 0.2) = 2x glyph scale.
        write_config_with_text_segment(dir.path(), 96.0, 0.4, None);

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        let segment = &config.timeline.as_ref().unwrap().text_segments[0];
        assert_eq!(segment.font_size, 192.0);
        assert_eq!(config.text_size_version, TEXT_SIZE_VERSION);

        // The migration must persist so it never runs twice.
        let reloaded = ProjectConfiguration::load(dir.path()).unwrap();
        let segment = &reloaded.timeline.as_ref().unwrap().text_segments[0];
        assert_eq!(segment.font_size, 192.0);
    }

    #[test]
    fn legacy_text_segment_at_base_height_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        write_config_with_text_segment(dir.path(), 48.0, 0.2, None);

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        let segment = &config.timeline.as_ref().unwrap().text_segments[0];
        assert_eq!(segment.font_size, 48.0);
        assert_eq!(config.text_size_version, TEXT_SIZE_VERSION);
    }

    #[test]
    fn current_text_config_is_not_rebaked() {
        let dir = tempfile::tempdir().unwrap();
        write_config_with_text_segment(dir.path(), 96.0, 0.4, Some(TEXT_SIZE_VERSION));

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        let segment = &config.timeline.as_ref().unwrap().text_segments[0];
        assert_eq!(segment.font_size, 96.0);
    }

    fn write_config_with_text_fade(project_path: &std::path::Path, fade_duration: f64) {
        let mut config = ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: Vec::new(),
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: vec![TextSegment {
                    start: 0.0,
                    end: 1.0,
                    track: 0,
                    enabled: true,
                    content: "Text".to_string(),
                    center: XY::new(0.5, 0.5),
                    size: XY::new(0.35, 0.2),
                    font_family: "sans-serif".to_string(),
                    font_size: 48.0,
                    font_weight: 700.0,
                    italic: false,
                    color: "#ffffff".to_string(),
                    background_color: None,
                    background_style: TextBackgroundStyle::Box,
                    uppercase: false,
                    stroke_width: 0.0,
                    stroke_color: "#000000".to_string(),
                    gradient_color: None,
                    glow: 0.0,
                    fade_duration,
                    align: TextAlign::Center,
                    letter_spacing: 0.0,
                    line_height: 1.2,
                    opacity: 1.0,
                    shadow: 0.0,
                    animation_in: TextAnimation::Fade,
                    animation_out: TextAnimation::Fade,
                    animation_in_duration: 0.15,
                    animation_out_duration: 0.15,
                    layout: TextLayout::Overlay,
                    layout_transition: 0.5,
                }],
                caption_segments: Vec::new(),
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                style_segments: Vec::new(),
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
                camera3d_segments: Vec::new(),
            }),
            ..Default::default()
        };
        config.text_anim_version = 0;

        let mut value = serde_json::to_value(&config).unwrap();
        let object = value.as_object_mut().unwrap();
        object.remove("textAnimVersion");
        // A legacy file predates the animation fields entirely.
        if let Some(segments) = value
            .pointer_mut("/timeline/textSegments")
            .and_then(Value::as_array_mut)
        {
            for segment in segments {
                let object = segment.as_object_mut().unwrap();
                for key in [
                    "align",
                    "letterSpacing",
                    "lineHeight",
                    "opacity",
                    "shadow",
                    "animationIn",
                    "animationOut",
                    "animationInDuration",
                    "animationOutDuration",
                ] {
                    object.remove(key);
                }
            }
        }
        std::fs::write(
            project_path.join("project-config.json"),
            serde_json::to_string(&value).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn legacy_text_fade_seeds_animation_durations() {
        let dir = tempfile::tempdir().unwrap();
        write_config_with_text_fade(dir.path(), 0.5);

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        let segment = &config.timeline.as_ref().unwrap().text_segments[0];
        assert_eq!(segment.animation_in, TextAnimation::Fade);
        assert_eq!(segment.animation_out, TextAnimation::Fade);
        assert_eq!(segment.animation_in_duration, 0.5);
        assert_eq!(segment.animation_out_duration, 0.5);
        assert_eq!(config.text_anim_version, TEXT_ANIM_VERSION);
    }

    #[test]
    fn legacy_text_zero_fade_disables_animation() {
        let dir = tempfile::tempdir().unwrap();
        write_config_with_text_fade(dir.path(), 0.0);

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        let segment = &config.timeline.as_ref().unwrap().text_segments[0];
        assert_eq!(segment.animation_in, TextAnimation::None);
        assert_eq!(segment.animation_out, TextAnimation::None);
        assert_eq!(segment.animation_in_duration, 0.0);
        assert_eq!(segment.animation_out_duration, 0.0);
    }

    #[test]
    fn text_background_color_is_optional_and_omitted_when_unset() {
        let segment: TextSegment = serde_json::from_value(serde_json::json!({
            "start": 0.0,
            "end": 1.0,
        }))
        .unwrap();
        assert_eq!(segment.background_color, None);
        assert!(
            serde_json::to_value(segment)
                .unwrap()
                .get("backgroundColor")
                .is_none()
        );

        let segment: TextSegment = serde_json::from_value(serde_json::json!({
            "start": 0.0,
            "end": 1.0,
            "backgroundColor": "#102030",
        }))
        .unwrap();
        assert_eq!(segment.background_color.as_deref(), Some("#102030"));
    }

    #[test]
    fn zoom_transition_fields_are_only_written_when_not_default() {
        let legacy_json = serde_json::json!({
            "start": 1.0, "end": 3.0, "amount": 2.0, "mode": "auto"
        });
        let legacy: ZoomSegment = serde_json::from_value(legacy_json).unwrap();
        for side in [ZoomSide::In, ZoomSide::Out] {
            assert_eq!(legacy.transition_speed(side), 1.0);
            assert!(!legacy.cuts(side));
        }
        let saved = serde_json::to_value(&legacy).unwrap();
        for key in ["inSpeed", "outSpeed", "instantIn", "instantOut"] {
            assert!(saved.get(key).is_none(), "{key} in {saved}");
        }

        let mut shaped = legacy.clone();
        shaped.set_transition_speed(ZoomSide::In, ZoomSegment::TRANSITION_SPEED_FAST);
        shaped.set_transition_speed(ZoomSide::Out, ZoomSegment::TRANSITION_SPEED_SLOW);
        let saved = serde_json::to_value(&shaped).unwrap();
        assert_eq!(saved["inSpeed"], 2.0);
        assert_eq!(saved["outSpeed"], 0.5);
        let reloaded: ZoomSegment = serde_json::from_value(saved).unwrap();
        assert_eq!(reloaded, shaped);

        for (speed, effective) in [
            (f64::NAN, 1.0),
            (f64::INFINITY, 1.0),
            (f64::NEG_INFINITY, 1.0),
            (0.0, ZoomSegment::TRANSITION_SPEED_MIN),
            (-3.0, ZoomSegment::TRANSITION_SPEED_MIN),
            (100.0, ZoomSegment::TRANSITION_SPEED_MAX),
            (2.0, 2.0),
            (1.0000001, 1.0),
            (0.99995, 1.0),
            (1.0002, 1.0002),
            (0.5000001, 0.5000001),
        ] {
            for side in [ZoomSide::In, ZoomSide::Out] {
                let mut segment = legacy.clone();
                segment.set_transition_speed(side, speed);
                assert_eq!(segment.transition_speed(side), effective);
                let saved = serde_json::to_string(&segment).unwrap();
                let reloaded: ZoomSegment = serde_json::from_str(&saved).unwrap();
                assert_eq!(reloaded.transition_speed(side), effective, "{saved}");
            }
        }
    }

    #[test]
    fn zoom_speeds_that_are_not_numbers_read_as_normal() {
        for value in [
            serde_json::Value::Null,
            serde_json::json!("fast"),
            serde_json::json!(true),
            serde_json::json!({ "speed": 2.0 }),
            serde_json::json!([2.0]),
        ] {
            let segment: ZoomSegment = serde_json::from_value(serde_json::json!({
                "start": 1.0, "end": 3.0, "amount": 2.0, "mode": "auto",
                "inSpeed": value, "outSpeed": value,
            }))
            .unwrap();
            assert_eq!(segment.transition_speed(ZoomSide::In), 1.0);
            assert_eq!(segment.transition_speed(ZoomSide::Out), 1.0);
        }
        let whole: ZoomSegment = serde_json::from_value(serde_json::json!({
            "start": 1.0, "end": 3.0, "amount": 2.0, "mode": "auto", "inSpeed": 2
        }))
        .unwrap();
        assert_eq!(whole.transition_speed(ZoomSide::In), 2.0);
    }

    #[test]
    fn zoom_cut_on_both_sides_is_stored_as_the_released_flag() {
        let eased: ZoomSegment = serde_json::from_value(serde_json::json!({
            "start": 1.0, "end": 3.0, "amount": 2.0, "mode": "auto"
        }))
        .unwrap();
        let flags = |segment: &ZoomSegment| {
            (
                segment.instant_animation,
                segment.instant_in,
                segment.instant_out,
            )
        };

        let mut segment = eased.clone();
        segment.set_cut(ZoomSide::In, true);
        assert_eq!(flags(&segment), (false, true, false));
        assert!(segment.cuts(ZoomSide::In) && !segment.cuts(ZoomSide::Out));
        assert!(!segment.cuts_both_sides());
        let saved = serde_json::to_value(&segment).unwrap();
        assert_eq!(saved["instantIn"], true);
        assert_eq!(saved["instantAnimation"], false);
        assert!(saved.get("instantOut").is_none());

        segment.set_cut(ZoomSide::Out, true);
        assert_eq!(flags(&segment), (true, false, false));
        assert!(segment.cuts_both_sides());
        let saved = serde_json::to_value(&segment).unwrap();
        assert_eq!(saved["instantAnimation"], true);
        assert!(saved.get("instantIn").is_none() && saved.get("instantOut").is_none());

        segment.set_cut(ZoomSide::In, false);
        assert_eq!(flags(&segment), (false, false, true));
        segment.set_cut(ZoomSide::Out, false);
        assert_eq!(segment, eased);

        let released: ZoomSegment = serde_json::from_value(serde_json::json!({
            "start": 1.0, "end": 3.0, "amount": 2.0, "mode": "auto", "instantAnimation": true
        }))
        .unwrap();
        assert!(released.cuts(ZoomSide::In) && released.cuts(ZoomSide::Out));
        let mut one_side = released.clone();
        one_side.set_cut(ZoomSide::Out, false);
        assert_eq!(flags(&one_side), (false, true, false));

        let by_hand: ZoomSegment = serde_json::from_value(serde_json::json!({
            "start": 1.0, "end": 3.0, "amount": 2.0, "mode": "auto",
            "instantIn": true, "instantOut": true
        }))
        .unwrap();
        assert!(by_hand.cuts_both_sides());
    }

    #[test]
    fn legacy_config_without_motion_rework_fields_resolves_defaults() {
        let dir = tempfile::tempdir().unwrap();

        // Hand-written pre-rework project-config.json: zoom segments carry
        // only start/end/amount/mode (no glideDirection / glideSpeed /
        // instantAnimation / edgeSnapRatio), the cursor uses the old spring
        // triple, and the camera uses the position enum.
        let legacy_json = r#"{
            "camera": {
                "hide": false,
                "mirror": false,
                "position": { "x": "left", "y": "top" },
                "size": 25.0
            },
            "cursor": {
                "animationStyle": "custom",
                "tension": 120.0,
                "mass": 2.0,
                "friction": 32.0
            },
            "timeline": {
                "segments": [
                    { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }
                ],
                "zoomSegments": [
                    { "start": 1.0, "end": 3.0, "amount": 2.0, "mode": "auto" },
                    {
                        "start": 5.0,
                        "end": 7.0,
                        "amount": 1.5,
                        "mode": { "manual": { "x": 0.25, "y": 0.75 } }
                    }
                ]
            }
        }"#;
        std::fs::write(dir.path().join("project-config.json"), legacy_json).unwrap();

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        let timeline = config.timeline.as_ref().expect("timeline should load");
        assert_eq!(timeline.zoom_segments.len(), 2);
        for segment in &timeline.zoom_segments {
            assert_eq!(segment.glide_direction, GlideDirection::None);
            assert_eq!(segment.glide_speed, 0.5);
            assert!(!segment.instant_animation);
            assert_eq!(segment.edge_snap_ratio, 0.25);
        }
        assert!(matches!(timeline.zoom_segments[0].mode, ZoomMode::Auto));
        assert!(matches!(
            timeline.zoom_segments[1].mode,
            ZoomMode::Manual { x, y }
                if (x - 0.25).abs() < f32::EPSILON && (y - 0.75).abs() < f32::EPSILON
        ));

        // The old cursor spring triple survives untouched.
        assert_eq!(config.cursor.animation_style, CursorAnimationStyle::Custom);
        assert_eq!(config.cursor.tension, 120.0);
        assert_eq!(config.cursor.mass, 2.0);
        assert_eq!(config.cursor.friction, 32.0);

        // The camera position enum still parses.
        assert!(matches!(config.camera.position.x, CameraXPosition::Left));
        assert!(matches!(config.camera.position.y, CameraYPosition::Top));

        // Config written back by the load migration must round-trip with the
        // resolved defaults intact.
        let reloaded = ProjectConfiguration::load(dir.path()).unwrap();
        let reloaded_timeline = reloaded.timeline.as_ref().unwrap();
        assert_eq!(reloaded_timeline.zoom_segments.len(), 2);
        assert_eq!(reloaded_timeline.zoom_segments[0].glide_speed, 0.5);
        assert_eq!(reloaded_timeline.zoom_segments[0].edge_snap_ratio, 0.25);
        assert!(!reloaded_timeline.zoom_segments[0].instant_animation);

        // The screen movement spring (which drives the new zoom timeline)
        // resolves to its default for legacy configs.
        let spring = config.screen_movement_spring;
        let default_spring = ScreenMovementSpring::default();
        assert_eq!(spring.stiffness, default_spring.stiffness);
        assert_eq!(spring.damping, default_spring.damping);
        assert_eq!(spring.mass, default_spring.mass);
    }

    #[test]
    fn legacy_cursor_config_loads_with_ripple_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project-config.json"),
            r#"{ "cursor": { "type": "auto", "size": 120 } }"#,
        )
        .unwrap();

        let config = ProjectConfiguration::load(dir.path()).unwrap();

        assert_eq!(*config.cursor.cursor_type(), CursorType::Auto);
        assert_eq!(config.cursor.size, 120);
        assert_eq!(config.cursor.ripple, CursorRippleConfig::default());
        assert!(!config.cursor.ripple.enabled);
        assert_eq!(config.cursor.ripple.color, [71, 133, 255]);
    }

    #[test]
    fn cursor_type_families_round_trip() {
        for (token, expected, family) in [
            ("macos", CursorType::MacOS, Some(CursorFamily::MacOS)),
            (
                "tahoe",
                CursorType::MacOSTahoe,
                Some(CursorFamily::MacOSTahoe),
            ),
            ("windows", CursorType::Windows, Some(CursorFamily::Windows)),
            ("circle", CursorType::Circle, None),
            ("pointer", CursorType::Pointer, None),
            ("auto", CursorType::Auto, None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join("project-config.json"),
                format!(r#"{{ "cursor": {{ "type": "{token}" }} }}"#),
            )
            .unwrap();

            let config = ProjectConfiguration::load(dir.path()).unwrap();
            assert_eq!(*config.cursor.cursor_type(), expected, "{token}");
            assert_eq!(config.cursor.cursor_type().family(), family, "{token}");

            let json = serde_json::to_value(&config.cursor).unwrap();
            assert_eq!(json["type"], token, "{token} does not re-serialise");
        }
    }

    #[test]
    fn set_cursor_type_replaces_the_private_field() {
        let mut cursor = CursorConfiguration::default();
        assert_eq!(*cursor.cursor_type(), CursorType::Auto);

        cursor.set_cursor_type(CursorType::MacOSTahoe);

        assert_eq!(*cursor.cursor_type(), CursorType::MacOSTahoe);
    }

    #[test]
    fn ripple_config_clamps_hand_edited_values() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project-config.json"),
            r#"{ "cursor": { "ripple": {
                "enabled": true,
                "color": [10, 20, 30],
                "strength": 9.0,
                "size": 0.0,
                "duration": 40.0
            } } }"#,
        )
        .unwrap();

        let config = ProjectConfiguration::load(dir.path()).unwrap();
        let ripple = &config.cursor.ripple;

        assert!(ripple.enabled);
        assert_eq!(ripple.color, [10, 20, 30]);
        assert_eq!(ripple.strength_clamped(), 1.0);
        assert_eq!(ripple.size_clamped(), 0.25);
        assert_eq!(ripple.duration_clamped(), 1.5);

        let nonfinite = CursorRippleConfig {
            strength: f32::NAN,
            size: f32::INFINITY,
            duration: f32::NEG_INFINITY,
            ..Default::default()
        };
        assert_eq!(
            nonfinite.strength_clamped(),
            CursorRippleConfig::DEFAULT_STRENGTH
        );
        assert_eq!(nonfinite.size_clamped(), CursorRippleConfig::DEFAULT_SIZE);
        assert_eq!(
            nonfinite.duration_clamped(),
            CursorRippleConfig::DEFAULT_DURATION
        );
    }
}

#[cfg(test)]
mod overlay_order_tests {
    use super::{OverlayTrack, OverlayTrackKind, ProjectConfiguration};

    fn layer(kind: OverlayTrackKind, track: u32) -> OverlayTrack {
        OverlayTrack { kind, track }
    }

    #[test]
    fn old_projects_keep_the_default_stack() {
        let project: ProjectConfiguration = serde_json::from_str("{}").unwrap();
        let available = [
            layer(OverlayTrackKind::Text, 0),
            layer(OverlayTrackKind::Image, 0),
            layer(OverlayTrackKind::Mask, 0),
        ];
        assert_eq!(project.resolved_overlay_order(&available), available);
    }

    #[test]
    fn custom_stack_roundtrips_and_ignores_stale_duplicate_entries() {
        let text = layer(OverlayTrackKind::Text, 0);
        let image = layer(OverlayTrackKind::Image, 0);
        let project = ProjectConfiguration {
            overlay_order: vec![image, image, layer(OverlayTrackKind::Mask, 9), text],
            ..Default::default()
        };
        let restored: ProjectConfiguration =
            serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
        assert_eq!(
            restored.resolved_overlay_order(&[text, image]),
            [image, text]
        );
    }

    #[test]
    fn new_layers_appear_above_the_saved_stack() {
        let text = layer(OverlayTrackKind::Text, 0);
        let image = layer(OverlayTrackKind::Image, 0);
        let new_image = layer(OverlayTrackKind::Image, 1);
        let project = ProjectConfiguration {
            overlay_order: vec![image, text],
            ..Default::default()
        };
        assert_eq!(
            project.resolved_overlay_order(&[text, new_image, image]),
            [new_image, image, text]
        );
    }

    #[derive(serde::Deserialize, Debug, PartialEq)]
    #[serde(rename_all = "camelCase")]
    enum ShippedKind {
        Mask,
        Image,
        Text,
    }

    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct ShippedTrack {
        kind: ShippedKind,
        track: u32,
    }

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ShippedProject {
        #[serde(default)]
        overlay_order: Vec<ShippedTrack>,
    }

    #[test]
    fn shape_layers_stay_out_of_the_field_shipped_builds_parse() {
        let text = layer(OverlayTrackKind::Text, 0);
        let shape = layer(OverlayTrackKind::Shape, 0);
        let image = layer(OverlayTrackKind::Image, 0);
        let mut project = ProjectConfiguration::default();
        project.set_overlay_order(vec![shape, text, image]);
        assert_eq!(project.overlay_order, [text, image]);
        assert_eq!(project.overlay_order(), [shape, text, image]);

        let json = serde_json::to_string(&project).unwrap();
        let shipped: ShippedProject = serde_json::from_str(&json).unwrap();
        assert_eq!(
            shipped.overlay_order,
            [
                ShippedTrack {
                    kind: ShippedKind::Text,
                    track: 0
                },
                ShippedTrack {
                    kind: ShippedKind::Image,
                    track: 0
                }
            ]
        );

        let restored: ProjectConfiguration = serde_json::from_str(&json).unwrap();
        assert_eq!(
            restored.resolved_overlay_order(&[text, shape, image]),
            [shape, text, image]
        );
    }

    #[test]
    fn an_order_without_shapes_clears_the_shape_aware_copy() {
        let text = layer(OverlayTrackKind::Text, 0);
        let shape = layer(OverlayTrackKind::Shape, 0);
        let image = layer(OverlayTrackKind::Image, 0);
        let mut project = ProjectConfiguration::default();
        project.set_overlay_order(vec![shape, text]);
        project.set_overlay_order(vec![image, text]);
        assert!(project.overlay_order_with_shapes.is_empty());
        assert_eq!(project.overlay_order(), [image, text]);
        let json = serde_json::to_value(&project).unwrap();
        assert!(json.get("overlayOrderWithShapes").is_none());
        project.set_overlay_order(Vec::new());
        assert!(!project.has_overlay_order());
    }

    #[test]
    fn shape_tracks_default_between_text_and_images() {
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [],
                "zoomSegments": [],
                "textSegments": [{"start": 0.0, "end": 1.0}],
                "maskSegments": [{
                    "start": 0.0, "end": 1.0, "maskType": "sensitive",
                    "center": {"x": 0.5, "y": 0.5}, "size": {"x": 0.2, "y": 0.2}
                }],
                "shapeSegments": [{"start": 0.0, "end": 1.0}, {"start": 0.0, "end": 1.0, "track": 1}]
            }
        }))
        .unwrap();
        assert_eq!(
            project.overlay_tracks(),
            [
                layer(OverlayTrackKind::Text, 0),
                layer(OverlayTrackKind::Shape, 1),
                layer(OverlayTrackKind::Shape, 0),
                layer(OverlayTrackKind::Mask, 0),
            ]
        );
    }

    #[test]
    fn projects_without_shapes_serialize_without_shape_fields() {
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {"segments": [], "zoomSegments": []}
        }))
        .unwrap();
        assert!(project.timeline.as_ref().unwrap().shape_segments.is_empty());
        let json = serde_json::to_value(&project).unwrap();
        assert!(json["timeline"].get("shapeSegments").is_none());
        assert!(json.get("overlayOrderWithShapes").is_none());
    }

    #[test]
    fn preset_application_keeps_the_shape_aware_order() {
        let shape = layer(OverlayTrackKind::Shape, 0);
        let text = layer(OverlayTrackKind::Text, 0);
        let mut current = ProjectConfiguration::default();
        current.set_overlay_order(vec![text, shape]);
        let applied = current.with_preset(ProjectConfiguration::default());
        assert_eq!(applied.overlay_order(), [text, shape]);
    }
}

#[cfg(test)]
mod timeline_repair_tests {
    use super::*;

    fn project(segments: serde_json::Value) -> ProjectConfiguration {
        serde_json::from_value(
            serde_json::json!({ "timeline": { "segments": segments, "zoomSegments": [] } }),
        )
        .unwrap()
    }

    fn ends(project: &ProjectConfiguration) -> Vec<f64> {
        project
            .timeline
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .map(|s| s.end)
            .collect()
    }

    #[test]
    fn only_clips_far_past_their_recording_are_pulled_back() {
        let mut config = project(serde_json::json!([
            { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.02 },
            { "recordingSegment": 0, "timescale": 1.0, "start": 2.0, "end": 1e300 },
            { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 500.0 },
            { "recordingSegment": 7, "timescale": 1.0, "start": 0.0, "end": 1e300 }
        ]));
        clamp_timeline_to_sources(&mut config, &[10.0, 0.0]);
        assert_eq!(ends(&config), vec![10.02, 10.0, 500.0, 1e300]);
    }

    #[test]
    fn hostile_speeds_read_as_normal_speed() {
        let config = project(serde_json::json!([
            { "recordingSegment": 0, "timescale": 0.0, "start": 0.0, "end": 1.0 },
            { "recordingSegment": 0, "timescale": 1e-300, "start": 0.0, "end": 1.0 },
            { "recordingSegment": 0, "timescale": -2.0, "start": 0.0, "end": 1.0 },
            { "recordingSegment": 0, "timescale": 0.25, "start": 0.0, "end": 1.0 }
        ]));
        let speeds: Vec<f64> = config
            .timeline
            .unwrap()
            .segments
            .iter()
            .map(|s| s.timescale)
            .collect();
        assert_eq!(speeds, vec![1.0, 1.0, 1.0, 0.25]);
    }
}
