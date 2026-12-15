//! The config sidebar: the shell, and the Background tab at 1:1.
//!
//! `ConfigSidebar.tsx` is 6500 lines and really twenty small panels in a
//! trenchcoat. This module is its shell -- the live six-tab rail, the scroll
//! body, and the selection routing that swaps a segment's panel in over the top
//! of the tab content -- plus the whole of the first tab
//! (`ConfigSidebar.tsx:2185-2976`). The rest of the sidebar lives next door and
//! comes back through this module's rail and routing:
//!
//! | module | what it draws |
//! |---|---|
//! | [`crate::editor_tabs`] | Camera, Audio, Cursor, Keyboard, Captions |
//! | [`crate::editor_color`] | `ColorCorrectionSection`, once per target |
//! | [`crate::editor_panels`] | the eight segment panels, and the shared fields |
//!
//! Those three reach back in here for the pieces the whole sidebar shares: one
//! [`SliderKey`] table and one drag handler for every slider in the pane, one
//! [`ColorTarget`] enum over both colour-storage shapes, the [`PadKey`] and
//! [`PanelSection`] maps, and the collapsible / dashed-divider primitives.
//!
//! Every control here writes a real `ProjectConfiguration` key path through the
//! **same** path a timeline edit takes -- [`EditorWindow::project_changed`]:
//! history, then `project_config` + `preview_tx` so the picture follows the
//! change, then the 250ms debounced `ProjectConfiguration::write`.
//!
//! Three things needed native code, and all three are the shipping behaviour
//! rather than an approximation of it:
//!
//! - the **colour panel** is what `<input type="color">` opens on macOS
//!   (`color-utils.tsx:50-64`), so this opens the same `NSColorPanel` and
//!   drains its `changeColor:` action off a channel;
//! - the **image picker** is `<input type="file">`, i.e. `NSOpenPanel`;
//! - **"Import desktop background"** is `commands.importCurrentDesktopBackground`,
//!   which is `NSWorkspace`'s `desktopImageURLForScreen:` plus a `sips`
//!   re-encode (`src-tauri/src/recording.rs:181-208, 437-472`).

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use cap_project::{
    AnimatedGradientParameter, BackgroundConfiguration, BackgroundSource, BorderConfiguration,
    Camera, Color, CornerStyle, CursorConfiguration, DisplayNotch, NotchConfiguration, PaddingMode,
    ProjectConfiguration, ShadowConfiguration,
};
use gpui::{
    AnyElement, Bounds, Context, FontWeight, Hsla, InteractiveElement, IntoElement, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, RenderImage, SharedString, StatefulInteractiveElement,
    Styled, StyledImage, Window, canvas, div, img, linear_color_stop, linear_gradient,
    prelude::FluentBuilder, px, svg,
};

use crate::{
    editor_color::{GradeSlider, GradeTarget},
    editor_panels::PanelSlider,
    editor_tabs::{AudioSlider, CameraSlider, CaptionSlider, CursorSlider, KeyboardSlider},
    editor_timeline::TrackKind,
    editor_window::EditorWindow,
    i18n::tr,
    library,
    ui::{self, CollapsibleState, SliderTrack},
};

mod animated_gradient;
mod cursor;
mod input_sounds;

pub(crate) use input_sounds::InputSoundSlider;

// ---------------------------------------------------------------------------
// The catalogue: every constant the background section reads
// ---------------------------------------------------------------------------

/// `WALLPAPER_NAMES` (`ConfigSidebar.tsx:279-338`), in order. The id is also
/// the path under `assets/backgrounds`, minus the `.jpg`.
pub const WALLPAPER_NAMES: [&str; 53] = [
    "macOS/tahoe-dusk-min",
    "macOS/tahoe-dawn-min",
    "macOS/tahoe-day-min",
    "macOS/tahoe-night-min",
    "macOS/tahoe-dark",
    "macOS/tahoe-light",
    "macOS/sequoia-dark",
    "macOS/sequoia-light",
    "macOS/sonoma-clouds",
    "macOS/sonoma-dark",
    "macOS/sonoma-evening",
    "macOS/sonoma-fromabove",
    "macOS/sonoma-horizon",
    "macOS/sonoma-light",
    "macOS/sonoma-river",
    "macOS/ventura-dark",
    "macOS/ventura-semi-dark",
    "macOS/ventura",
    "blue/1",
    "blue/2",
    "blue/3",
    "blue/4",
    "blue/5",
    "blue/6",
    "purple/1",
    "purple/2",
    "purple/3",
    "purple/4",
    "purple/5",
    "purple/6",
    "cities/liverpool",
    "cities/santorini",
    "cities/miami",
    "cities/monaco",
    "cities/london",
    "cities/rome",
    "cities/sf",
    "cities/nyc",
    "dark/1",
    "dark/2",
    "dark/3",
    "dark/4",
    "dark/5",
    "dark/6",
    "orange/1",
    "orange/2",
    "orange/3",
    "orange/4",
    "orange/5",
    "orange/6",
    "orange/7",
    "orange/8",
    "orange/9",
];

/// `BACKGROUND_THEMES` (`:404-411`) -- the wallpaper grid's sub-tabs, in the
/// object's own key order, which is the order they render in.
pub const BACKGROUND_THEMES: [(&str, &str); 6] = [
    ("macOS", "macOS"),
    ("dark", "Dark"),
    ("blue", "Blue"),
    ("cities", "Cities"),
    ("purple", "Purple"),
    ("orange", "Orange"),
];

pub fn background_theme_label(id: &str) -> &'static str {
    match id {
        "dark" => tr::editor::sidebar::wallpaper_theme::dark(),
        "blue" => tr::editor::sidebar::wallpaper_theme::blue(),
        "cities" => tr::editor::sidebar::wallpaper_theme::cities(),
        "purple" => tr::editor::sidebar::wallpaper_theme::purple(),
        "orange" => tr::editor::sidebar::wallpaper_theme::orange(),
        _ => "macOS",
    }
}

/// `BACKGROUND_COLORS` (`:259-277`). The last one is transparent and renders as
/// a checkerboard rather than a swatch.
pub const BACKGROUND_COLORS: [&str; 17] = [
    "#FF0000",
    "#FF4500",
    "#FF8C00",
    "#FFD700",
    "#FFFF00",
    "#ADFF2F",
    "#32CD32",
    "#008000",
    "#00CED1",
    "#4785FF",
    "#0000FF",
    "#4B0082",
    "#800080",
    "#A9A9A9",
    "#FFFFFF",
    "#000000",
    "#00000000",
];

/// `GRADIENT_PRESETS` (`GradientEditor.tsx:18-37`).
pub const GRADIENT_PRESETS: [([u16; 3], [u16; 3]); 18] = [
    ([15, 52, 67], [52, 232, 158]),
    ([34, 193, 195], [253, 187, 45]),
    ([29, 253, 251], [195, 29, 253]),
    ([69, 104, 220], [176, 106, 179]),
    ([106, 130, 251], [252, 92, 125]),
    ([131, 58, 180], [253, 29, 29]),
    ([249, 212, 35], [255, 78, 80]),
    ([255, 94, 0], [255, 42, 104]),
    ([255, 0, 150], [0, 204, 255]),
    ([0, 242, 96], [5, 117, 230]),
    ([238, 205, 163], [239, 98, 159]),
    ([44, 62, 80], [52, 152, 219]),
    ([168, 239, 255], [238, 205, 163]),
    ([74, 0, 224], [143, 0, 255]),
    ([252, 74, 26], [247, 183, 51]),
    ([0, 255, 255], [255, 20, 147]),
    ([255, 127, 0], [255, 255, 0]),
    ([255, 0, 255], [0, 255, 0]),
];

pub const DEFAULT_COLOR: Color = [71, 133, 255];
pub const DEFAULT_GRADIENT_FROM: Color = [14, 165, 233];
pub const DEFAULT_GRADIENT_TO: Color = [79, 70, 229];
pub const DEFAULT_GRADIENT_ANGLE: u16 = 135;
/// `projectConfig.ts:18-19`.
pub const DEFAULT_BACKGROUND_PADDING: f64 = 10.;
pub const DEFAULT_BACKGROUND_ROUNDING: f64 = 7.5;

/// Rounding seeded when a background first appears. Even padding is what new
/// projects start with, so it gets the new-project corner; older projects
/// keep the rounding they always got.
pub fn default_background_rounding(mode: PaddingMode) -> f64 {
    match mode {
        PaddingMode::Even => cap_project::NEW_PROJECT_ROUNDING,
        PaddingMode::Proportional => DEFAULT_BACKGROUND_ROUNDING,
    }
}
/// `GradientEditor.tsx:39-40`.
pub const DEFAULT_NOISE_SCALE: f32 = 3.;
/// `BACKGROUND_IMAGE_EXTENSIONS` (`:250-257`).
pub const BACKGROUND_IMAGE_EXTENSIONS: [&str; 6] = ["jpg", "jpeg", "png", "gif", "webp", "bmp"];
/// `CURRENT_DESKTOP_BACKGROUND_BASENAME` (`:350`, and `recording.rs:91`).
pub const CURRENT_DESKTOP_BACKGROUND_BASENAME: &str = "current-desktop-background";
/// `recording.rs:92-93`.
const DESKTOP_BACKGROUND_MAX_DIMENSION: u32 = 2560;
#[cfg(target_os = "macos")]
const DESKTOP_BACKGROUND_JPEG_QUALITY: u8 = 82;

/// The sidebar's fallback border/shadow objects. The UI's numbers, **not**
/// `BorderConfiguration::default()`'s -- the Rust default is white at 80 %, the
/// sidebar seeds black at 50 % (`ConfigSidebar.tsx:2715-2720`), and the two
/// have always disagreed. Reproduced as the UI has it, because that is what a
/// user who touches these sliders gets today.
const UI_BORDER_FALLBACK: BorderConfiguration = BorderConfiguration {
    enabled: false,
    width: 5.0,
    color: [0, 0, 0],
    opacity: 50.0,
};

/// `{size: 50, opacity: 18, blur: 50}` (`:2905-2909`), against
/// `ShadowConfiguration::default()`'s `{14.4, 68.1, 3.8}`. Same disagreement.
const UI_SHADOW_FALLBACK: ShadowConfiguration = ShadowConfiguration {
    size: 50.,
    opacity: 18.,
    blur: 50.,
};

/// `UNPLACED_NOTCH` (`:342-347`) -- "use the recording's own measurements", so
/// an untouched slider stays `None` rather than writing its displayed value.
const UNPLACED_NOTCH: NotchConfiguration = NotchConfiguration {
    enabled: false,
    x: None,
    width: None,
    height: None,
};

// ---------------------------------------------------------------------------
// Pure model
// ---------------------------------------------------------------------------

/// The six tabs of the rail (`:596-621`). `hotkeys` is commented out at `:620`
/// and its dead `KTabs.Content` still exists at `:1053-1061`; it is not a tab
/// here either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarTab {
    Background,
    Camera,
    Audio,
    Cursor,
    Keyboard,
    Captions,
}

impl SidebarTab {
    pub const ALL: [SidebarTab; 6] = [
        Self::Background,
        Self::Camera,
        Self::Audio,
        Self::Cursor,
        Self::Keyboard,
        Self::Captions,
    ];

    pub fn icon(self) -> &'static str {
        match self {
            Self::Background => "icons/image.svg",
            Self::Camera => "icons/camera.svg",
            Self::Audio => "icons/audio-on.svg",
            Self::Cursor => "icons/cursor.svg",
            Self::Keyboard => "icons/keyboard.svg",
            Self::Captions => "icons/message-bubble.svg",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Background => tr::editor::sidebar::tab::background(),
            Self::Camera => tr::editor::sidebar::tab::camera(),
            Self::Audio => tr::editor::sidebar::tab::audio(),
            Self::Cursor => tr::editor::sidebar::tab::cursor(),
            Self::Keyboard => tr::editor::sidebar::tab::keyboard(),
            Self::Captions => tr::editor::sidebar::tab::captions(),
        }
    }

    /// The tab's own English name, which `CAP_GPUI_AUTO_SIDEBAR` matches
    /// and the tests that pin the rail's order read.
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Background => "Background",
            Self::Camera => "Camera",
            Self::Audio => "Audio",
            Self::Cursor => "Cursor",
            Self::Keyboard => "Keyboard",
            Self::Captions => "Captions",
        }
    }
}

/// `BackgroundSourceTab` (`:218-227`): the five real source types plus
/// `desktop`, which is a wallpaper source whose path is the imported desktop
/// picture, and `none`, which is not a source at all but padding and rounding
/// both at zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceTab {
    Desktop,
    Wallpaper,
    Image,
    Color,
    Gradient,
    AnimatedGradient,
    None,
}

impl SourceTab {
    /// `BACKGROUND_SOURCES_ROW_ONE` / `_TWO` (`:236-246`), now one segmented
    /// row. `None` is not in it: it is the section header's own action.
    pub const PICKER: [SourceTab; 6] = [
        Self::Wallpaper,
        Self::AnimatedGradient,
        Self::Gradient,
        Self::Color,
        Self::Image,
        Self::Desktop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => tr::editor::sidebar::source::desktop(),
            Self::Wallpaper => tr::editor::sidebar::source::wallpaper(),
            Self::Image => tr::editor::sidebar::source::image(),
            Self::Color => tr::editor::sidebar::source::color(),
            Self::Gradient => tr::editor::sidebar::source::gradient(),
            Self::AnimatedGradient => tr::editor::sidebar::source::animated(),
            Self::None => tr::editor::sidebar::source::none(),
        }
    }
}

/// `isCurrentDesktopBackgroundPath` (`:365-373`).
pub fn is_current_desktop_background_path(path: Option<&str>) -> bool {
    let Some(path) = path else { return false };
    let Some(name) = path.rsplit(['/', '\\']).next() else {
        return false;
    };
    name.starts_with(&format!("{CURRENT_DESKTOP_BACKGROUND_BASENAME}."))
        || name.starts_with(&format!("{CURRENT_DESKTOP_BACKGROUND_BASENAME}-"))
}

/// `projectBackgroundSourceTab` (`:1788-1798`): the source's own type, except
/// that a wallpaper pointing at the imported desktop picture reads as
/// `desktop`.
pub fn source_tab_for(source: &BackgroundSource) -> SourceTab {
    match source {
        BackgroundSource::Wallpaper { path } => {
            if is_current_desktop_background_path(path.as_deref()) {
                SourceTab::Desktop
            } else {
                SourceTab::Wallpaper
            }
        }
        BackgroundSource::Image { .. } => SourceTab::Image,
        BackgroundSource::Color { .. } => SourceTab::Color,
        BackgroundSource::Gradient { .. } => SourceTab::Gradient,
        BackgroundSource::AnimatedGradient { .. } => SourceTab::AnimatedGradient,
    }
}

/// `isNoneBackground()` (`:1776-1777`).
pub fn is_none_background(config: &ProjectConfiguration) -> bool {
    config.background.padding == 0. && config.background.rounding == 0.
}

fn hide_background(config: &mut ProjectConfiguration) -> bool {
    config.background.padding = 0.;
    config.background.rounding = 0.;
    if matches!(
        config.background.source,
        BackgroundSource::AnimatedGradient { .. }
    ) {
        config.background.source = BackgroundSource::default();
    }
    true
}

/// The tab the panel opens on: "None" wins over the underlying source, and it
/// is sticky -- nudging padding out of zero must not swap the panel back and
/// move the very slider being dragged (`:1804-1811`).
pub fn initial_source_tab(config: &ProjectConfiguration) -> SourceTab {
    if is_none_background(config) {
        SourceTab::None
    } else {
        source_tab_for(&config.background.source)
    }
}

/// `notchXMax()` (`:1771-1775`): `1 - clamp(width, 0, 1)`.
pub fn notch_x_max(width: f64) -> f64 {
    1. - width.clamp(0., 1.)
}

/// `hexToRgb` (`utils/hex-color.ts:38-51`) -- 3/4/6/8 digits, `#` optional,
/// alpha defaulting to 255.
pub fn hex_to_rgb(hex: &str) -> Option<[u8; 4]> {
    let normalized = normalize_hex(hex)?;
    let raw = &normalized[1..];
    let component = |start: usize| u8::from_str_radix(&raw[start..start + 2], 16).ok();
    Some([
        component(0)?,
        component(2)?,
        component(4)?,
        if raw.len() == 8 { component(6)? } else { 255 },
    ])
}

/// `normalizeHexColor` (`hex-color.ts:1-21`).
pub fn normalize_hex(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if raw.is_empty() || !raw.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match raw.len() {
        3 | 4 => Some(format!(
            "#{}",
            raw.chars()
                .flat_map(|c| [c, c])
                .collect::<String>()
                .to_uppercase()
        )),
        6 | 8 => Some(format!("#{}", raw.to_uppercase())),
        _ => None,
    }
}

/// `getHexColorDigitCount` (`hex-color.ts:23-32`): how many hex digits a
/// half-typed field holds, which is what decides whether the field commits
/// live rather than waiting for Enter or blur.
///
/// This is the `onInput` gate: `EditorWindow::on_hex_event` commits only at 6
/// or 8 digits, which is what stops `#4` from being read as a colour halfway
/// through typing `#4785FF`.
pub fn hex_digit_count(value: &str) -> usize {
    let trimmed = value.trim();
    let raw = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if raw.is_empty() || !raw.chars().all(|c| c.is_ascii_hexdigit()) {
        return 0;
    }
    raw.len()
}

/// `rgbToHex` (`color-utils.tsx:11-16`).
pub fn rgb_to_hex(rgb: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// `getColorPreviewBorderColor`: `color-mix(in srgb, <color> 82%, black)` --
/// a computed darker ring so a light swatch does not vanish against a light
/// page (`color-utils.tsx:7-9`).
pub fn preview_border_color(rgb: Color) -> Hsla {
    let mix = |channel: u16| ((f32::from(channel) * 0.82).round() as u8) as f32 / 255.;
    Hsla::from(gpui::Rgba {
        r: mix(rgb[0]),
        g: mix(rgb[1]),
        b: mix(rgb[2]),
        a: 1.,
    })
}

pub fn color_to_hsla(rgb: Color) -> Hsla {
    Hsla::from(gpui::Rgba {
        r: f32::from(rgb[0].min(255)) / 255.,
        g: f32::from(rgb[1].min(255)) / 255.,
        b: f32::from(rgb[2].min(255)) / 255.,
        a: 1.,
    })
}

/// The wallpaper ids of one theme, in catalogue order -- `filteredWallpapers`
/// is `wallpapers().filter(wp => wp.id.startsWith(currentTab))` (`:1975-1978`).
pub fn wallpapers_for_theme(theme: &str) -> Vec<&'static str> {
    WALLPAPER_NAMES
        .iter()
        .copied()
        .filter(|id| id.starts_with(theme))
        .collect()
}

/// The wallpaper the Wallpaper tab starts on when none is stored, so switching
/// to it never leaves the frame on an empty background.
pub fn default_wallpaper(theme: &str) -> Option<String> {
    wallpapers_for_theme(theme)
        .into_iter()
        .find_map(wallpaper_path)
        .map(|path| path.to_string_lossy().into_owned())
}

/// Where the bundled wallpapers live.
///
/// **They are not embedded, and cannot be**: selecting one writes an *absolute
/// filesystem path* into `background.source.path`, which `cap-rendering` then
/// opens (`layers/background.rs`) -- so the file has to exist on disk for the
/// picture to render at all, in this app and in the shipping one. Embedding the
/// 25 MB of JPEGs would add 25 MB to the binary *and* still need them written
/// back out somewhere. So this resolves the same files
/// `resolveResource("assets/backgrounds/<id>.jpg")` does, preferring an
/// installed Cap.app (whose paths are byte-identical to what the shipping app
/// would write) and falling back to the repository the dev build runs from.
pub fn wallpaper_dir() -> Option<PathBuf> {
    let override_dir = std::env::var_os("CAP_GPUI_WALLPAPERS_DIR").map(PathBuf::from);
    wallpaper_dir_from(
        &crate::store::bundled_resource_dirs(),
        override_dir.as_deref(),
        Path::new(env!("CARGO_MANIFEST_DIR")),
    )
}

fn wallpaper_dir_from(
    resource_dirs: &[PathBuf],
    override_dir: Option<&Path>,
    manifest: &Path,
) -> Option<PathBuf> {
    if let Some(path) = override_dir
        && path.is_dir()
    {
        return Some(path.to_path_buf());
    }

    let mut candidates = resource_dirs
        .iter()
        .map(|directory| directory.join("assets/backgrounds"))
        .collect::<Vec<_>>();
    candidates.push(PathBuf::from(
        "/Applications/Cap.app/Contents/Resources/assets/backgrounds",
    ));
    candidates.push(manifest.join("assets/backgrounds"));
    candidates.into_iter().find(|path| path.is_dir())
}

pub fn wallpaper_path(id: &str) -> Option<PathBuf> {
    if !WALLPAPER_NAMES.contains(&id) {
        return None;
    }
    let path = wallpaper_dir()?.join(format!("{id}.jpg"));
    path.is_file().then_some(path)
}

/// Which catalogue wallpaper a stored path is, if any. The stored value is an
/// absolute path, and `selectedWallpaper` matches it by `path.includes(w.id)`
/// (`:1885`).
pub fn wallpaper_id_for_path(path: &str) -> Option<&'static str> {
    WALLPAPER_NAMES.iter().copied().find(|id| path.contains(id))
}

/// Which gradient preset a pair of stops is, by exact RGB match
/// (`GradientEditor.tsx:260-268`).
pub fn gradient_preset_index(from: Color, to: Color) -> Option<usize> {
    GRADIENT_PRESETS
        .iter()
        .position(|(preset_from, preset_to)| *preset_from == from && *preset_to == to)
}

/// The noise overlay's `baseFrequency`: `0.3 + ((100 - scale) / 100) * 1.2`,
/// to three decimals (`GradientEditor.tsx:84-87`).
pub fn noise_base_frequency(scale: f32) -> f32 {
    ((0.3 + ((100. - scale) / 100.) * 1.2) * 1000.).round() / 1000.
}

/// `noiseOpacity`: `intensity / 100 * 0.25` (`:89-91`).
pub fn noise_opacity(intensity: f32) -> f32 {
    (intensity / 100.) * 0.25
}

/// The preview's grain, as close as this rev gets to an SVG `feTurbulence`.
///
/// The source overlays the gradient with `<feTurbulence type="fractalNoise"
/// numOctaves="4" stitchTiles="stitch">` desaturated by `feColorMatrix`, at
/// `mix-blend-mode: overlay` and the computed opacity
/// (`GradientEditor.tsx:105-128`). gpui has no filter primitives and no blend
/// modes, so this generates the equivalent fractal value noise into an image
/// and paints it at the same opacity over the same box. What differs, exactly:
/// Perlin-style gradient noise becomes value noise (a different grain
/// *character* at the same frequency), and `overlay` becomes source-over (the
/// grain lightens and darkens less selectively). The **rendered** frame's grain
/// is not affected either way -- `cap-rendering` applies `noise_intensity` /
/// `noise_scale` itself (`layers/background.rs:251-299`), so the player shows
/// the real thing.
fn noise_texture(width: u32, height: u32, base_frequency: f32) -> Arc<RenderImage> {
    let rgba = cap_gpui_kernels::texture::noise_texture_bgra(width, height, base_frequency);
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        rgba
    )]))
}

#[derive(Default)]
struct NoiseCache {
    current: Option<(i32, Arc<RenderImage>)>,
    retired: Vec<Arc<RenderImage>>,
}

impl NoiseCache {
    fn image(&mut self, scale: f32) -> Arc<RenderImage> {
        let key = scale.round() as i32;
        if let Some((cached, image)) = &self.current
            && *cached == key
        {
            return image.clone();
        }
        let image = noise_texture(
            GRADIENT_PREVIEW_WIDTH as u32,
            GRADIENT_PREVIEW_HEIGHT as u32,
            noise_base_frequency(scale),
        );
        if let Some((_, previous)) = self.current.replace((key, image.clone())) {
            self.retired.push(previous);
        }
        image
    }

    fn take_retired(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.retired)
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Every slider in the background tab, so one drag handler serves all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BgSlider {
    Blur,
    Padding,
    Rounding,
    MotionBlur,
    BorderWidth,
    BorderOpacity,
    NotchWidth,
    NotchHeight,
    NotchX,
    Shadow,
    ShadowSize,
    ShadowOpacity,
    ShadowBlur,
    GradientAngle,
    GradientNoise,
    GradientGrain,
}

impl BgSlider {
    /// Whether this slider writes a field
    /// [`crate::editor_timeline::TimelineModel::build`] or
    /// [`crate::editor_timeline::TrackLanes::from_project`] reads. The match
    /// is exhaustive so a new slider has to make the choice explicitly.
    pub(crate) fn changes_timeline_model(self) -> bool {
        match self {
            Self::Blur
            | Self::Padding
            | Self::Rounding
            | Self::MotionBlur
            | Self::BorderWidth
            | Self::BorderOpacity
            | Self::NotchWidth
            | Self::NotchHeight
            | Self::NotchX
            | Self::Shadow
            | Self::ShadowSize
            | Self::ShadowOpacity
            | Self::ShadowBlur
            | Self::GradientAngle
            | Self::GradientNoise
            | Self::GradientGrain => false,
        }
    }

    /// `minValue` / `maxValue` / `step`, per call site. `NotchX`'s maximum is
    /// `notchXMax()` and therefore not constant; it is patched in by
    /// [`EditorWindow::slider_limits`].
    fn limits(self) -> (f32, f32, f32) {
        match self {
            Self::Blur => (0., 100., 0.1),
            Self::Padding => (0., 40., 0.1),
            Self::Rounding => (0., 100., 0.1),
            Self::MotionBlur => (0., 1., 0.01),
            Self::BorderWidth => (1., 20., 0.1),
            Self::BorderOpacity => (0., 100., 0.1),
            Self::NotchWidth => (0., 0.4, 0.001),
            Self::NotchHeight => (0., 0.15, 0.001),
            Self::NotchX => (0., 1., 0.001),
            Self::Shadow | Self::ShadowSize | Self::ShadowOpacity | Self::ShadowBlur => {
                (0., 100., 0.1)
            }
            Self::GradientAngle => (0., 360., 1.),
            Self::GradientNoise => (0., 100., 1.),
            Self::GradientGrain => (1., 100., 1.),
        }
    }
}

/// Every slider in the sidebar, so one drag handler, one track table and one
/// undo bracket serve all of them.
///
/// The background tab's own set stays [`BgSlider`] -- it is the one group with
/// real side effects per arm -- and the five later tabs, the two colour grades
/// and the eight segment panels each bring their own enum. The panel arm
/// carries the **segment index** as well as the field, because a multi-select
/// draws one panel per segment and each row needs its own track rect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SliderKey {
    Bg(BgSlider),
    AnimatedGradient(AnimatedGradientParameter),
    AnimatedGradientStop(usize),
    Grade(GradeTarget, GradeSlider),
    Camera(CameraSlider),
    Audio(AudioSlider),
    ClipVolume(usize),
    Cursor(CursorSlider),
    Caption(CaptionSlider),
    Keyboard(KeyboardSlider),
    Panel(PanelSlider, usize),
    VoiceEq(crate::editor_voice_eq::VoiceEqSlider),
    InputSound(InputSoundSlider),
}

/// Which colour the open `NSColorPanel` is editing.
///
/// The first four are the background tab's `RgbInput`s, which store a
/// `[u8; 3]`. The rest are `HexColorInput`s (`text-style.tsx:82-163`), which
/// store a `#RRGGBB` **string** -- the same control with a different storage
/// type, so they share this enum and convert at the edges through
/// [`hex_to_rgb`] / [`rgb_to_hex`], both of which are exact for an opaque
/// colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorTarget {
    BackgroundColor,
    GradientFrom,
    GradientTo,
    AnimatedGradientStop(usize),
    BorderColor,
    /// The click ripple's ring colour, the one `[u8; 3]` target outside the
    /// background tab.
    CursorRipple,
    CaptionColor,
    CaptionBackground,
    CaptionHighlight,
    KeyboardColor,
    KeyboardBackground,
    /// A text segment's colour, per segment index.
    TextColor(usize),
    TextBackground(usize),
    /// The outline colour, only reachable while `stroke_width > 0`.
    TextStroke(usize),
    /// The right-hand stop of the horizontal gradient, only reachable while
    /// `gradient_color` is set.
    TextGradient(usize),
    /// A shape's stroke and fill, per shape index.
    ShapeStroke(usize),
    ShapeFill(usize),
}

impl ColorTarget {
    /// Whether the target stores a hex string rather than an `[u8; 3]`.
    pub fn is_hex_string(self) -> bool {
        !matches!(
            self,
            Self::BackgroundColor
                | Self::GradientFrom
                | Self::GradientTo
                | Self::AnimatedGradientStop(_)
                | Self::BorderColor
                | Self::CursorRipple
        )
    }
}

/// Which of the picker popover's two surfaces the pointer went down on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorPickerDrag {
    Field,
    Hue,
}

/// The sidebar's own state -- everything `ConfigSidebar`'s signals hold that is
/// not in the project config.
pub struct SidebarState {
    pub audio_enhancement_default: bool,
    pub audio_enhancement_error: Option<String>,
    pub(crate) style_target: Option<(usize, StyleGroup)>,
    /// Set while `EditorWindow::with_style_controls` has swapped the scoped
    /// project into place. Controls rendered inside that scope read it through
    /// `style_control_project`, which would otherwise clone the whole project
    /// again for every slider and swatch on the page.
    style_scoped: bool,
    pub(crate) image_import_error: Option<String>,
    pub(crate) image_asset_status: Option<(String, bool)>,
    animated_gradient: animated_gradient::AnimatedGradientState,
    /// `state.selectedTab` (`:563-573`).
    pub tab: SidebarTab,
    /// `backgroundSourceTab` (`:1799-1802`).
    pub source_tab: SourceTab,
    /// `backgroundTab` -- the wallpaper grid's theme (`:1786-1787`).
    pub wallpaper_theme: usize,
    /// The scroll body's offset, so a tab switch can put it back to the top
    /// (`:647-649`).
    pub scroll: gpui::ScrollHandle,
    pub(crate) selection_virtual:
        std::rc::Rc<std::cell::RefCell<crate::editor_panels::SelectionVirtualState>>,
    pub(crate) fields_scroll_top: std::cell::Cell<Option<f32>>,
    /// Where the Captions tab's Style block was last drawn, so a selected
    /// caption's Caption Style button lands on it instead of the model picker
    /// above.
    pub caption_style_top: std::rc::Rc<std::cell::Cell<Option<Pixels>>>,

    /// `KCollapsible open={...}` for Border and MacBook notch (both driven by
    /// their own toggle) and `ShadowSettings`' own `isOpen` signal.
    pub border_open: CollapsibleState,
    pub notch_open: CollapsibleState,
    pub shadow_open: CollapsibleState,

    /// The live slider drag and its undo bracket.
    pub slider_drag: ui::SliderDrag<SliderKey>,
    /// Each slider's track rect, written by its own prepaint canvas. Behind a
    /// `RefCell` because `render` only has `&self` and a slider that has never
    /// been drawn has to be able to claim its cell there.
    tracks: std::cell::RefCell<HashMap<SliderKey, SliderTrack>>,

    /// The `PositionPad`s' rects, same story, keyed by the pad's own id.
    pads: std::cell::RefCell<HashMap<PadKey, SliderTrack>>,
    /// The live pad drag, and whether it is holding a `history.pause()`.
    pub pad_drag: Option<PadKey>,
    pub voice_eq: crate::editor_voice_eq::VoiceEqView,

    /// `ColorCorrectionSection`'s `adjustOpen` signal -- one per instance, so
    /// the Background tab's and the Camera tab's open independently.
    grade_adjust: [CollapsibleState; 2],
    /// The camera tab's own `ShadowSettings` reveal, and the cursor tab's
    /// `KCollapsible open={!project.cursor.raw}` physics panel.
    pub camera_shadow_open: CollapsibleState,
    pub cursor_physics_open: CollapsibleState,
    /// The click-ripple settings, revealed by their own toggle.
    pub cursor_ripple_open: CollapsibleState,
    /// The style picker's rasterised cursor art, keyed by shape and the device
    /// pixel box it was drawn for. A `BTreeMap` because `CursorShape` is `Ord`
    /// but not `Hash`.
    cursor_previews:
        std::cell::RefCell<BTreeMap<(cap_cursor_info::CursorShape, u32, u32), Arc<RenderImage>>>,
    /// The device scale those were rasterised at, sampled once a frame from
    /// `render` -- the only place in the sidebar's chain with a `&Window`.
    cursor_scale: f32,
    /// The 3D panel's two disclosures and the zoom panel's helper.
    pub panel_sections: std::cell::RefCell<HashMap<PanelSection, std::rc::Rc<CollapsibleState>>>,

    /// The gradient preview's grain, cached by the grain-scale step it was
    /// generated for -- regenerating 42k pixels of noise on every frame of a
    /// slider drag would be the one expensive thing in this panel.
    noise: std::cell::RefCell<NoiseCache>,

    /// The open `KSelect`'s menu, if any -- one slot for every select in the
    /// sidebar, the settings window's `Menu.popup()` stand-in.
    pub menu: Option<crate::editor_tabs::OpenMenu>,
    /// `selectedModel` / `selectedLanguage` on the captions tab: local UI
    /// state in the source too, not project config.
    pub caption_model: Option<&'static str>,
    pub caption_language: &'static str,
    /// The text panel's Style chip row: 0 is "All", `n` is
    /// `TEXT_PRESET_GROUPS[n - 1]`. Local UI state, like the source's own
    /// signal, so it survives selecting another text segment.
    pub text_style_group: usize,
    /// Which edge the text panel's Animation tiles and Duration row point at:
    /// `false` is In, `true` is Out.
    pub text_anim_edge: bool,
    /// `editingEnd` on the 3D panel -- which of the two poses the camera
    /// sliders point at (`ConfigSidebar.tsx:4908`).
    pub editing_end_pose: bool,
    /// Which half of the 3D panel's Look grid is showing. Session state, like
    /// the source's own `lookTab` signal: it survives selecting another shot.
    pub camera3d_angles: bool,

    /// The open colour picker's target, if any -- drives the swatch's blue
    /// ring while its popover is up.
    pub color_target: Option<ColorTarget>,
    /// The picker popover itself: anchor and the HSV triple being edited.
    pub color_picker: Option<crate::ui::ColorPickerSnapshot>,
    /// The live picker drag, if the pointer went down on the field or the
    /// hue rail -- drives the window-wide drag layer.
    pub color_drag: Option<ColorPickerDrag>,
    /// Whether the open picker is holding a `history.pause()`. It lives here
    /// rather than with the popover because a *second* swatch clicked while
    /// one is up replaces the popover -- and the first bracket must resume or
    /// the history would stay paused forever and swallow every later edit.
    color_paused: bool,

    /// Decoded wallpaper thumbnails, keyed by catalogue id, and the task
    /// filling them in. Same shape as Recents: the grid paints its placeholders
    /// first and each tile replaces its own as it decodes.
    wallpapers: HashMap<&'static str, Arc<RenderImage>>,
    wallpaper_task: Option<gpui::Task<()>>,
    /// The Presets menu's looks draw from the same thumbnails.
    look_wallpaper_task: Option<gpui::Task<()>>,
    /// The `h-48` preview for the image and desktop panes, keyed by path so a
    /// stale decode cannot land on a newer selection.
    preview: Option<(PathBuf, Arc<RenderImage>)>,
    preview_task: Option<gpui::Task<()>>,
    /// `currentDesktopBackgroundPath` (`:1783-1784`) and
    /// `importingDesktopBackground` (`:2030-2031`).
    pub desktop_background: Option<PathBuf>,
    pub importing_desktop: bool,
    /// Guards the file-picker task: `runModal` spins its own run loop and a
    /// second panel would stack on the first.
    pub(crate) picking_image: bool,
    picker_task: Option<gpui::Task<()>>,
}

impl SidebarState {
    pub fn new(config: &ProjectConfiguration) -> Self {
        Self {
            audio_enhancement_default: crate::store::studio_sound_by_default(),
            audio_enhancement_error: None,
            style_target: None,
            style_scoped: false,
            image_import_error: None,
            image_asset_status: None,
            animated_gradient: animated_gradient::AnimatedGradientState::new(),
            tab: SidebarTab::Background,
            source_tab: initial_source_tab(config),
            wallpaper_theme: 0,
            caption_style_top: Default::default(),
            scroll: gpui::ScrollHandle::new(),
            selection_virtual: std::rc::Rc::new(std::cell::RefCell::new(
                crate::editor_panels::SelectionVirtualState::default(),
            )),
            fields_scroll_top: std::cell::Cell::new(None),
            border_open: CollapsibleState::new(
                config.background.border.as_ref().is_some_and(|b| b.enabled),
            ),
            notch_open: CollapsibleState::new(
                config.background.notch.as_ref().is_some_and(|n| n.enabled),
            ),
            shadow_open: CollapsibleState::new(false),
            slider_drag: ui::SliderDrag::new(),
            tracks: std::cell::RefCell::new(HashMap::new()),
            pads: std::cell::RefCell::new(HashMap::new()),
            pad_drag: None,
            voice_eq: crate::editor_voice_eq::VoiceEqView::default(),
            grade_adjust: [CollapsibleState::new(false), CollapsibleState::new(false)],
            camera_shadow_open: CollapsibleState::new(false),
            cursor_physics_open: CollapsibleState::new(!config.cursor.raw),
            cursor_ripple_open: CollapsibleState::new(config.cursor.ripple.enabled),
            cursor_previews: std::cell::RefCell::new(BTreeMap::new()),
            cursor_scale: 2.,
            panel_sections: std::cell::RefCell::new(HashMap::new()),
            noise: std::cell::RefCell::default(),
            menu: None,
            caption_model: None,
            caption_language: "auto",
            text_style_group: 0,
            text_anim_edge: false,
            editing_end_pose: false,
            camera3d_angles: false,
            color_target: None,
            color_picker: None,
            color_drag: None,
            color_paused: false,
            wallpapers: HashMap::new(),
            wallpaper_task: None,
            look_wallpaper_task: None,
            preview: None,
            preview_task: None,
            desktop_background: None,
            importing_desktop: false,
            picking_image: false,
            picker_task: None,
        }
    }

    pub(crate) fn track(&self, slider: SliderKey) -> SliderTrack {
        self.tracks.borrow_mut().entry(slider).or_default().clone()
    }

    /// The grain texture for a grain-scale value, generated once per step.
    fn noise_image(&self, scale: f32) -> Arc<RenderImage> {
        self.noise.borrow_mut().image(scale)
    }

    /// Evicts the grain textures earlier steps of a slider drag left in the
    /// window's atlas. The panel is built without a `&mut Window`, so they
    /// are queued there and released from `render` on the next frame.
    pub(crate) fn release_retired_images(&self, window: &mut Window) {
        for image in self.noise.borrow_mut().take_retired() {
            let _ = window.drop_image(image);
        }
    }

    /// The stored track rect, without creating one -- the pointer maths reads
    /// this and a slider that has never been laid out simply does not move.
    fn track_bounds(&self, slider: SliderKey) -> Option<Bounds<Pixels>> {
        self.tracks
            .borrow()
            .get(&slider)
            .and_then(|cell| cell.get())
    }

    pub(crate) fn pad(&self, key: PadKey) -> SliderTrack {
        self.pads.borrow_mut().entry(key).or_default().clone()
    }

    pub(crate) fn pad_bounds_for(&self, key: PadKey) -> Option<Bounds<Pixels>> {
        self.pads.borrow().get(&key).and_then(|cell| cell.get())
    }

    pub(crate) fn grade_open(&self, target: GradeTarget) -> &CollapsibleState {
        &self.grade_adjust[usize::from(target == GradeTarget::Camera)]
    }

    pub(crate) fn set_grade_open(&self, target: GradeTarget, open: bool) {
        self.grade_adjust[usize::from(target == GradeTarget::Camera)].set_open(open);
    }

    /// A panel section's reveal state, created closed on first sight. Panel
    /// state is per-panel and transient -- `createSignal(false)` inside the
    /// component -- so it lives in a map rather than in named fields.
    pub(crate) fn section(&self, key: PanelSection) -> std::rc::Rc<CollapsibleState> {
        self.panel_sections
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| std::rc::Rc::new(CollapsibleState::new(false)))
            .clone()
    }
}

/// Every `PositionPad` the sidebar can draw. The scene panel has two per
/// segment and the multi-zoom panel one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PadKey {
    SceneScreen(usize),
    SceneCamera(usize),
    ZoomManual(usize),
    ZoomMulti,
    /// The 3D panel's orbit pad: x is `tiltY`, y is `tiltX`.
    Camera3DOrbit(usize),
}

/// The collapsible sections a segment panel owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelSection {
    /// The Depth blur group's per-mode sliders.
    Camera3DBlurTune,
    /// "Timing & advanced".
    Camera3DAdvanced,
    ZoomHelper,
}

// ---------------------------------------------------------------------------
// Wiring
// ---------------------------------------------------------------------------

impl EditorWindow {
    /// `sidebarSelection()` (`:577-580`): the timeline selection, **excluding
    /// clip** -- selecting a clip is a timeline-only affordance (highlight,
    /// Delete, multi-select) and must not swap the sidebar away from its tab.
    pub fn sidebar_selection(&self) -> Option<&crate::editor_edits::Selection> {
        self.selection
            .as_ref()
            .filter(|selection| selection.track != TrackKind::Clip)
    }

    /// The tab rail's click: clear any selection, then switch tab and put the
    /// scroll body back to the top (`:632-650`).
    pub(crate) fn select_sidebar_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = SidebarTab::ALL.get(index).copied() else {
            return;
        };
        if self.sidebar_selection().is_some() {
            self.set_selection(None, cx);
        }
        // A tab switch also dismisses whatever the previous tab had open: the
        // `KSelect` menu, the Add Keystrokes panel, and a field's history bracket.
        self.sidebar.menu = None;
        self.close_key_prompt(window, cx);
        self.end_field_edit(cx);
        if self.sidebar.tab != tab {
            self.start_panel_fade(
                crate::editor_side_panel::SWITCHER_HEIGHT
                    + crate::editor_window::SIDEBAR_TAB_BAR_HEIGHT,
                cx,
            );
        }
        self.sidebar.tab = tab;
        self.sidebar.scroll.set_offset(gpui::point(px(0.), px(0.)));
        // A Caption Style jump still settling stops here: its loop keeps the
        // old cell, which no longer hears where the Style block lands, so it
        // cannot scroll the tab just opened.
        self.sidebar.caption_style_top.set(None);
        self.sidebar.caption_style_top = Default::default();
        cx.notify();
        window.refresh();
    }

    /// A selected caption's Caption Style button: open the Captions tab
    /// scrolled to its Style block.
    pub(crate) fn open_caption_style(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = SidebarTab::ALL
            .iter()
            .position(|tab| *tab == SidebarTab::Captions)
        else {
            return;
        };
        self.select_sidebar_tab(index, window, cx);
        self.sidebar.caption_style_top.set(None);
        settle_caption_style_scroll(
            self.sidebar.caption_style_top.clone(),
            self.sidebar.scroll.clone(),
            None,
            0,
            CAPTION_STYLE_SETTLE_FRAMES,
            window,
        );
    }

    /// Re-sync the source tab after a write that did not come from the tab row
    /// itself -- an undo, or the padding slider's white-canvas side effect.
    /// `createEffect(on(projectBackgroundSourceTab, ...))` with its
    /// "only when the user isn't sitting on None" guard (`:1807-1811`).
    pub(crate) fn sync_background_source_tab(&mut self) {
        if self.sidebar.source_tab != SourceTab::None {
            self.sidebar.source_tab = source_tab_for(&self.project.background.source);
        }
    }

    /// One background write, through the shared fan-out. `change` returns
    /// whether anything actually moved, so a no-op slider tick records no
    /// history entry and schedules no save.
    fn edit_background(
        &mut self,
        reason: &'static str,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_background_inner(true, reason, change, window, cx);
    }

    /// [`Self::edit_background`] for edits that cannot change the timeline
    /// model or its lanes -- the background tab's sliders and the
    /// animated-gradient add/remove/stop/reset edits, whose fields
    /// [`crate::editor_timeline::TimelineModel::build`] and
    /// [`crate::editor_timeline::TrackLanes::from_project`] do not read.
    fn edit_background_without_timeline(
        &mut self,
        reason: &'static str,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_background_inner(false, reason, change, window, cx);
    }

    fn edit_background_inner(
        &mut self,
        rebuild_timeline: bool,
        reason: &'static str,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.project_ready() {
            return;
        }
        // An edit that is not the open colour panel's closes its bracket
        // first: the panel is a system window and stays up while the user
        // does other things, and an unrelated change must not be swallowed
        // into the colour's undo entry.
        if reason != "color" {
            self.end_color_history();
        }
        let previous_animated_gradient = self.animated_gradient_config().cloned();
        if !self.apply_control_change(change) {
            return;
        }
        if rebuild_timeline {
            self.project_changed(window, cx);
        } else {
            self.project_changed_without_timeline(window, cx);
        }
        self.remember_animated_gradient_selection(previous_animated_gradient, window, cx);
        self.note_sidebar_edit(reason);
    }

    /// One project write, through the shared fan-out, for every control
    /// outside the background tab. `change` returns whether anything actually
    /// moved, so a no-op slider tick records no history entry and schedules no
    /// save -- the same contract [`Self::edit_background`] has.
    pub(crate) fn edit_project(
        &mut self,
        reason: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
    ) {
        self.edit_project_with_rebuild(true, reason, window, cx, change);
    }

    /// [`Self::edit_project`] for edits that cannot change the timeline model.
    pub(crate) fn edit_project_without_timeline(
        &mut self,
        reason: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
    ) {
        self.edit_project_with_rebuild(false, reason, window, cx, change);
    }

    /// The shared project write. `rebuild_timeline` is true for edits that
    /// touch a field [`crate::editor_timeline::TimelineModel::build`] or
    /// [`crate::editor_timeline::TrackLanes::from_project`] reads.
    pub(crate) fn edit_project_with_rebuild(
        &mut self,
        rebuild_timeline: bool,
        reason: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
    ) {
        if !self.project_ready() {
            return;
        }
        // An edit lands on the real project, never on a look being previewed.
        self.end_look_preview(cx);
        self.end_color_history();
        if !self.apply_control_change(change) {
            return;
        }
        if rebuild_timeline {
            self.project_changed(window, cx);
        } else {
            self.project_changed_without_timeline(window, cx);
        }
        self.note_project_edit(reason);
    }

    /// The same line `note_sidebar_edit` writes for the background tab, for
    /// the rest of the sidebar: one `info` record per committed edit so a
    /// scripted click's predicted value is checkable against what the running
    /// app resolved rather than against a screenshot.
    pub(crate) fn note_project_edit(&self, reason: &'static str) {
        let project = &self.project;
        tracing::info!(
            reason,
            camera = format!(
                "hide={} mirror={} shape={:?} size={:.4} rounding={:.4} shadow={:.4}",
                project.camera.hide,
                project.camera.mirror,
                project.camera.shape,
                project.camera.size,
                project.camera.rounding,
                project.camera.shadow
            ),
            audio = format!(
                "mute={} mic={:.4} system={:.4}",
                project.audio.mute, project.audio.mic_volume_db, project.audio.system_volume_db
            ),
            cursor = format!(
                "hide={} size={} style={:?} raw={}",
                project.cursor.hide,
                project.cursor.size,
                project.cursor.animation_style,
                project.cursor.raw
            ),
            grade_screen = format!("{:?}", project.color_correction.screen),
            grade_camera = format!("{:?}", project.color_correction.camera),
            selection = ?self.selection.as_ref().map(|s| (s.track, s.indices.clone())),
            undo = self.history.can_undo(),
            "sidebar edit"
        );
    }

    /// One line per committed sidebar edit, at `info`, for the same reason
    /// `note_edit` exists on the timeline side: a scripted drag's predicted
    /// value is only checkable if the number comes out of the running app.
    fn note_sidebar_edit(&self, reason: &'static str) {
        let background = &self.project.background;
        tracing::info!(
            reason,
            source = ?background.source,
            blur = format!("{:.4}", background.blur),
            padding = format!("{:.4}", background.padding),
            rounding = format!("{:.4}", background.rounding),
            shadow = format!("{:.4}", background.shadow),
            motion_blur = format!("{:.4}", self.project.screen_motion_blur),
            border = ?background.border,
            notch = ?background.notch,
            undo = self.history.can_undo(),
            "sidebar edit"
        );
    }

    /// `editorInstance.notchBase` (`lib.rs:3121-3125`): the recording's own
    /// measurements, or a 14" MacBook Pro's.
    fn notch_base(&self) -> DisplayNotch {
        self.instance
            .as_ref()
            .and_then(|instance| instance.render_constants.meta.display_notch())
            .unwrap_or(cap_project::DEFAULT_MACBOOK_NOTCH)
    }

    fn notch_value(&self, slider: BgSlider) -> f64 {
        let project = self.style_control_project();
        let base = self.notch_base();
        let notch = project.background.notch.as_ref();
        match slider {
            BgSlider::NotchWidth => notch.and_then(|n| n.width).unwrap_or(base.width),
            BgSlider::NotchHeight => notch.and_then(|n| n.height).unwrap_or(base.height),
            BgSlider::NotchX => {
                let width = notch.and_then(|n| n.width).unwrap_or(base.width);
                notch
                    .and_then(|n| n.x)
                    .unwrap_or(base.x)
                    .min(notch_x_max(width))
            }
            _ => 0.,
        }
    }

    /// The range for any slider in the sidebar. Every arm is its own call
    /// site's `minValue` / `maxValue` / `step`.
    pub(crate) fn slider_limits(&self, slider: SliderKey) -> (f32, f32, f32) {
        match slider {
            SliderKey::Bg(slider) => self.bg_slider_limits(slider),
            SliderKey::AnimatedGradient(parameter) => {
                let control = parameter.control();
                (control.min, control.max, control.step)
            }
            SliderKey::AnimatedGradientStop(_) => (0., 100., 1.),
            SliderKey::Grade(_, slider) => slider.limits(),
            SliderKey::Camera(slider) => slider.limits(),
            SliderKey::Audio(slider) => slider.limits(),
            SliderKey::ClipVolume(_) => (0., 200., 1.),
            SliderKey::Cursor(slider) => slider.limits(),
            SliderKey::Caption(slider) => slider.limits(),
            SliderKey::Keyboard(slider) => slider.limits(),
            SliderKey::Panel(slider, index) => self.panel_slider_limits(slider, index),
            SliderKey::VoiceEq(slider) => slider.limits(),
            SliderKey::InputSound(slider) => slider.limits(),
        }
    }

    pub(crate) fn slider_value(&self, slider: SliderKey) -> f32 {
        let project = self.style_control_project();
        match slider {
            SliderKey::Bg(slider) => self.bg_slider_value(slider),
            SliderKey::AnimatedGradient(parameter) => self
                .animated_gradient_config()
                .map_or(0., |config| parameter.get(config)),
            SliderKey::AnimatedGradientStop(index) => self
                .animated_gradient_config()
                .and_then(|config| config.color_stops.get(index))
                .map_or(0., |stop| stop.position),
            // Every grade slider is `Math.round(value * 100)` in the UI and
            // `v / 100` back into the config (`ColorCorrectionSection.tsx:181`).
            SliderKey::Grade(target, slider) => (slider.read(self.grade(target)) * 100.).round(),
            SliderKey::Camera(slider) => slider.read(&project),
            SliderKey::Audio(slider) => slider.read(&project),
            SliderKey::ClipVolume(index) => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.segments.get(index))
                .map_or(100., |segment| (segment.volume() * 100.) as f32),
            SliderKey::Cursor(slider) => slider.read(&project),
            SliderKey::Caption(slider) => slider.read(&project),
            SliderKey::Keyboard(slider) => slider.read(&project),
            SliderKey::Panel(slider, index) => self.panel_slider_value(slider, index),
            SliderKey::VoiceEq(slider) => self.voice_eq_slider_value(slider),
            SliderKey::InputSound(slider) => slider.read(&self.project),
        }
    }

    /// The one place a slider's value reaches the project.
    fn apply_slider(
        &mut self,
        slider: SliderKey,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match slider {
            SliderKey::Bg(slider) => self.apply_bg_slider(slider, value, window, cx),
            SliderKey::AnimatedGradient(parameter) => {
                self.apply_animated_gradient_parameter(parameter, value, window, cx)
            }
            SliderKey::AnimatedGradientStop(index) => {
                self.apply_animated_gradient_stop_position(index, value, window, cx)
            }
            SliderKey::Grade(target, slider) => {
                self.set_grade_value(target, slider, value / 100., window, cx)
            }
            SliderKey::Camera(slider) => self.apply_camera_slider(slider, value, window, cx),
            SliderKey::Audio(slider) => self.apply_audio_slider(slider, value, window, cx),
            SliderKey::ClipVolume(index) => {
                self.set_clip_volume(index, f64::from(value) / 100., window, cx)
            }
            SliderKey::Cursor(slider) => self.apply_cursor_slider(slider, value, window, cx),
            SliderKey::Caption(slider) => self.apply_caption_slider(slider, value, window, cx),
            SliderKey::Keyboard(slider) => self.apply_keyboard_slider(slider, value, window, cx),
            SliderKey::Panel(slider, index) => {
                self.apply_panel_slider(slider, index, value, window, cx)
            }
            SliderKey::VoiceEq(slider) => self.apply_voice_eq_slider(slider, value, window, cx),
            SliderKey::InputSound(slider) => {
                self.apply_input_sound_slider(slider, value, window, cx)
            }
        }
    }

    fn bg_slider_limits(&self, slider: BgSlider) -> (f32, f32, f32) {
        let (min, max, step) = slider.limits();
        if slider == BgSlider::NotchX {
            let width = self
                .project
                .background
                .notch
                .as_ref()
                .and_then(|n| n.width)
                .unwrap_or(self.notch_base().width);
            return (min, notch_x_max(width) as f32, step);
        }
        (min, max, step)
    }

    fn bg_slider_value(&self, slider: BgSlider) -> f32 {
        let project = self.style_control_project();
        let background = &project.background;
        match slider {
            BgSlider::Blur => background.blur as f32,
            BgSlider::Padding => background.padding as f32,
            BgSlider::Rounding => background.rounding as f32,
            BgSlider::MotionBlur => project.screen_motion_blur,
            BgSlider::BorderWidth => background
                .border
                .as_ref()
                .map_or(UI_BORDER_FALLBACK.width, |b| b.width),
            BgSlider::BorderOpacity => background
                .border
                .as_ref()
                .map_or(UI_BORDER_FALLBACK.opacity, |b| b.opacity),
            BgSlider::NotchWidth | BgSlider::NotchHeight | BgSlider::NotchX => {
                self.notch_value(slider) as f32
            }
            BgSlider::Shadow => background.shadow,
            BgSlider::ShadowSize => background
                .advanced_shadow
                .as_ref()
                .map_or(UI_SHADOW_FALLBACK.size, |s| s.size),
            BgSlider::ShadowOpacity => background
                .advanced_shadow
                .as_ref()
                .map_or(UI_SHADOW_FALLBACK.opacity, |s| s.opacity),
            BgSlider::ShadowBlur => background
                .advanced_shadow
                .as_ref()
                .map_or(UI_SHADOW_FALLBACK.blur, |s| s.blur),
            BgSlider::GradientAngle => match &background.source {
                BackgroundSource::Gradient { angle, .. } => f32::from(*angle),
                _ => 90.,
            },
            BgSlider::GradientNoise => match &background.source {
                BackgroundSource::Gradient {
                    noise_intensity, ..
                } => noise_intensity.unwrap_or(0.),
                _ => 0.,
            },
            BgSlider::GradientGrain => match &background.source {
                BackgroundSource::Gradient { noise_scale, .. } => {
                    noise_scale.unwrap_or(DEFAULT_NOISE_SCALE)
                }
                _ => DEFAULT_NOISE_SCALE,
            },
        }
    }

    /// The background tab's own arms -- each one the call site's `onChange`
    /// verbatim, side effects included.
    fn apply_bg_slider(
        &mut self,
        slider: BgSlider,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let base = self.notch_base();
        self.edit_background_inner(
            slider.changes_timeline_model(),
            "slider",
            |project| {
                let background = &mut project.background;
                match slider {
                    BgSlider::Blur => background.blur = f64::from(value),
                    // `setBackgroundDimension` (`:1900-1915`): revealing
                    // padding or rounding out of "None" shows a clean white
                    // canvas rather than resurrecting the hidden source.
                    BgSlider::Padding | BgSlider::Rounding => {
                        let was_none = background.padding == 0. && background.rounding == 0.;
                        if value > 0. && was_none {
                            background.source = BackgroundSource::Color {
                                value: [255, 255, 255],
                                alpha: 255,
                            };
                        }
                        if slider == BgSlider::Padding {
                            background.padding = f64::from(value);
                        } else {
                            background.rounding = f64::from(value);
                        }
                    }
                    // `:2695-2701` -- one batch, both keys.
                    BgSlider::MotionBlur => {
                        project.cursor.motion_blur = value;
                        project.screen_motion_blur = value;
                    }
                    BgSlider::BorderWidth => {
                        let mut border = background.border.clone().unwrap_or(UI_BORDER_FALLBACK);
                        border.width = value;
                        background.border = Some(border);
                    }
                    BgSlider::BorderOpacity => {
                        let mut border = background.border.clone().unwrap_or(UI_BORDER_FALLBACK);
                        border.opacity = value;
                        background.border = Some(border);
                    }
                    BgSlider::NotchWidth | BgSlider::NotchHeight | BgSlider::NotchX => {
                        let previous = background.notch.unwrap_or(UNPLACED_NOTCH);
                        let mut next = previous;
                        next.enabled = true;
                        match slider {
                            BgSlider::NotchX => {
                                let width = previous.width.unwrap_or(base.width);
                                next.x = Some(f64::from(value).min(notch_x_max(width)));
                            }
                            BgSlider::NotchHeight => next.height = Some(f64::from(value)),
                            _ => {
                                next.width = Some(f64::from(value));
                                // Resize about the centre rather than dragging
                                // the left edge along with the width
                                // (`:2873-2882`).
                                let centre = previous.x.unwrap_or(base.x)
                                    + previous.width.unwrap_or(base.width) / 2.;
                                let value = f64::from(value);
                                next.x = Some((centre - value / 2.).max(0.).min(1. - value));
                            }
                        }
                        background.notch = Some(next);
                    }
                    // `:2900-2911` -- raising the shadow above zero seeds the
                    // advanced settings if they do not exist yet.
                    BgSlider::Shadow => {
                        background.shadow = value;
                        if value > 0. && background.advanced_shadow.is_none() {
                            background.advanced_shadow = Some(UI_SHADOW_FALLBACK);
                        }
                    }
                    BgSlider::ShadowSize | BgSlider::ShadowOpacity | BgSlider::ShadowBlur => {
                        let mut shadow = background
                            .advanced_shadow
                            .clone()
                            .unwrap_or(UI_SHADOW_FALLBACK);
                        match slider {
                            BgSlider::ShadowSize => shadow.size = value,
                            BgSlider::ShadowOpacity => shadow.opacity = value,
                            _ => shadow.blur = value,
                        }
                        background.advanced_shadow = Some(shadow);
                    }
                    BgSlider::GradientAngle | BgSlider::GradientNoise | BgSlider::GradientGrain => {
                        let BackgroundSource::Gradient {
                            angle,
                            noise_intensity,
                            noise_scale,
                            ..
                        } = &mut background.source
                        else {
                            return false;
                        };
                        match slider {
                            BgSlider::GradientAngle => *angle = value.round() as u16,
                            BgSlider::GradientNoise => *noise_intensity = Some(value),
                            _ => *noise_scale = Some(value),
                        }
                    }
                }
                true
            },
            window,
            cx,
        );
    }

    /// A press on a slider: take the history pause, then apply the value the
    /// press itself landed on -- Kobalte's track jumps the thumb to the
    /// pointer on mousedown.
    fn slider_mouse_down(
        &mut self,
        slider: SliderKey,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let history = &mut self.history;
        self.sidebar.slider_drag.begin(slider, || history.pause());
        self.slider_mouse_move(event.position, window, cx);
    }

    fn slider_mouse_move(
        &mut self,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slider) = self.sidebar.slider_drag.active() else {
            return;
        };
        let Some(bounds) = self.sidebar.track_bounds(slider) else {
            return;
        };
        let (min, max, step) = self.slider_limits(slider);
        let Some(fraction) = ui::fraction_from_x(position.x, bounds) else {
            return;
        };
        let value = ui::snap_to_step(ui::value_from_fraction(fraction, min, max), min, max, step);
        if !matches!(slider, SliderKey::Panel(PanelSlider::ZoomSpeed(_), _))
            && (value - self.slider_value(slider)).abs() < f32::EPSILON
        {
            return;
        }
        self.apply_slider(slider, value, window, cx);
    }

    pub(crate) fn bench_slider_press(&mut self, slider: SliderKey) {
        let history = &mut self.history;
        self.sidebar.slider_drag.begin(slider, || history.pause());
    }

    pub(crate) fn bench_slider_move(
        &mut self,
        slider: SliderKey,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_slider(slider, value, window, cx);
    }

    /// The release closes the undo bracket: everything the drag wrote becomes
    /// one entry.
    pub(crate) fn sidebar_mouse_up(&mut self, cx: &mut Context<Self>) {
        if !self.sidebar.slider_drag.is_active() {
            return;
        }
        let config = self.project.clone();
        let history = &mut self.history;
        self.sidebar.slider_drag.end(|| history.resume(&config));
        self.note_sidebar_edit("slider-end");
        cx.notify();
    }

    /// Whether the window has to paint the slider drag layer this frame.
    pub(crate) fn sidebar_dragging(&self) -> bool {
        self.sidebar.slider_drag.is_active()
    }

    pub(crate) fn sidebar_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.slider_mouse_move(event.position, window, cx);
    }
}

// ---------------------------------------------------------------------------
// Colour panel
// ---------------------------------------------------------------------------

impl EditorWindow {
    /// Open the in-app colour picker popover on `target`, anchored at the
    /// clicked swatch.
    ///
    /// The Solid app's `<input type="color">` opens the OS panel; this build
    /// replaces that seam with [`crate::ui::ColorPicker`] so every platform
    /// gets the same picker, parked at the swatch rather than wherever the OS
    /// left its panel. The undo contract is unchanged: the first change takes
    /// `history.pause()` and dismissing the popover resumes it, so a whole
    /// picking session is **one** undo entry, exactly as a slider drag is.
    pub(crate) fn open_color_panel_for(
        &mut self,
        target: ColorTarget,
        anchor: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A second click on the swatch whose popover is already up closes it.
        if self.sidebar.color_target == Some(target) && self.sidebar.color_picker.is_some() {
            self.close_color_picker(cx);
            return;
        }
        // A second swatch clicked while a popover is up replaces it; close
        // the previous bracket first or its pause is never matched.
        self.end_color_history();

        let initial = self.color_for(target).unwrap_or([0, 0, 0]);
        let rgb = [
            initial[0].min(255) as u8,
            initial[1].min(255) as u8,
            initial[2].min(255) as u8,
        ];
        self.sidebar.color_target = Some(target);
        self.sidebar.color_picker = Some(crate::ui::ColorPickerSnapshot::place(
            anchor,
            window.viewport_size(),
            rgb,
        ));
        self.sidebar.color_drag = None;
        self.sync_picker_hex(window, cx);
        cx.notify();
    }

    /// Dismiss the popover: close the undo bracket and drop its state.
    pub(crate) fn close_color_picker(&mut self, cx: &mut Context<Self>) {
        self.end_color_history();
        self.sidebar.color_target = None;
        self.sidebar.color_picker = None;
        self.sidebar.color_drag = None;
        cx.notify();
    }

    /// Write the picker's current colour through to the project, bracketing
    /// the whole popover session as one undo entry.
    pub(crate) fn apply_picker_color(
        &mut self,
        hue: f32,
        sat: f32,
        val: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.sidebar.color_target else {
            return;
        };
        if let Some(picker) = self.sidebar.color_picker.as_mut() {
            picker.hue = hue;
            picker.sat = sat;
            picker.val = val;
        }
        if !self.sidebar.color_paused {
            self.history.pause();
            self.sidebar.color_paused = true;
        }
        let rgb = crate::ui::hsv_to_rgb(hue, sat, val);
        self.set_color(
            target,
            [u16::from(rgb[0]), u16::from(rgb[1]), u16::from(rgb[2])],
            window,
            cx,
        );
        cx.notify();
    }

    /// A pointer position on the picker's field or hue rail, from the press
    /// itself or from the window-wide drag layer.
    pub(crate) fn picker_pointer(
        &mut self,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.sidebar.color_picker else {
            return;
        };
        match self.sidebar.color_drag {
            Some(ColorPickerDrag::Field) => {
                let (sat, val) = crate::ui::sv_from_point(picker.origin, position);
                self.apply_picker_color(picker.hue, sat, val, window, cx);
            }
            Some(ColorPickerDrag::Hue) => {
                let hue = crate::ui::hue_from_point(picker.origin, position);
                self.apply_picker_color(hue, picker.sat, picker.val, window, cx);
            }
            None => {}
        }
    }

    /// Re-derive the popover's hex field from the picker colour -- the same
    /// `createWritableMemo` contract as `sync_hex_inputs`, and skipped while
    /// the field is being typed in.
    pub(crate) fn sync_picker_hex(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(picker) = self.sidebar.color_picker else {
            return;
        };
        let input = self.picker_hex.clone();
        if input.read(cx).focus_handle().is_focused(window) {
            return;
        }
        let hex = rgb_to_hex({
            let rgb = picker.rgb();
            [u16::from(rgb[0]), u16::from(rgb[1]), u16::from(rgb[2])]
        });
        if input.read(cx).text() != hex {
            input.update(cx, |input, cx| input.set_text(hex, cx));
        }
    }

    /// Close the colour picker's undo bracket, if it is holding one. Every
    /// dismissal goes through here, and so does a second popover opening on
    /// top of the first.
    fn end_color_history(&mut self) {
        if !std::mem::take(&mut self.sidebar.color_paused) {
            return;
        }
        let config = self.project.clone();
        self.history.resume(&config);
        self.note_sidebar_edit("color-panel");
    }

    pub(crate) fn color_for(&self, target: ColorTarget) -> Option<Color> {
        let project = self.style_control_project();
        match target {
            ColorTarget::BackgroundColor => match &project.background.source {
                BackgroundSource::Color { value, .. } => Some(*value),
                _ => None,
            },
            ColorTarget::GradientFrom => match &project.background.source {
                BackgroundSource::Gradient { from, .. } => Some(*from),
                _ => None,
            },
            ColorTarget::GradientTo => match &project.background.source {
                BackgroundSource::Gradient { to, .. } => Some(*to),
                _ => None,
            },
            ColorTarget::AnimatedGradientStop(index) => self
                .animated_gradient_config()
                .and_then(|config| config.color_stops.get(index))
                .map(|stop| stop.color),
            ColorTarget::BorderColor => Some(
                project
                    .background
                    .border
                    .as_ref()
                    .map_or(UI_BORDER_FALLBACK.color, |border| border.color),
            ),
            ColorTarget::CursorRipple => Some(project.cursor.ripple.color),
            _ => self.hex_string_for(target).and_then(|hex| {
                hex_to_rgb(&hex).map(|rgba| [rgba[0] as u16, rgba[1] as u16, rgba[2] as u16])
            }),
        }
    }

    /// The stored string for a `HexColorInput` target.
    pub(crate) fn hex_string_for(&self, target: ColorTarget) -> Option<String> {
        let captions = crate::editor_tabs::caption_settings(&self.project);
        let keyboard = crate::editor_tabs::keyboard_settings(&self.project);
        match target {
            ColorTarget::CaptionColor => Some(captions.color),
            ColorTarget::CaptionBackground => Some(captions.background_color),
            ColorTarget::CaptionHighlight => Some(captions.highlight_color),
            ColorTarget::KeyboardColor => Some(keyboard.color),
            ColorTarget::KeyboardBackground => Some(keyboard.background_color),
            ColorTarget::TextColor(index) => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.text_segments.get(index))
                .map(|segment| segment.color.clone()),
            ColorTarget::TextBackground(index) => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.text_segments.get(index))
                .and_then(|segment| segment.background_color.clone()),
            ColorTarget::TextStroke(index) => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.text_segments.get(index))
                .map(|segment| segment.stroke_color.clone()),
            ColorTarget::TextGradient(index) => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.text_segments.get(index))
                .and_then(|segment| segment.gradient_color.clone()),
            ColorTarget::ShapeStroke(index) => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.shape_segments.get(index))
                .map(|segment| segment.stroke_color.clone()),
            ColorTarget::ShapeFill(index) => self
                .project
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.shape_segments.get(index))
                .map(|segment| segment.fill_color.clone()),
            _ => None,
        }
    }

    pub(crate) fn set_color(
        &mut self,
        target: ColorTarget,
        color: Color,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target.is_hex_string() {
            return self.set_hex_color(target, color, window, cx);
        }
        // The one `[u8; 3]` target that does not live under `background`, so
        // it takes the general fan-out rather than `edit_background`.
        if target == ColorTarget::CursorRipple {
            return self.edit_project("cursor-ripple-color", window, cx, move |project| {
                if project.cursor.ripple.color == color {
                    return false;
                }
                project.cursor.ripple.color = color;
                true
            });
        }
        self.edit_background(
            "color",
            |project| {
                let background = &mut project.background;
                match target {
                    ColorTarget::BackgroundColor => {
                        let alpha = match &background.source {
                            BackgroundSource::Color { alpha, .. } => *alpha,
                            _ => 255,
                        };
                        background.source = BackgroundSource::Color {
                            value: color,
                            alpha,
                        };
                    }
                    ColorTarget::GradientFrom | ColorTarget::GradientTo => {
                        let BackgroundSource::Gradient { from, to, .. } = &mut background.source
                        else {
                            return false;
                        };
                        if target == ColorTarget::GradientFrom {
                            *from = color;
                        } else {
                            *to = color;
                        }
                    }
                    ColorTarget::BorderColor => {
                        let mut border = background.border.clone().unwrap_or(UI_BORDER_FALLBACK);
                        border.color = color;
                        background.border = Some(border);
                    }
                    ColorTarget::AnimatedGradientStop(index) => {
                        let BackgroundSource::AnimatedGradient { config } = &mut background.source
                        else {
                            return false;
                        };
                        let Some(stop) = config.color_stops.get_mut(index) else {
                            return false;
                        };
                        if stop.color == color {
                            return false;
                        }
                        stop.color = color;
                    }
                    _ => unreachable!("hex-string targets go through set_hex_color"),
                }
                true
            },
            window,
            cx,
        );
    }

    /// The hex-string half of [`Self::set_color`]. Kept separate because these
    /// targets do not live under `background`, so they take the general
    /// project fan-out rather than `edit_background`.
    pub(crate) fn set_hex_color(
        &mut self,
        target: ColorTarget,
        color: Color,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hex = rgb_to_hex(color);
        match target {
            ColorTarget::CaptionColor => {
                self.set_caption_setting("caption-color", window, cx, move |s| s.color = hex)
            }
            ColorTarget::CaptionBackground => {
                self.set_caption_setting("caption-background-color", window, cx, move |s| {
                    s.background_color = hex
                })
            }
            ColorTarget::CaptionHighlight => {
                self.set_caption_setting("caption-highlight-color", window, cx, move |s| {
                    s.highlight_color = hex
                })
            }
            ColorTarget::KeyboardColor => {
                self.set_keyboard_setting("keyboard-color", window, cx, move |s| s.color = hex)
            }
            ColorTarget::KeyboardBackground => {
                self.set_keyboard_setting("keyboard-background-color", window, cx, move |s| {
                    s.background_color = hex
                })
            }
            ColorTarget::TextColor(index) => {
                self.edit_text_segment("text-color", index, window, cx, move |segment| {
                    if segment.color == hex {
                        return false;
                    }
                    segment.color = hex;
                    true
                })
            }
            ColorTarget::TextBackground(index) => {
                self.edit_text_segment("text-background-color", index, window, cx, move |segment| {
                    if segment.background_color.as_deref() == Some(hex.as_str()) {
                        return false;
                    }
                    segment.background_color = Some(hex);
                    true
                })
            }
            ColorTarget::TextStroke(index) => {
                self.edit_text_segment("text-stroke-color", index, window, cx, move |segment| {
                    if segment.stroke_color == hex {
                        return false;
                    }
                    segment.stroke_color = hex;
                    true
                })
            }
            ColorTarget::TextGradient(index) => {
                self.edit_text_segment("text-gradient-color", index, window, cx, move |segment| {
                    if segment.gradient_color.as_deref() == Some(hex.as_str()) {
                        return false;
                    }
                    segment.gradient_color = Some(hex);
                    true
                })
            }
            ColorTarget::ShapeStroke(index) => {
                self.edit_shape_segment("shape-stroke-color", index, window, cx, move |segment| {
                    if segment.stroke_color == hex {
                        return false;
                    }
                    segment.stroke_color = hex;
                    true
                })
            }
            ColorTarget::ShapeFill(index) => {
                self.edit_shape_segment("shape-fill-color", index, window, cx, move |segment| {
                    if segment.fill_color == hex {
                        return false;
                    }
                    segment.fill_color = hex;
                    true
                })
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Files: wallpapers, images, the desktop picture
// ---------------------------------------------------------------------------

/// Decode an image for a thumbnail slot, at most `max` pixels on its longest
/// side. The same rule as `library::decode_thumbnail`: the atlas would
/// otherwise hold a multi-megapixel original per tile.
fn decode_scaled_rgba(path: &Path, max: u32) -> Option<image::RgbaImage> {
    let bytes = std::fs::read(path).ok()?;
    let format = image::guess_format(&bytes).ok()?;
    let (decoded, width, height) = if format == image::ImageFormat::Jpeg {
        decode_jpeg_thumbnail(&bytes, max).or_else(|| {
            let decoded = image::load_from_memory_with_format(&bytes, format).ok()?;
            let dimensions = (decoded.width(), decoded.height());
            Some((decoded, dimensions.0, dimensions.1))
        })?
    } else {
        let decoded = image::load_from_memory_with_format(&bytes, format).ok()?;
        let dimensions = (decoded.width(), decoded.height());
        (decoded, dimensions.0, dimensions.1)
    };
    let (width, height) = (width.max(1), height.max(1));
    let scale = (max as f32 / width.max(height) as f32).min(1.);
    let target_width = ((width as f32 * scale).round() as u32).max(1);
    let target_height = ((height as f32 * scale).round() as u32).max(1);
    // Same split as `library::decode_thumbnail`: box sampling for the big
    // ratios (a 4000px wallpaper down to a 128px tile), Triangle where the
    // sizes are close enough that box would alias.
    Some(if scale <= 0.5 {
        decoded
            .thumbnail_exact(target_width, target_height)
            .into_rgba8()
    } else if scale < 1. {
        decoded
            .resize_exact(
                target_width,
                target_height,
                image::imageops::FilterType::Triangle,
            )
            .into_rgba8()
    } else {
        decoded.into_rgba8()
    })
}

fn decode_jpeg_thumbnail(bytes: &[u8], max: u32) -> Option<(image::DynamicImage, u32, u32)> {
    crate::jpeg_thumbnail::decode_jpeg_thumbnail(bytes, |_, _| (max, max))
}

/// [`decode_scaled_rgba`] in gpui's BGRA order.
fn decode_scaled(path: &Path, max: u32) -> Option<Arc<RenderImage>> {
    decode_scaled_rgba(path, max).map(library::rgba_to_render_image)
}

/// The `size-16` wallpaper tile (`:2007`), at 2x.
const WALLPAPER_TILE_MAX: u32 = 128;

/// One wallpaper tile, through the persistent cache. The bundled assets are
/// immutable in practice, so after the first-ever run every theme switch is
/// eighteen ~3KB JPEG reads; the version (mtime plus length) in the key still
/// invalidates if an app update ever replaces them.
pub(crate) fn decode_wallpaper_thumbnail(id: &str) -> Option<Arc<RenderImage>> {
    let path = wallpaper_tile_source(wallpaper_path(id)?);
    // Ids are catalogue paths ("macOS/tahoe-dusk-min"); flattened so the key
    // stays a file name rather than a subdirectory.
    let slot = library::CacheSlot::keyed(
        &path,
        format!(
            "wallpaper-{}-{WALLPAPER_TILE_MAX}",
            id.replace(['/', '\\'], "-")
        ),
    );
    if let Some(slot) = &slot
        && let Some(image) = slot.load()
    {
        return Some(image);
    }
    let rgba = decode_scaled_rgba(&path, WALLPAPER_TILE_MAX)?;
    if let Some(slot) = &slot {
        slot.store(&rgba);
    }
    Some(library::rgba_to_render_image(rgba))
}

/// The 256px `-thumbnail.jpg` that `scripts/generate-background-thumbnails.mjs`
/// writes beside each wallpaper, which the Tauri editor's tiles also use.
/// Decoding the full wallpaper instead allocates its progressive coefficients
/// at full resolution (~20MB per 4000x2500 image), and macOS keeps those freed
/// buffers resident for the life of the process.
fn wallpaper_tile_source(wallpaper: PathBuf) -> PathBuf {
    let thumbnail = wallpaper
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(|stem| wallpaper.with_file_name(format!("{stem}-thumbnail.jpg")));
    match thumbnail {
        Some(thumbnail) if thumbnail.is_file() => thumbnail,
        _ => wallpaper,
    }
}

/// `write_desktop_background_snapshot` (`recording.rs:437-522`): `sips` first,
/// the `image` crate as the fallback, capping the longest side at 2560 and
/// re-encoding to JPEG at quality 82. The `sips` path matters -- macOS ships
/// HEIC wallpapers the `image` crate cannot decode.
fn write_desktop_background_snapshot(source: &Path, output: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let needs_downscale = image::image_dimensions(source).is_ok_and(|(width, height)| {
            width > DESKTOP_BACKGROUND_MAX_DIMENSION || height > DESKTOP_BACKGROUND_MAX_DIMENSION
        });

        let mut command = std::process::Command::new("sips");
        command
            .arg("-s")
            .arg("format")
            .arg("jpeg")
            .arg("-s")
            .arg("formatOptions")
            .arg(DESKTOP_BACKGROUND_JPEG_QUALITY.to_string());
        if needs_downscale {
            command
                .arg("-Z")
                .arg(DESKTOP_BACKGROUND_MAX_DIMENSION.to_string());
        }
        if let Ok(output_status) = command.arg(source).arg("--out").arg(output).output()
            && output_status.status.success()
        {
            return Ok(());
        }
    }

    #[cfg(target_os = "linux")]
    let decoded = crate::linux_wallpaper::decode_jpeg_xl(source)
        .unwrap_or_else(|| cap_gpui_kernels::codec::decode_image_file(source));
    #[cfg(not(target_os = "linux"))]
    let decoded = cap_gpui_kernels::codec::decode_image_file(source);
    let decoded = decoded.map_err(|err| format!("failed to decode desktop background: {err}"))?;
    let decoded = if decoded.width() > DESKTOP_BACKGROUND_MAX_DIMENSION
        || decoded.height() > DESKTOP_BACKGROUND_MAX_DIMENSION
    {
        decoded.resize(
            DESKTOP_BACKGROUND_MAX_DIMENSION,
            DESKTOP_BACKGROUND_MAX_DIMENSION,
            image::imageops::FilterType::Triangle,
        )
    } else {
        decoded
    };
    cap_gpui_kernels::codec::save_rgb_image(&decoded.to_rgb8(), output, image::ImageFormat::Jpeg)
        .map_err(|err| format!("failed to save desktop background: {err}"))
}

/// `import_current_desktop_background` (`recording.rs:181-224`).
pub(crate) fn import_desktop_background(project_path: &Path) -> Result<PathBuf, String> {
    let source = crate::platform::desktop_picture_path()
        .ok_or_else(|| "Current desktop background path not found".to_string())?;
    import_desktop_background_from_source(project_path, &source)
}

fn import_desktop_background_from_source(
    project_path: &Path,
    source: &Path,
) -> Result<PathBuf, String> {
    if !source.exists() {
        return Err(format!(
            "Current desktop background does not exist: {}",
            source.display()
        ));
    }

    let assets = project_path.join("assets");
    std::fs::create_dir_all(&assets)
        .map_err(|err| format!("failed to create background assets directory: {err}"))?;
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let name = format!("{CURRENT_DESKTOP_BACKGROUND_BASENAME}-{timestamp}.jpg");
    let output = assets.join(&name);
    let pending = assets.join(format!(
        "{CURRENT_DESKTOP_BACKGROUND_BASENAME}-{timestamp}.pending.jpg"
    ));

    let _ = std::fs::remove_file(&pending);
    if let Err(error) = write_desktop_background_snapshot(source, &pending) {
        let _ = std::fs::remove_file(&pending);
        return Err(error);
    }
    let _ = std::fs::remove_file(&output);
    std::fs::rename(&pending, &output)
        .map_err(|err| format!("failed to store current desktop background: {err}"))?;

    Ok(output)
}

/// `findStoredCurrentDesktopBackgroundPath` (`:1849-1874`): the newest
/// `current-desktop-background-<ts>.*` in the bundle's assets dir, ignoring the
/// `.pending.` ones, then the un-timestamped legacy names.
fn stored_desktop_background(project_path: &Path) -> Option<PathBuf> {
    let assets = project_path.join("assets");
    let prefix = format!("{CURRENT_DESKTOP_BACKGROUND_BASENAME}-");
    let mut newest: Option<(u128, PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(&assets) {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !entry.file_type().is_ok_and(|kind| kind.is_file())
                || name.contains(".pending.")
                || !name.starts_with(&prefix)
            {
                continue;
            }
            let timestamp = name
                .rsplit_once('.')
                .map(|(stem, _)| stem)
                .and_then(|stem| stem.rsplit_once('-'))
                .and_then(|(_, digits)| digits.parse::<u128>().ok())
                .unwrap_or(0);
            if newest.as_ref().is_none_or(|(best, _)| timestamp > *best) {
                newest = Some((timestamp, entry.path()));
            }
        }
    }
    if let Some((_, path)) = newest {
        return Some(path);
    }
    BACKGROUND_IMAGE_EXTENSIONS
        .iter()
        .map(|extension| assets.join(format!("{CURRENT_DESKTOP_BACKGROUND_BASENAME}.{extension}")))
        .find(|path| path.exists())
}

impl EditorWindow {
    /// The sidebar's own `onMount` (`:1917-1973`): find the bundle's stored
    /// desktop-background snapshot, so the Desktop tile has something to show.
    pub(crate) fn sidebar_loaded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.project_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let stored = cx
                .background_executor()
                .spawn(async move { stored_desktop_background(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.sidebar.desktop_background = stored;
                this.ensure_preview(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.ensure_wallpapers(window, cx);
        self.ensure_preview(window, cx);
    }

    /// Decode the current theme's thumbnails, once. Runs on the background
    /// executor and lands through `notify`, never on the render path -- 18
    /// multi-megapixel JPEGs would otherwise be decoded inside a paint. The
    /// decodes fan out through `library::spawn_decode_pool` (cache hits are
    /// near-free, and a cold theme batch takes one image's latency instead of
    /// eighteen), landing in batches of whatever has finished per notify.
    fn ensure_wallpapers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let theme = BACKGROUND_THEMES[self.sidebar.wallpaper_theme].0;
        let wanted: Vec<&'static str> = wallpapers_for_theme(theme)
            .into_iter()
            .filter(|id| !self.sidebar.wallpapers.contains_key(id))
            .collect();
        if wanted.is_empty() {
            return;
        }
        self.sidebar.wallpaper_task = Some(Self::decode_wallpapers(wanted, window, cx));
    }

    /// The wallpaper thumbnails the looks gallery shows, decoded off the
    /// render path into the grid's cache, so the Presets menu opens without
    /// a decode and each thumbnail is uploaded once.
    pub(crate) fn ensure_look_wallpapers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted: Vec<&'static str> = crate::looks::LOOKS
            .iter()
            .filter_map(|look| match look.background {
                crate::looks::LookBackground::Wallpaper(id) => Some(id),
                _ => None,
            })
            .filter(|id| !self.sidebar.wallpapers.contains_key(id))
            .collect();
        if wanted.is_empty() {
            return;
        }
        self.sidebar.look_wallpaper_task = Some(Self::decode_wallpapers(wanted, window, cx));
    }

    pub(crate) fn wallpaper_thumbnail(&self, id: &str) -> Option<Arc<RenderImage>> {
        self.sidebar.wallpapers.get(id).cloned()
    }

    fn decode_wallpapers(
        wanted: Vec<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            let (_decodes, results) =
                library::spawn_decode_pool_limited(cx.background_executor(), wanted, 2, |id| {
                    decode_wallpaper_thumbnail(id).map(|image| (id, image))
                });
            while let Ok(first) = results.recv_async().await {
                let mut batch = vec![first];
                batch.extend(results.try_iter());
                if this
                    .update(cx, |this, cx| {
                        for (id, image) in batch {
                            this.sidebar.wallpapers.entry(id).or_insert(image);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
    }

    /// The `h-48` preview the image and desktop panes show, decoded off the
    /// selected path.
    fn ensure_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.preview_path() else {
            if let Some((_, previous)) = self.sidebar.preview.take() {
                let _ = window.drop_image(previous);
            }
            return;
        };
        if self
            .sidebar
            .preview
            .as_ref()
            .is_some_and(|(current, _)| *current == path)
        {
            return;
        }
        let target = path.clone();
        self.sidebar.preview_task = Some(cx.spawn_in(window, async move |this, cx| {
            let decoded = {
                let target = target.clone();
                cx.background_executor()
                    .spawn(async move { decode_scaled(&target, 768) })
                    .await
            };
            let Some(image) = decoded else { return };
            this.update_in(cx, |this, window, cx| {
                if let Some((_, previous)) = this.sidebar.preview.replace((target, image)) {
                    let _ = window.drop_image(previous);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Which file the big preview should be showing: the chosen image on the
    /// image tab, the imported desktop picture on the desktop tab.
    fn preview_path(&self) -> Option<PathBuf> {
        let project = self.style_control_project();
        match self.sidebar.source_tab {
            SourceTab::Image => match &project.background.source {
                BackgroundSource::Image { path } => path.as_ref().map(PathBuf::from),
                _ => None,
            },
            SourceTab::Desktop => self.sidebar.desktop_background.clone(),
            _ => None,
        }
    }

    /// `setWallpaperSource` (`:2012-2021`) -- one history entry, because the
    /// source's own `pause()`/`resume()` bracket the batch.
    fn set_wallpaper_source(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_background(
            "wallpaper",
            |project| {
                project.background.source = BackgroundSource::Wallpaper { path: Some(path) };
                true
            },
            window,
            cx,
        );
        self.ensure_preview(window, cx);
    }

    /// `ensureBackgroundPresentation` (`:1891-1898`): leaving "None" seeds
    /// default padding *and* rounding; a real-to-real switch only ensures
    /// padding, so an intentionally-square background keeps rounding at 0.
    fn ensure_background_presentation(&mut self, from_none: bool) -> bool {
        self.apply_control_change(|project| {
            let mut changed = false;
            let background = &mut project.background;
            if background.padding == 0. {
                background.padding = DEFAULT_BACKGROUND_PADDING;
                changed = true;
            }
            if from_none && background.rounding == 0. {
                background.rounding = default_background_rounding(background.padding_mode);
                changed = true;
            }
            changed
        })
    }

    /// The source-tab row's `onChange` (`:2189-2263`), verbatim.
    fn select_source_tab(&mut self, tab: SourceTab, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_animated_gradient_library();
        self.close_color_picker(cx);
        let from_none = self.sidebar.source_tab == SourceTab::None;
        self.sidebar.source_tab = tab;

        if tab == SourceTab::None {
            self.edit_background("source-none", hide_background, window, cx);
            self.ensure_preview(window, cx);
            return;
        }

        if tab == SourceTab::Desktop {
            if let Some(path) = self.sidebar.desktop_background.clone() {
                self.ensure_background_presentation(from_none);
                self.set_wallpaper_source(path.to_string_lossy().into_owned(), window, cx);
            }
            self.ensure_preview(window, cx);
            return;
        }

        if tab == SourceTab::AnimatedGradient {
            let config = self
                .animated_gradient_config()
                .cloned()
                .or_else(|| self.sidebar.animated_gradient.library.last_used.clone())
                .unwrap_or_default();
            self.ensure_background_presentation(from_none);
            self.select_animated_gradient(config, window, cx);
            return;
        }

        // Batched with the source write below, exactly as the source's
        // `batch()` around `ensureBackgroundPresentation` + `setProject` is.
        self.ensure_background_presentation(from_none);
        let fallback_wallpaper = (tab == SourceTab::Wallpaper)
            .then(|| default_wallpaper(BACKGROUND_THEMES[self.sidebar.wallpaper_theme].0))
            .flatten();
        self.edit_background(
            "source",
            |project| {
                let source = &project.background.source;
                project.background.source = match tab {
                    SourceTab::Image => BackgroundSource::Image {
                        path: match source {
                            BackgroundSource::Image { path } => path.clone(),
                            _ => None,
                        },
                    },
                    SourceTab::Color => BackgroundSource::Color {
                        value: match source {
                            BackgroundSource::Color { value, .. } => *value,
                            _ => DEFAULT_COLOR,
                        },
                        alpha: 255,
                    },
                    SourceTab::Gradient => match source {
                        BackgroundSource::Gradient {
                            from, to, angle, ..
                        } => BackgroundSource::Gradient {
                            from: *from,
                            to: *to,
                            angle: *angle,
                            noise_intensity: None,
                            noise_scale: None,
                            animated: None,
                            animation_speed: None,
                        },
                        _ => BackgroundSource::Gradient {
                            from: DEFAULT_GRADIENT_FROM,
                            to: DEFAULT_GRADIENT_TO,
                            angle: DEFAULT_GRADIENT_ANGLE,
                            noise_intensity: None,
                            noise_scale: None,
                            animated: None,
                            animation_speed: None,
                        },
                    },
                    // `wallpaper`: keep the stored path unless it is the
                    // desktop picture's, which belongs to the other tab.
                    _ => BackgroundSource::Wallpaper {
                        path: match source {
                            BackgroundSource::Wallpaper { path: Some(path) }
                                if !is_current_desktop_background_path(Some(path)) =>
                            {
                                Some(path.clone())
                            }
                            _ => fallback_wallpaper.clone(),
                        },
                    },
                };
                true
            },
            window,
            cx,
        );
        self.ensure_wallpapers(window, cx);
        self.ensure_preview(window, cx);
    }

    /// The image pane's picker. `runModal` runs AppKit's own modal loop, so it
    /// goes through a task rather than the click's update, and the chosen file
    /// is copied into the app-data dir as `bg-<ts>-<name>` exactly as the
    /// `<input type="file">` handler does (`:2513-2541`).
    pub(crate) fn pick_background_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar.picking_image {
            return;
        }
        self.sidebar.picking_image = true;
        let style_target = self.sidebar.style_target;
        let style_fingerprint = self.style_target_fingerprint();
        self.sidebar.picker_task = Some(cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "linux")]
            let picked = crate::platform::open_file_panel_async(
                &[(
                    tr::editor::sidebar::source::image(),
                    &BACKGROUND_IMAGE_EXTENSIONS[..],
                )],
                None,
                cx,
            )
            .await;
            #[cfg(not(target_os = "linux"))]
            let picked = cx
                .update(|_, _| crate::platform::open_image_panel(&BACKGROUND_IMAGE_EXTENSIONS))
                .ok()
                .flatten();

            let stored = match picked {
                Some(source) => {
                    cx.background_executor()
                        .spawn(async move {
                            let extension = source
                                .extension()
                                .and_then(|extension| extension.to_str())
                                .map(str::to_lowercase);
                            if !extension.is_some_and(|extension| {
                                BACKGROUND_IMAGE_EXTENSIONS.contains(&extension.as_str())
                            }) {
                                return Err("Invalid image file type".to_string());
                            }
                            let timestamp = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|elapsed| elapsed.as_millis())
                                .unwrap_or(0);
                            let name = source
                                .file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("image");
                            let destination =
                                crate::store::app_data_dir().join(format!("bg-{timestamp}-{name}"));
                            std::fs::copy(&source, &destination)
                                .map_err(|err| format!("Failed to save image: {err}"))?;
                            Ok(destination)
                        })
                        .await
                }
                None => Err(String::new()),
            };

            this.update_in(cx, |this, window, cx| {
                this.sidebar.picking_image = false;
                if this.sidebar.style_target != style_target
                    || this.style_target_fingerprint() != style_fingerprint
                {
                    cx.notify();
                    return;
                }
                match stored {
                    Ok(path) => {
                        tracing::info!(path = %path.display(), "background image chosen");
                        this.edit_background(
                            "image",
                            |project| {
                                project.background.source = BackgroundSource::Image {
                                    path: Some(path.to_string_lossy().into_owned()),
                                };
                                true
                            },
                            window,
                            cx,
                        );
                        this.ensure_preview(window, cx);
                    }
                    Err(error) if !error.is_empty() => {
                        tracing::error!("background image import failed: {error}");
                    }
                    Err(_) => {}
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// `importDesktopBackground` (`:2033-2052`).
    pub(crate) fn import_desktop_background(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar.importing_desktop {
            return;
        }
        self.sidebar.importing_desktop = true;
        crate::library::release_fresh_blank(&self.project_path, cx);
        let project_path = self.project_path.clone();
        let from_none = is_none_background(&self.style_control_project());
        let style_target = self.sidebar.style_target;
        let style_fingerprint = self.style_target_fingerprint();
        cx.spawn_in(window, async move |this, cx| {
            let imported = cx
                .background_executor()
                .spawn(async move { import_desktop_background(&project_path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.sidebar.importing_desktop = false;
                if this.sidebar.style_target != style_target
                    || this.style_target_fingerprint() != style_fingerprint
                {
                    cx.notify();
                    return;
                }
                match imported {
                    Ok(path) => {
                        tracing::info!(path = %path.display(), "desktop wallpaper imported");
                        this.sidebar.desktop_background = Some(path.clone());
                        this.sidebar.source_tab = SourceTab::Desktop;
                        this.ensure_background_presentation(from_none);
                        this.set_wallpaper_source(path.to_string_lossy().into_owned(), window, cx);
                    }
                    Err(error) => {
                        tracing::error!("couldn't import your desktop wallpaper: {error}");
                        cx.spawn(async move |_, _| {
                            crate::platform::alert_dialog(
                                tr::editor::sidebar::desktop_import_failed(),
                                &error,
                            );
                        })
                        .detach();
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// The sidebar card's inner content width: 416 minus its 1px borders minus the
/// panel's `p-4`. Fixed, because the column is `w-104 min-w-104 flex-none`.
const SIDEBAR_INSET: f32 = 20.;
const CONTENT_WIDTH: f32 = 416. - 2. - SIDEBAR_INSET * 2.;
const WALLPAPER_COLUMNS: f32 = 4.;
const WALLPAPER_GAP: f32 = 8.;
const WALLPAPER_TILE_HEIGHT: f32 = 50.;
/// The gradient preview: `h-28` over the panel's full content width.
const GRADIENT_PREVIEW_WIDTH: f32 = CONTENT_WIDTH;
const GRADIENT_PREVIEW_HEIGHT: f32 = 112.;

impl EditorWindow {
    /// The tab rail, drawn by its own section above [`Self::render_sidebar`].
    pub(crate) fn render_sidebar_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let selection = self.sidebar_selection();
        let selected_tab = self.sidebar.tab;

        let items = SidebarTab::ALL
            .into_iter()
            .map(|tab| {
                // Camera and Cursor stay reachable without their data; the tab
                // explains what is missing, or offers a picture in place of a
                // camera, instead of refusing the click.
                let disabled = false;
                // While a selection panel is up the rail shows no selected
                // item at all: `KTabs`'s value is forced to `undefined` and
                // the indicator is hidden (`:586-592, 667-677`).
                ui::TabRailItem::new(
                    tab.icon(),
                    tab.title(),
                    selection.is_none() && tab == selected_tab,
                    disabled,
                )
            })
            .collect();

        ui::TabRail::editor(&theme, "sidebar-tabs", self.panel_bg(), items)
            .height(px(crate::editor_window::SIDEBAR_TAB_BAR_HEIGHT))
            .on_select(cx.listener(|this, index: &usize, window, cx| {
                this.select_sidebar_tab(*index, window, cx);
            }))
    }

    pub(crate) fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let selection = self.sidebar_selection().cloned();

        // The panel card around it, and the switcher and the rail above it,
        // are the root's (`crate::editor_side_panel`).
        div().size_full().flex().flex_col().min_h_0().child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .h_full()
                .overflow_hidden()
                .children(self.sidebar.image_import_error.as_ref().map(|error| {
                    div()
                        .p(px(12.))
                        .text_size(px(12.))
                        .text_color(Hsla::from(theme.editor.text_1))
                        .child(error.clone())
                }))
                .children(self.sidebar.picking_image.then(|| {
                    div()
                        .p(px(12.))
                        .child(tr::editor::sidebar::importing_image())
                }))
                .child(if let Some((index, group)) = self.sidebar.style_target {
                    self.render_style_group(index, group, cx)
                } else if self.audio_picker.is_some() {
                    self.render_audio_library(cx)
                } else if self.key_prompt.is_some() {
                    self.render_key_prompt(cx)
                } else {
                    match selection {
                        Some(selection) => self.render_selection_panel(&selection, cx),
                        None => self.render_tab_body(cx),
                    }
                }),
        )
    }

    /// The scroll region (`:679-692`): `custom-scroll overflow-x-hidden
    /// overflow-y-scroll text-[0.875rem] flex-1 min-h-0`, with the tab panel's
    /// own `flex flex-col gap-6 p-4` inside it.
    fn render_tab_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let content: AnyElement = match self.sidebar.tab {
            SidebarTab::Background => match self.render_audio_visuals_card(cx) {
                Some(visuals) => div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(visuals)
                    .child(self.render_background_tab(cx))
                    .into_any_element(),
                None => self.render_background_tab(cx).into_any_element(),
            },
            SidebarTab::Camera => self.render_camera_tab(cx),
            SidebarTab::Audio => self.render_audio_tab(cx),
            SidebarTab::Cursor => self.render_cursor_tab(cx),
            SidebarTab::Keyboard => self.render_keyboard_tab(cx),
            SidebarTab::Captions => self.render_captions_tab(cx),
        };

        let scroll = self.sidebar.scroll.clone();
        let fade = self.panel_bg();

        // Block, not flex columns, for the scroll region and its padding: each
        // holds one child, which lays out the same, and a flex column sizes an
        // auto-height child in a pass of its own before laying it out, which
        // every flex column inside the tab then repeats on each rebuild.
        div()
            .id("sidebar-scroll")
            .block()
            .flex_1()
            .min_h_0()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar.scroll)
            .text_size(px(13.))
            .child(
                div()
                    .block()
                    .pt(px(SIDEBAR_SCROLL_PADDING_TOP))
                    .px(px(SIDEBAR_INSET))
                    .pb(px(SIDEBAR_SCROLL_PADDING_BOTTOM))
                    .child(content),
            )
            .child(scroll_edge_fade_layer(
                scroll,
                gpui::point(px(0.), px(0.)),
                (SIDEBAR_SCROLL_PADDING_TOP, SIDEBAR_SCROLL_PADDING_BOTTOM),
                fade,
            ))
            .into_any_element()
    }

    /// The selection panel region (`:1077-1093`): `custom-scroll p-4 top-16
    /// left-0 right-0 bottom-0 text-[0.875rem] space-y-4`, entering with
    /// `animate-in slide-in-from-bottom-2 fade-in`.
    ///
    /// The routing is E5a's; what lands in it is [`crate::editor_panels`].
    fn render_selection_panel(
        &self,
        selection: &crate::editor_edits::Selection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_segment_panel(selection, cx)
    }
}

/// The longest the Caption Style jump keeps following the Style block, in
/// frames, while the model status above it is still filling in.
const CAPTION_STYLE_SETTLE_FRAMES: u32 = 90;

/// Scroll the sidebar so the Captions tab's Style block sits at the top, and
/// keep it there frame by frame until the block has held still for a few
/// frames: the rows above it can still be growing when the tab first draws.
fn settle_caption_style_scroll(
    top: std::rc::Rc<std::cell::Cell<Option<Pixels>>>,
    scroll: gpui::ScrollHandle,
    last: Option<Pixels>,
    still: u32,
    frames_left: u32,
    window: &mut Window,
) {
    window.on_next_frame(move |window, _| {
        let mut last = last;
        let mut still = still;
        if let Some(drawn_top) = top.get() {
            let offset = scroll.offset();
            let content_top = drawn_top - offset.y;
            // Leave the title the breathing room the tab's first section gets.
            let target = (scroll.bounds().top() + px(SIDEBAR_SCROLL_PADDING_TOP) - content_top)
                .max(-scroll.max_offset().y)
                .min(px(0.));
            if (offset.y - target).abs() > px(0.5) {
                scroll.set_offset(gpui::point(px(0.), target));
            }
            still = if last == Some(content_top) {
                still + 1
            } else {
                0
            };
            last = Some(content_top);
        }
        if still < 4 && frames_left > 0 {
            window.refresh();
            settle_caption_style_scroll(top, scroll, last, still, frames_left - 1, window);
        }
    });
}

const SIDEBAR_SCROLL_PADDING_TOP: f32 = 18.;
const SIDEBAR_SCROLL_PADDING_BOTTOM: f32 = 20.;

pub(crate) const SCROLL_FADE_HEIGHT: f32 = 24.;

/// How far content has to run past an edge before that edge fades: the
/// scroll's own extent is rounded, so less than this is at the edge.
const SCROLL_FADE_EPSILON: f32 = 0.5;

/// How strongly the top and bottom edges of a scroll region fade, `scrolled`
/// into content it can scroll `max` through: not at all at an edge with
/// nothing past it, rising to full over the fade's own height, so a fade
/// arrives with the content it covers and never all at once.
fn scroll_edge_fades(scrolled: f32, max: f32) -> (f32, f32) {
    let strength = |hidden: f32| {
        if hidden > SCROLL_FADE_EPSILON {
            (hidden / SCROLL_FADE_HEIGHT).min(1.)
        } else {
            0.
        }
    };
    (strength(scrolled), strength(max - scrolled))
}

/// [`scroll_edge_fades`] for a scroll region that pads its content above and
/// below by `padding`: scrolling through that padding hides none of the
/// content, so an edge fades only once the content itself runs past it, and a
/// heading or a last control resting at an edge keeps its full strength.
pub(crate) fn padded_scroll_edge_fades(scrolled: f32, max: f32, padding: (f32, f32)) -> (f32, f32) {
    let (above, below) = padding;
    scroll_edge_fades(scrolled - above, max - above - below)
}

/// The fades of a scroll region of the sidebar card, as a child of that
/// region. Painted, not built: the scroll's own repaint reads the handle
/// after this frame's clamp, so the fades follow the offset with no rebuild
/// of their own. It sits on the content's own corner (`content_origin`, the
/// region's left and top padding) and is sized to nothing, so the scrolled
/// extent is unchanged, and it has no hitbox, so clicks and the wheel pass
/// through.
pub(crate) fn scroll_edge_fade_layer(
    scroll: gpui::ScrollHandle,
    content_origin: gpui::Point<Pixels>,
    padding: (f32, f32),
    color: Hsla,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| paint_scroll_edge_fades(&scroll, padding, color, window),
    )
    .absolute()
    .left(content_origin.x)
    .top(content_origin.y)
    .size_0()
}

/// The sidebar's scroll regions meet the card's bottom edge, so the bottom
/// fade takes the card's inner corners; the top one sits under the tab rail.
fn paint_scroll_edge_fades(
    scroll: &gpui::ScrollHandle,
    padding: (f32, f32),
    color: Hsla,
    window: &mut Window,
) {
    let bounds = scroll.bounds();
    let (top, bottom) = padded_scroll_edge_fades(
        f32::from(-scroll.offset().y),
        f32::from(scroll.max_offset().y),
        padding,
    );
    let size = gpui::size(bounds.size.width, px(SCROLL_FADE_HEIGHT));
    if top > 0. {
        window.paint_quad(gpui::fill(
            Bounds::new(bounds.origin, size),
            linear_gradient(
                180.,
                linear_color_stop(color.opacity(top), 0.),
                linear_color_stop(color.opacity(0.), 1.),
            ),
        ));
    }
    if bottom > 0. {
        let radius = px(crate::theme::EDITOR_CARD_RADIUS - 1.);
        window.paint_quad(
            gpui::fill(
                Bounds::new(
                    gpui::point(bounds.left(), bounds.bottom() - size.height),
                    size,
                ),
                linear_gradient(
                    180.,
                    linear_color_stop(color.opacity(0.), 0.),
                    linear_color_stop(color.opacity(bottom), 1.),
                ),
            )
            .corner_radii(gpui::Corners {
                bottom_left: radius,
                bottom_right: radius,
                ..Default::default()
            }),
        );
    }
}

// ---------------------------------------------------------------------------
// The Background tab
// ---------------------------------------------------------------------------

impl EditorWindow {
    /// `<KTabs.Content value="background" class="flex flex-col gap-6 p-4">`
    /// (`:2185-2974`).
    fn render_background_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let background = &self.project.background;

        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(self.render_source_field(cx))
            .child(dashed_divider(Hsla::from(theme.editor.line)))
            .child(
                ui::Field::section(&theme, tr::editor::sidebar::layout::title()).child(
                    div()
                        .flex()
                        .flex_col()
                        .child(self.slider_field(
                            tr::editor::sidebar::layout::background_blur(),
                            SliderKey::Bg(BgSlider::Blur),
                            "%",
                            cx,
                        ))
                        .child(self.slider_field(
                            tr::editor::sidebar::layout::padding(),
                            SliderKey::Bg(BgSlider::Padding),
                            "%",
                            cx,
                        ))
                        // A select row keeps the same space below it as a slider.
                        .child(div().mb(px(10.)).child(self.render_padding_mode(cx)))
                        // The custom screen position row, shown only once the
                        // display has been dragged on the canvas (`:2656-2667`).
                        .children(background.display_position.map(|_| {
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .items_center()
                                .h(px(34.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(Hsla::from(theme.editor.text_2))
                                        .child(tr::editor::sidebar::layout::custom_position()),
                                )
                                .child(section_action(
                                    &theme,
                                    "reset-display-position",
                                    tr::common::reset(),
                                    None,
                                    false,
                                    cx.listener(|this, _, window, cx| {
                                        this.edit_background(
                                            "display-position",
                                            |project| {
                                                project.background.display_position = None;
                                                true
                                            },
                                            window,
                                            cx,
                                        );
                                    }),
                                ))
                                .into_any_element()
                        }))
                        .child(self.slider_field(
                            tr::editor::sidebar::layout::rounded_corners(),
                            SliderKey::Bg(BgSlider::Rounding),
                            "%",
                            cx,
                        ))
                        .child(div().mb(px(10.)).child(self.render_corner_style(cx)))
                        .children(self.sidebar.style_target.is_none().then(|| {
                            self.slider_field(
                                tr::editor::sidebar::layout::motion_blur(),
                                SliderKey::Bg(BgSlider::MotionBlur),
                                "x100%",
                                cx,
                            )
                            .into_any_element()
                        })),
                ),
            )
            .child(dashed_divider(Hsla::from(theme.editor.line)))
            .child(self.render_border_field(cx))
            .child(dashed_divider(Hsla::from(theme.editor.line)))
            .child(self.render_notch_field(cx))
            .child(dashed_divider(Hsla::from(theme.editor.line)))
            .child(self.render_shadow_field(cx))
            // `<ColorCorrectionSection target="screen" />` (`:2962`).
            .children(
                self.sidebar
                    .style_target
                    .is_none()
                    .then(|| self.render_color_correction(GradeTarget::Screen, cx)),
            )
    }

    // -- Source ------------------------------------------------------------

    fn render_source_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let tab = self.sidebar.source_tab;

        ui::Field::section(&theme, tr::editor::sidebar::background::title())
            .value(section_action(
                &theme,
                "source-none",
                SourceTab::None.label(),
                Some("icons/x.svg"),
                tab == SourceTab::None,
                cx.listener(|this, _, window, cx| {
                    this.select_source_tab(SourceTab::None, window, cx);
                }),
            ))
            .child(
                ui::SegmentedControl::editor(
                    &theme,
                    "background-source",
                    SourceTab::PICKER
                        .into_iter()
                        .map(|item| ui::SegmentOption::new(item.label(), tab == item))
                        .collect(),
                )
                .fill()
                .item_height(px(28.))
                .item_padding(px(8.), px(0.))
                .tab_stops()
                .on_select(cx.listener(|this, index: &usize, window, cx| {
                    if let Some(item) = ui::option_at(&SourceTab::PICKER, *index) {
                        this.select_source_tab(item, window, cx);
                    }
                })),
            )
            .child(match tab {
                SourceTab::Desktop => self.render_desktop_pane(cx).into_any_element(),
                SourceTab::Wallpaper => self.render_wallpaper_pane(cx).into_any_element(),
                SourceTab::Image => self.render_image_pane(cx).into_any_element(),
                SourceTab::Color => self.render_color_pane(cx).into_any_element(),
                SourceTab::Gradient => self.render_gradient_pane(cx).into_any_element(),
                SourceTab::AnimatedGradient => {
                    self.render_animated_gradient_pane(cx).into_any_element()
                }
                SourceTab::None => div().into_any_element(),
            })
    }

    /// The decoded preview for a path, if it is the one already decoded.
    fn tile_image(&self, path: &str) -> Option<Arc<RenderImage>> {
        self.sidebar
            .preview
            .as_ref()
            .filter(|(current, _)| current.to_string_lossy() == path)
            .map(|(_, image)| image.clone())
    }

    // -- Desktop pane ------------------------------------------------------

    fn render_desktop_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let importing = self.sidebar.importing_desktop;
        let label = if importing {
            tr::editor::sidebar::desktop::importing()
        } else {
            tr::editor::sidebar::desktop::import()
        };

        match self.sidebar.desktop_background.clone() {
            None => div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .items_center()
                .justify_center()
                .p(px(24.))
                .w_full()
                .rounded(px(8.))
                .border_dashed_1(Hsla::from(theme.editor.line_strong))
                .bg(Hsla::from(theme.editor.ctl))
                .child(
                    svg()
                        .path("icons/monitor-outline.svg")
                        .size(px(24.))
                        .text_color(Hsla::from(theme.editor.text_2)),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(Hsla::from(theme.editor.text_1))
                        .child(tr::editor::sidebar::desktop::prompt()),
                )
                .child(
                    ui::EditorButton::plain(&theme, "import-desktop")
                        .left_icon("icons/monitor-outline.svg")
                        .icon_size(px(16.))
                        .label(label)
                        .disabled(importing)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.import_desktop_background(window, cx);
                        })),
                )
                .into_any_element(),
            Some(path) => {
                let selected = matches!(
                    &self.project.background.source,
                    BackgroundSource::Wallpaper { path: Some(current) }
                        if *current == path.to_string_lossy()
                );
                let preview = self.tile_image(&path.to_string_lossy());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .id("desktop-preview")
                            .relative()
                            .flex()
                            .overflow_hidden()
                            .w_full()
                            // `h-48`
                            .h(px(192.))
                            .rounded(px(8.))
                            .border_1()
                            .when(selected, |this| this.border_color(Hsla::from(theme.blue_9)))
                            .when(!selected, |this| {
                                this.border_color(Hsla::from(theme.editor.line_strong))
                                    .cursor_pointer()
                                    .hover(|this| {
                                        this.border_color(Hsla::from(theme.editor.accent))
                                    })
                            })
                            .children(preview.map(|image| {
                                img(image)
                                    .size_full()
                                    .object_fit(gpui::ObjectFit::Cover)
                                    .rounded(px(8.))
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let path = path.to_string_lossy().into_owned();
                                this.set_wallpaper_source(path, window, cx);
                                if this.ensure_background_presentation(false) {
                                    this.project_changed(window, cx);
                                }
                            })),
                    )
                    .child(
                        div().flex().justify_end().child(
                            ui::EditorButton::plain(&theme, "reimport-desktop")
                                .left_icon("icons/monitor-outline.svg")
                                .icon_size(px(16.))
                                .label(if importing {
                                    tr::editor::sidebar::desktop::importing()
                                } else {
                                    tr::editor::sidebar::desktop::reimport()
                                })
                                .disabled(importing)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.import_desktop_background(window, cx);
                                })),
                        ),
                    )
                    .into_any_element()
            }
        }
    }

    // -- Wallpaper pane ----------------------------------------------------

    fn render_wallpaper_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let selected_theme = self.sidebar.wallpaper_theme;
        let selected_id = match &self.project.background.source {
            BackgroundSource::Wallpaper { path: Some(path) }
                if !is_current_desktop_background_path(Some(path)) =>
            {
                wallpaper_id_for_path(path)
            }
            _ => None,
        };
        let ids = wallpapers_for_theme(BACKGROUND_THEMES[selected_theme].0);
        // Floored, with a pixel to spare: a cell that divides the pane exactly
        // wraps the last tile onto its own row.
        let cell = ((CONTENT_WIDTH - WALLPAPER_GAP * (WALLPAPER_COLUMNS - 1.)) / WALLPAPER_COLUMNS)
            .floor()
            - 1.;

        div()
            .flex()
            .flex_col()
            .child(
                // The theme sub-tabs: `flex overflow-x-auto ... gap-2 mb-3
                // text-xs` (`:2348-2382`). The source's scroll fade is a
                // `mask-image`; with only six chips at this width the row
                // does not overflow, so there is nothing to fade.
                div()
                    .id("wallpaper-themes")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(16.))
                    .mb(px(12.))
                    .text_size(px(12.5))
                    .overflow_x_scroll()
                    .children(
                        BACKGROUND_THEMES
                            .iter()
                            .enumerate()
                            .map(|(index, (id, _))| {
                                let selected = index == selected_theme;
                                div()
                                    .id(SharedString::from(format!("wallpaper-theme-{index}")))
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .h(px(22.))
                                    .when(selected, |this| {
                                        this.text_color(Hsla::from(theme.editor.text_1))
                                    })
                                    .when(!selected, |this| {
                                        this.text_color(Hsla::from(theme.editor.text_3))
                                            .cursor_pointer()
                                            .hover(|this| {
                                                this.text_color(Hsla::from(theme.editor.text_2))
                                            })
                                    })
                                    .child(background_theme_label(id))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.sidebar.wallpaper_theme = index;
                                        this.ensure_wallpapers(window, cx);
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(WALLPAPER_GAP))
                    .children(ids.into_iter().map(|id| {
                        let selected = selected_id == Some(id);
                        let image = self.sidebar.wallpapers.get(id).cloned();
                        div()
                            .id(SharedString::from(format!("wallpaper-{id}")))
                            .w(px(cell))
                            .h(px(WALLPAPER_TILE_HEIGHT + 2. * (RING_WIDTH + RING_GAP)))
                            .rounded(px(12.))
                            .cursor_pointer()
                            .selection_ring(self.panel_bg(), theme.editor.accent, selected)
                            .when(!selected, |this| {
                                this.hover(|this| {
                                    this.border_color(Hsla::from(theme.editor.line_strong))
                                })
                            })
                            .child(
                                // Flex, not block: block layout grows an image
                                // to its aspect ratio, so a square picture ran
                                // past the tile and lost its bottom corners.
                                div()
                                    .relative()
                                    .flex()
                                    .size_full()
                                    .rounded(px(8.))
                                    .overflow_hidden()
                                    .bg(Hsla::from(theme.editor.ctl_hover))
                                    .children(image.map(|image| {
                                        // `overflow_hidden` clips to the rect,
                                        // not the radius, so the picture needs
                                        // its own corners.
                                        img(image)
                                            .size_full()
                                            .object_fit(gpui::ObjectFit::Cover)
                                            .rounded(px(8.))
                                    }))
                                    .child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .rounded(px(8.))
                                            .shadow(theme.editor.trough_ring()),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let Some(path) = wallpaper_path(id) else {
                                    tracing::error!(id, "wallpaper file not found");
                                    return;
                                };
                                this.set_wallpaper_source(
                                    path.to_string_lossy().into_owned(),
                                    window,
                                    cx,
                                );
                                if this.ensure_background_presentation(false) {
                                    this.project_changed(window, cx);
                                }
                            }))
                    })),
            )
    }

    // -- Image pane --------------------------------------------------------

    fn render_image_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let path = match &self.project.background.source {
            BackgroundSource::Image { path } => path.clone(),
            _ => None,
        };

        match path {
            None => div()
                .id("pick-background-image")
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .p(px(24.))
                .w_full()
                .rounded(px(8.))
                .bg(Hsla::from(theme.editor.ctl))
                .border_dashed_1(Hsla::from(theme.editor.line_strong))
                .text_size(px(13.))
                .cursor_pointer()
                .hover(|this| this.bg(Hsla::from(theme.editor.ctl_hover)))
                .child(
                    svg()
                        .path("icons/image.svg")
                        .size(px(24.))
                        .text_color(Hsla::from(theme.editor.text_2)),
                )
                .child(
                    div()
                        .text_color(Hsla::from(theme.editor.text_1))
                        .child(tr::editor::sidebar::image::prompt()),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pick_background_image(window, cx);
                }))
                .into_any_element(),
            Some(path) => div()
                .relative()
                .flex()
                .w_full()
                .h(px(192.))
                .rounded(px(6.))
                .overflow_hidden()
                .border_1()
                .border_color(Hsla::from(theme.editor.line))
                .children(self.tile_image(&path).map(|image| {
                    img(image)
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover)
                        .rounded(px(6.))
                }))
                .child(
                    div().absolute().top(px(8.)).right(px(8.)).child(
                        ui::IconButton::new("clear-background-image", "icons/circle-x.svg")
                            .size(px(32.))
                            .icon_size(px(16.))
                            .rounded(px(16.))
                            .color(gpui::white())
                            .filled(with_alpha(gpui::black(), 0.5), None)
                            .hover_bg(with_alpha(gpui::black(), 0.7))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit_background(
                                    "image",
                                    |project| {
                                        project.background.source =
                                            BackgroundSource::Image { path: None };
                                        true
                                    },
                                    window,
                                    cx,
                                );
                                this.ensure_preview(window, cx);
                            })),
                    ),
                )
                .into_any_element(),
        }
    }

    // -- Colour pane -------------------------------------------------------

    fn render_color_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let value = match &self.project.background.source {
            BackgroundSource::Color { value, .. } => *value,
            _ => [0, 0, 0],
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            // The `RgbInput` row. `BrandColorsDropdown` sits under it and only
            // renders when the signed-in organisation has brand colours
            // (`BrandColorsDropdown.tsx:16`); there is no auth in this app, so
            // it never renders -- which is also what a user without them sees.
            .child(self.render_rgb_input(
                "background-color",
                ColorTarget::BackgroundColor,
                value,
                cx,
            ))
            .child(
                // The 17 presets: `flex flex-wrap gap-2`, `size-8 rounded-lg`.
                div().flex().flex_row().flex_wrap().gap(px(8.)).children(
                    BACKGROUND_COLORS.iter().enumerate().map(|(index, hex)| {
                        let rgba = hex_to_rgb(hex).unwrap_or([0, 0, 0, 255]);
                        let color: Color =
                            [u16::from(rgba[0]), u16::from(rgba[1]), u16::from(rgba[2])];
                        let transparent = rgba[3] == 0;
                        let selected = !transparent && value == color;
                        div()
                            .id(SharedString::from(format!("bg-color-{index}")))
                            .size(px(32.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .selection_ring(self.panel_bg(), theme.editor.accent, selected)
                            .child(
                                div()
                                    .size_full()
                                    .rounded(px(6.))
                                    .when(transparent, |this| {
                                        // `CHECKERED_BUTTON_BACKGROUND`
                                        // (`:6500`): an 8px `#a0a0a0` checker.
                                        this.bg(gpui::checkerboard(gpui::rgb(0xa0a0a0), 8.))
                                    })
                                    .when(!transparent, |this| {
                                        // A hairline of its own, darker shade so
                                        // white still reads on a white panel.
                                        this.bg(color_to_hsla(color))
                                            .border_1()
                                            .border_color(preview_border_color(color).opacity(0.5))
                                    }),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_background(
                                    "color-preset",
                                    |project| {
                                        project.background.source = BackgroundSource::Color {
                                            value: color,
                                            alpha: rgba[3],
                                        };
                                        true
                                    },
                                    window,
                                    cx,
                                );
                            }))
                    }),
                ),
            )
    }

    /// `RgbInput` (`color-utils.tsx:18-101`): a `size-8 rounded-lg` swatch with
    /// a computed darker inset ring, which opens the OS colour panel, beside a
    /// hex field.
    ///
    /// The hex field is real entry now: typing a complete 6- or 8-digit colour
    /// commits it live, Enter and blur commit whatever is in the box, and a
    /// value that does not parse snaps back -- `RgbInput`'s own three handlers
    /// (`color-utils.tsx:27-96`), see `EditorWindow::on_hex_event`.
    fn render_rgb_input(
        &self,
        id: &'static str,
        target: ColorTarget,
        value: Color,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let open = self.sidebar.color_target == Some(target);
        // The field's text is re-derived from the value by
        // `EditorWindow::sync_hex_inputs`, which runs once a frame from
        // `render` where the focus is knowable -- see it for why.
        let input = self.hex_input(target).cloned();

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .id(SharedString::from(format!("{id}-swatch")))
                    .size(px(32.))
                    .rounded(px(8.))
                    .bg(color_to_hsla(value))
                    .border_1()
                    .border_color(preview_border_color(value))
                    .cursor_pointer()
                    .when(open, |this| {
                        this.border_2().border_color(Hsla::from(theme.blue_9))
                    })
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            this.open_color_panel_for(target, event.position(), window, cx);
                        }),
                    ),
            )
            .children(input.map(|input| {
                // `w-[4.60rem] p-1.5 text-[13px] border rounded-lg bg-gray-1`.
                ui::TextInput::plain(&theme, id, &input)
                    .width(px(73.6))
                    .padding_x(px(6.))
                    .padding_y(px(6.))
                    .height(px(30.))
                    .radius(px(7.))
                    .bg(Hsla::from(theme.editor.ctl))
                    .text_size(px(13.))
                    .text_color(Hsla::from(theme.editor.text_1))
            }))
    }

    // -- Gradient pane -----------------------------------------------------

    /// `GradientEditor` (`GradientEditor.tsx:93-287`).
    fn render_gradient_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let (from, to, angle, noise, grain) = match &self.project.background.source {
            BackgroundSource::Gradient {
                from,
                to,
                angle,
                noise_intensity,
                noise_scale,
                ..
            } => (
                *from,
                *to,
                f32::from(*angle),
                noise_intensity.unwrap_or(0.),
                noise_scale.unwrap_or(DEFAULT_NOISE_SCALE),
            ),
            _ => (
                DEFAULT_GRADIENT_FROM,
                DEFAULT_GRADIENT_TO,
                f32::from(DEFAULT_GRADIENT_ANGLE),
                0.,
                DEFAULT_NOISE_SCALE,
            ),
        };
        let preset = gradient_preset_index(from, to);

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            // The live preview: `h-28 rounded-xl border border-gray-5`, with
            // the grain overlay mounted only while noise is on -- `<Show
            // when={noiseIntensity() > 0}>`, so it costs nothing when it is
            // off.
            .child(
                div()
                    .relative()
                    .h(px(GRADIENT_PREVIEW_HEIGHT))
                    .w_full()
                    .overflow_hidden()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(Hsla::from(theme.editor.line_strong))
                    .bg(linear_gradient(
                        angle,
                        linear_color_stop(color_to_hsla(from), 0.),
                        linear_color_stop(color_to_hsla(to), 1.),
                    ))
                    .children((noise > 0.).then(|| {
                        div()
                            .absolute()
                            .inset_0()
                            .opacity(noise_opacity(noise))
                            .child(img(self.sidebar.noise_image(grain)).size_full())
                    })),
            )
            // From / To, side by side.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(12.))
                    .items_end()
                    .child(self.render_gradient_stop(
                        "gradient-from",
                        tr::editor::sidebar::gradient::from(),
                        ColorTarget::GradientFrom,
                        from,
                        cx,
                    ))
                    .child(self.render_gradient_stop(
                        "gradient-to",
                        tr::editor::sidebar::gradient::to(),
                        ColorTarget::GradientTo,
                        to,
                        cx,
                    ))
                    .child(
                        div()
                            .id("gradient-randomize")
                            .debug_selector(|| "gradient-randomize".into())
                            .role(gpui::Role::Button)
                            .aria_label(tr::editor::sidebar::animated_gradient::randomize())
                            .tab_index(0)
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(32.))
                            .rounded(px(8.))
                            .bg(Hsla::from(theme.editor.ctl))
                            .border_1()
                            .border_color(Hsla::from(theme.editor.line))
                            .hover(|style| style.bg(Hsla::from(theme.editor.ctl_hover)))
                            .active(|style| style.bg(Hsla::from(theme.editor.ctl_active)))
                            .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                            .tooltip(move |_, cx| {
                                ui::Tooltip::new(
                                    &theme,
                                    tr::editor::sidebar::animated_gradient::randomize(),
                                )
                                .view(cx)
                            })
                            .text_color(Hsla::from(theme.editor.text_3))
                            .cursor_pointer()
                            .child(
                                svg()
                                    .path("icons/shuffle.svg")
                                    .size(px(14.))
                                    .text_color(Hsla::from(theme.editor.text_3)),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                // `Math.floor(Math.random() * 256)` per
                                // channel, twice. No `rand` dependency here,
                                // so the clock's low bits feed an xorshift.
                                let nanos = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|elapsed| elapsed.subsec_nanos())
                                    .unwrap_or(1);
                                let mut seed = u64::from(nanos) ^ 0x9e37_79b9_7f4a_7c15;
                                let mut next = || {
                                    seed ^= seed << 13;
                                    seed ^= seed >> 7;
                                    seed ^= seed << 17;
                                    (seed % 256) as u16
                                };
                                let from = [next(), next(), next()];
                                let to = [next(), next(), next()];
                                this.edit_background(
                                    "gradient-randomize",
                                    |project| {
                                        let BackgroundSource::Gradient {
                                            from: current_from,
                                            to: current_to,
                                            ..
                                        } = &mut project.background.source
                                        else {
                                            return false;
                                        };
                                        *current_from = from;
                                        *current_to = to;
                                        true
                                    },
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
            .child(dashed_divider(Hsla::from(theme.editor.line)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(self.slider_field(
                        tr::editor::sidebar::gradient::angle(),
                        SliderKey::Bg(BgSlider::GradientAngle),
                        "deg",
                        cx,
                    ))
                    .child(self.slider_field(
                        tr::editor::sidebar::gradient::noise(),
                        SliderKey::Bg(BgSlider::GradientNoise),
                        "%",
                        cx,
                    ))
                    // Grain Scale appears only while noise is on (`:204-221`).
                    .children((noise > 0.).then(|| {
                        self.slider_field(
                            tr::editor::sidebar::gradient::grain_scale(),
                            SliderKey::Bg(BgSlider::GradientGrain),
                            "%",
                            cx,
                        )
                        .into_any_element()
                    })),
            )
            .child(dashed_divider(Hsla::from(theme.editor.line)))
            .child(
                div().grid().grid_cols(9).w_full().gap(px(8.)).children(
                    GRADIENT_PRESETS
                        .iter()
                        .enumerate()
                        .map(|(index, (preset_from, preset_to))| {
                            let (preset_from, preset_to) = (*preset_from, *preset_to);
                            let selected = preset == Some(index);
                            div()
                                .id(SharedString::from(format!("gradient-preset-{index}")))
                                .debug_selector(move || format!("gradient-preset-{index}"))
                                .role(gpui::Role::Button)
                                .aria_label(tr::screenshot_output::preset::gradient(index + 1))
                                .tab_index(0)
                                .h(px(32.))
                                .w_full()
                                .rounded(px(8.))
                                .cursor_pointer()
                                .selection_ring(self.panel_bg(), theme.editor.accent, selected)
                                .when(!selected, |tile| {
                                    tile.hover(|style| {
                                        style.border_color(Hsla::from(theme.editor.line_strong))
                                    })
                                })
                                .child(div().size_full().rounded(px(6.)).bg(linear_gradient(
                                    angle,
                                    linear_color_stop(color_to_hsla(preset_from), 0.),
                                    linear_color_stop(color_to_hsla(preset_to), 1.),
                                )))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit_background(
                                        "gradient-preset",
                                        |project| {
                                            let BackgroundSource::Gradient { from, to, .. } =
                                                &mut project.background.source
                                            else {
                                                return false;
                                            };
                                            *from = preset_from;
                                            *to = preset_to;
                                            true
                                        },
                                        window,
                                        cx,
                                    );
                                }))
                        }),
                ),
            )
    }

    fn render_gradient_stop(
        &self,
        id: &'static str,
        label: &'static str,
        target: ColorTarget,
        value: Color,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_1()
            .flex_col()
            .min_w_0()
            .child(
                div()
                    .mb(px(4.))
                    .text_size(px(11.))
                    .text_color(Hsla::from(theme.editor.text_3))
                    .child(label),
            )
            .child(self.render_rgb_input(id, target, value, cx))
    }

    // -- Corner style, border, notch, shadow -------------------------------

    /// `CornerStyleSelect` (`:3331-3395`): a small label over the canonical
    /// `bg-gray-3` select trigger.
    fn render_corner_style(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let current = self.project.background.rounding_type;
        let label = match current {
            CornerStyle::Squircle => tr::editor::sidebar::corner::squircle(),
            CornerStyle::Rounded => tr::editor::sidebar::corner::rounded(),
        };

        ui::Field::inline(&theme, tr::editor::sidebar::corner::title()).child(
            div().w(px(150.)).child(self.menu_select(
                crate::editor_tabs::SidebarMenu::BackgroundCornerStyle,
                "corner-style",
                label,
                cx,
            )),
        )
    }

    fn render_padding_mode(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let label = match self.style_control_project().background.padding_mode {
            PaddingMode::Even => tr::editor::tabs::padding::even(),
            PaddingMode::Proportional => tr::editor::tabs::padding::proportional(),
        };

        ui::Field::inline(&theme, tr::editor::sidebar::layout::padding_style()).child(
            div().w(px(150.)).child(self.menu_select(
                crate::editor_tabs::SidebarMenu::BackgroundPaddingMode,
                "padding-mode",
                label,
                cx,
            )),
        )
    }

    pub(crate) fn set_padding_mode(
        &mut self,
        mode: PaddingMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_background_without_timeline(
            "padding-mode",
            move |project| {
                if project.background.padding_mode == mode {
                    return false;
                }
                project.background.padding_mode = mode;
                true
            },
            window,
            cx,
        );
    }

    fn render_border_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let border = self.project.background.border.clone();
        let enabled = border.as_ref().is_some_and(|border| border.enabled);
        let color = border.map_or(UI_BORDER_FALLBACK.color, |border| border.color);

        div()
            .flex()
            .flex_col()
            .child(
                ui::Field::inline(&theme, tr::editor::sidebar::border::title()).value(
                    ui::Toggle::plain(&theme, "border-enabled", enabled)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let next = !enabled;
                            this.sidebar.border_open.set_open(next);
                            // gpui renders on invalidation only, so the
                            // height transition needs someone to ask for
                            // the frames.
                            this.animate_collapsibles(window, cx);
                            this.edit_background(
                                "border-enabled",
                                |project| {
                                    let mut border = project
                                        .background
                                        .border
                                        .clone()
                                        .unwrap_or(UI_BORDER_FALLBACK);
                                    border.enabled = next;
                                    project.background.border = Some(border);
                                    true
                                },
                                window,
                                cx,
                            );
                        }))
                        .into_any_element(),
                ),
            )
            .child(collapsible(
                &self.sidebar.border_open,
                div()
                    .flex()
                    .flex_col()
                    .child(self.slider_field(
                        tr::editor::sidebar::border::width(),
                        SliderKey::Bg(BgSlider::BorderWidth),
                        "px",
                        cx,
                    ))
                    .child(
                        ui::Field::stacked(&theme, tr::editor::sidebar::border::color()).child(
                            self.render_rgb_input(
                                "border-color",
                                ColorTarget::BorderColor,
                                color,
                                cx,
                            ),
                        ),
                    )
                    .child(self.slider_field(
                        tr::editor::sidebar::border::opacity(),
                        SliderKey::Bg(BgSlider::BorderOpacity),
                        "%",
                        cx,
                    ))
                    .into_any_element(),
            ))
    }

    fn render_notch_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let enabled = self
            .project
            .background
            .notch
            .as_ref()
            .is_some_and(|notch| notch.enabled);

        div()
            .flex()
            .flex_col()
            .child(
                ui::Field::inline(&theme, tr::editor::sidebar::notch::title()).value(
                    ui::Toggle::plain(&theme, "notch-enabled", enabled)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let next = !enabled;
                            this.sidebar.notch_open.set_open(next);
                            // gpui renders on invalidation only, so the
                            // height transition needs someone to ask for
                            // the frames.
                            this.animate_collapsibles(window, cx);
                            this.edit_background(
                                "notch-enabled",
                                |project| {
                                    let mut notch =
                                        project.background.notch.unwrap_or(UNPLACED_NOTCH);
                                    notch.enabled = next;
                                    project.background.notch = Some(notch);
                                    true
                                },
                                window,
                                cx,
                            );
                        }))
                        .into_any_element(),
                ),
            )
            .child(collapsible(
                &self.sidebar.notch_open,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .pb(px(8.))
                    .child(
                        div()
                            .pt(px(4.))
                            .text_size(px(12.))
                            .text_color(Hsla::from(theme.editor.text_2))
                            .child(tr::editor::sidebar::notch::description()),
                    )
                    .child(self.slider_field(
                        tr::editor::sidebar::notch::width(),
                        SliderKey::Bg(BgSlider::NotchWidth),
                        "pct",
                        cx,
                    ))
                    .child(self.slider_field(
                        tr::editor::sidebar::notch::height(),
                        SliderKey::Bg(BgSlider::NotchHeight),
                        "pct",
                        cx,
                    ))
                    .child(self.slider_field(
                        tr::editor::sidebar::notch::position(),
                        SliderKey::Bg(BgSlider::NotchX),
                        "pct",
                        cx,
                    ))
                    .into_any_element(),
            ))
    }

    fn render_shadow_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let open = self.sidebar.shadow_open.is_open();

        div()
            .flex()
            .flex_col()
            .child(self.slider_field(
                tr::editor::sidebar::shadow::title(),
                SliderKey::Bg(BgSlider::Shadow),
                "%",
                cx,
            ))
            // `ShadowSettings` (`ShadowSettings.tsx:37-86`): its own trigger
            // row with a rotating chevron, over three sliders.
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(disclosure_row(
                        &theme,
                        "shadow-advanced",
                        tr::editor::sidebar::shadow::advanced(),
                        open,
                        cx.listener(|this, _, window, cx| {
                            this.sidebar.shadow_open.toggle();
                            this.animate_collapsibles(window, cx);
                        }),
                    ))
                    .child(collapsible(
                        &self.sidebar.shadow_open,
                        div()
                            .flex()
                            .flex_col()
                            .child(self.slider_field(
                                tr::editor::sidebar::shadow::shadow_size(),
                                SliderKey::Bg(BgSlider::ShadowSize),
                                "",
                                cx,
                            ))
                            .child(self.slider_field(
                                tr::editor::sidebar::shadow::opacity(),
                                SliderKey::Bg(BgSlider::ShadowOpacity),
                                "",
                                cx,
                            ))
                            .child(self.slider_field(
                                tr::editor::sidebar::shadow::blur(),
                                SliderKey::Bg(BgSlider::ShadowBlur),
                                "",
                                cx,
                            ))
                            .into_any_element(),
                    )),
            )
    }

    /// gpui only renders on invalidation, so a height transition needs someone
    /// to ask for the next frame. Same ticker the settings window's collapsible
    /// uses.
    pub(crate) fn animate_collapsibles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        window.refresh();
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..14 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                if this
                    .update_in(cx, |_, window, cx| {
                        cx.notify();
                        window.refresh();
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    /// One slider row, wired to the shared drag/undo bracket.
    ///
    /// `unit` is the source's `formatTooltip`, which is what the hover tooltip
    /// prints. gpui's tooltip is hover-driven only -- the Solid slider *also*
    /// forces it open mid-drag, which this rev cannot do (the README's
    /// standing tooltip deviation).
    pub(crate) fn slider(
        &self,
        slider: SliderKey,
        unit: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.slider_sized(slider, unit, false, cx)
    }

    /// The angle row is the one place a slider sits *beside* something rather
    /// than filling a column, and the source spells that out as
    /// `<Slider class="flex-1">` (`GradientEditor.tsx:169`). A flex item with
    /// no basis collapses to its content, which for a track with no intrinsic
    /// width is zero.
    pub(crate) fn slider_flex(
        &self,
        slider: SliderKey,
        unit: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.slider_sized(slider, unit, true, cx)
    }

    /// The inline row every single-slider setting is: label, track, readout.
    /// The readout is the value the source only showed in the slider's own
    /// tooltip, which the tooltip still carries.
    pub(crate) fn slider_field(
        &self,
        name: impl Into<SharedString>,
        slider: SliderKey,
        unit: &'static str,
        cx: &mut Context<Self>,
    ) -> ui::Field {
        self.slider_field_disabled(name, slider, unit, false, cx)
    }

    /// [`Self::slider_field`] with a readout the caller formats, for values
    /// whose unit is not a plain suffix (`150ms`, `1.5s`).
    pub(crate) fn slider_field_readout(
        &self,
        name: impl Into<SharedString>,
        slider: SliderKey,
        readout: String,
        cx: &mut Context<Self>,
    ) -> ui::Field {
        let theme = self.theme;
        ui::Field::stacked(&theme, name)
            .value(
                div()
                    .text_size(px(12.))
                    .font_features(crate::editor_timeline::tabular_numerals())
                    .text_color(Hsla::from(theme.editor.text_2))
                    .child(readout)
                    .into_any_element(),
            )
            .child(self.slider_sized_state(slider, "", false, false, cx))
    }

    pub(crate) fn slider_field_disabled(
        &self,
        name: impl Into<SharedString>,
        slider: SliderKey,
        unit: &'static str,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> ui::Field {
        let theme = self.theme;
        let value = format_slider_value(self.slider_value(slider), unit);
        ui::Field::stacked(&theme, name)
            .disabled(disabled)
            .value(
                div()
                    .text_size(px(12.))
                    .font_features(crate::editor_timeline::tabular_numerals())
                    .text_color(Hsla::from(theme.editor.text_2))
                    .child(value)
                    .into_any_element(),
            )
            .child(self.slider_sized_state(slider, unit, false, disabled, cx))
    }

    fn slider_sized(
        &self,
        slider: SliderKey,
        unit: &'static str,
        flex: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.slider_sized_state(slider, unit, flex, false, cx)
    }

    fn slider_sized_state(
        &self,
        slider: SliderKey,
        unit: &'static str,
        flex: bool,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let (min, max, _) = self.slider_limits(slider);
        let value = self.slider_value(slider);
        let fraction = if max > min {
            ((value - min) / (max - min)).clamp(0., 1.)
        } else {
            0.
        };
        let track = self.sidebar.track(slider);
        let label = format_slider_value(value, unit);

        div()
            .id(SharedString::from(format!("bg-slider-row-{slider:?}")))
            // The Kobalte root is `relative px-1 h-8 flex items-center`.
            .px(px(8.))
            .h(px(22.))
            .when(!flex, |this| this.mb(px(10.)))
            .flex()
            .flex_row()
            .items_center()
            .when(flex, |this| this.flex_1().min_w_0())
            .when(!flex, |this| this.w_full())
            .child(
                ui::Slider::new(
                    SharedString::from(format!("bg-slider-{slider:?}")),
                    fraction,
                    track,
                )
                .flex()
                .row_height(px(22.))
                .editor(&theme, px(18.), disabled)
                .when(!disabled, |this| {
                    this.on_drag_start(cx.listener(
                        move |this, event: &MouseDownEvent, window, cx| {
                            this.slider_mouse_down(slider, event, window, cx);
                        },
                    ))
                }),
            )
            .tooltip(move |_window, cx| ui::Tooltip::new(&theme, label.clone()).view(cx))
    }
}

/// `formatTooltip`: a plain string suffix means `value.toFixed(1)` plus it, and
/// the two formatter call sites are motion blur (`${round(v * 100)}%`) and the
/// notch's three (`${(v * 100).toFixed(1)}%`).
pub(crate) fn format_slider_value(value: f32, unit: &str) -> String {
    // One decimal where it says something: `5.5%`, but `10%`, not `10.0%`.
    let tenths = |value: f32| {
        // `+ 0.` folds a rounded `-0.0` into `0.0`.
        let text = format!("{:.1}", (value * 10.).round() / 10. + 0.);
        text.strip_suffix(".0").map_or(text.clone(), str::to_string)
    };
    match unit {
        "" => tenths(value),
        "deg" => format!("{}\u{b0}", value.round() as i32),
        "int" => format!("{}", value.round() as i32),
        "x100%" => format!("{}%", (value * 100.).round() as i32),
        "pct" => format!("{}%", tenths(value * 100.)),
        // The ripple duration's `${v.toFixed(2)}s`.
        "secs" => format!("{value:.2}s"),
        "zoom-speed" => crate::editor_panels::format_zoom_speed(value),
        "log2hz" => crate::editor_voice_eq::format_hz(value.exp2()),
        "sdb" => crate::editor_voice_eq::format_gain(value),
        "q" => crate::i18n::decimal(format!("{value:.2}")),
        unit => format!("{}{unit}", tenths(value)),
    }
}

/// The section dividers: a solid hairline, not the source's dashes.
pub(crate) fn dashed_divider(color: Hsla) -> impl IntoElement {
    div().w_full().h(px(1.)).bg(color)
}

/// A section header that is also a disclosure trigger: same 12px/500 `text_2`
/// as [`ui::Field::section`]'s label, with a chevron.
pub(crate) fn disclosure_row(
    theme: &crate::theme::Theme,
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    open: bool,
    handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let id = id.into();
    let group: SharedString = SharedString::from(format!("dr-{id:?}"));
    let rest = Hsla::from(theme.editor.text_2);
    let hover = Hsla::from(theme.editor.text_1);

    div()
        .id(id)
        .group(group.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .min_h(px(22.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rest)
        .cursor_pointer()
        .hover(move |this| this.text_color(hover))
        .child(label.into())
        .child(
            // `rotate-180` when open. There is no rotation in this gpui rev,
            // so the glyph swaps rather than turns.
            svg()
                .path(if open {
                    "icons/chevron-down.svg"
                } else {
                    "icons/chevron-right.svg"
                })
                .size(px(12.))
                .flex_shrink_0()
                .text_color(Hsla::from(theme.editor.text_3))
                .group_hover(group, move |style| style.text_color(hover)),
        )
        .on_click(handler)
        .into_any_element()
}

/// The 22px ghost that sits on a section header's own row (`None`, `Save`,
/// `Reset`). `EditorButton` is the 28px ghost the header rows are too short
/// for, and its height is shared with the player toolbar.
pub(crate) fn section_action(
    theme: &crate::theme::Theme,
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    icon: Option<&'static str>,
    active: bool,
    handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let id = id.into();
    let group: SharedString = SharedString::from(format!("sa-{id:?}"));
    let rest = Hsla::from(theme.editor.text_2);
    let hover = Hsla::from(theme.editor.text_1);
    let foreground = if active { hover } else { rest };

    div()
        .id(id)
        .group(group.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .h(px(22.))
        .px(px(6.))
        .rounded(px(6.))
        .flex_shrink_0()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(foreground)
        .when(active, |this| this.bg(Hsla::from(theme.editor.ctl_hover)))
        .cursor_pointer()
        .hover(move |this| {
            this.bg(Hsla::from(theme.editor.ctl_hover))
                .text_color(hover)
        })
        .active(move |this| this.bg(Hsla::from(theme.editor.ctl_active)))
        .children(icon.map(|icon| {
            svg()
                .path(icon)
                .size(px(12.))
                .flex_shrink_0()
                .text_color(foreground)
                .group_hover(group, move |style| style.text_color(hover))
        }))
        .child(label.into())
        .on_click(handler)
        .into_any_element()
}

/// The clipped, animating container. Mounted while open *and* while animating
/// shut, so the reveal has something to collapse into -- the settings window's
/// rule, and the same reason: an unmounted panel would leave the parent's `gap`
/// as a hole under the trigger.
pub(crate) fn collapsible(state: &CollapsibleState, content: AnyElement) -> AnyElement {
    if !(state.is_open() || state.is_animating()) {
        return div().into_any_element();
    }
    let (height, _) = state.height_for(Instant::now());
    ui::Collapsible::new(height, state.measure_cell())
        .content(content)
        .into_any_element()
}

pub(crate) fn with_alpha(color: impl Into<Hsla>, alpha: f32) -> Hsla {
    let mut color = color.into();
    color.a = alpha;
    color
}

/// A dashed 1px border, which gpui does not have as a style: drawn as four
/// painted edges by the caller's own canvas would be heavy, so the two dashed
/// *boxes* in this tab (the empty desktop and image drop cards) take a solid
/// hairline of the same colour instead. Documented in the README.
trait DashedBorder {
    fn border_dashed_1(self, color: Hsla) -> Self;
}

/// The selected-tile ring: a 2px accent border with a 2px gap of the card
/// colour inside it, painted on every tile so selecting one never moves the
/// grid.
pub(crate) const RING_WIDTH: f32 = 2.;
pub(crate) const RING_GAP: f32 = 2.;

pub(crate) trait SelectionRing {
    fn selection_ring(self, gap: Hsla, accent: impl Into<Hsla>, selected: bool) -> Self;
}

fn ring_colors(gap: Hsla, accent: impl Into<Hsla>, selected: bool) -> (Hsla, Hsla) {
    if selected {
        (gap, accent.into())
    } else {
        (gpui::transparent_black(), gpui::transparent_black())
    }
}

impl DashedBorder for gpui::Div {
    fn border_dashed_1(self, color: Hsla) -> Self {
        self.border_1().border_color(color)
    }
}

impl DashedBorder for gpui::Stateful<gpui::Div> {
    fn border_dashed_1(self, color: Hsla) -> Self {
        self.border_1().border_color(color)
    }
}

impl SelectionRing for gpui::Div {
    fn selection_ring(self, gap: Hsla, accent: impl Into<Hsla>, selected: bool) -> Self {
        let (fill, border) = ring_colors(gap, accent, selected);
        self.bg(fill)
            .p(px(RING_GAP))
            .border(px(RING_WIDTH))
            .border_color(border)
    }
}

impl SelectionRing for gpui::Stateful<gpui::Div> {
    fn selection_ring(self, gap: Hsla, accent: impl Into<Hsla>, selected: bool) -> Self {
        let (fill, border) = ring_colors(gap, accent, selected);
        self.bg(fill)
            .p(px(RING_GAP))
            .border(px(RING_WIDTH))
            .border_color(border)
    }
}

// ---------------------------------------------------------------------------
// Verification hooks
// ---------------------------------------------------------------------------

impl EditorWindow {
    /// `CAP_GPUI_AUTO_SIDEBAR=<tab>[:<scroll>]`, through the rail's own handler
    /// so the tab switch is the one a click makes -- selection cleared, menu
    /// dismissed, body back to the top -- with the scroll applied afterwards.
    pub(crate) fn auto_select_sidebar_tab(
        &mut self,
        name: &str,
        scroll: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = SidebarTab::ALL
            .iter()
            .position(|tab| tab.label().eq_ignore_ascii_case(name))
        else {
            tracing::warn!(name, "unknown sidebar tab");
            return;
        };
        self.select_sidebar_tab(index, window, cx);
        if let Some(offset) = scroll {
            self.sidebar
                .scroll
                .set_offset(gpui::point(px(0.), px(-offset)));
        }
        tracing::info!(tab = name, scroll = ?scroll, "auto sidebar tab");
        cx.notify();
        window.refresh();
    }

    /// `CAP_GPUI_AUTO_SELECT=<track>:<i>[,<i>][@<scroll>]`, through
    /// `set_selection` so the panel opens exactly as a timeline click opens it.
    ///
    /// The optional `@<scroll>` is the same escape hatch the tab hook has: a
    /// synthetic wheel does not move the sidebar's scroll body, so a panel
    /// taller than the pane cannot be photographed below the fold without it.
    /// It is applied after the selection, which resets the offset.
    pub(crate) fn auto_select_segments(&mut self, spec: &str, cx: &mut Context<Self>) {
        let (spec, scroll) = match spec.split_once('@') {
            Some((spec, scroll)) => (spec, scroll.trim().parse::<f32>().ok()),
            None => (spec, None),
        };
        let Some((track, indices)) = spec.split_once(':') else {
            tracing::warn!(spec, "auto select needs <track>:<index>");
            return;
        };
        let track = match track.to_ascii_lowercase().as_str() {
            "zoom" => TrackKind::Zoom,
            "style" => TrackKind::Style,
            "image" => TrackKind::Image,
            "text" => TrackKind::Text,
            "caption" => TrackKind::Caption,
            "mask" => TrackKind::Mask,
            "shape" => TrackKind::Shape,
            "audio" => TrackKind::Audio,
            "keyboard" => TrackKind::Keyboard,
            "scene" => TrackKind::Scene,
            "3d" | "three_d" => TrackKind::ThreeD,
            other => {
                tracing::warn!(track = other, "unknown track");
                return;
            }
        };
        let indices: Vec<usize> = indices
            .split(',')
            .filter_map(|value| value.trim().parse().ok())
            .collect();
        if indices.is_empty() {
            return;
        }
        tracing::info!(?track, ?indices, ?scroll, "auto select segments");
        self.set_selection(Some(crate::editor_edits::Selection { track, indices }), cx);
        if let Some(offset) = scroll {
            self.sidebar
                .scroll
                .set_offset(gpui::point(px(0.), px(-offset)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A style segment's own background image is decoded when its Background
    /// group opens, so the preview shows it rather than the empty folder.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn opening_a_style_background_decodes_its_own_image(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let image_path = project.path().join("style-background.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([40, 90, 200, 255]))
            .save(&image_path)
            .unwrap();
        let project_path = project.path().to_path_buf();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            crate::editor_window::EditorWindow::new(project_path.clone(), window, cx)
        });
        let style_image = image_path.to_string_lossy().into_owned();
        editor.update_in(cx, |editor, window, cx| {
            let mut timeline: cap_project::TimelineConfiguration =
                serde_json::from_value(serde_json::json!({ "segments": [], "zoomSegments": [] }))
                    .unwrap();
            timeline.style_segments = vec![cap_project::StyleSegment {
                overrides: cap_project::StyleOverrides {
                    background: Some(cap_project::BackgroundConfiguration {
                        source: BackgroundSource::Image {
                            path: Some(style_image.clone()),
                        },
                        padding: 10.,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ..Default::default()
            }];
            editor.project.timeline = Some(timeline);
            editor.open_style_group(0, StyleGroup::Background, window, cx);
        });
        cx.run_until_parked();
        editor.update(cx, |editor, _| {
            assert!(
                editor
                    .sidebar
                    .preview
                    .as_ref()
                    .is_some_and(|(path, _)| *path == image_path)
            );
        });
    }

    #[test]
    fn a_scroll_edge_fades_only_while_content_runs_past_it() {
        let shown = |scrolled, max| {
            let (top, bottom) = scroll_edge_fades(scrolled, max);
            (top > 0., bottom > 0.)
        };
        assert_eq!(shown(0., 0.), (false, false));
        assert_eq!(shown(0., 400.), (false, true));
        assert_eq!(shown(200., 400.), (true, true));
        assert_eq!(shown(400., 400.), (true, false));
        assert_eq!(shown(SCROLL_FADE_EPSILON, 400.), (false, true));
        assert_eq!(shown(400. - SCROLL_FADE_EPSILON, 400.), (true, false));
        assert_eq!(shown(0., SCROLL_FADE_EPSILON), (false, false));
        assert_eq!(shown(-10., 400.), (false, true));
        assert_eq!(shown(410., 400.), (true, false));
    }

    #[test]
    fn a_scroll_edge_fade_grows_with_the_content_past_it() {
        assert_eq!(scroll_edge_fades(200., 400.), (1., 1.));
        assert_eq!(scroll_edge_fades(SCROLL_FADE_HEIGHT / 2., 400.), (0.5, 1.));
        assert_eq!(
            scroll_edge_fades(400. - SCROLL_FADE_HEIGHT / 4., 400.),
            (1., 0.25)
        );
    }

    #[test]
    fn the_sidebar_fades_an_edge_only_once_the_tab_runs_past_it() {
        let top = SIDEBAR_SCROLL_PADDING_TOP;
        let bottom = SIDEBAR_SCROLL_PADDING_BOTTOM;
        let fades = |scrolled, max| padded_scroll_edge_fades(scrolled, max, (top, bottom));
        assert_eq!(fades(0., 400.), (0., 1.));
        assert_eq!(fades(top, 400.), (0., 1.));
        assert_eq!(fades(400. - bottom, 400.), (1., 0.));
        assert_eq!(fades(400., 400.), (1., 0.));
        assert_eq!(fades(0., bottom), (0., 0.));
        assert_eq!(fades(top, top + bottom), (0., 0.));
        assert_eq!(fades(top + SCROLL_FADE_HEIGHT / 2., 400.), (0.5, 1.));
        assert_eq!(
            fades(400. - bottom - SCROLL_FADE_HEIGHT / 4., 400.),
            (1., 0.25)
        );
    }

    #[test]
    fn a_new_grain_step_retires_the_old_texture_for_atlas_eviction() {
        let mut noise = NoiseCache::default();
        let first = noise.image(20.);
        assert!(Arc::ptr_eq(&noise.image(20.2), &first));
        assert!(noise.take_retired().is_empty());

        let second = noise.image(35.);
        let third = noise.image(50.);
        assert!(!Arc::ptr_eq(&second, &first));
        let retired = noise.take_retired();
        assert_eq!(retired.len(), 2);
        assert!(Arc::ptr_eq(&retired[0], &first));
        assert!(Arc::ptr_eq(&retired[1], &second));
        assert!(noise.take_retired().is_empty());
        assert!(Arc::ptr_eq(&noise.image(50.), &third));
    }

    #[test]
    fn the_catalogue_matches_the_source() {
        assert_eq!(WALLPAPER_NAMES.len(), 53);
        assert_eq!(GRADIENT_PRESETS.len(), 18);
        assert_eq!(BACKGROUND_COLORS.len(), 17);
        // Every wallpaper belongs to exactly one theme tab, or it would be
        // invisible in the grid.
        for id in WALLPAPER_NAMES {
            let matches = BACKGROUND_THEMES
                .iter()
                .filter(|(key, _)| id.starts_with(key))
                .count();
            assert_eq!(matches, 1, "{id} matched {matches} themes");
        }
        assert_eq!(wallpapers_for_theme("macOS").len(), 18);
        assert_eq!(wallpapers_for_theme("orange").len(), 9);
    }

    #[test]
    fn animated_gradient_has_a_distinct_source_tab() {
        let source = BackgroundSource::AnimatedGradient {
            config: cap_project::AnimatedGradientConfig::default(),
        };
        assert_eq!(source_tab_for(&source), SourceTab::AnimatedGradient);
        assert_eq!(SourceTab::AnimatedGradient.label(), "Animated");
        assert!(SourceTab::PICKER.contains(&SourceTab::AnimatedGradient));
        assert!(!SourceTab::PICKER.contains(&SourceTab::None));
        assert!(!ColorTarget::AnimatedGradientStop(0).is_hex_string());
    }

    #[test]
    fn built_in_wallpapers_remain_available_from_the_development_checkout() {
        assert!(wallpaper_path("macOS/sequoia-dark").is_some());
    }

    #[test]
    fn the_wallpaper_tab_starts_on_the_first_wallpaper_of_its_theme() {
        for (theme, _) in BACKGROUND_THEMES {
            let path = default_wallpaper(theme).unwrap();
            assert_eq!(
                wallpaper_id_for_path(&path),
                wallpapers_for_theme(theme).first().copied()
            );
        }
        let macos_default = default_wallpaper("macOS").unwrap();
        assert!(
            wallpaper_id_for_path(&macos_default).is_some_and(|id| id.starts_with("macOS/tahoe-"))
        );
    }

    #[test]
    fn wallpaper_jpegs_decode_at_thumbnail_dimensions() {
        let path = wallpaper_path("macOS/sequoia-dark").unwrap();
        let (width, height) = image::image_dimensions(&path).unwrap();
        let image = decode_scaled_rgba(&path, WALLPAPER_TILE_MAX).unwrap();

        assert_eq!(image.width().max(image.height()), WALLPAPER_TILE_MAX);
        assert!(
            (image.width() as f64 / image.height() as f64 - width as f64 / height as f64).abs()
                < 0.025
        );
    }

    #[test]
    fn every_wallpaper_tile_decodes_from_its_bundled_thumbnail() {
        for id in WALLPAPER_NAMES {
            let wallpaper = wallpaper_path(id).unwrap();
            let source = wallpaper_tile_source(wallpaper.clone());
            assert_ne!(source, wallpaper, "{id} has no -thumbnail.jpg");
            let (width, height) = image::image_dimensions(&wallpaper).unwrap();
            let image = decode_scaled_rgba(&source, WALLPAPER_TILE_MAX).unwrap();
            assert_eq!(
                image.width().max(image.height()),
                WALLPAPER_TILE_MAX,
                "{id}"
            );
            assert!(
                (image.width() as f64 / image.height() as f64 - width as f64 / height as f64).abs()
                    < 0.025,
                "{id}"
            );
        }
    }

    #[test]
    fn a_wallpaper_without_a_thumbnail_tiles_from_the_full_image() {
        let root = std::env::temp_dir().join(format!(
            "cap-gpui-wallpaper-tile-source-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let wallpaper = root.join("plain.jpg");
        std::fs::write(&wallpaper, b"wallpaper").unwrap();
        assert_eq!(wallpaper_tile_source(wallpaper.clone()), wallpaper);

        let thumbnail = root.join("plain-thumbnail.jpg");
        std::fs::write(&thumbnail, b"thumbnail").unwrap();
        assert_eq!(wallpaper_tile_source(wallpaper), thumbnail);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn jpeg_thumbnail_decoder_downsamples_before_allocating_pixels() {
        let original = image::RgbImage::from_pixel(1024, 512, image::Rgb([40, 120, 200]));
        let mut encoded = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut encoded)
            .encode_image(&original)
            .unwrap();

        let (decoded, width, height) = decode_jpeg_thumbnail(&encoded, 128).unwrap();

        assert_eq!((width, height), (1024, 512));
        assert!(decoded.width() <= 256);
        assert!(decoded.height() <= 128);
        let pixel = decoded.to_rgb8().get_pixel(0, 0).0;
        assert!(pixel[0].abs_diff(40) <= 3);
        assert!(pixel[1].abs_diff(120) <= 3);
        assert!(pixel[2].abs_diff(200) <= 3);
    }

    #[test]
    fn built_in_wallpapers_reject_unknown_and_traversal_identifiers() {
        assert_eq!(wallpaper_path("unknown/wallpaper"), None);
        assert_eq!(wallpaper_path("../macOS/sequoia-dark"), None);
        assert_eq!(wallpaper_path("/macOS/sequoia-dark"), None);
    }

    #[test]
    fn built_in_wallpapers_resolve_from_an_installed_bundle() {
        let root = std::env::temp_dir().join(format!(
            "cap-gpui-installed-wallpapers-{}",
            std::process::id()
        ));
        let resources = root.join("Cap.app/Contents/Resources");
        let backgrounds = resources.join("assets/backgrounds");
        let wallpaper = backgrounds.join("macOS/sequoia-dark.jpg");
        std::fs::create_dir_all(wallpaper.parent().unwrap()).unwrap();
        std::fs::write(&wallpaper, b"test wallpaper").unwrap();

        let found = wallpaper_dir_from(&[resources], None, &root.join("missing"));
        assert_eq!(found, Some(backgrounds));
        assert!(found.unwrap().join("macOS/sequoia-dark.jpg").is_file());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hex_parsing_matches_the_apps() {
        assert_eq!(hex_to_rgb("#4785FF"), Some([71, 133, 255, 255]));
        assert_eq!(hex_to_rgb("4785ff"), Some([71, 133, 255, 255]));
        assert_eq!(hex_to_rgb("#abc"), Some([0xaa, 0xbb, 0xcc, 255]));
        assert_eq!(hex_to_rgb("#00000000"), Some([0, 0, 0, 0]));
        assert_eq!(hex_to_rgb("#12345"), None);
        assert_eq!(hex_to_rgb("nope"), None);
        assert_eq!(hex_digit_count("#4785FF"), 6);
        assert_eq!(hex_digit_count("#4785FF00"), 8);
        assert_eq!(hex_digit_count("#47g"), 0);
        assert_eq!(rgb_to_hex([71, 133, 255]), "#4785FF");
    }

    #[test]
    fn the_transparent_preset_is_the_only_one_with_zero_alpha() {
        let transparent: Vec<&str> = BACKGROUND_COLORS
            .iter()
            .copied()
            .filter(|hex| hex_to_rgb(hex).is_some_and(|rgba| rgba[3] == 0))
            .collect();
        assert_eq!(transparent, vec!["#00000000"]);
    }

    #[test]
    fn a_desktop_wallpaper_path_reads_as_the_desktop_tab() {
        let desktop = BackgroundSource::Wallpaper {
            path: Some("/tmp/p.cap/assets/current-desktop-background-1234.jpg".into()),
        };
        assert_eq!(source_tab_for(&desktop), SourceTab::Desktop);

        let legacy = BackgroundSource::Wallpaper {
            path: Some("/tmp/p.cap/assets/current-desktop-background.png".into()),
        };
        assert_eq!(source_tab_for(&legacy), SourceTab::Desktop);

        let bundled = BackgroundSource::Wallpaper {
            path: Some("/Applications/Cap.app/.../assets/backgrounds/macOS/tahoe-dark.jpg".into()),
        };
        assert_eq!(source_tab_for(&bundled), SourceTab::Wallpaper);
        assert_eq!(
            wallpaper_id_for_path(
                "/Applications/Cap.app/.../assets/backgrounds/macOS/tahoe-dark.jpg"
            ),
            Some("macOS/tahoe-dark")
        );
    }

    #[test]
    fn importing_a_desktop_background_preserves_referenced_snapshots() {
        let root = std::env::temp_dir().join(format!(
            "cap-gpui-desktop-background-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let project = root.join("project.cap");
        let source = root.join("wallpaper.jpg");
        std::fs::create_dir_all(&root).unwrap();
        image::RgbImage::from_pixel(32, 16, image::Rgb([40, 120, 200]))
            .save(&source)
            .unwrap();
        let previous = project.join("assets/current-desktop-background-1.jpg");
        std::fs::create_dir_all(previous.parent().unwrap()).unwrap();
        write_desktop_background_snapshot(&source, &previous).unwrap();
        let saved_style_path = previous.clone();
        let history_path = previous.clone();
        let previous_bytes = std::fs::read(&previous).unwrap();
        let sibling_pending = project.join("assets/current-desktop-background-2.pending.jpg");
        std::fs::write(&sibling_pending, b"another import in progress").unwrap();

        image::RgbImage::from_pixel(48, 24, image::Rgb([180, 60, 30]))
            .save(&source)
            .unwrap();
        let imported = import_desktop_background_from_source(&project, &source).unwrap();

        assert_ne!(imported, previous);
        assert_eq!(image::image_dimensions(&imported).unwrap(), (48, 24));
        assert_eq!(std::fs::read(saved_style_path).unwrap(), previous_bytes);
        assert_eq!(image::image_dimensions(history_path).unwrap(), (32, 16));
        assert_eq!(
            std::fs::read(sibling_pending).unwrap(),
            b"another import in progress"
        );
        assert_eq!(stored_desktop_background(&project), Some(imported));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn none_wins_over_the_underlying_source() {
        let mut config = ProjectConfiguration::default();
        config.background.padding = 0.;
        config.background.rounding = 0.;
        config.background.source = BackgroundSource::Color {
            value: [1, 2, 3],
            alpha: 255,
        };
        assert!(is_none_background(&config));
        assert_eq!(initial_source_tab(&config), SourceTab::None);

        config.background.padding = 10.;
        assert!(!is_none_background(&config));
        assert_eq!(initial_source_tab(&config), SourceTab::Color);
    }

    #[gpui::test]
    fn gradient_presets_use_two_even_rows_at_both_sidebar_widths(cx: &mut gpui::TestAppContext) {
        use gpui::{AppContext as _, Entity, Render};

        struct GradientView(Entity<EditorWindow>);
        impl Render for GradientView {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.0.update(cx, |editor, cx| {
                    editor.render_gradient_pane(cx).into_any_element()
                })
            }
        }

        let project = tempfile::tempdir().unwrap();
        let path = project.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            GradientView(cx.new(|cx| EditorWindow::new(path, window, cx)))
        });
        for width in [374., 678.] {
            cx.simulate_resize(gpui::size(px(width), px(690.)));
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            let shuffle = cx.debug_bounds("gradient-randomize").unwrap();
            let first = cx.debug_bounds("gradient-preset-0").unwrap();
            let last = cx.debug_bounds("gradient-preset-17").unwrap();
            assert!(shuffle.bottom() < first.top());
            assert!(first.bottom() < last.top());
            for (top, bottom) in [
                ("gradient-preset-0", "gradient-preset-9"),
                ("gradient-preset-4", "gradient-preset-13"),
                ("gradient-preset-8", "gradient-preset-17"),
            ] {
                let upper = cx.debug_bounds(top).unwrap();
                let lower = cx.debug_bounds(bottom).unwrap();
                assert_eq!(upper.left(), lower.left());
                assert_eq!(upper.top(), first.top());
                assert_eq!(lower.top(), last.top());
                assert!(upper.size.width >= px(32.));
                assert!(upper.right() <= px(width));
            }
        }
    }

    #[test]
    fn gradient_maths_matches_the_editor() {
        assert_eq!(gradient_preset_index([15, 52, 67], [52, 232, 158]), Some(0));
        assert_eq!(gradient_preset_index([255, 0, 255], [0, 255, 0]), Some(17));
        // Reversed stops are a different gradient, and the source's exact
        // four-way RGB comparison says so.
        assert_eq!(gradient_preset_index([52, 232, 158], [15, 52, 67]), None);

        // `0.3 + ((100 - scale) / 100) * 1.2`, three decimals.
        assert!((noise_base_frequency(3.) - 1.464).abs() < 1e-6);
        assert!((noise_base_frequency(100.) - 0.3).abs() < 1e-6);
        assert!((noise_opacity(100.) - 0.25).abs() < 1e-6);
        assert!((noise_opacity(0.) - 0.).abs() < 1e-6);
    }

    #[test]
    fn the_notch_position_ceiling_follows_its_width() {
        assert!((notch_x_max(0.4) - 0.6).abs() < 1e-9);
        assert!((notch_x_max(0.) - 1.).abs() < 1e-9);
        // The width slider's own maximum is 0.4, but a stored value outside
        // [0, 1] must still clamp.
        assert!((notch_x_max(1.7) - 0.).abs() < 1e-9);
    }

    #[test]
    fn every_slider_has_the_range_its_call_site_declares() {
        assert_eq!(BgSlider::Blur.limits(), (0., 100., 0.1));
        assert_eq!(BgSlider::Padding.limits(), (0., 40., 0.1));
        assert_eq!(BgSlider::MotionBlur.limits(), (0., 1., 0.01));
        assert_eq!(BgSlider::BorderWidth.limits(), (1., 20., 0.1));
        assert_eq!(BgSlider::NotchWidth.limits(), (0., 0.4, 0.001));
        assert_eq!(BgSlider::NotchHeight.limits(), (0., 0.15, 0.001));
        assert_eq!(BgSlider::GradientAngle.limits(), (0., 360., 1.));
        assert_eq!(BgSlider::GradientGrain.limits(), (1., 100., 1.));
    }

    #[test]
    fn slider_tooltips_print_what_the_source_formats() {
        assert_eq!(format_slider_value(12.34, "%"), "12.3%");
        assert_eq!(format_slider_value(5., "px"), "5px");
        assert_eq!(format_slider_value(10., "%"), "10%");
        assert_eq!(format_slider_value(5.5, "%"), "5.5%");
        assert_eq!(format_slider_value(0.55, "x100%"), "55%");
        assert_eq!(format_slider_value(0.1224, "pct"), "12.2%");
        assert_eq!(format_slider_value(90., "deg"), "90\u{b0}");
        assert_eq!(format_slider_value(50., ""), "50");
        assert_eq!(format_slider_value(-0.04, ""), "0");
    }

    #[test]
    fn the_preview_ring_is_the_colour_mixed_toward_black() {
        // `color-mix(in srgb, #FFFFFF 82%, black)` is #D1D1D1.
        let ring = preview_border_color([255, 255, 255]);
        let rgba = gpui::Rgba::from(ring);
        assert_eq!((rgba.r * 255.).round() as u8, 209);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StyleGroup {
    Background,
    Camera,
    Cursor,
}

impl StyleGroup {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Background => tr::editor::sidebar::style_group::background(),
            Self::Camera => tr::editor::sidebar::style_group::camera(),
            Self::Cursor => tr::editor::sidebar::style_group::cursor(),
        }
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::Background => "icons/monitor-outline.svg",
            Self::Camera => "icons/camera.svg",
            Self::Cursor => "icons/cursor.svg",
        }
    }
}

pub(crate) fn apply_style_control_change(
    project: &mut ProjectConfiguration,
    index: usize,
    group: StyleGroup,
    change: impl FnOnce(&mut ProjectConfiguration) -> bool,
) -> bool {
    let Some(segment) = project
        .timeline
        .as_ref()
        .and_then(|timeline| timeline.style_segments.get(index))
    else {
        return false;
    };
    let mut scoped = project.clone();
    match group {
        StyleGroup::Background => {
            let Some(value) = &segment.overrides.background else {
                return false;
            };
            scoped.background = value.clone();
        }
        StyleGroup::Camera => {
            let Some(value) = &segment.overrides.camera else {
                return false;
            };
            scoped.camera = value.clone();
        }
        StyleGroup::Cursor => {
            let Some(value) = &segment.overrides.cursor else {
                return false;
            };
            scoped.cursor = value.clone();
        }
    }
    if !change(&mut scoped) {
        return false;
    }
    let Some(segment) = project
        .timeline
        .as_mut()
        .and_then(|timeline| timeline.style_segments.get_mut(index))
    else {
        return false;
    };
    match group {
        StyleGroup::Background => segment.overrides.background = Some(scoped.background),
        StyleGroup::Camera => segment.overrides.camera = Some(scoped.camera),
        StyleGroup::Cursor => segment.overrides.cursor = Some(scoped.cursor),
    }
    true
}

enum StyleOverrideValue {
    Background(BackgroundConfiguration),
    Camera(Camera),
    Cursor(CursorConfiguration),
}

pub(crate) struct StyleControlSnapshot {
    base: StyleOverrideValue,
}

pub(crate) fn enter_style_override(
    project: &mut ProjectConfiguration,
    target: (usize, StyleGroup),
) -> Option<StyleControlSnapshot> {
    let (index, group) = target;
    let segment = project
        .timeline
        .as_ref()
        .and_then(|timeline| timeline.style_segments.get(index))?;
    let background: Option<BackgroundConfiguration> = match group {
        StyleGroup::Background => segment.overrides.background.clone(),
        _ => None,
    };
    let camera: Option<Camera> = match group {
        StyleGroup::Camera => segment.overrides.camera.clone(),
        _ => None,
    };
    let cursor: Option<CursorConfiguration> = match group {
        StyleGroup::Cursor => segment.overrides.cursor.clone(),
        _ => None,
    };
    let base = match (background, camera, cursor) {
        (Some(value), _, _) => {
            StyleOverrideValue::Background(std::mem::replace(&mut project.background, value))
        }
        (_, Some(value), _) => {
            StyleOverrideValue::Camera(std::mem::replace(&mut project.camera, value))
        }
        (_, _, Some(value)) => {
            StyleOverrideValue::Cursor(std::mem::replace(&mut project.cursor, value))
        }
        _ => return None,
    };
    Some(StyleControlSnapshot { base })
}

pub(crate) fn restore_style_override(
    project: &mut ProjectConfiguration,
    snapshot: StyleControlSnapshot,
) {
    match snapshot.base {
        StyleOverrideValue::Background(value) => project.background = value,
        StyleOverrideValue::Camera(value) => project.camera = value,
        StyleOverrideValue::Cursor(value) => project.cursor = value,
    }
}

impl EditorWindow {
    pub(crate) fn style_background(&self) -> &cap_project::BackgroundConfiguration {
        self.sidebar
            .style_target
            .filter(|(_, group)| *group == StyleGroup::Background)
            .and_then(|(index, _)| {
                self.project
                    .timeline
                    .as_ref()?
                    .style_segments
                    .get(index)?
                    .overrides
                    .background
                    .as_ref()
            })
            .unwrap_or(&self.project.background)
    }

    pub(crate) fn style_control_project(&self) -> std::borrow::Cow<'_, ProjectConfiguration> {
        // `with_style_controls` already replaced `self.project` with the scoped
        // configuration, so inside its closure the override is in place and a
        // second clone would only copy the copy.
        if self.sidebar.style_scoped {
            return std::borrow::Cow::Borrowed(&self.project);
        }
        let Some((index, group)) = self.sidebar.style_target else {
            return std::borrow::Cow::Borrowed(&self.project);
        };
        let Some(segment) = self
            .project
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.style_segments.get(index))
        else {
            return std::borrow::Cow::Borrowed(&self.project);
        };
        let mut project = self.project.clone();
        match group {
            StyleGroup::Background => {
                if let Some(value) = &segment.overrides.background {
                    project.background = value.clone();
                }
            }
            StyleGroup::Camera => {
                if let Some(value) = &segment.overrides.camera {
                    project.camera = value.clone();
                }
            }
            StyleGroup::Cursor => {
                if let Some(value) = &segment.overrides.cursor {
                    project.cursor = value.clone();
                }
            }
        }
        std::borrow::Cow::Owned(project)
    }

    pub(crate) fn with_style_controls<R>(&mut self, render: impl FnOnce(&mut Self) -> R) -> R {
        // A nested scope would see the outer override through the flag and
        // silently render with it, so callers must enter one scope at a time.
        debug_assert!(
            !self.sidebar.style_scoped,
            "with_style_controls must not nest"
        );
        if self.sidebar.style_scoped {
            return render(self);
        }
        let Some((index, group)) = self.sidebar.style_target else {
            return render(self);
        };
        if self
            .project
            .timeline
            .as_ref()
            .and_then(|timeline| timeline.style_segments.get(index))
            .is_none()
        {
            return render(self);
        }
        let snapshot = enter_style_override(&mut self.project, (index, group));
        // Existing controls read the project while building their elements. Restore the base before any event can publish or save it.
        self.sidebar.style_scoped = true;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render(self)));
        self.sidebar.style_scoped = false;
        if let Some(snapshot) = snapshot {
            restore_style_override(&mut self.project, snapshot);
        }
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn apply_control_change(
        &mut self,
        change: impl FnOnce(&mut ProjectConfiguration) -> bool,
    ) -> bool {
        match self.sidebar.style_target {
            Some((index, group)) => {
                apply_style_control_change(&mut self.project, index, group, change)
            }
            None => change(&mut self.project),
        }
    }

    pub(crate) fn open_style_group(
        &mut self,
        index: usize,
        group: StyleGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_frame_controls(cx);
        self.end_field_edit(cx);
        self.close_color_picker(cx);
        self.sidebar.menu = None;
        self.sidebar.style_target = Some((index, group));
        self.sidebar.tab = match group {
            StyleGroup::Background => SidebarTab::Background,
            StyleGroup::Camera => SidebarTab::Camera,
            StyleGroup::Cursor => SidebarTab::Cursor,
        };
        let ripple_enabled = self.style_control_project().cursor.ripple.enabled;
        self.sidebar.cursor_ripple_open.set_open(ripple_enabled);
        self.sidebar.source_tab = initial_source_tab(&self.style_control_project());
        self.sidebar.scroll.set_offset(gpui::point(px(0.), px(0.)));
        // The style's own background image needs its swatch and preview
        // decoded; the project's was decoded when the sidebar loaded.
        self.ensure_preview(window, cx);
        cx.notify();
        window.refresh();
    }

    fn render_style_group(
        &self,
        index: usize,
        group: StyleGroup,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(svg().path(group.icon()).size(px(16.)))
                            .child(tr::editor::sidebar::style_group::title(
                                index + 1,
                                group.label(),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .child(tr::editor::sidebar::style_group::editing_note()),
                    )
                    .child(
                        div()
                            .id("style-back")
                            .cursor_pointer()
                            .text_size(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(svg().path("icons/arrow-left.svg").size(px(14.)))
                                    .child(tr::editor::sidebar::style_group::back()),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.end_field_edit(cx);
                                this.close_color_picker(cx);
                                this.sidebar.menu = None;
                                this.sidebar.style_target = None;
                                this.ensure_preview(window, cx);
                                cx.notify();
                                window.refresh();
                            })),
                    ),
            )
            .child(self.render_tab_body(cx))
            .into_any_element()
    }
}

impl EditorWindow {
    fn style_target_fingerprint(&self) -> Option<String> {
        let index = self.sidebar.style_target?.0;
        serde_json::to_string(self.project.timeline.as_ref()?.style_segments.get(index)?).ok()
    }

    pub(crate) fn selected_style_index(&self) -> Option<usize> {
        self.sidebar
            .style_target
            .map(|target| target.0)
            .or_else(|| {
                self.selection()
                    .filter(|selection| {
                        selection.track == TrackKind::Style && selection.indices.len() == 1
                    })
                    .map(|selection| selection.indices[0])
            })
    }
}

#[cfg(test)]
mod style_image_tests {
    use super::*;

    #[test]
    fn style_image_group_changes_preserve_globals_and_require_opt_in() {
        let mut project: ProjectConfiguration = serde_json::from_value(
            serde_json::json!({"timeline":{"zoomSegments":[],"segments":[],"styleSegments":[{"start":1,"end":5}]}}),
        )
        .unwrap();
        let base = serde_json::to_value(&project).unwrap();
        assert!(!apply_style_control_change(
            &mut project,
            0,
            StyleGroup::Background,
            |project| {
                project.background.padding = 30.;
                true
            }
        ));
        assert_eq!(serde_json::to_value(&project).unwrap(), base);
        let background = project.background.clone();
        let camera = project.camera.clone();
        let cursor = project.cursor.clone();
        let segment = &mut project.timeline.as_mut().unwrap().style_segments[0];
        segment.overrides.background = Some(background);
        segment.overrides.camera = Some(camera);
        segment.overrides.cursor = Some(cursor);
        assert!(apply_style_control_change(
            &mut project,
            0,
            StyleGroup::Background,
            |project| {
                project.background.padding = 30.;
                project.camera.hide = true;
                true
            }
        ));
        assert!(apply_style_control_change(
            &mut project,
            0,
            StyleGroup::Camera,
            |project| {
                project.camera.hide = true;
                true
            }
        ));
        for enabled in [true, false] {
            assert!(apply_style_control_change(
                &mut project,
                0,
                StyleGroup::Cursor,
                |project| {
                    project.cursor.ripple.enabled = enabled;
                    true
                }
            ));
        }
        let after = serde_json::to_value(&project).unwrap();
        for group in ["background", "camera", "cursor"] {
            assert_eq!(after[group], base[group]);
        }
        let segment = &project.timeline.as_ref().unwrap().style_segments[0];
        assert_eq!(segment.overrides.background.as_ref().unwrap().padding, 30.);
        assert!(segment.overrides.camera.as_ref().unwrap().hide);
        assert!(!segment.overrides.cursor.as_ref().unwrap().ripple.enabled);
    }

    #[test]
    fn style_override_scopes_swap_only_the_group_field_and_restore_exactly() {
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [],
                "zoomSegments": [],
                "styleSegments": [{"start": 1, "end": 5}]
            }
        }))
        .unwrap();
        let base_background = project.background.clone();
        let base_camera = project.camera.clone();
        let base_cursor = project.cursor.clone();
        let mut override_background = project.background.clone();
        override_background.padding = 77.5;
        let mut override_camera = project.camera.clone();
        override_camera.hide = true;
        let mut override_cursor = project.cursor.clone();
        override_cursor.ripple.enabled = !override_cursor.ripple.enabled;
        let segment = &mut project.timeline.as_mut().unwrap().style_segments[0];
        segment.overrides.background = Some(override_background.clone());
        segment.overrides.camera = Some(override_camera.clone());
        segment.overrides.cursor = Some(override_cursor.clone());
        let before = serde_json::to_value(&project).unwrap();
        for group in [
            StyleGroup::Background,
            StyleGroup::Camera,
            StyleGroup::Cursor,
        ] {
            let snapshot = enter_style_override(&mut project, (0, group)).unwrap();
            match group {
                StyleGroup::Background => {
                    assert_eq!(
                        serde_json::to_value(&project.background).unwrap(),
                        serde_json::to_value(&override_background).unwrap()
                    );
                    assert_eq!(
                        serde_json::to_value(&project.camera).unwrap(),
                        serde_json::to_value(&base_camera).unwrap()
                    );
                    assert_eq!(
                        serde_json::to_value(&project.cursor).unwrap(),
                        serde_json::to_value(&base_cursor).unwrap()
                    );
                }
                StyleGroup::Camera => {
                    assert_eq!(
                        serde_json::to_value(&project.background).unwrap(),
                        serde_json::to_value(&base_background).unwrap()
                    );
                    assert_eq!(
                        serde_json::to_value(&project.camera).unwrap(),
                        serde_json::to_value(&override_camera).unwrap()
                    );
                    assert_eq!(
                        serde_json::to_value(&project.cursor).unwrap(),
                        serde_json::to_value(&base_cursor).unwrap()
                    );
                }
                StyleGroup::Cursor => {
                    assert_eq!(
                        serde_json::to_value(&project.background).unwrap(),
                        serde_json::to_value(&base_background).unwrap()
                    );
                    assert_eq!(
                        serde_json::to_value(&project.camera).unwrap(),
                        serde_json::to_value(&base_camera).unwrap()
                    );
                    assert_eq!(
                        serde_json::to_value(&project.cursor).unwrap(),
                        serde_json::to_value(&override_cursor).unwrap()
                    );
                }
            }
            assert_eq!(
                serde_json::to_value(&project).unwrap()["timeline"],
                before["timeline"]
            );
            restore_style_override(&mut project, snapshot);
            assert_eq!(serde_json::to_value(&project).unwrap(), before);
        }
        assert!(enter_style_override(&mut project, (99, StyleGroup::Background)).is_none());
        assert_eq!(serde_json::to_value(&project).unwrap(), before);

        let mut missing = project.clone();
        missing.timeline.as_mut().unwrap().style_segments[0]
            .overrides
            .background = None;
        let missing_before = serde_json::to_value(&missing).unwrap();
        assert!(enter_style_override(&mut missing, (0, StyleGroup::Background)).is_none());
        assert_eq!(serde_json::to_value(&missing).unwrap(), missing_before);
    }
}
