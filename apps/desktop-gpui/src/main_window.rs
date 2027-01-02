//! The main recording window.
//!
//! Every metric here is transcribed from the Tauri implementation
//! (`apps/desktop/src/routes/(window-chrome)/new-main/index.tsx` and its
//! siblings) so the two windows are pixel-comparable. Tailwind classes are
//! quoted next to the values they turn into, because `pl-3` and `gap-2.5` are
//! considerably easier to check against the original than `12.` and `10.`.

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{
    AppContext as _, Context, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Window, div, img,
    prelude::FluentBuilder, px, rgb, svg,
};
use std::{cell::Cell, rc::Rc};

use crate::i18n::tr;
use crate::theme::LocaleFont as _;
use crate::{
    MAIN_WINDOW_WIDTH, app_windows, devices,
    devices::{CameraOption, DeviceSnapshot, DisplayOption, MicrophoneOption, WindowOption},
    feeds::{self, Feeds},
    library::{self, RecordingItem, ScreenshotItem},
    media_access::MediaAccess,
    permissions::OSPermission,
    recording,
    session::{Phase, RecordingSession},
    settings_window::Page,
    sign_in::{SignIn, SignInEvent, SignInOrigin, SignInOutcome},
    target_thumbnails,
    theme::Theme,
    ui,
};
use gpui::{Entity, Task};

/// How long the mode panel's doodles take to draw in. After this they render
/// still, so an open panel stops asking for frames.
const MODE_INFO_DRAW_DURATION: std::time::Duration = std::time::Duration::from_millis(1900);

/// `h-9` on `.cap-window-header`.
const HEADER_HEIGHT: f32 = 36.;
const MODE_PILL_HEIGHT: f32 = 34.;
/// From a mode button's bottom edge to the hover card: past the pill's own
/// padding and the mode caption under it, so the card never covers the name
/// of the mode it describes.
const MODE_HOVER_CARD_OFFSET: f32 = 3. + 4. + 11. + 8.;

/// `h-[42px]` in deviceRowStyles.ts.
const DEVICE_ROW_HEIGHT: f32 = 42.;
/// Space above the logo row. Windows draws a divider under its caption row,
/// so the logo and the mode badge get clear of it there.
pub(crate) const LOGO_ROW_TOP: f32 = if cfg!(not(target_os = "macos")) { 12. } else { 4. };
/// The chevron on the Display, Window and Camera tiles. Three tiles share a
/// row, so it is narrower than a two-column tile's.
const TILE_CHEVRON_WIDTH: f32 = 20.;
const HEADER_BUTTON_SIZE: f32 = 20.;
const HEADER_ICON_SIZE: f32 = 16.;
const HEADER_BUTTON_GAP: f32 = 4.;
/// The label tooltip under a header button, in the app tooltip's look.
const HEADER_TOOLTIP_TEXT: f32 = 12.;
const HEADER_TOOLTIP_PAD_X: f32 = 6.;
const HEADER_TOOLTIP_HEIGHT: f32 = 24.;
const HEADER_TOOLTIP_ARROW_WIDTH: f32 = 12.;
const HEADER_TOOLTIP_ARROW_HEIGHT: f32 = 6.;
/// Between the button and the arrow's tip.
const HEADER_TOOLTIP_OFFSET: f32 = 3.;
/// How far the tooltip slides down from under its button as it opens.
const HEADER_TOOLTIP_SLIDE: f32 = 4.;
/// The closest the bubble comes to a window edge.
const HEADER_TOOLTIP_MARGIN: f32 = 6.;
/// Left group (Editor, Help), then the right-hand actions (Notes, Library,
/// Settings) in visual left-to-right order. Slots index the label tooltip's
/// state.
const HEADER_SLOTS: [(&str, &str); 5] = [
    ("editor", "icons/header-editor.svg"),
    ("help", "icons/circle-help.svg"),
    ("notes", "icons/tile-notes.svg"),
    ("library", "icons/header-library.svg"),
    ("settings", "icons/settings.svg"),
];

fn header_label(slot: usize) -> &'static str {
    match slot {
        0 => tr::main::header::editor(),
        1 => tr::main::header::help(),
        2 => tr::main::header::notes(),
        3 => tr::main::header::library(),
        _ => tr::main::header::settings(),
    }
}
const TILE_LABEL_INSET: f32 = 2.;
const TILE_SHORTCUT_TEXT: f32 = 9.5;

/// Room for a tile's shortcut text between its icon and the tile's right
/// edge, or the chevron on a split tile.
/// A split tile's chip sits in the tile's corner like the others, over the
/// top of the chevron column, so it measures from the tile's edge.
fn tile_shortcut_room(split: bool) -> f32 {
    let tile = (MAIN_WINDOW_WIDTH - 26. - 16.) / 3.;
    let face = if split {
        tile - TILE_CHEVRON_WIDTH
    } else {
        tile
    };
    let icon_right = face / 2. + 10.;
    tile - 5. - icon_right - 3.
}

fn ui_text_width(text: &str, size: f32, window: &Window) -> f32 {
    let mut font = gpui::font(crate::theme::UI_FONT);
    font.weight = FontWeight::MEDIUM;
    font.fallbacks = crate::theme::locale_font_fallbacks(crate::i18n::current());
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(text.to_string().into(), px(size), &[run], None)
            .width,
    )
    .ceil()
}

/// A tile row: 1px border and 8px padding each side, the 20px icon, 4px gap
/// and the 16px label. Rows lay out at their own height; this is only how
/// far the second row folds.
const TILE_ROW_HEIGHT: f32 = 58.;
/// The device block until its first layout: an 18px heading, three 42px rows
/// and the 8px gaps between them.
const BASE_CONTROLS_HEIGHT: f32 = 168.;
const SCREENSHOT_SHORTCUT_ACTIONS: [&str; 3] =
    ["screenshotDisplay", "screenshotWindow", "screenshotArea"];

fn load_screenshot_hotkeys() -> [Option<crate::store::Hotkey>; 3] {
    let raw = crate::store::hotkeys_raw();
    SCREENSHOT_SHORTCUT_ACTIONS
        .map(|action| raw.get(action).and_then(crate::store::hotkey_from_value))
}

fn connected_camera<'a>(
    id: &recording::DeviceOrModelID,
    cameras: &'a [CameraOption],
) -> Option<&'a CameraOption> {
    cameras.iter().find(|camera| match id {
        recording::DeviceOrModelID::DeviceID(id) => camera.device_id == *id,
        recording::DeviceOrModelID::ModelID(model) => camera.model_id.as_ref() == Some(model),
    })
}

fn remembered_camera(id: &recording::DeviceOrModelID, cameras: &[CameraOption]) -> CameraOption {
    connected_camera(id, cameras)
        .cloned()
        .unwrap_or_else(|| CameraOption {
            device_id: match id {
                recording::DeviceOrModelID::DeviceID(id) => id.clone(),
                recording::DeviceOrModelID::ModelID(_) => String::new(),
            },
            model_id: match id {
                recording::DeviceOrModelID::ModelID(model) => Some(model.clone()),
                recording::DeviceOrModelID::DeviceID(_) => None,
            },
            label: String::new(),
            best_format: None,
            formats: Vec::new(),
        })
}

/// A remembered camera that isn't connected has no device name, so its row
/// reads the fallback through the active locale on every render.
pub(crate) fn camera_label(label: &str) -> String {
    if label.is_empty() {
        tr::main::device::fallback_camera().to_string()
    } else {
        label.to_string()
    }
}

fn remembered_microphone(name: &str, microphones: &[MicrophoneOption]) -> MicrophoneOption {
    microphones
        .iter()
        .find(|microphone| microphone.name == name)
        .cloned()
        .unwrap_or_else(|| MicrophoneOption {
            name: name.to_string(),
            sample_rate: None,
            channels: None,
        })
}

fn should_confirm_microphone(connected: Option<bool>, turned_off: bool) -> bool {
    !connected.unwrap_or(turned_off)
}

pub(crate) fn remember_microphone_off(off: bool) {
    if !crate::store::set_recording_microphone_off(off) {
        tracing::warn!("Could not save whether the microphone is off");
    }
}

const LINK_START_DEVICE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecordingInputs {
    Remembered,
    ExplicitLink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkStartDevices {
    Ready,
    Wait,
    NotReady,
}

fn link_start_devices(enumerating: bool, format_pending: bool) -> LinkStartDevices {
    if format_pending {
        LinkStartDevices::NotReady
    } else if enumerating {
        LinkStartDevices::Wait
    } else {
        LinkStartDevices::Ready
    }
}

fn clear_microphone(config: &mut recording::StartConfig) {
    config.microphone = None;
    config.mic_feed = None;
    config.input_readiness.microphone = None;
}

fn skip_disconnected_inputs(
    config: &mut recording::StartConfig,
    devices: &mut DeviceSnapshot,
    fresh_cameras: Option<devices::InputSnapshot>,
    live_preview: Option<&CameraOption>,
    microphone_connected: Option<bool>,
    confirm_without_microphone: bool,
) {
    if let Some(mut cameras) = fresh_cameras {
        if let (devices::InputSnapshot::Cameras(list), Some(selected)) =
            (&mut cameras, live_preview)
            && let Some(id) = &config.camera
            && connected_camera(id, list).is_none()
            && connected_camera(id, std::slice::from_ref(selected)).is_some()
        {
            list.push(selected.clone());
        }
        cameras.install(devices);
    }
    let camera_missing = config
        .camera
        .as_ref()
        .is_some_and(|id| connected_camera(id, &devices.cameras).is_none());
    if camera_missing && !matches!(config.target, ScreenCaptureTarget::CameraOnly) {
        tracing::warn!("Selected camera is not connected, recording without it");
        config.camera = None;
        config.camera_feed = None;
        config.input_readiness.camera = None;
    }
    if microphone_connected == Some(false) && !confirm_without_microphone {
        tracing::warn!("Selected microphone is not connected, recording without it");
        clear_microphone(config);
    } else if microphone_connected == Some(true)
        && let Some(Err(error)) = config
            .input_readiness
            .microphone
            .as_ref()
            .and_then(|ready| ready.peek())
        && recording::is_missing_microphone(error)
    {
        config.input_readiness.microphone = None;
        config.mic_feed = None;
    }
}

fn missing_audio_source(
    config: &recording::StartConfig,
    microphone_connected: Option<bool>,
) -> bool {
    config.target.is_audio_only() && !config.system_audio && microphone_connected != Some(true)
}

fn take_pending_recording_inputs(
    pending: &mut crate::store::RecordingInputSettings,
    enumerating: bool,
    suspended: bool,
) -> Option<crate::store::RecordingInputSettings> {
    if enumerating || suspended || pending.camera_id.is_none() && pending.microphone_name.is_none()
    {
        return None;
    }
    Some(std::mem::take(pending))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Instant,
    Studio,
    Screenshot,
}

fn recording_mode_for(mode: Mode) -> Option<recording::RecordingMode> {
    match mode {
        Mode::Instant => Some(recording::RecordingMode::Instant),
        Mode::Studio => Some(recording::RecordingMode::Studio),
        Mode::Screenshot => None,
    }
}

fn effective_recording_mode(
    preferred: Mode,
    capture: Option<Mode>,
    editor_recording: bool,
) -> Mode {
    if editor_recording {
        Mode::Studio
    } else {
        capture.unwrap_or(preferred)
    }
}

impl Mode {
    /// `cap_recording::RecordingMode`'s serialized spelling -- the value the
    /// store's `recording_settings.mode` holds, shared with the Tauri app.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Instant => "instant",
            Self::Studio => "studio",
            Self::Screenshot => "screenshot",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "instant" => Some(Self::Instant),
            "studio" => Some(Self::Studio),
            "screenshot" => Some(Self::Screenshot),
            _ => None,
        }
    }

    /// `get_current_mode` (`src-tauri/src/tray.rs:355-361`): the stored mode,
    /// falling back to `RecordingMode::default()`, which is Instant.
    pub fn from_store() -> Self {
        crate::store::recording_mode_slug()
            .as_deref()
            .and_then(Self::from_slug)
            .unwrap_or(Self::Instant)
    }

    /// The mode a "Record …" shortcut or tray item records in: this one, or
    /// Studio when this is Screenshot, so a Record command always records.
    pub fn for_recording(self) -> Self {
        match self {
            Self::Screenshot => Self::Studio,
            mode => mode,
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Instant => "icons/instant.svg",
            Self::Studio => "icons/film-cut.svg",
            Self::Screenshot => "icons/screenshot.svg",
        }
    }

    /// `size-4` for instant, `size-[0.9rem]` for the other two.
    pub(crate) fn icon_size(self) -> f32 {
        match self {
            Self::Instant => 16.,
            Self::Studio | Self::Screenshot => 14.4,
        }
    }

    /// `ModeInfoPanel`'s `modeOptions`, which is *not* `MODE_BUTTONS` -- the
    /// hover cards and the info panel describe the modes differently and the
    /// app carries both sets of strings.
    pub fn panel_title(self) -> &'static str {
        match self {
            Self::Instant => "Instant",
            Self::Studio => "Studio",
            Self::Screenshot => "Screenshot",
        }
    }

    /// [`Self::panel_title`] in the UI language. `panel_title` stays English:
    /// it names element ids and log fields.
    pub(crate) fn display_name(self) -> &'static str {
        match self {
            Self::Instant => tr::main::mode::name::instant(),
            Self::Studio => tr::main::mode::name::studio(),
            Self::Screenshot => tr::main::mode::name::screenshot(),
        }
    }

    pub(crate) fn hover_title(self) -> &'static str {
        match self {
            Self::Instant => tr::main::mode::hover::instant(),
            Self::Studio => tr::main::mode::hover::studio(),
            Self::Screenshot => tr::main::mode::hover::screenshot(),
        }
    }

    fn header_title(self) -> &'static str {
        match self {
            Self::Instant => tr::main::mode::header::instant(),
            Self::Studio => tr::main::mode::header::studio(),
            Self::Screenshot => tr::main::mode::header::screenshot(),
        }
    }
}

pub(crate) fn glass_tint(theme: Theme, light: f32, dark: f32) -> Hsla {
    if theme.is_dark() {
        gpui::hsla(0., 0., 1., dark)
    } else {
        gpui::hsla(0., 0., 0., light)
    }
}

pub(crate) fn grouped_list(theme: Theme, rows: Vec<gpui::AnyElement>, inset: f32) -> gpui::Div {
    let count = rows.len();
    let mut group = div()
        .flex()
        .flex_col()
        .w_full()
        .p(px(4.))
        .rounded(px(10.))
        .map(|this| glass_button(this, theme, false));
    for (index, row) in rows.into_iter().enumerate() {
        group = group.child(row);
        if index + 1 < count {
            group = group.child(
                div()
                    .h(px(1.))
                    .ml(px(inset))
                    .mr(px(8.))
                    .bg(glass_tint(theme, 0.08, 0.1)),
            );
        }
    }
    group
}

pub(crate) fn glass_hover(theme: Theme) -> Hsla {
    glass_tint(theme, 0.06, 0.07)
}

pub(crate) fn glass_press(theme: Theme) -> Hsla {
    glass_tint(theme, 0.1, 0.11)
}

fn shadow(color: Hsla, y: f32, blur: f32, spread: f32, inset: bool) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color,
        offset: gpui::point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset,
    }
}

/// A control on the main window's glass, as macOS draws one inside a glass
/// window (`scripts/glass-reference/gallery.swift`): a flat, soft fill with
/// no outline, gradient or lift, since glass does not stack on glass. The
/// selected card takes the accent as a tint.
pub(crate) fn glass_button<E: Styled>(element: E, theme: Theme, selected: bool) -> E {
    let fill = match (selected, theme.is_dark()) {
        (false, false) => gpui::hsla(0., 0., 0., 0.05),
        (false, true) => gpui::hsla(0., 0., 1., 0.08),
        (true, false) => Theme::with_alpha(theme.blue_9, 0.14),
        (true, true) => Theme::with_alpha(theme.blue_9, 0.28),
    };
    // A hairline so the control holds its shape over whatever shows through
    // the window's glass, light or dark.
    let edge = if theme.is_dark() {
        gpui::hsla(0., 0., 1., 0.1)
    } else {
        gpui::hsla(0., 0., 0., 0.08)
    };
    element.bg(fill).border_1().border_color(edge)
}

const LIBRARY_TILE_RADIUS: f32 = 12.;
const LIBRARY_THUMB_RADIUS: f32 = 8.;
const LIBRARY_THUMB_HEIGHT: f32 = 84.;

fn library_tile(tile: gpui::Stateful<gpui::Div>, theme: Theme) -> gpui::Stateful<gpui::Div> {
    tile.flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .p(px(4.))
        .rounded(px(LIBRARY_TILE_RADIUS))
        .map(|this| glass_button(this, theme, false))
        .hover(move |style| style.bg(library_tile_hover(theme)))
}

fn library_tile_hover(theme: Theme) -> Hsla {
    glass_tint(theme, 0.08, 0.12)
}

fn library_thumb_frame(theme: Theme) -> gpui::Div {
    div()
        .relative()
        .w_full()
        .h(px(LIBRARY_THUMB_HEIGHT))
        .rounded(px(LIBRARY_THUMB_RADIUS))
        .overflow_hidden()
        .bg(glass_tint(theme, 0.04, 0.08))
}

/// A hairline over the preview's edge, drawn after it so a light or dark
/// picture still reads as its own panel.
fn library_thumb_rim(theme: Theme) -> gpui::Div {
    div()
        .absolute()
        .inset_0()
        .rounded(px(LIBRARY_THUMB_RADIUS))
        .border_1()
        .border_color(glass_tint(theme, 0.08, 0.1))
}

fn library_placeholder(theme: Theme, icon: &'static str) -> gpui::Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::linear_gradient(
            160.,
            gpui::linear_color_stop(glass_tint(theme, 0.02, 0.04), 0.),
            gpui::linear_color_stop(glass_tint(theme, 0.07, 0.11), 1.),
        ))
        .child(
            div()
                .size(px(34.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(glass_tint(theme, 0.05, 0.1))
                .child(svg().path(icon).size(px(16.)).text_color(theme.gray_10)),
        )
}

fn library_badge(label: impl Into<SharedString>) -> gpui::Div {
    div()
        .absolute()
        .left(px(6.))
        .top(px(6.))
        .rounded_full()
        .bg(black_alpha(0.5))
        .px(px(7.))
        .py(px(2.))
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(gpui::white())
        .child(label.into())
}

fn library_caption(theme: Theme, label: String, subtitle: Option<String>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(px(1.))
        .px(px(4.))
        .pt(px(6.))
        .pb(px(2.))
        .child(
            div()
                .w_full()
                .truncate()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.gray_12)
                .child(label),
        )
        .children(subtitle.map(|subtitle| {
            div()
                .w_full()
                .truncate()
                .text_size(px(11.))
                .text_color(theme.gray_10)
                .child(subtitle)
        }))
}

fn capture_hover_fill(theme: Theme, selected: bool) -> Hsla {
    if selected {
        Theme::with_alpha(theme.blue_9, 0.06)
    } else {
        glass_tint(theme, 0.04, 0.05)
    }
}

fn capture_press_fill(theme: Theme, selected: bool) -> Hsla {
    if selected {
        Theme::with_alpha(theme.blue_9, 0.12)
    } else {
        glass_tint(theme, 0.07, 0.09)
    }
}

struct ModeHoverState<T = Mode> {
    trigger: Option<T>,
    card: Option<T>,
    visible: Option<T>,
}

impl<T> Default for ModeHoverState<T> {
    fn default() -> Self {
        Self {
            trigger: None,
            card: None,
            visible: None,
        }
    }
}

impl<T: Copy + PartialEq> ModeHoverState<T> {
    fn target(&self) -> Option<T> {
        self.trigger.or(self.card)
    }

    fn update(&mut self, mode: T, card: bool, hovered: bool) {
        if !card && hovered && self.card != Some(mode) {
            self.card = None;
        }
        let current = if card {
            &mut self.card
        } else {
            &mut self.trigger
        };
        if hovered {
            *current = Some(mode);
        } else if *current == Some(mode) {
            *current = None;
        }
    }
}

#[derive(IntoElement)]
struct ModeHoverCard {
    mode: Mode,
    theme: Theme,
}

impl gpui::RenderOnce for ModeHoverCard {
    fn render(self, _window: &mut Window, _cx: &mut gpui::App) -> impl IntoElement {
        let theme = self.theme;
        let mode = self.mode;
        let description = match mode {
            Mode::Instant => tr::main::mode::hover::instant_description(),
            Mode::Studio => tr::main::mode::hover::studio_description(),
            Mode::Screenshot => tr::main::mode::hover::screenshot_description(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w(px(240.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme.gray_3)
            .bg(theme.gray_12)
            .text_color(theme.gray_1)
            .shadow_lg()
            .child(div().text_size(px(12.)).child(mode.hover_title()))
            .child(
                div()
                    .text_size(px(10.))
                    .line_height(px(13.75))
                    .text_color(theme.gray_4)
                    .child(description),
            )
            .when(
                mode != Mode::Screenshot || crate::screenshot::hdr_capture_supported(),
                |this| {
                    this.child(
                        div()
                            .id("mode-quality-settings")
                            .group("mode-quality-settings")
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .mx(px(-4.))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .text_size(px(11.))
                            .text_color(theme.gray_4)
                            .hover(|style| style.bg(theme.gray_11).text_color(theme.gray_1))
                            .child(
                                svg()
                                    .path("icons/settings.svg")
                                    .size(px(12.))
                                    .text_color(theme.gray_4)
                                    .group_hover("mode-quality-settings", |style| {
                                        style.text_color(theme.gray_1)
                                    }),
                            )
                            .child(if mode == Mode::Screenshot {
                                tr::settings::screenshots::hdr::label()
                            } else {
                                tr::main::mode::hover::quality_settings()
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                cx.defer(move |cx| {
                                    if mode == Mode::Screenshot {
                                        app_windows::open_settings(Page::Screenshots, cx);
                                    } else {
                                        app_windows::open_quality_settings(mode, cx);
                                    }
                                });
                            }),
                    )
                },
            )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetType {
    Display,
    Window,
    Area,
    CameraOnly,
    AudioOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoteStart {
    OpenLive,
    Record,
}

impl NoteStart {
    fn for_click(has_active: bool) -> Self {
        if has_active {
            Self::OpenLive
        } else {
            Self::Record
        }
    }

    fn for_key() -> Self {
        Self::OpenLive
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceTile {
    Display,
    Window,
    Area,
    Camera,
    Audio,
    Notes,
}

impl SourceTile {
    const ALL: [Self; 6] = [
        Self::Display,
        Self::Window,
        Self::Area,
        Self::Camera,
        Self::Audio,
        Self::Notes,
    ];

    fn target(self) -> Option<TargetType> {
        match self {
            Self::Display => Some(TargetType::Display),
            Self::Window => Some(TargetType::Window),
            Self::Area => Some(TargetType::Area),
            Self::Camera => Some(TargetType::CameraOnly),
            Self::Audio => Some(TargetType::AudioOnly),
            Self::Notes => None,
        }
    }

    fn number_label(self) -> &'static str {
        match self {
            Self::Display => "1",
            Self::Window => "2",
            Self::Area => "3",
            Self::Camera => "4",
            Self::Audio => "5",
            Self::Notes => "6",
        }
    }

    fn for_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|tile| tile.number_label() == key)
    }

    /// Screenshots capture a display, a window or an area; camera-only and
    /// audio-only have nothing to capture as an image.
    fn in_screenshot_mode(self) -> bool {
        matches!(self, Self::Display | Self::Window | Self::Area)
    }

    fn shown(self, screenshot: bool) -> bool {
        !screenshot || self.in_screenshot_mode()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterStep {
    ShowCard,
    Copy,
    Save,
    Upload,
    OpenEditor,
    Pin,
}

/// A screenshot mode that lives outside the main window: its tile runs it,
/// and its shortcut is read from the hotkey store under `store_key`.
#[derive(Clone, Copy)]
pub struct ScreenshotTileHook {
    pub run: fn(&mut gpui::App),
    pub store_key: &'static str,
}

#[derive(Clone, Copy)]
pub struct FreezeHook {
    pub get: fn() -> bool,
    pub set: fn(bool),
}

/// The screenshot features screenshot mode shows when they are built in.
/// Until something registers these, screenshot mode keeps Display, Window
/// and Area only.
#[derive(Clone, Copy)]
pub struct ScreenshotModeHooks {
    /// Scrolling, Text and Timer: the second row and keys 4 to 6.
    pub tiles: [ScreenshotTileHook; 3],
    pub after_capture: fn() -> Vec<AfterStep>,
    pub open_after_capture_settings: fn(&mut gpui::App),
    /// `None` where the screen cannot be frozen.
    pub freeze: Option<FreezeHook>,
    pub open_recent: fn(&mut gpui::App),
}

impl gpui::Global for ScreenshotModeHooks {}

pub fn register_screenshot_mode(hooks: ScreenshotModeHooks, cx: &mut gpui::App) {
    cx.set_global(hooks);
    // Registration can land after the main window first drew screenshot
    // mode, so it reads the hooks' state again now.
    app_windows::reload_main_screenshot_prefs(cx);
}

fn screenshot_mode_hooks(cx: &gpui::App) -> Option<ScreenshotModeHooks> {
    cx.try_global::<ScreenshotModeHooks>().copied()
}

fn after_capture_phrase(steps: &[AfterStep]) -> String {
    let words: Vec<&str> = steps
        .iter()
        .map(|step| match step {
            AfterStep::ShowCard => tr::main::after_capture::show_card(),
            AfterStep::Copy => tr::main::after_capture::copy(),
            AfterStep::Save => tr::main::after_capture::save(),
            AfterStep::Upload => tr::main::after_capture::upload(),
            AfterStep::OpenEditor => tr::main::after_capture::open_editor(),
            AfterStep::Pin => tr::main::after_capture::pin(),
        })
        .collect();
    match words.as_slice() {
        [] => tr::main::after_capture::keep().to_string(),
        [only] => (*only).to_string(),
        [rest @ .., last] => {
            let mut head = rest[0].to_string();
            for word in &rest[1..] {
                head = tr::main::after_capture::list(&head, word);
            }
            tr::main::after_capture::pair(&head, last)
        }
    }
}

/// How long the tile grid takes to change between the full grid and the
/// screenshot row.
const TILE_MORPH: std::time::Duration = std::time::Duration::from_millis(180);

/// 0 is the two-row grid, 1 the single screenshot row.
#[derive(Clone, Copy)]
struct TileMorph {
    from: f32,
    to: f32,
    since: Option<std::time::Instant>,
}

impl TileMorph {
    fn level(&self, now: std::time::Instant) -> (f32, bool) {
        let Some(since) = self.since else {
            return (self.to, false);
        };
        let t = (now.saturating_duration_since(since).as_secs_f32() / TILE_MORPH.as_secs_f32())
            .clamp(0., 1.);
        let eased = 1. - (1. - t).powi(3);
        (self.from + (self.to - self.from) * eased, t < 1.)
    }

    fn aim(&mut self, to: f32, now: std::time::Instant, animate: bool) {
        if self.to == to {
            return;
        }
        self.from = if animate { self.level(now).0 } else { to };
        self.to = to;
        self.since = animate.then_some(now);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TileKeyBlockers {
    text_focused: bool,
    menu_open: bool,
    prompt_open: bool,
    recording: bool,
}

fn tile_for_key(
    keystroke: &gpui::Keystroke,
    held: bool,
    blockers: TileKeyBlockers,
    screenshot: bool,
) -> Option<SourceTile> {
    if held || keystroke.modifiers.modified() || blockers != TileKeyBlockers::default() {
        return None;
    }
    SourceTile::for_key(&keystroke.key).filter(|tile| tile.shown(screenshot))
}

impl TargetType {
    fn label(self) -> &'static str {
        match self {
            Self::Display => "Display",
            Self::Window => "Window",
            Self::Area => "Area",
            Self::CameraOnly => "Camera Only",
            Self::AudioOnly => "Audio Only",
        }
    }

    /// [`Self::label`] in the UI language. `label` stays English: it names
    /// element ids.
    fn display_label(self) -> &'static str {
        match self {
            Self::Display => tr::main::target::display(),
            Self::Window => tr::main::target::window(),
            Self::Area => tr::main::target::area(),
            Self::CameraOnly => tr::main::target::camera(),
            Self::AudioOnly => tr::main::target::audio(),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Display => "icons/screen.svg",
            Self::Window => "icons/window.svg",
            Self::Area => "icons/area.svg",
            Self::CameraOnly => "icons/camera.svg",
            Self::AudioOnly => "icons/tile-audio.svg",
        }
    }

    fn chevron_panel(self) -> Option<Panel> {
        match self {
            Self::Display | Self::Window => Some(Panel::Target(self)),
            Self::CameraOnly => Some(Panel::Device(DeviceMenu::Camera)),
            Self::AudioOnly => Some(Panel::Device(DeviceMenu::Microphone)),
            Self::Area => None,
        }
    }
}

fn device_pick_arms(
    armed_from: Option<TargetType>,
    menu: DeviceMenu,
    picked: bool,
) -> Option<TargetType> {
    armed_from.filter(|target| picked && *target == menu.target())
}

/// Which device picker has taken over the window body, if any.
///
/// Clicking a device row does not open a popup in the Tauri app either: it
/// swaps the whole body for a full-height panel and offers a Back button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceMenu {
    Camera,
    Microphone,
}

fn camera_format_choices(
    formats: Result<Vec<devices::CameraFormat>, String>,
) -> (Vec<DeviceFormat>, Option<String>) {
    let mut choices = vec![DeviceFormat::Camera(Default::default())];
    match formats {
        Ok(formats) => {
            choices.extend(
                formats
                    .into_iter()
                    .map(|format| DeviceFormat::Camera(format.settings())),
            );
            (choices, None)
        }
        Err(error) => (choices, Some(error)),
    }
}

fn direct_screenshot_action(
    target: TargetType,
    wayland: bool,
) -> Option<crate::screenshot_entry::ShotAction> {
    use crate::screenshot_entry::ShotAction;
    match target {
        TargetType::Display => Some(ShotAction::Fullscreen),
        TargetType::Window if wayland => Some(ShotAction::Window),
        _ => None,
    }
}

#[test]
fn wayland_window_tiles_use_the_window_portal_instead_of_the_display_fallback() {
    use crate::screenshot_entry::ShotAction;
    assert_eq!(
        direct_screenshot_action(TargetType::Window, true),
        Some(ShotAction::Window)
    );
    assert_eq!(direct_screenshot_action(TargetType::Window, false), None);
    for wayland in [false, true] {
        assert_eq!(direct_screenshot_action(TargetType::Area, wayland), None);
        assert_eq!(
            direct_screenshot_action(TargetType::Display, wayland),
            Some(ShotAction::Fullscreen)
        );
    }
}

/// The window a picker request is pinned to. The window screenshot picker
/// follows the pointer on every display, so the window auto-selected for
/// recording never narrows it: pinning it would put the picker on that
/// window's display only, and refuse to open once that window has closed.
fn overlay_pinned_window(
    mode: TargetType,
    recording_mode: Mode,
    selected: Option<&scap_targets::WindowId>,
) -> Option<scap_targets::WindowId> {
    match (mode, recording_mode) {
        (TargetType::Window, Mode::Screenshot) => None,
        (TargetType::Window, _) => selected.cloned(),
        _ => None,
    }
}

#[cfg(test)]
mod overlay_pin_tests {
    use std::str::FromStr as _;

    use super::*;

    #[test]
    fn the_window_screenshot_picker_is_never_pinned_to_the_auto_target() {
        let target = scap_targets::WindowId::from_str("42").unwrap();
        assert_eq!(
            overlay_pinned_window(TargetType::Window, Mode::Screenshot, Some(&target)),
            None
        );
        assert_eq!(
            overlay_pinned_window(TargetType::Window, Mode::Studio, Some(&target)),
            Some(target.clone())
        );
        assert_eq!(
            overlay_pinned_window(TargetType::Area, Mode::Studio, Some(&target)),
            None
        );
    }
}

#[cfg(test)]
mod camera_format_choice_tests {
    use super::*;

    #[test]
    fn failed_probe_keeps_automatic_available() {
        let (choices, notice) = camera_format_choices(Err("Camera access denied".into()));
        assert_eq!(choices, vec![DeviceFormat::Camera(Default::default())]);
        assert_eq!(notice.as_deref(), Some("Camera access denied"));
    }

    #[test]
    fn empty_formats_keep_automatic_available() {
        let (choices, notice) = camera_format_choices(Ok(Vec::new()));
        assert_eq!(choices, vec![DeviceFormat::Camera(Default::default())]);
        assert!(notice.is_none());
    }

    #[test]
    fn successful_retry_adds_current_formats_and_clears_error() {
        let format = devices::CameraFormat {
            width: 1280,
            height: 720,
            frame_rate: 60.0,
        };
        let (choices, notice) = camera_format_choices(Ok(vec![format]));
        assert_eq!(
            choices,
            vec![
                DeviceFormat::Camera(Default::default()),
                DeviceFormat::Camera(format.settings())
            ]
        );
        assert!(notice.is_none());
    }
}

fn input_refresh_is_current(
    current_generation: u64,
    current_menu: Option<DeviceMenu>,
    generation: u64,
    menu: DeviceMenu,
) -> bool {
    current_generation == generation && current_menu == Some(menu)
}

/// The target picker takes thumbnail screenshots only while no recording is
/// starting, running or saving: a picker left open behind a hidden main window
/// must not capture alongside the recording. Its target list still refreshes.
fn target_thumbnails_allowed(phase: &Phase) -> bool {
    *phase == Phase::Idle
}

fn input_refresh_scan_allowed(current: bool, visible_idle_and_owned: bool) -> Option<bool> {
    current.then_some(visible_idle_and_owned)
}

#[cfg(test)]
mod input_refresh_tests {
    use super::{
        DeviceMenu, Phase, input_refresh_is_current, input_refresh_scan_allowed,
        target_thumbnails_allowed,
    };

    #[test]
    fn target_picker_thumbnails_pause_outside_an_idle_session() {
        assert!(target_thumbnails_allowed(&Phase::Idle));
        for phase in [
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            assert!(!target_thumbnails_allowed(&phase), "{phase:?}");
        }
    }

    #[test]
    fn hidden_or_busy_picker_pauses_and_resumes_without_a_scan() {
        assert_eq!(input_refresh_scan_allowed(true, false), Some(false));
        assert_eq!(input_refresh_scan_allowed(true, true), Some(true));
        assert_eq!(input_refresh_scan_allowed(false, true), None);
        assert_eq!(input_refresh_scan_allowed(false, false), None);
    }

    #[test]
    fn late_refresh_cannot_replace_a_reopened_picker() {
        assert!(input_refresh_is_current(
            2,
            Some(DeviceMenu::Camera),
            2,
            DeviceMenu::Camera
        ));
        assert!(!input_refresh_is_current(
            3,
            Some(DeviceMenu::Camera),
            2,
            DeviceMenu::Camera
        ));
        assert!(!input_refresh_is_current(2, None, 2, DeviceMenu::Camera));
        assert!(!input_refresh_is_current(
            2,
            Some(DeviceMenu::Microphone),
            2,
            DeviceMenu::Camera
        ));
    }
}

#[derive(Clone, Debug, PartialEq)]
enum DeviceFormatTarget {
    Camera(CameraOption),
    Microphone(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DeviceFormat {
    Camera(cap_recording::feeds::camera::CameraDeviceSettings),
    Microphone(cap_recording::feeds::microphone::MicrophoneDeviceSettings),
}

impl DeviceFormat {
    fn parts(self) -> (String, Option<String>) {
        match self {
            Self::Camera(settings) => {
                match (settings.width, settings.height, settings.frame_rate) {
                    (Some(width), Some(height), Some(rate)) => (
                        format!("{width} × {height}"),
                        Some(format!("{rate:.0} fps")),
                    ),
                    _ => (tr::main::device::format::default().into(), None),
                }
            }
            Self::Microphone(settings) => match (settings.sample_rate, settings.channels) {
                (Some(rate), Some(channels)) => {
                    let channels: String = match channels {
                        1 => tr::main::device::format::mono().into(),
                        2 => tr::main::device::format::stereo().into(),
                        count => tr::main::device::format::channels(usize::from(count)),
                    };
                    (format!("{} kHz", rate as f32 / 1000.), Some(channels))
                }
                _ => (tr::main::device::format::default().into(), None),
            },
        }
    }

    fn label(self) -> String {
        match self {
            Self::Camera(settings) => {
                match (settings.width, settings.height, settings.frame_rate) {
                    (Some(width), Some(height), Some(rate)) => {
                        format!("{width}×{height} @ {rate:.0}fps")
                    }
                    _ => tr::main::device::format::default().into(),
                }
            }
            Self::Microphone(settings) => match (settings.sample_rate, settings.channels) {
                (Some(rate), Some(channels)) => {
                    let channels = match channels {
                        1 => tr::main::device::format::mono().into(),
                        2 => tr::main::device::format::stereo().into(),
                        count => tr::main::device::format::channels(usize::from(count)),
                    };
                    format!("{}kHz {channels}", rate as f32 / 1000.)
                }
                _ => tr::main::device::format::default().into(),
            },
        }
    }
}

struct PendingDeviceFormat {
    target: DeviceFormatTarget,
    format: DeviceFormat,
    epoch: u64,
}

fn complete_format_request(
    pending: &mut Option<PendingDeviceFormat>,
    result: Option<Result<(), String>>,
    still_owned: bool,
    save: impl FnOnce(&DeviceFormatTarget, DeviceFormat) -> bool,
) -> Option<Result<DeviceFormat, String>> {
    let result = result?;
    let pending = pending.take()?;
    if !still_owned {
        return None;
    }
    if let Err(error) = &result
        && matches!(pending.format, DeviceFormat::Microphone(_))
        && crate::recording::is_missing_microphone(error)
    {
        return Some(Err(tr::message::recording::microphone_unavailable().into()));
    }
    Some(result.and_then(|()| {
        if save(&pending.target, pending.format) {
            Ok(pending.format)
        } else {
            Err(tr::main::device::format::save_failed().to_string())
        }
    }))
}

fn save_device_format(target: &DeviceFormatTarget, format: DeviceFormat) -> bool {
    match (target, format) {
        (DeviceFormatTarget::Camera(camera), DeviceFormat::Camera(settings)) => {
            crate::store::set_camera_device_settings(
                &camera.device_id,
                camera.model_id.as_ref(),
                settings,
            )
        }
        (DeviceFormatTarget::Microphone(name), DeviceFormat::Microphone(settings)) => {
            crate::store::set_microphone_device_settings(name, settings)
        }
        _ => false,
    }
}

impl DeviceMenu {
    fn target(self) -> TargetType {
        match self {
            Self::Camera => TargetType::CameraOnly,
            Self::Microphone => TargetType::AudioOnly,
        }
    }

    fn permission(self) -> OSPermission {
        match self {
            Self::Camera => OSPermission::Camera,
            Self::Microphone => OSPermission::Microphone,
        }
    }

    /// Element ids; [`Self::title`] is the label.
    fn id_name(self) -> &'static str {
        match self {
            Self::Camera => "Camera",
            Self::Microphone => "Microphone",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Camera => tr::main::device::camera(),
            Self::Microphone => tr::main::device::microphone(),
        }
    }

    fn none_label(self) -> &'static str {
        match self {
            Self::Camera => tr::main::device::no_camera(),
            Self::Microphone => tr::main::device::no_microphone(),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Camera => "icons/camera.svg",
            Self::Microphone => "icons/tile-audio.svg",
        }
    }

    fn empty_message(self, searching: bool) -> &'static str {
        match (self, searching) {
            (Self::Camera, false) => tr::main::device::no_cameras(),
            (Self::Camera, true) => tr::main::device::no_matching_cameras(),
            (Self::Microphone, false) => tr::main::device::no_microphones(),
            (Self::Microphone, true) => tr::main::device::no_matching_microphones(),
        }
    }
}

/// Whatever has taken over the window body in place of the home screen.
///
/// The Tauri app opens some of these as separate windows (mode info is the
/// 580x340 ModeSelect window) and some as in-place panels. There is only one
/// window here, so they are all panels; the ones that differ are called out
/// in the README's deviations table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// Pick a camera or a microphone.
    Device(DeviceMenu),
    /// Pick which display or which window to capture.
    Target(TargetType),
    /// What the three recording modes do.
    ModeInfo,
    /// The header recordings / screenshots library.
    Library(LibraryKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryKind {
    Recordings,
    Screenshots,
    Notes,
}

impl LibraryKind {
    const ALL: [Self; 3] = [Self::Recordings, Self::Screenshots, Self::Notes];

    fn id(self) -> &'static str {
        match self {
            Self::Recordings => "recordings",
            Self::Screenshots => "screenshots",
            Self::Notes => "notes",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    /// The tab the Library button opens: the one last used, else Recordings.
    fn remembered(state: &crate::store::PersistedState) -> Self {
        state
            .library_tab
            .as_deref()
            .and_then(Self::from_id)
            .unwrap_or(Self::Recordings)
    }

    fn tab_label(self) -> &'static str {
        match self {
            Self::Recordings => tr::main::header::recordings(),
            Self::Screenshots => tr::main::header::screenshots(),
            Self::Notes => tr::main::header::notes(),
        }
    }

    fn settings_page(self) -> Option<Page> {
        match self {
            Self::Recordings => Some(Page::Recordings),
            Self::Screenshots => Some(Page::Screenshots),
            Self::Notes => None,
        }
    }

    fn import_label(self) -> &'static str {
        match self {
            Self::Recordings => tr::main::library::import_recordings(),
            Self::Screenshots => tr::main::library::import_screenshots(),
            Self::Notes => tr::main::library::open_notes(),
        }
    }

    fn empty_title(self) -> &'static str {
        match self {
            Self::Recordings => tr::main::library::no_recordings(),
            Self::Screenshots => tr::main::library::no_screenshots(),
            Self::Notes => tr::main::library::no_notes(),
        }
    }

    fn empty_description(self) -> &'static str {
        match self {
            Self::Recordings => tr::main::library::recordings_description(),
            Self::Screenshots => tr::main::library::screenshots_description(),
            Self::Notes => tr::main::library::notes_description(),
        }
    }

    fn empty_icon(self) -> &'static str {
        match self {
            Self::Recordings => "icons/square-play.svg",
            Self::Screenshots => "icons/image.svg",
            Self::Notes => "icons/notebook.svg",
        }
    }

    fn view_all_label(self) -> &'static str {
        match self {
            Self::Recordings => tr::main::library::view_all_recordings(),
            Self::Screenshots => tr::main::library::view_all_screenshots(),
            Self::Notes => tr::main::library::open_notes(),
        }
    }

    fn no_match(self) -> &'static str {
        match self {
            Self::Recordings => tr::main::library::no_matching_recordings(),
            Self::Screenshots => tr::main::library::no_matching_screenshots(),
            Self::Notes => tr::main::library::no_matching_notes(),
        }
    }
}

enum LibraryItems {
    Recordings(Vec<LibraryRow<RecordingItem>>),
    Screenshots(Vec<LibraryRow<ScreenshotItem>>),
    Notes(Vec<NoteRow>),
}

const LIBRARY_NOTES_LIMIT: usize = 40;

#[derive(Debug, Clone, PartialEq)]
struct NoteRow {
    id: String,
    title: String,
    at: chrono::DateTime<chrono::Utc>,
}

impl NoteRow {
    fn display_title(&self) -> String {
        if self.title.trim().is_empty() {
            tr::documents::untitled().to_string()
        } else {
            self.title.clone()
        }
    }
}

/// Newest first, trash left out, like the notes window's home.
fn recent_notes(library: &cap_meetings::library::Library, limit: usize) -> Vec<NoteRow> {
    let listing = match library.list(&cap_meetings::library::ListFilter::default()) {
        Ok(listing) => listing,
        Err(error) => {
            tracing::warn!(%error, "could not list notes for the library panel");
            return Vec::new();
        }
    };
    newest_notes(listing.docs, limit)
}

fn newest_notes(mut docs: Vec<cap_meetings::library::DocMeta>, limit: usize) -> Vec<NoteRow> {
    docs.retain(|doc| !doc.is_trashed());
    docs.sort_by(|a, b| b.sort_time().cmp(&a.sort_time()));
    docs.truncate(limit);
    docs.into_iter()
        .map(|doc| NoteRow {
            at: doc.sort_time(),
            id: doc.id,
            title: doc.title,
        })
        .collect()
}

struct LibraryRow<T> {
    item: T,
    thumbnail: Option<std::sync::Arc<gpui::RenderImage>>,
    thumbnail_stale: bool,
}

#[derive(Default)]
struct RecordingStartState {
    cancelled: Cell<bool>,
    resolution_prompt: std::cell::OnceCell<crate::upload::bandwidth::Suggestion>,
    dismiss_prompt: Cell<Option<tokio::sync::oneshot::Sender<()>>>,
}

#[derive(Clone)]
pub(crate) struct RecordingStartPermit(Rc<RecordingStartState>);

impl RecordingStartPermit {
    fn prepare(phase: Phase, clean_capture_owned: bool, preparing: bool) -> Result<Self, String> {
        if phase != Phase::Idle || clean_capture_owned || preparing {
            return Err("Another recording or recording preparation owns the inputs".into());
        }
        Ok(Self(Rc::default()))
    }

    fn allows(&self, phase: Phase, clean_capture_owned: bool) -> bool {
        if phase != Phase::Idle
            || clean_capture_owned
            || self
                .0
                .resolution_prompt
                .get()
                .is_some_and(|prompt| !prompt.matches_account(&crate::store::auth_snapshot()))
        {
            self.cancel();
        }
        !self.0.cancelled.get()
    }

    pub(crate) fn is_current(&self, cx: &gpui::App) -> bool {
        self.allows(
            RecordingSession::global(cx).read(cx).phase,
            app_windows::clean_capture_owned(cx),
        )
    }

    fn prompt_cancellation(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (dismiss, cancelled) = tokio::sync::oneshot::channel();
        if self.0.cancelled.get() {
            let _ = dismiss.send(());
        } else {
            self.0.dismiss_prompt.set(Some(dismiss));
        }
        cancelled
    }

    pub(crate) fn cancel(&self) {
        self.0.cancelled.set(true);
        if let Some(dismiss) = self.0.dismiss_prompt.take() {
            let _ = dismiss.send(());
        }
    }

    fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    fn cancel_current(current: &mut Option<Self>) -> bool {
        let Some(permit) = current.take() else {
            return false;
        };
        permit.cancel();
        true
    }
}

/// Instant Mode's sign-in gate, shown here when the overlay's "Sign In To
/// Use" is pressed: the overlays close so the browser is reachable, and they
/// re-open for `kind` once the account is signed in.
struct SignInPrompt {
    kind: TargetType,
    /// The mode a Start shortcut asked for, so signing in carries on in it
    /// without changing the selected mode.
    mode: Option<Mode>,
    error: Option<String>,
}

struct MicrophoneWarning {
    config: recording::StartConfig,
    permit: RecordingStartPermit,
    dont_show_again: bool,
    error: Option<String>,
}

struct QueuedLinkStart<T> {
    config: T,
    permit: RecordingStartPermit,
    _timeout: Task<()>,
}

struct LinkStartSlot<T>(Option<QueuedLinkStart<T>>);

impl<T> Default for LinkStartSlot<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> LinkStartSlot<T> {
    fn queue(&mut self, config: T, permit: RecordingStartPermit, timeout: Task<()>) {
        self.0 = Some(QueuedLinkStart {
            config,
            permit,
            _timeout: timeout,
        });
    }

    fn take(&mut self) -> Option<(T, RecordingStartPermit)> {
        self.0.take().map(|queued| (queued.config, queued.permit))
    }

    fn expire(&mut self, permit: &RecordingStartPermit) -> bool {
        if !self
            .0
            .as_ref()
            .is_some_and(|queued| queued.permit.same(permit))
        {
            return false;
        }
        self.0 = None;
        true
    }

    fn clear(&mut self) {
        self.0 = None;
    }
}

pub struct MainWindow {
    pub(crate) theme: Theme,
    mode: Mode,
    /// The mode the shortcut or tray item that opened the picker asked for,
    /// in place of `mode` until that capture ends, the picker is dismissed,
    /// or the user arms it or picks a mode themselves. Those commands name
    /// what they capture; `mode` stays the user's own pick.
    capture_mode: Option<Mode>,
    mode_hover: ModeHoverState,
    mode_hover_task: Option<Task<()>>,
    mode_hover_bounds: [Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>; 3],
    pub(crate) target: Option<TargetType>,
    /// The device list was opened from the Camera or Audio tile's chevron, so
    /// a device picked there also arms that tile, the way picking a display or
    /// a window from theirs does.
    arm_target_on_pick: Option<TargetType>,
    /// Camera or Audio, armed when screenshot mode hid it; armed again when
    /// the grid comes back.
    screenshot_hidden_target: Option<TargetType>,
    tile_morph: TileMorph,
    tile_morph_level: f32,
    tile_morph_started: bool,
    /// The camera, microphone and system audio block's laid-out height, so
    /// screenshot mode can fold it away and shrink the window by as much.
    base_controls_height: Rc<Cell<f32>>,
    /// Screenshot mode's "After a screenshot" rows and tile shortcut chips,
    /// read from the store and refreshed when Settings changes them.
    post_screenshot: crate::screenshot_card::settings::AfterCapture,
    screenshot_hotkeys: [Option<crate::store::Hotkey>; 3],
    /// Read through [`ScreenshotModeHooks`] when they are registered.
    extra_hotkeys: [Option<crate::store::Hotkey>; 3],
    after_steps: Vec<AfterStep>,
    freeze_on: bool,
    /// Whether the hooks' state has been read since they registered; they
    /// can register after the window first draws.
    screenshot_hooks_loaded: bool,
    /// Per tile (Display, Window, Area, Scrolling, Text, Timer): whether its
    /// shortcut fits beside the icon. One that does not goes in the tooltip.
    shortcut_fits: [bool; 6],
    shortcut_text_widths: std::collections::HashMap<String, f32>,
    pub(crate) devices: DeviceSnapshot,
    camera: Option<CameraOption>,
    camera_id: Option<recording::DeviceOrModelID>,
    camera_picture_restored: bool,
    microphone: Option<MicrophoneOption>,
    microphone_level: Entity<ui::MicrophoneLevel>,
    device_microphone_level: Entity<ui::MicrophoneLevel>,
    pending_device_restore: crate::store::RecordingInputSettings,
    device_restore_suspended: bool,
    device_format_target: Option<DeviceFormatTarget>,
    device_formats: Option<Result<Vec<DeviceFormat>, String>>,
    device_format_value: Option<DeviceFormat>,
    device_format_generation: u64,
    /// Cameras whose formats were asked for in the background. Windows lists
    /// cameras without opening them, so their formats load when the camera
    /// menu opens.
    camera_format_loads: std::collections::HashSet<String>,
    device_format_pending: Option<PendingDeviceFormat>,
    device_format_notice: Option<String>,
    system_audio: bool,
    /// The recording settings popover beside the system audio switch, with
    /// what it shows, while open.
    recording_options: Option<crate::recording_options::Options>,
    recording_options_cog: crate::recording_options::CogBounds,
    /// The header's app menu: About, Check for updates and Quit, which the
    /// macOS menu bar holds and gpui on Linux never draws.
    #[cfg(target_os = "linux")]
    app_menu: crate::linux_app_menu::HeaderMenu,
    /// Which display/window is selected for each split target.
    selected_display: Option<DisplayOption>,
    selected_window: Option<WindowOption>,
    pub(crate) panel: Option<Panel>,
    mode_info_opened_at: std::time::Instant,
    pub(crate) mode_info_preview: Option<Mode>,
    pub(crate) mode_info_focus: [gpui::FocusHandle; 3],
    /// The window root. Keys only reach the root's handlers (Escape, the
    /// tile numbers) while focus is somewhere inside it.
    focus: gpui::FocusHandle,
    header_label: ui::hover_label::HoverLabel,
    header_frame: Option<ui::hover_label::Frame>,
    header_geometry: [ui::hover_label::Geometry; HEADER_SLOTS.len()],
    header_pointer: Option<usize>,
    header_reduce_motion: bool,
    header_focus: [gpui::FocusHandle; HEADER_SLOTS.len()],
    header_label_widths: std::collections::HashMap<&'static str, f32>,
    header_button_bounds: [Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>; HEADER_SLOTS.len()],
    window_width: f32,
    window_corner_radius: f32,
    pub(crate) mode_info_focused: Option<Mode>,
    /// Live filter text for the device and target panels -- a mirror of
    /// `search_input`'s value, kept as a plain `String` because every list in
    /// the panel filters against it from a `&self` method.
    search: String,
    /// The real field. `ui::TextInputState` owns the caret, the selection and
    /// the clipboard; this window owns what Escape means.
    search_input: Entity<ui::TextInputState>,
    _search_events: gpui::Subscription,
    /// True until the background enumeration has reported back, so the panel can
    /// say "Loading..." rather than "No cameras found".
    pub(crate) enumerating: bool,
    /// The app-wide recording session; the lifecycle itself lives there so the
    /// controls bar window can drive the same recording.
    pub(crate) session: Entity<RecordingSession>,
    checking_storage: bool,
    deep_link_start: Option<RecordingStartPermit>,
    queued_link_start: LinkStartSlot<recording::StartConfig>,
    microphone_warning: Option<MicrophoneWarning>,
    sign_in_prompt: Option<SignInPrompt>,
    copied_error: Option<String>,
    #[cfg(target_os = "linux")]
    screenshot_retry: Option<ScreenshotRetry>,
    /// Header recordings / screenshots panel. Scanned only while that panel
    /// is open so a large library is not walked on every home paint.
    library: Option<LibraryItems>,
    library_kind: LibraryKind,
    library_task: Option<gpui::Task<()>>,
    incomplete_recording: Option<library::IncompleteRecordingItem>,
    recovery_error: Option<String>,
    recovery_pending: bool,
    recovery_scan_task: Option<Task<()>>,
    recovery_action_task: Option<Task<()>>,
    plan: PlanBadge,
    /// Display/window thumbnails and app icons for the target cards. See
    /// `target_thumbnails::ThumbnailCache` for why this is per-view rather
    /// than an app global.
    thumbnails: target_thumbnails::ThumbnailCache,
    /// The in-flight capture sweep for each kind. Assigning over one drops the
    /// previous, which aborts its tokio task; the `*_inflight` flags on the
    /// cache are what actually stop refreshes stacking.
    display_thumbnail_task: Option<gpui::Task<()>>,
    window_thumbnail_task: Option<gpui::Task<()>>,
    /// The `staleTime: 5_000` re-read of the cheap target list that runs while
    /// a target panel is open, and nothing else. Dropped by `close_panel`.
    target_poll_task: Option<gpui::Task<()>>,
    input_poll_task: Option<gpui::Task<()>>,
    input_poll_generation: u64,
    input_enumeration_gate: devices::InputEnumerationGate,
    /// `scheduleTargetListPrewarm` (`new-main/index.tsx:1897-1965`).
    prewarm_task: Option<gpui::Task<()>>,
    pub(crate) keyboard_nav: bool,
    _keyboard_nav: gpui::Subscription,
    pub(crate) meeting_row: crate::meetings_ui::main_row::MeetingRow,
}

/// `createLicenseQuery` (`utils/queries.ts:257-273`): pro from the auth
/// plan first, then a commercial license, then personal.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PlanBadge {
    Personal,
    Pro,
    Commercial,
}

impl PlanBadge {
    fn current() -> Self {
        if crate::store::auth_snapshot().is_upgraded() {
            Self::Pro
        } else if crate::store::commercial_license().is_some() {
            Self::Commercial
        } else {
            Self::Personal
        }
    }
}

#[cfg(target_os = "macos")]
fn window_corner_radius(_window: &Window) -> f32 {
    16.
}

#[cfg(target_os = "linux")]
fn window_corner_radius(window: &Window) -> f32 {
    if crate::platform::linux_window_has_alpha(window) {
        16.
    } else {
        0.
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn window_corner_radius(_window: &Window) -> f32 {
    0.
}

impl MainWindow {
    pub fn new(
        session: Entity<RecordingSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        crate::theme::bind_window(window, cx);
        window.on_window_should_close(cx, |_, cx| {
            // The custom Windows X hides to the tray; native close requests must still quit.
            #[cfg(target_os = "windows")]
            cx.defer(|cx| crate::menus::quit(crate::menus::QuitSource::MainWindowClose, cx));
            #[cfg(not(target_os = "windows"))]
            cx.defer(app_windows::request_close_main);
            false
        });
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.clear_mode_hover();
            } else {
                MediaAccess::global(cx).update(cx, |access, cx| access.refresh(cx));
                // Settings may have changed the screenshot choices or
                // shortcuts while this window was in the background.
                this.reload_screenshot_prefs(cx);
            }
            #[cfg(target_os = "windows")]
            if window.is_window_active() && !this.devices.displays.is_empty() {
                this.schedule_target_prewarm(window, cx);
            }
            cx.notify();
        })
        .detach();
        let theme = Theme::for_window(window, cx, true);
        let mut previous_phase = Phase::Idle;
        cx.observe_in(&session, window, move |this, session, window, cx| {
            let phase = session.read(cx).phase;
            if phase != Phase::Idle {
                this.cancel_deep_link_start();
                this.clear_mode_hover();
            }
            if phase == Phase::Idle && previous_phase != Phase::Idle {
                this.end_capture_mode(cx);
                this.scan_incomplete_recordings(window, cx, std::time::Duration::ZERO);
                let notice = {
                    let session = session.read(cx);
                    session
                        .storage_notice
                        .clone()
                        .map(|notice| (tr::main::storage::title(), notice))
                        .or_else(|| {
                            session.capture_source_lost.then(|| {
                                (
                                    tr::dialog::capture::source_lost_title(),
                                    tr::dialog::capture::source_lost().into(),
                                )
                            })
                        })
                        .or_else(|| {
                            session.screen_stopped_updating.map(|at| {
                                (
                                    tr::dialog::capture::stopped_updating_title(),
                                    tr::dialog::capture::stopped_updating(
                                        crate::editor_timeline::format_time(at.as_secs_f64()),
                                    ),
                                )
                            })
                        })
                };
                let still_saving = notice.is_none() && session.read(cx).recording_still_saving;
                #[cfg(not(windows))]
                debug_assert!(!still_saving);
                #[cfg(windows)]
                if still_saving {
                    let (title, message) = if session.read(cx).recording_save_stalled {
                        (
                            tr::dialog::saving::stalled_title(),
                            tr::dialog::saving::stalled(),
                        )
                    } else {
                        (
                            tr::dialog::saving::title(),
                            tr::dialog::saving::in_background(),
                        )
                    };
                    // Shown in the window: a native dialog can stall the
                    // window while the earlier recording is still being written.
                    let main = cx.global::<app_windows::AppWindows>().main;
                    cx.spawn(async move |_, cx| {
                        let response = cx.update(|cx| {
                            app_windows::show_main_window(cx);
                            cx.activate(true);
                            main.update(cx, |_, window, cx| {
                                crate::editor_modal::informational_alert(title, message, window, cx)
                            })
                        });
                        if let Ok(response) = response {
                            let _ = response.await;
                        }
                    })
                    .detach();
                }
                if let Some((title, notice)) = notice {
                    let main = cx.global::<app_windows::AppWindows>().main;
                    cx.spawn(async move |_, cx| {
                        let receiver = cx.update(|cx| {
                            app_windows::show_main_window(cx);
                            cx.activate(true);
                            main.update(cx, |_, window, cx| {
                                window.prompt(
                                    gpui::PromptLevel::Warning,
                                    title,
                                    Some(&notice),
                                    &[gpui::PromptButton::cancel(tr::common::ok())],
                                    cx,
                                )
                            })
                        });
                        if let Ok(receiver) = receiver {
                            let _ = receiver.await;
                        }
                    })
                    .detach();
                }
            }
            previous_phase = phase;
            cx.notify();
        })
        .detach();

        // Track the app-scoped feeds: the camera bubble's close button
        // deselects the camera there, and this window's selection has to
        // follow. Repaints are gated to what is actually visible.
        let feeds = Feeds::global(cx);
        let mic_level = feeds.read(cx).mic_level().clone();
        let microphone_level = cx.new(|cx| {
            ui::MicrophoneLevel::new(
                ui::MicrophoneLevelKind::CaptureButton,
                &mic_level,
                window,
                cx,
            )
        });
        let device_microphone_level = cx.new(|cx| {
            ui::MicrophoneLevel::new(ui::MicrophoneLevelKind::DeviceRow, &mic_level, window, cx)
        });
        cx.observe(&feeds, |this: &mut Self, feeds, cx| {
            let feeds = feeds.read(cx);
            if feeds.camera_picture.is_some() {
                this.pending_device_restore.camera_id = None;
            }
            let camera_id = feeds.camera.as_ref().map(|camera| &camera.id);
            let camera_changed = this.camera_id.as_ref() != camera_id;
            if camera_changed {
                this.pending_device_restore.camera_id = None;
                this.camera_id = camera_id.cloned();
                this.camera = feeds.camera.as_ref().map(|selected| {
                    let mut camera = remembered_camera(&selected.id, &this.devices.cameras);
                    camera.label = selected.label.clone();
                    camera
                });
                if !crate::store::set_recording_camera_id(this.camera_id.as_ref()) {
                    tracing::warn!("Could not save the selected camera");
                }
            }
            let microphone_changed = this.microphone.as_ref().map(|microphone| &microphone.name)
                != feeds.microphone.as_ref();
            if microphone_changed {
                this.pending_device_restore.microphone_name = None;
                this.microphone = feeds
                    .microphone
                    .as_deref()
                    .map(|name| remembered_microphone(name, &this.devices.microphones));
                if !crate::store::set_recording_microphone_name(feeds.microphone.as_deref()) {
                    tracing::warn!("Could not save the selected microphone");
                }
            }
            let format_result =
                this.device_format_pending
                    .as_ref()
                    .and_then(|pending| match pending.format {
                        DeviceFormat::Camera(_) => feeds.camera_configuration_result(pending.epoch),
                        DeviceFormat::Microphone(_) => {
                            feeds.microphone_configuration_result(pending.epoch)
                        }
                    });
            if camera_changed || microphone_changed || matches!(this.panel, Some(Panel::Device(_)))
            {
                cx.notify();
            }
            this.finish_device_format_change(format_result, cx);
        })
        .detach();

        // Enumeration hits AVFoundation and the window server, so it must not
        // run on the main thread -- doing it inline here costs ~180ms of a
        // blank window on this machine, and more on a machine with more
        // capture devices.

        // The filter field. Constructing it here (rather than lazily, per
        // panel) is what lets one focus handle survive a panel change, and the
        // blur listener inside `TextInputState` needs a `&mut Window` anyway.
        let search_input = cx.new(|cx| ui::TextInputState::single_line(window, cx));
        let search_events = cx.subscribe(&search_input, Self::on_search_event);

        let media = MediaAccess::global(cx);
        let mut media_allowed = (
            media.read(cx).allowed(OSPermission::Camera),
            media.read(cx).allowed(OSPermission::Microphone),
        );
        cx.observe(&media, move |this: &mut Self, media, cx| {
            let allowed = (
                media.read(cx).allowed(OSPermission::Camera),
                media.read(cx).allowed(OSPermission::Microphone),
            );
            // A grant that lands after a device was picked (the prompt
            // answered, or the switch flipped in System Settings) retries
            // that device instead of leaving its failed start behind.
            if allowed.0 && !media_allowed.0 && this.camera.is_some() {
                let (camera, id) = (this.camera.clone(), this.camera_id.clone());
                this.apply_camera_selection(camera, id, cx);
            }
            if allowed.1 && !media_allowed.1 && this.microphone.is_some() {
                let microphone = this.microphone.clone();
                this.apply_microphone_selection(microphone, cx);
            }
            media_allowed = allowed;
            cx.notify();
        })
        .detach();

        let sign_in = SignIn::global(cx);
        cx.observe(&sign_in, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&sign_in, |this, _, event, cx| {
            let SignInEvent::Finished { origin, outcome } = event else {
                return;
            };
            let Some(prompt) = this.sign_in_prompt.as_mut() else {
                return;
            };
            match outcome {
                SignInOutcome::SignedIn => {
                    let (kind, mode) = (prompt.kind, prompt.mode);
                    this.sign_in_prompt = None;
                    let session = this.session.read(cx);
                    if session.phase == Phase::Idle && session.editor_recording_target().is_none() {
                        this.arm_overlay_in(kind, mode, cx);
                    }
                }
                SignInOutcome::Failed(error) if matches!(origin, SignInOrigin::Overlay(_)) => {
                    prompt.error = Some(error.clone());
                }
                SignInOutcome::TimedOut if matches!(origin, SignInOrigin::Overlay(_)) => {
                    prompt.error = Some(tr::main::sign_in::timed_out().into());
                }
                _ => {}
            }
            cx.notify();
        })
        .detach();

        let keyboard_nav = ui::keyboard_nav::install(window, cx, Self::keyboard_nav_blocked);
        let meeting_row = crate::meetings_ui::main_row::MeetingRow::new(cx);
        let window_corner_radius = window_corner_radius(window);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        Self {
            theme,
            // `rawOptions.mode` -- the recording mode is a persisted setting,
            // and the tray's mode picker writes the same key, so the
            // window has to start where the store left it rather than at a
            // hardcoded Instant.
            mode: Mode::from_store(),
            capture_mode: None,
            mode_hover: ModeHoverState::default(),
            mode_hover_task: None,
            #[cfg(target_os = "linux")]
            app_menu: crate::linux_app_menu::HeaderMenu::new(cx),
            mode_hover_bounds: std::array::from_fn(|_| Rc::new(Cell::new(None))),
            target: None,
            arm_target_on_pick: None,
            screenshot_hidden_target: None,
            tile_morph: TileMorph {
                from: 0.,
                to: 0.,
                since: None,
            },
            tile_morph_level: 0.,
            tile_morph_started: false,
            base_controls_height: Rc::new(Cell::new(BASE_CONTROLS_HEIGHT)),
            post_screenshot: crate::screenshot_card::settings::Settings::load().after,
            screenshot_hotkeys: load_screenshot_hotkeys(),
            extra_hotkeys: [None, None, None],
            after_steps: Vec::new(),
            freeze_on: false,
            screenshot_hooks_loaded: false,
            shortcut_fits: [true; 6],
            shortcut_text_widths: std::collections::HashMap::new(),
            devices: DeviceSnapshot::default(),
            camera: None,
            camera_id: None,
            camera_picture_restored: false,
            microphone: None,
            microphone_level,
            device_microphone_level,
            pending_device_restore: crate::store::RecordingInputSettings::load(),
            device_restore_suspended: false,
            device_format_target: None,
            device_formats: None,
            device_format_value: None,
            device_format_generation: 0,
            camera_format_loads: Default::default(),
            device_format_pending: None,
            device_format_notice: None,
            system_audio: crate::store::recording_system_audio(),
            recording_options: None,
            recording_options_cog: Default::default(),
            selected_display: None,
            selected_window: None,
            panel: None,
            mode_info_opened_at: std::time::Instant::now(),
            mode_info_preview: None,
            mode_info_focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            mode_info_focused: None,
            search: String::new(),
            search_input,
            _search_events: search_events,
            enumerating: true,
            session,
            checking_storage: false,
            deep_link_start: None,
            queued_link_start: LinkStartSlot::default(),
            microphone_warning: None,
            sign_in_prompt: None,
            copied_error: None,
            #[cfg(target_os = "linux")]
            screenshot_retry: None,
            library: None,
            library_kind: LibraryKind::remembered(&crate::store::load()),
            library_task: None,
            incomplete_recording: None,
            recovery_error: None,
            recovery_pending: false,
            recovery_scan_task: None,
            recovery_action_task: None,
            plan: PlanBadge::current(),
            thumbnails: target_thumbnails::ThumbnailCache::default(),
            display_thumbnail_task: None,
            window_thumbnail_task: None,
            target_poll_task: None,
            input_poll_task: None,
            input_poll_generation: 0,
            input_enumeration_gate: devices::InputEnumerationGate::default(),
            prewarm_task: None,
            keyboard_nav: false,
            _keyboard_nav: keyboard_nav,
            meeting_row,
            focus,
            header_label: ui::hover_label::HoverLabel::new(std::time::Instant::now()),
            header_frame: None,
            header_geometry: [ui::hover_label::Geometry {
                center: 0.,
                width: 0.,
            }; HEADER_SLOTS.len()],
            header_pointer: None,
            header_reduce_motion: false,
            header_focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            header_label_widths: std::collections::HashMap::new(),
            header_button_bounds: std::array::from_fn(|_| Rc::new(Cell::new(None))),
            window_width: 0.,
            window_corner_radius,
        }
    }

    fn keyboard_nav_blocked(&self, cx: &gpui::App) -> bool {
        self.session.read(cx).phase != Phase::Idle
            || self.microphone_warning.is_some()
            || self.sign_in_prompt.is_some()
            || self.idle_error(cx).is_some()
            || app_windows::clean_capture_pending(cx)
    }

    /// Kick off device enumeration.
    ///
    /// Deliberately *not* called from `new`. `new` runs inside `open_window`'s
    /// builder closure, before the window is fully constructed, and a task
    /// spawned there resolves against a window whose invalidator is not yet
    /// wired to the platform window -- the update runs, the model updates, and
    /// no frame is ever scheduled, so the panels stay on "Loading..." until
    /// some unrelated event forces a redraw. Calling this once the window
    /// handle exists is what makes the refresh land.
    pub fn start_enumeration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async { DeviceSnapshot::enumerate() })
                .await;

            this.update_in(cx, |this, window, cx| {
                tracing::info!(
                    cameras = snapshot.cameras.len(),
                    microphones = snapshot.microphones.len(),
                    displays = snapshot.displays.len(),
                    windows = snapshot.windows.len(),
                    "enumerated capture devices"
                );
                this.devices = snapshot;
                this.enumerating = false;

                this.restore_recording_inputs(cx);
                this.resume_queued_link_start(cx);

                // `CAP_GPUI_AUTO_CAMERA=1`: select the first camera the way a
                // click would -- the automated check drives the preview window
                // this way because synthetic clicks are dropped.
                if std::env::var("CAP_GPUI_AUTO_CAMERA").is_ok_and(|v| v == "1")
                    && this.camera.is_none()
                    && let Some(first) = this.devices.cameras.first().cloned()
                {
                    tracing::info!(camera = %first.label, "auto-selecting camera");
                    this.set_camera_selection(Some(first), cx);
                }
                if std::env::var("CAP_GPUI_AUTO_MIC").is_ok_and(|value| value == "1")
                    && this.microphone.is_none()
                {
                    let selected =
                        cap_recording::feeds::microphone::MicrophoneFeed::default_device()
                            .and_then(|(name, _, _)| {
                                this.devices
                                    .microphones
                                    .iter()
                                    .find(|microphone| microphone.name == name)
                                    .cloned()
                            })
                            .or_else(|| this.devices.microphones.first().cloned());
                    if let Some(microphone) = selected {
                        tracing::info!(microphone = %microphone.name, "auto-selecting microphone");
                        this.set_microphone_selection(Some(microphone), cx);
                    }
                }
                // `CAP_GPUI_AUTO_PANEL=display|window|camera|microphone|
                // recordings|screenshots|modes`: open that panel the way a click
                // does. Same reason as `CAP_GPUI_AUTO_CAMERA` above -- the
                // chrome screenshots need the panel on screen and synthetic
                // clicks are dropped.
                match std::env::var("CAP_GPUI_AUTO_PANEL").as_deref() {
                    Ok("display") => {
                        this.open_panel(Panel::Target(TargetType::Display), window, cx)
                    }
                    Ok("window") => this.open_panel(Panel::Target(TargetType::Window), window, cx),
                    Ok("camera") => this.open_panel(Panel::Device(DeviceMenu::Camera), window, cx),
                    Ok("microphone") => {
                        this.open_panel(Panel::Device(DeviceMenu::Microphone), window, cx)
                    }
                    Ok("recordings") => {
                        this.open_panel(Panel::Library(LibraryKind::Recordings), window, cx)
                    }
                    Ok("screenshots") => {
                        this.open_panel(Panel::Library(LibraryKind::Screenshots), window, cx)
                    }
                    Ok("notes") => this.open_panel(Panel::Library(LibraryKind::Notes), window, cx),
                    Ok("modes") => this.open_panel(Panel::ModeInfo, window, cx),
                    _ => {}
                }
                // `if (!targetMode) scheduleTargetListPrewarm()` on
                // `main-window-ready` (`new-main/index.tsx:2528`) -- the point
                // where the window has its lists and can afford background
                // work. Here that point is enumeration landing.
                this.schedule_target_prewarm(window, cx);
                cx.notify();
            })
            .unwrap_or_else(|error| tracing::error!("device enumeration update failed: {error:#}"));
        })
        .detach();
    }

    // -- Target thumbnails (`thumbnails/mod.rs` + the queries around it) -----

    fn target_prewarm_allowed(&self, window: &Window, cx: &Context<Self>) -> bool {
        let visible = if cfg!(target_os = "macos") {
            crate::platform::window_is_visible(window)
        } else {
            window.is_window_active()
        };
        self.session.read(cx).phase == Phase::Idle
            && visible
            && !crate::app_windows::onboarding_is_open(cx)
            && crate::store::has_completed_startup()
            && crate::store::has_completed_onboarding()
    }

    fn schedule_target_prewarm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.target_prewarm_allowed(window, cx) || !self.thumbnails.take_prewarm() {
            return;
        }

        self.prewarm_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(target_thumbnails::PREWARM_DELAY)
                .await;

            // Displays first, then windows -- the source's two awaited
            // `prefetchQuery` calls, in that order. Each sweep re-lists, so the
            // separate cheap-list prefetch it opens with is already covered.
            for kind in [TargetType::Display, TargetType::Window] {
                let Ok(sweep) = this.update_in(cx, |this, window, cx| {
                    if this.target_prewarm_allowed(window, cx) {
                        this.start_capture(kind, window, cx)
                    } else {
                        None
                    }
                }) else {
                    return;
                };
                if let Some(sweep) = sweep {
                    sweep.await;
                }
            }
        }));
    }

    /// Install a fresh cheap list without disturbing the thumbnails already on
    /// screen: reconciliation is by id, so a target that is still there keeps
    /// its image and only targets that went away are evicted. Blanking the
    /// cache on every 5s tick would make the grid flicker once per poll.
    fn install_target_lists(
        &mut self,
        targets: devices::TargetSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.install_displays(targets.displays, window, cx);
        self.install_windows(targets.windows, window, cx);
    }

    fn install_displays(
        &mut self,
        displays: Vec<DisplayOption>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dropped = self.thumbnails.retain_displays(&displays);
        let changed = self.devices.install_displays(displays) || !dropped.is_empty();
        for image in dropped {
            let _ = window.drop_image(image);
        }
        if changed {
            cx.notify();
        }
    }

    fn install_windows(
        &mut self,
        windows: Vec<WindowOption>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dropped = self.thumbnails.retain_windows(&windows);
        let changed = self.devices.install_windows(windows) || !dropped.is_empty();
        for image in dropped {
            let _ = window.drop_image(image);
        }
        if changed {
            cx.notify();
        }
    }

    /// Start one capture sweep, or return `None` because one is already in
    /// flight -- the `fetchStatus !== "idle"` guard on the source's refetch
    /// effects (`new-main/index.tsx:2626, 2635`). Refreshes never stack.
    ///
    /// The returned task is handed to the caller rather than stored, because
    /// the prewarm has to *await* the display sweep before starting the window
    /// sweep (`prefetchQuery` displays, then `prefetchQuery` windows) while the
    /// panel poll just parks it in a field.
    ///
    /// Everything expensive happens off the main thread: the enumeration, the
    /// ScreenCaptureKit capture (tokio, because the cidre future needs a
    /// reactor) and the RGBA-to-`RenderImage` swap all run inside the spawned
    /// task; the entity update only swaps `Arc`s.
    fn start_capture(
        &mut self,
        kind: TargetType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        if target_thumbnails::captures_paused() {
            return None;
        }
        match kind {
            TargetType::Display => {
                if self.thumbnails.display_inflight() {
                    return None;
                }
                self.thumbnails.set_display_inflight(true);

                let (events_tx, events) = flume::unbounded();
                // The tokio handle rides along in the returned task so that
                // dropping the task tears the sweep down: the `flume` receiver
                // goes with it and the sweep's next `send` fails, which is what
                // actually stops it (see `run_capture` -- the capture itself is
                // on a blocking thread and cannot be aborted mid-screenshot).
                let capture = gpui_tokio::Tokio::spawn(cx, async move {
                    target_thumbnails::capture_displays(events_tx).await;
                });

                Some(cx.spawn_in(window, async move |this, cx| {
                    let _capture = capture;
                    let mut swept = None;
                    while let Ok(first) = events.recv_async().await {
                        let mut batch = vec![first];
                        batch.extend(events.try_iter());
                        for event in &batch {
                            if let target_thumbnails::DisplayEvent::Listed(list) = event {
                                swept = Some(target_thumbnails::display_signature(list));
                            }
                        }
                        if this
                            .update_in(cx, |this, window, cx| {
                                this.apply_display_events(batch, window, cx)
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    // The channel closing is the sweep finishing, which is when
                    // the Tauri query resolves and
                    // `setDisplayThumbnailsSignature` runs
                    // (`new-main/index.tsx:2617-2620`). Committing the
                    // signature at `Listed` time instead would mark a sweep
                    // that never landed as up to date. Likewise a sweep that a
                    // capture hang cut short: it stays stale so the picker
                    // retries it once the pause lifts.
                    this.update(cx, |this, cx| {
                        if let Some(signature) = swept
                            && !target_thumbnails::captures_paused()
                        {
                            this.thumbnails.set_display_signature(signature);
                        }
                        this.thumbnails.set_display_inflight(false);
                        // In-process SCK screenshot sweeps can provoke the
                        // macOS 26 style-mask mutation on the main window
                        // while it is visible (prewarm at launch, panel-open
                        // refreshes) -- re-assert the borderless mask.
                        crate::app_windows::heal_main_window_style(cx);
                    })
                    .ok();
                }))
            }
            TargetType::Window => {
                if self.thumbnails.window_inflight() {
                    return None;
                }
                self.thumbnails.set_window_inflight(true);

                let (events_tx, events) = flume::unbounded();
                let current = self.thumbnails.captured_windows();
                let capture = gpui_tokio::Tokio::spawn(cx, async move {
                    target_thumbnails::capture_windows(events_tx, current).await;
                });

                Some(cx.spawn_in(window, async move |this, cx| {
                    let _capture = capture;
                    let mut swept = None;
                    while let Ok(first) = events.recv_async().await {
                        let mut batch = vec![first];
                        batch.extend(events.try_iter());
                        for event in &batch {
                            if let target_thumbnails::WindowEvent::Listed(list) = event {
                                swept = Some(target_thumbnails::window_signature(list));
                            }
                        }
                        if this
                            .update_in(cx, |this, window, cx| {
                                this.apply_window_events(batch, window, cx)
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    this.update(cx, |this, cx| {
                        if let Some(signature) = swept
                            && !target_thumbnails::captures_paused()
                        {
                            this.thumbnails.set_window_signature(signature);
                        }
                        this.thumbnails.set_window_inflight(false);
                        // Same macOS 26 style-mask heal as the display sweep.
                        crate::app_windows::heal_main_window_style(cx);
                    })
                    .ok();
                }))
            }
            // Area, Camera Only and Audio Only have no cards to fill.
            TargetType::Area | TargetType::CameraOnly | TargetType::AudioOnly => None,
        }
    }

    /// The while-a-picker-is-open loop.
    ///
    /// (a) an immediate cheap re-list, which is what makes opening the panel
    /// show windows opened since launch; (b) every `CAPTURE_LIST_STALE_TIME`,
    /// another cheap re-list plus the signature comparison from
    /// `new-main/index.tsx:2621-2639` -- refetch the thumbnails when the list
    /// they were captured from no longer matches the live one; (c) for
    /// displays only, a `CAPTURE_THUMBNAIL_STALE_TIME` floor as well, the
    /// `refetchInterval: 10_000` that `listDisplaysWithThumbnails`
    /// (`utils/queries.ts:75`) carries and the editor sidebar inherits.
    ///
    /// Nothing here runs while no target panel is open: `close_panel` drops the
    /// task, which is the `enabled:` on every one of those queries.
    fn start_target_poll(&mut self, kind: TargetType, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            kind,
            TargetType::Area | TargetType::CameraOnly | TargetType::AudioOnly
        ) {
            self.target_poll_task = None;
            return;
        }

        self.target_poll_task = Some(cx.spawn_in(window, async move |this, cx| {
            let mut last_display_capture: Option<std::time::Instant> = None;
            loop {
                let list = cx
                    .background_executor()
                    .spawn(async { devices::TargetSnapshot::enumerate() })
                    .await;

                let Ok(()) = this.update_in(cx, |this, window, cx| {
                    this.install_target_lists(list, window, cx);
                    if !target_thumbnails_allowed(&this.session.read(cx).phase) {
                        if kind == TargetType::Window
                            && this.thumbnails.windows_stale(&this.devices.windows)
                        {
                            this.thumbnails.forget_window_signature();
                        }
                        return;
                    }

                    let stale = match kind {
                        TargetType::Display => {
                            this.thumbnails.displays_stale(&this.devices.displays)
                                || last_display_capture.is_none_or(|at| {
                                    at.elapsed() >= target_thumbnails::THUMBNAIL_STALE_TIME
                                })
                        }
                        _ => this.thumbnails.windows_stale(&this.devices.windows),
                    };
                    if !stale {
                        return;
                    }
                    if let Some(task) = this.start_capture(kind, window, cx) {
                        if kind == TargetType::Display {
                            last_display_capture = Some(std::time::Instant::now());
                            this.display_thumbnail_task = Some(task);
                        } else {
                            this.window_thumbnail_task = Some(task);
                        }
                    }
                }) else {
                    return;
                };

                cx.background_executor()
                    .timer(target_thumbnails::LIST_STALE_TIME)
                    .await;
            }
        }));
    }

    fn start_input_poll(&mut self, menu: DeviceMenu, window: &mut Window, cx: &mut Context<Self>) {
        let generation = self.input_poll_generation;
        let gate = self.input_enumeration_gate.clone();
        self.input_poll_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(allowed) = this.update_in(cx, |this, window, cx| {
                    let current_menu = match this.panel {
                        Some(Panel::Device(menu)) => Some(menu),
                        _ => None,
                    };
                    input_refresh_scan_allowed(
                        input_refresh_is_current(
                            this.input_poll_generation,
                            current_menu,
                            generation,
                            menu,
                        ),
                        !this.device_restore_suspended && this.target_prewarm_allowed(window, cx),
                    )
                    .map(|allowed| {
                        let cameras = if allowed && menu == DeviceMenu::Camera {
                            this.devices.cameras.clone()
                        } else {
                            Vec::new()
                        };
                        (allowed, cameras)
                    })
                }) else {
                    return;
                };
                let Some((allowed, previous_cameras)) = allowed else {
                    return;
                };
                if allowed && let Some(permit) = gate.try_enter() {
                    let snapshot = cx
                        .background_executor()
                        .spawn(async move {
                            let _permit = permit;
                            match menu {
                                DeviceMenu::Camera => {
                                    devices::InputSnapshot::cameras(&previous_cameras)
                                }
                                DeviceMenu::Microphone => devices::InputSnapshot::microphones(),
                            }
                        })
                        .await;
                    let Ok(current) = this.update_in(cx, |this, window, cx| {
                        let current_menu = match this.panel {
                            Some(Panel::Device(menu)) => Some(menu),
                            _ => None,
                        };
                        if !input_refresh_is_current(
                            this.input_poll_generation,
                            current_menu,
                            generation,
                            menu,
                        ) {
                            return false;
                        }
                        if !this.device_restore_suspended
                            && this.target_prewarm_allowed(window, cx)
                            && snapshot.install(&mut this.devices)
                        {
                            if menu == DeviceMenu::Camera {
                                this.load_listed_camera_formats(cx);
                            }
                            cx.notify();
                        }
                        true
                    }) else {
                        return;
                    };
                    if !current {
                        return;
                    }
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
            }
        }));
    }

    fn apply_display_events(
        &mut self,
        batch: Vec<target_thumbnails::DisplayEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for event in batch {
            match event {
                target_thumbnails::DisplayEvent::Listed(list) => {
                    self.install_displays(list, window, cx);
                }
                target_thumbnails::DisplayEvent::Captured(id, image) => {
                    if let Some(old) = self.thumbnails.insert_display(&id, image) {
                        let _ = window.drop_image(old);
                    }
                }
            }
        }
        cx.notify();
        // The main window is not necessarily active while a sweep lands (the
        // prewarm runs at launch, behind whatever the user was doing), and an
        // inactive window only repaints when asked.
        window.refresh();
    }

    fn apply_window_events(
        &mut self,
        batch: Vec<target_thumbnails::WindowEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for event in batch {
            match event {
                target_thumbnails::WindowEvent::Listed(list) => {
                    self.install_windows(list, window, cx);
                }
                target_thumbnails::WindowEvent::Captured {
                    id,
                    image,
                    app_icon,
                    entry,
                } => {
                    let icon = app_icon.map(|bytes| {
                        std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes))
                    });
                    if let Some(old) = self.thumbnails.insert_window(&id, image, icon, entry) {
                        let _ = window.drop_image(old);
                    }
                }
            }
        }
        cx.notify();
        window.refresh();
    }

    pub fn start_recovery_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.scan_incomplete_recordings(window, cx, std::time::Duration::from_secs(2));
    }

    fn scan_incomplete_recordings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        delay: std::time::Duration,
    ) {
        self.recovery_scan_task = Some(cx.spawn_in(window, async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }

            let idle = this
                .update_in(cx, |this, _, cx| this.session.read(cx).phase == Phase::Idle)
                .unwrap_or(false);
            if !idle {
                return;
            }

            let incomplete = cx
                .background_executor()
                .spawn(async { library::find_incomplete_recordings() })
                .await;

            this.update_in(cx, |this, window, cx| {
                if this.session.read(cx).phase != Phase::Idle {
                    return;
                }
                this.incomplete_recording = incomplete.into_iter().next();
                if this.incomplete_recording.is_none() {
                    this.recovery_error = None;
                } else if std::env::var("CAP_GPUI_AUTO_RECOVER").is_ok_and(|value| value == "1") {
                    // The crash harness presses Recover, since unprivileged
                    // synthetic clicks are dropped (as for every
                    // `CAP_GPUI_AUTO_*` hook).
                    this.process_incomplete_recording(true, window, cx);
                }
                cx.notify();
                window.refresh();
            })
            .ok();
        }));
    }

    fn process_incomplete_recording(
        &mut self,
        recover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if recover {
            self.run_incomplete_recording_action(true, window, cx);
            return;
        }
        if self.recovery_pending || self.session.read(cx).phase != Phase::Idle {
            return;
        }
        let Some(recording) = self.incomplete_recording.clone() else {
            return;
        };
        // The alert spins a modal loop that re-enters gpui, so it must not run
        // inside this click's update: the first task to update the app while
        // it is open aborts the app with "RefCell already borrowed".
        cx.spawn_in(window, async move |this, cx| {
            if !crate::platform::confirm_dialog(
                "Cap",
                tr::main::delete_recording_confirm(),
                tr::common::yes(),
                tr::common::no(),
                false,
            ) {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                if confirmed_discard_still_applies(
                    this.incomplete_recording
                        .as_ref()
                        .map(|shown| shown.project_path.as_path()),
                    &recording.project_path,
                    this.recovery_pending,
                    this.session.read(cx).phase,
                ) {
                    this.run_incomplete_recording_action(false, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn run_incomplete_recording_action(
        &mut self,
        recover: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recovery_pending || self.session.read(cx).phase != Phase::Idle {
            return;
        }
        let Some(recording) = self.incomplete_recording.clone() else {
            return;
        };

        self.recovery_pending = true;
        self.recovery_error = None;
        cx.notify();
        window.refresh();

        self.recovery_action_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = if recover {
                cx.background_executor().spawn(async move {
                    library::recover_incomplete_recording(&recording.project_path)
                }).await
            } else {
                let path = recording.project_path;
                let Ok(task) = cx.update(|_, cx| {
                    gpui_tokio::Tokio::spawn(
                        cx,
                        crate::upload::queue::delete_recording(path.clone()),
                    )
                }) else {
                    return;
                };
                task.await
                    .unwrap_or_else(|error| Err(error.to_string()))
                    .map(|()| (path, None))
            };

            this.update_in(cx, |this, window, cx| {
                this.recovery_pending = false;
                match result {
                    Ok((project_path, loss)) => {
                        if let Some(loss) = loss {
                            this.session.update(cx, |session, cx| {
                                if session.phase == Phase::Idle && session.error.is_none() {
                                    session.error = Some(loss.local_warning());
                                    cx.notify();
                                }
                            });
                        }
                        this.incomplete_recording = None;
                        this.recovery_error = None;
                        this.refresh_open_library(window, cx);
                        this.scan_incomplete_recordings(window, cx, std::time::Duration::ZERO);
                        if recover {
                            if project_path.join("content/output.mp4").is_file() {
                                library::reveal_path(&project_path.join("content/output.mp4"), cx);
                            } else {
                                cx.defer(move |cx| app_windows::open_editor(project_path, cx));
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "incomplete recording action failed");
                        this.recovery_error = Some(error);
                    }
                }
                cx.notify();
                window.refresh();
            })
            .ok();
        }));
    }

    /// Re-resolve the palette when the system appearance flips, or when the
    /// native material lands.
    ///
    /// The material is installed from a spawned task after the window exists
    /// (see `main`), so the first frames paint before it is known -- the
    /// global is polled here rather than pushed, and the install notifies the
    /// window once so this runs again.
    fn sync_appearance(&mut self, window: &Window, cx: &gpui::App) {
        self.theme.refresh(window, cx, true);
    }

    /// Bring the target-select overlays in line with the armed target.
    ///
    /// Deferred, because opening a window inside an entity update paints it
    /// synchronously and double-leases this very view. This mirrors
    /// `toggleTargetMode` / `selectDisplayTarget` / `selectWindowTarget` in
    /// the Tauri main window, which each call `openTargetSelectOverlays` (or
    /// `closeTargetSelectOverlays`) right after setting the mode.
    fn sync_overlays(&mut self, cx: &mut Context<Self>) {
        self.cancel_deep_link_start();
        let Some(mode) = self.target else {
            // Toggling the armed tile off is a dismissal ("cancelled" in the
            // Tauri dismissal vocabulary), so it takes the same path Escape
            // does -- which also reveals the main window if the picker hid it.
            cx.defer(app_windows::dismiss_target_overlays);
            return;
        };
        let recording_mode = self.effective_mode(cx);
        let request = app_windows::OverlayRequest {
            mode,
            recording_mode,
            // A display picked from the dropdown narrows the overlays to that
            // display; otherwise every display gets one.
            display: match mode {
                TargetType::Display => self
                    .selected_display
                    .as_ref()
                    .map(|display| display.id.clone()),
                _ => None,
            },
            pinned_window: overlay_pinned_window(
                mode,
                recording_mode,
                self.selected_window.as_ref().map(|window| &window.id),
            ),
        };
        let editor_target = self.session.read(cx).editor_recording_target();
        cx.defer(move |cx: &mut gpui::App| {
            if RecordingSession::global(cx)
                .read(cx)
                .editor_recording_target()
                != editor_target
            {
                return;
            }
            if let Some(path) = editor_target {
                app_windows::open_editor_target_overlays(path, request, cx);
            } else {
                app_windows::open_target_overlays(request, cx);
            }
        });
    }

    /// Called when the overlays are dismissed (Escape, their close button) so
    /// the armed tile stops looking armed.
    pub fn clear_target(&mut self, cx: &mut Context<Self>) {
        crate::screenshot_entry::picker_closed();
        self.end_capture_mode(cx);
        if self.target.take().is_some() {
            cx.notify();
        }
    }

    /// Back to the saved mode: the capture a shortcut or tray item opened the
    /// picker for is over, or the user took the picker over.
    pub fn end_capture_mode(&mut self, cx: &mut Context<Self>) {
        if self.capture_mode.take().is_some() {
            cx.notify();
        }
    }

    /// The recording mode, for whoever is showing it -- the mode select window
    /// seeds its cards from here, the way that route reads `rawOptions.mode`.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub(crate) fn effective_mode(&self, cx: &gpui::App) -> Mode {
        effective_recording_mode(
            self.mode(),
            self.capture_mode,
            self.session.read(cx).editor_recording_target().is_some(),
        )
    }

    /// `handleModeChange`: `setOptions({ mode })` plus
    /// `commands.setRecordingMode(mode)`. The pill, the info panel and the mode
    /// select window all land here, so there is one place a mode change
    /// happens.
    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.recording_options = None;
        self.clear_mode_hover();
        cx.notify();
        if self.is_preparing_recording()
            || self.session.read(cx).editor_recording_target().is_some()
        {
            return;
        }
        // A pick ends the capture command's mode, so a picker it opened
        // follows the pick even when that is already the saved mode.
        let select = crate::target_overlay::TargetSelect::global(cx);
        if self
            .capture_mode
            .take()
            .is_some_and(|capture| capture != mode)
        {
            select.update(cx, |select, cx| select.set_recording_mode(mode, cx));
        }
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.fit_target_to_mode(cx);
        // Open overlays label their start button with the mode.
        select.update(cx, |select, cx| select.set_recording_mode(mode, cx));
        tracing::info!(
            mode = mode.panel_title(),
            target_select = select.read(cx).recording_mode.panel_title(),
            "recording mode changed"
        );
        // `commands.setRecordingMode(mode)`, which is
        // `RecordingSettingsStore::set_mode` plus the two tray refreshes it
        // triggers (`handle_mode_selection`). Every mode affordance -- the
        // pill, the info panel, the mode select window and the tray's own
        // mode picker -- reaches this method, so this is the one place
        // the setting is written.
        // Written inline, like every other store write in this app (and like
        // `RecordingSettingsStore::set_mode` itself): a background write would
        // land *after* the tray re-read the setting, and the tick would stay on
        // the old mode.
        crate::store::set_recording_mode_slug(mode.slug());
        cx.defer(move |cx: &mut gpui::App| crate::tray::mode_changed(mode, cx));
        cx.notify();
    }

    /// The concrete capture target the current UI state describes, or `None`
    /// when starting makes no sense yet (no target mode, Window mode with no
    /// window picked, Area mode -- which is drawn on the overlay).
    pub(crate) fn armed_target(&self) -> Option<ScreenCaptureTarget> {
        match self.target? {
            TargetType::Display => {
                // The Tauri flow preselects the primary display the moment the
                // Display tile is clicked; mirror that when nothing specific
                // was picked from the dropdown.
                let id = self
                    .selected_display
                    .as_ref()
                    .map(|display| display.id.clone())
                    .unwrap_or_else(|| scap_targets::Display::primary().id());
                Some(ScreenCaptureTarget::Display { id })
            }
            TargetType::Window => {
                self.selected_window
                    .as_ref()
                    .map(|window| ScreenCaptureTarget::Window {
                        id: window.id.clone(),
                    })
            }
            TargetType::Area => None,
            TargetType::CameraOnly => Some(ScreenCaptureTarget::CameraOnly),
            TargetType::AudioOnly => Some(ScreenCaptureTarget::AudioOnly),
        }
    }

    /// The recording mode the Mode pill maps to, `None` for Screenshot (that
    /// path does not go through the recording actors at all).
    fn recording_mode(&self, cx: &gpui::App) -> Option<recording::RecordingMode> {
        recording_mode_for(self.effective_mode(cx))
    }

    /// Debug-build driver for the Linux camera switch rows:
    /// `CAP_GPUI_AUTO_SWITCH_CAMERA=4:Cap Cam B,8:none,11:Cap Cam A` picks the
    /// camera whose label contains the text (or no camera) that many seconds
    /// after the recording starts, as the bar's camera menu does.
    #[cfg(all(target_os = "linux", debug_assertions))]
    fn auto_switch_camera(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(plan) = std::env::var("CAP_GPUI_AUTO_SWITCH_CAMERA") else {
            return;
        };
        let steps: Vec<(u64, String)> = plan
            .split(',')
            .filter_map(|step| {
                let (secs, camera) = step.split_once(':')?;
                Some((secs.trim().parse().ok()?, camera.trim().to_owned()))
            })
            .collect();
        let session = self.session.clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut started = None;
            for _ in 0..1200 {
                let recording = session
                    .read_with(cx, |session, _| {
                        matches!(session.phase, Phase::Recording { .. })
                    });
                if recording {
                    started = Some(std::time::Instant::now());
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
            }
            let Some(started) = started else {
                tracing::error!("CAP_GPUI_AUTO_SWITCH_CAMERA: the recording never started");
                return;
            };
            for (secs, wanted) in steps {
                let due = started + std::time::Duration::from_secs(secs);
                cx.background_executor()
                    .timer(due.saturating_duration_since(std::time::Instant::now()))
                    .await;
                let selection = if wanted == "none" {
                    Some(None)
                } else {
                    this.read_with(cx, |this, _| {
                        this.devices
                            .cameras
                            .iter()
                            .find(|camera| camera.label.contains(&wanted))
                            .map(|camera| {
                                Some(feeds::SelectedCamera {
                                    id: camera
                                        .model_id
                                        .clone()
                                        .map(recording::DeviceOrModelID::ModelID)
                                        .unwrap_or_else(|| {
                                            recording::DeviceOrModelID::DeviceID(
                                                camera.device_id.clone(),
                                            )
                                        }),
                                    label: camera.label.clone(),
                                    device_id: camera.device_id.clone(),
                                    model_id: camera.model_id.clone(),
                                })
                            })
                    })
                    .ok()
                    .flatten()
                };
                let Some(selection) = selection else {
                    tracing::error!(camera = %wanted, "CAP_GPUI_AUTO_SWITCH_CAMERA: no such camera");
                    continue;
                };
                tracing::info!(camera = %wanted, secs, "auto camera switch requested");
                session.update(cx, |session, cx| {
                    session.switch_input(crate::session::InputRequest::Camera(selection), cx)
                });
            }
        })
        .detach();
    }

    /// Dev-only end-to-end driver (`CAP_GPUI_AUTO_RECORD=studio:5`): synthetic
    /// clicks are dropped without Accessibility permission, so the automated
    /// check arms a target and drives start/stop through the same methods the
    /// buttons call.
    ///
    /// `CAP_GPUI_AUTO_OVERLAY=display|window|area` routes the start through the
    /// target-select overlay instead of straight off this window --
    /// `CAP_GPUI_AUTO_AREA=x,y,w,h` seeds the crop the drag would have drawn,
    /// and the window variant pins the first enumerated window the way picking
    /// one from the dropdown does.
    pub fn auto_record(
        &mut self,
        mode: Mode,
        record_secs: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let overlay = auto_overlay_kind();
        let area = auto_area_rect();
        #[cfg(all(target_os = "linux", debug_assertions))]
        self.auto_switch_camera(window, cx);

        self.mode = mode;
        self.screenshot_hidden_target = None;
        self.target = Some(overlay.unwrap_or(TargetType::Display));
        self.system_audio =
            std::env::var("CAP_GPUI_AUTO_SYSTEM_AUDIO").is_ok_and(|value| value == "1");
        cx.notify();

        // `CAP_GPUI_AUTO_PAUSE=1`: wiggle pause/resume in the middle third, so
        // ffprobe duration < wall time proves the pause reached the engine.
        let pause_wiggle = std::env::var("CAP_GPUI_AUTO_PAUSE").is_ok_and(|v| v == "1");
        let delete = std::env::var("CAP_GPUI_AUTO_DELETE").is_ok_and(|v| v == "1");

        let skip_mic = std::env::var("CAP_GPUI_AUTO_NO_MIC").is_ok_and(|v| v == "1")
            || mode == Mode::Screenshot;
        if skip_mic {
            self.set_microphone_selection(None, cx);
        }
        let required_window = auto_window_title();
        // Pause and stop go to the session: on Linux the main window is not
        // there while a window or Instant recording runs.
        let session = self.session.clone();

        cx.spawn_in(window, async move |this, cx| {
            // Give enumeration and the first paint a moment; the recorder
            // itself does not depend on it, but the screenshots should show
            // real device rows.
            // `CAP_GPUI_AUTO_RECORD_DELAY=<secs>` starts later, so another
            // session (meeting notes) can be running first.
            let delay = std::env::var("CAP_GPUI_AUTO_RECORD_DELAY")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(2);
            cx.background_executor()
                .timer(std::time::Duration::from_secs(delay))
                .await;
            if !skip_mic {
                // Exercise the microphone path too: record with the system default
                // input. "First in the list" is wrong on a machine with a
                // Continuity iPhone mic -- it enumerates but dies on stream start,
                // which kills the whole recording.
                let default_mic = cx
                    .background_executor()
                    .spawn(async {
                        cap_recording::feeds::microphone::MicrophoneFeed::default_device()
                            .map(|(name, _, _)| name)
                    })
                    .await;
                if this
                    .update_in(cx, |this, _window, cx| {
                        let microphone = default_mic
                            .and_then(|name| {
                                this.devices
                                    .microphones
                                    .iter()
                                    .find(|mic| mic.name == name)
                                    .cloned()
                            })
                            .or_else(|| this.devices.microphones.first().cloned());
                        if let Some(mic) = &microphone {
                            tracing::info!(mic = %mic.name, "auto-record microphone");
                        }
                        this.set_microphone_selection(microphone, cx);
                    })
                    .is_err()
                {
                    return;
                }
                // Give the app-scoped feed a moment to connect its input; locking
                // an input-less feed would fall back to a per-recording one and
                // dodge the path this harness exists to exercise.
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
            } else if this
                .update_in(cx, |this, _window, cx| {
                    // The default input can be picked after enumeration, which
                    // lands after the clear above; clear it again right before
                    // the start so a mic-less run stays mic-less.
                    this.set_microphone_selection(None, cx);
                })
                .is_err()
            {
                return;
            }

            if overlay == Some(TargetType::Window)
                && let Some(wanted) = required_window.clone()
            {
                let mut found = false;
                for _ in 0..20 {
                    found = this
                        .update_in(cx, |this, _window, cx| {
                            this.arm_overlay(TargetType::Window, cx);
                            this.selected_window
                                .as_ref()
                                .is_some_and(|window| window_matches(window, &wanted))
                        })
                        .unwrap_or(false);
                    if found {
                        break;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                }
                if !found {
                    tracing::error!(
                        title = %wanted,
                        "CAP_GPUI_AUTO_WINDOW: no matching window"
                    );
                    return;
                }
            }

            let started = match overlay {
                None => {
                    tracing::info!("auto-record start requested");
                    this.update_in(cx, |this, window, cx| this.start_recording(window, cx))
                        .is_ok()
                }
                Some(kind) => {
                    // The overlay route: arm the mode (which opens the
                    // overlays), let them come up, seed what a drag or a hover
                    // would have produced, then press their Start button.
                    let wanted = required_window.clone();
                    let armed = this
                        .update_in(cx, |this, _window, cx| {
                            this.arm_overlay(kind, cx);
                            kind != TargetType::Window
                                || wanted.as_ref().is_none_or(|wanted| {
                                    this.selected_window
                                        .as_ref()
                                        .is_some_and(|selected| window_matches(selected, wanted))
                                })
                        })
                        .unwrap_or(false);
                    if !armed {
                        tracing::error!("auto-record selected window is no longer available");
                        return;
                    }
                    // `CAP_GPUI_AUTO_OVERLAY_WAIT_MS`: how long the overlays
                    // stay up before the start, for a harness that changes the
                    // screen under a frozen picker.
                    let wait = std::env::var("CAP_GPUI_AUTO_OVERLAY_WAIT_MS")
                        .ok()
                        .and_then(|value| value.parse::<u64>().ok())
                        .unwrap_or(1500);
                    let open_deadline = std::time::Instant::now()
                        + std::time::Duration::from_millis(wait.max(15_000));
                    while std::time::Instant::now() < open_deadline {
                        if cx
                            .update(|_, cx| app_windows::has_overlay(auto_display(), cx))
                            .unwrap_or(false)
                        {
                            break;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(50))
                            .await;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(wait))
                        .await;
                    if let Some(area) = area {
                        tracing::info!(?area, "seeding area selection");
                        cx.update(|_, cx| {
                            app_windows::seed_area_selection(auto_display(), area, cx)
                        })
                            .ok();
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(300))
                            .await;
                    }
                    tracing::info!("auto-record start requested");
                    cx.update(|_, cx| app_windows::start_from_overlay(auto_display(), cx))
                        .unwrap_or(false)
                }
            };
            if !started {
                tracing::error!("auto-record could not start");
                return;
            }
            // Delete does nothing until the capture is running, so its
            // seconds count from there.
            if delete {
                let mut waited = 0;
                while !cx
                    .update(|_, cx| matches!(session.read(cx).phase, Phase::Recording { .. }))
                    .unwrap_or(false)
                {
                    if waited == 300 {
                        tracing::error!("auto-record never reached Recording to delete");
                        return;
                    }
                    waited += 1;
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(100))
                        .await;
                }
            }

            let third = std::time::Duration::from_secs(record_secs.div_ceil(3));
            let toggle = |cx: &gpui::AsyncApp| {
                cx.update(|cx| session.update(cx, |session, cx| session.toggle_pause(cx)));
            };
            if pause_wiggle {
                cx.background_executor().timer(third).await;
                toggle(cx);
                cx.background_executor().timer(third).await;
                toggle(cx);
                cx.background_executor().timer(third).await;
            } else {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(record_secs))
                    .await;
            }
            // Where the start put the main window, and where the end of the
            // recording leaves it (`mainWindowRecordingStartBehaviour`).
            let log_main_window = |when: &str, cx: &mut gpui::AsyncWindowContext| {
                if let Ok((visible, minimized)) = cx.update(|window, _| {
                    (
                        crate::platform::window_is_visible(window),
                        crate::platform::window_is_minimized(window),
                    )
                }) {
                    tracing::info!(visible, minimized, "auto-record main window {when}");
                }
            };
            log_main_window("while recording", cx);
            let app: &gpui::AsyncApp = cx;
            if delete {
                tracing::info!("auto-record delete requested");
                app.update(|cx| session.update(cx, |session, cx| session.delete(cx)));
            } else {
                tracing::info!("auto-record stop requested");
                app.update(|cx| session.update(cx, |session, cx| session.stop(cx)));
            }
            for _ in 0..300 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let app: &gpui::AsyncApp = cx;
                if app.update(|cx| session.read(cx).phase == Phase::Idle) {
                    break;
                }
            }
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            log_main_window("after the recording", cx);
        })
        .detach();
    }

    /// Arm a target mode the way clicking its tile does, picking a concrete
    /// window for the window variant since the harness cannot hover one.
    pub fn arm_overlay(&mut self, kind: TargetType, cx: &mut Context<Self>) {
        self.arm_overlay_in(kind, None, cx);
    }

    /// [`Self::arm_overlay`] for one capture in `mode`, leaving the saved mode
    /// alone: the "Record …" and "Screenshot …" shortcuts and tray items.
    /// The tray's are `crate::open_target_picker(&app, RecordingTargetMode::*)`
    /// over there, the same "set the target mode, open the overlays" pair.
    pub fn arm_overlay_for(&mut self, kind: TargetType, mode: Mode, cx: &mut Context<Self>) {
        self.arm_overlay_in(kind, Some(mode), cx);
    }

    fn arm_overlay_in(
        &mut self,
        kind: TargetType,
        capture_mode: Option<Mode>,
        cx: &mut Context<Self>,
    ) {
        // Re-armed for something else: a text capture waiting on the picker
        // is over. `text_capture::start` sets its own after arming.
        crate::text_capture::cancel_pending();
        // Wayland shows no app the other apps' windows, so the desktop's own
        // window picker chooses and Cap's overlay has nothing to offer.
        #[cfg(target_os = "linux")]
        if kind == TargetType::Window
            && capture_mode.unwrap_or(self.mode) == Mode::Screenshot
            && crate::app_windows::uses_wayland()
        {
            crate::screenshot::take_wayland_window_screenshot(cx);
            return;
        }
        self.capture_mode = capture_mode;
        if kind == TargetType::Window {
            self.selected_window = match auto_window_title() {
                Some(title) => self
                    .devices
                    .windows
                    .iter()
                    .find(|window| window_matches(window, &title))
                    .cloned(),
                None => self.devices.windows.first().cloned(),
            };
            if let Some(window) = &self.selected_window {
                tracing::info!(app = %window.app, title = %window.label, "auto window target");
            }
        }
        self.screenshot_hidden_target = None;
        self.target = Some(kind);
        self.sync_overlays(cx);
        cx.notify();
    }

    /// `CAP_GPUI_AUTO_OVERLAY` on its own (no `CAP_GPUI_AUTO_RECORD`): open the
    /// overlays and leave them up, which is how the screenshots are taken.
    pub fn auto_open_overlay(
        &mut self,
        kind: TargetType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let crop = auto_area_rect();
        cx.spawn_in(window, async move |this, cx| {
            // Enumeration first: the window variant pins a real window.
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            if this
                .update_in(cx, |this, _window, cx| this.arm_overlay(kind, cx))
                .is_err()
            {
                return;
            }
            if let Some(crop) = crop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                cx.update(|_, cx| app_windows::seed_area_selection(None, crop, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Start with the target the UI state describes. The overlays own the real
    /// start affordance now; this is the harness path
    /// (`CAP_GPUI_AUTO_RECORD` without `CAP_GPUI_AUTO_OVERLAY`).
    pub fn start_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.armed_target() else {
            return;
        };
        if self.effective_mode(cx) == Mode::Screenshot {
            // Screenshot mode never reaches the recording actors -- the
            // target goes straight to the capture path (`take_screenshot`).
            cx.defer(move |cx: &mut gpui::App| crate::screenshot::take_screenshot(target, cx));
            return;
        }
        self.start_recording_with_target(target, Vec::new(), window, cx);
    }

    /// Collect the UI state into a start config and hand it to the
    /// orchestrator, which opens the controls bar, hides this window, and
    /// starts the engine. Deferred because the orchestrator updates this very
    /// window (hide), which would re-enter the update we are inside of.
    ///
    /// The target comes in rather than being read off this view: it is the
    /// overlay that knows which display was clicked, which window is under the
    /// cursor, or what area was drawn.
    pub fn start_recording_with_target(
        &mut self,
        target: ScreenCaptureTarget,
        excluded_windows: Vec<scap_targets::WindowId>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_recording_as(target, excluded_windows, None, cx);
    }

    pub fn start_recording_in_mode(
        &mut self,
        target: ScreenCaptureTarget,
        mode: Mode,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_recording_as(target, Vec::new(), Some(mode), cx);
    }

    fn show_missing_audio_source(&self, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.error = Some(tr::main::error::audio_only_needs_audio().into());
            cx.notify();
        });
        if self.session.read(cx).editor_recording_target().is_some() {
            cx.defer(app_windows::abort_editor_recording_flow);
        } else {
            cx.defer(app_windows::show_main_window);
        }
    }

    fn start_recording_as(
        &mut self,
        target: ScreenCaptureTarget,
        excluded_windows: Vec<scap_targets::WindowId>,
        requested: Option<Mode>,
        cx: &mut Context<Self>,
    ) {
        if self.session.read(cx).phase != Phase::Idle || self.checking_storage {
            return;
        }
        // An armed editor recording target forces Studio before this window's
        // own mode is consulted -- the front half of the same rule
        // `start_recording` applies (`src-tauri/src/recording.rs:1492-1494`),
        // needed here because a Screenshot-mode pill maps to no recording
        // mode at all and would otherwise bail out of an editor-flow start.
        let editor_flow = self.session.read(cx).editor_recording_target().is_some();
        // An audio-only recording is always a Studio project: Instant uploads
        // a video and Screenshot captures one.
        let mode = if editor_flow || target.is_audio_only() {
            recording::RecordingMode::Studio
        } else {
            match requested.map_or_else(|| self.recording_mode(cx), recording_mode_for) {
                Some(mode) => mode,
                None => return,
            }
        };
        if mode == recording::RecordingMode::Instant && !crate::store::auth_snapshot().signed_in() {
            let kind = match &target {
                ScreenCaptureTarget::Display { .. } => TargetType::Display,
                ScreenCaptureTarget::Window { .. } => TargetType::Window,
                ScreenCaptureTarget::Area { .. } => TargetType::Area,
                ScreenCaptureTarget::CameraOnly => TargetType::CameraOnly,
                ScreenCaptureTarget::AudioOnly => TargetType::AudioOnly,
            };
            self.show_sign_in_prompt_for(kind, requested, cx);
            cx.defer(app_windows::show_main_window);
            return;
        }
        if target.is_audio_only() && self.microphone.is_none() && !self.system_audio {
            self.show_missing_audio_source(cx);
            return;
        }
        if matches!(target, ScreenCaptureTarget::CameraOnly) && self.camera.is_none() {
            self.session.update(cx, |session, cx| {
                session.error = Some(tr::main::error::camera_only_needs_camera().into());
                cx.notify();
            });
            if editor_flow {
                // No session phase transition is coming; restore the hidden
                // editor the way a cancelled picker would.
                cx.defer(app_windows::abort_editor_recording_flow);
            }
            return;
        }

        let (camera_feed, mic_feed, mic_meter, input_readiness, device_settings, camera_picture) = {
            let feeds = Feeds::global(cx);
            feeds.update(cx, |feeds, cx| feeds.resume_camera_preview(cx));
            let feeds = feeds.read(cx);
            (
                feeds.camera_actor(),
                feeds.mic_actor(),
                feeds.mic_meter(),
                feeds.input_readiness(),
                feeds.requested_device_settings(),
                feeds
                    .camera_picture
                    .as_ref()
                    .map(|picture| picture.path.clone()),
            )
        };
        let config = recording::StartConfig {
            mode,
            instant_account: mode.instant_account(),
            instant_resolution_choice: None,
            target,
            device_settings,
            input_readiness,
            microphone: self.microphone.as_ref().map(|mic| mic.name.clone()),
            camera: self.camera_id.clone(),
            camera_picture,
            system_audio: self.system_audio,
            excluded_windows,
            camera_feed,
            mic_feed,
            mic_meter,
            #[cfg(target_os = "linux")]
            linux_instant_camera: None,
            #[cfg(target_os = "linux")]
            linux_instant_picture: None,
            start_gate: None,
        };

        // `RecordingSettingsStore.target`: what the Start shortcuts fall back
        // to when nothing is selected here.
        if let Ok(value) = serde_json::to_value(&config.target)
            && !crate::store::set_store_setting(crate::store::RECORDING_SETTINGS, "target", value)
        {
            tracing::warn!("saving the last recording target failed");
        }

        self.start_recording_config(config, cx);
    }

    pub(crate) fn start_recording_config(
        &mut self,
        config: recording::StartConfig,
        cx: &mut Context<Self>,
    ) {
        if self.enumerating
            || self.device_format_pending.is_some()
            || self.pending_device_restore.camera_id.is_some()
            || self.pending_device_restore.microphone_name.is_some()
        {
            self.session.update(cx, |session, cx| {
                session.error = Some(tr::main::error::devices_not_ready().into());
                cx.notify();
            });
            return;
        }
        let Ok(permit) = self.prepare_deep_link_start(cx) else {
            return;
        };
        self.check_start_inputs(config, permit, RecordingInputs::Remembered, cx);
    }

    fn check_start_inputs(
        &mut self,
        mut config: recording::StartConfig,
        permit: RecordingStartPermit,
        inputs: RecordingInputs,
        cx: &mut Context<Self>,
    ) {
        let previous_cameras = (inputs == RecordingInputs::Remembered && config.camera.is_some())
            .then(|| self.devices.cameras.clone());
        let microphone = config.microphone.clone();
        cx.spawn(async move |this, cx| {
            let (cameras, microphone_connected) = cx
                .background_executor()
                .spawn(async move {
                    let cameras =
                        previous_cameras.map(|previous| devices::InputSnapshot::cameras(&previous));
                    let connected = microphone.as_deref().map(|name| {
                        crate::meetings::pickable_input(name)
                            && cap_recording::feeds::microphone::MicrophoneFeed::available_for_start(name)
                    });
                    (cameras, connected)
                })
                .await;
            let camera_live =
                if let (Some(devices::InputSnapshot::Cameras(list)), Some(id), Some(feed)) =
                    (&cameras, &config.camera, &config.camera_feed)
                    && connected_camera(id, list).is_none()
                {
                    feed.ask(cap_recording::feeds::camera::CheckInput {
                        id: id.clone(),
                        settings: config.device_settings.camera,
                    })
                    .await
                    .unwrap_or(false)
                } else {
                    false
                };
            this.update(cx, |this, cx| {
                if !this.recording_start_is_current(&permit, cx) {
                    this.finish_recording_start(&permit);
                    return;
                }
                let confirm_without_microphone =
                    crate::store::GeneralSettings::load().confirm_without_microphone;
                if inputs == RecordingInputs::Remembered {
                    skip_disconnected_inputs(
                        &mut config,
                        &mut this.devices,
                        cameras,
                        this.camera.as_ref().filter(|_| camera_live),
                        microphone_connected,
                        confirm_without_microphone,
                    );
                    cx.notify();
                    if missing_audio_source(&config, microphone_connected) {
                        this.finish_recording_start(&permit);
                        this.show_missing_audio_source(cx);
                        return;
                    }
                }
                this.start_after_microphone_check(
                    config,
                    permit,
                    microphone_connected,
                    confirm_without_microphone,
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    fn start_after_microphone_check(
        &mut self,
        config: recording::StartConfig,
        permit: RecordingStartPermit,
        microphone_connected: Option<bool>,
        confirm_without_microphone: bool,
        cx: &mut Context<Self>,
    ) {
        if confirm_without_microphone
            && should_confirm_microphone(
                microphone_connected,
                crate::store::recording_microphone_off(),
            )
        {
            self.microphone_warning = Some(MicrophoneWarning {
                config,
                permit,
                dont_show_again: false,
                error: None,
            });
            cx.defer(app_windows::show_main_window);
            cx.notify();
            return;
        }
        self.check_upload_before_start(config, permit, cx);
    }

    pub(crate) fn prepare_deep_link_start(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<RecordingStartPermit, String> {
        if self.device_format_pending.is_some() {
            return Err("Wait for the device format change to finish before recording".into());
        }
        let permit = RecordingStartPermit::prepare(
            self.session.read(cx).phase,
            app_windows::clean_capture_owned(cx),
            self.checking_storage,
        )?;
        self.pending_device_restore = crate::store::RecordingInputSettings::default();
        self.checking_storage = true;
        self.deep_link_start = Some(permit.clone());
        Ok(permit)
    }

    pub(crate) fn cancel_deep_link_start(&mut self) {
        self.microphone_warning = None;
        self.queued_link_start.clear();
        if RecordingStartPermit::cancel_current(&mut self.deep_link_start) {
            self.checking_storage = false;
        }
    }

    pub(crate) fn is_preparing_recording(&self) -> bool {
        self.checking_storage
            || self.deep_link_start.is_some()
            || self.device_format_pending.is_some()
    }

    pub(crate) fn device_changes_allowed(&self, cx: &gpui::App) -> bool {
        self.session.read(cx).phase == Phase::Idle
            && !self.is_preparing_recording()
            && !self.device_restore_suspended
            && !app_windows::clean_capture_owned(cx)
    }

    pub(crate) fn finish_deep_link_start(&mut self, permit: &RecordingStartPermit) {
        if self
            .deep_link_start
            .as_ref()
            .is_some_and(|current| current.same(permit))
        {
            self.cancel_deep_link_start();
        }
    }

    pub(crate) fn start_recording_config_with_permit(
        &mut self,
        config: recording::StartConfig,
        permit: RecordingStartPermit,
        cx: &mut Context<Self>,
    ) {
        if !self.recording_start_is_current(&permit, cx) {
            self.finish_recording_start(&permit);
            return;
        }
        match link_start_devices(self.enumerating, self.device_format_pending.is_some()) {
            LinkStartDevices::Ready => {
                self.check_start_inputs(config, permit, RecordingInputs::ExplicitLink, cx);
            }
            LinkStartDevices::Wait => self.queue_link_start(config, permit, cx),
            LinkStartDevices::NotReady => self.refuse_link_start(&permit, cx),
        }
    }

    fn queue_link_start(
        &mut self,
        config: recording::StartConfig,
        permit: RecordingStartPermit,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, previous)) = self.queued_link_start.take() {
            self.finish_recording_start(&previous);
        }
        let waiting = permit.clone();
        let timeout = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LINK_START_DEVICE_WAIT).await;
            this.update(cx, |this, cx| {
                if this.queued_link_start.expire(&waiting) {
                    if this.recording_start_is_current(&waiting, cx) {
                        this.refuse_link_start(&waiting, cx);
                    } else {
                        this.finish_recording_start(&waiting);
                    }
                }
            })
            .ok();
        });
        self.queued_link_start.queue(config, permit, timeout);
    }

    fn resume_queued_link_start(&mut self, cx: &mut Context<Self>) {
        if let Some((config, permit)) = self.queued_link_start.take() {
            self.start_recording_config_with_permit(config, permit, cx);
        }
    }

    fn refuse_link_start(&mut self, permit: &RecordingStartPermit, cx: &mut Context<Self>) {
        self.finish_recording_start(permit);
        self.session.update(cx, |session, cx| {
            session.error = Some(tr::main::error::devices_not_ready().into());
            cx.notify();
        });
        cx.defer(app_windows::show_main_window);
        cx.notify();
    }

    fn recording_start_is_current(
        &self,
        permit: &RecordingStartPermit,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.session.read(cx).phase != Phase::Idle
            || self
                .deep_link_start
                .as_ref()
                .is_none_or(|current| !current.same(permit))
        {
            return false;
        }
        let current = permit.is_current(cx);
        if !current && permit.0.resolution_prompt.get().is_some() {
            cx.defer(app_windows::restore_arranged_windows_if_idle);
            cx.notify();
        }
        current
    }

    fn finish_recording_start(&mut self, permit: &RecordingStartPermit) {
        self.finish_deep_link_start(permit);
    }

    fn confirm_microphone_warning(&mut self, cx: &mut Context<Self>) {
        let Some(mut warning) = self.microphone_warning.take() else {
            return;
        };
        if !self.recording_start_is_current(&warning.permit, cx) {
            self.finish_recording_start(&warning.permit);
            cx.notify();
            return;
        }
        if warning.dont_show_again
            && !crate::store::set_store_setting(
                crate::store::RECORDING_START_SAFETY,
                "confirmBeforeRecordingWithoutMicrophone",
                serde_json::Value::Bool(false),
            )
        {
            warning.error = Some(tr::main::mic_warning::save_failed().into());
            self.microphone_warning = Some(warning);
            cx.notify();
            return;
        }
        if warning.config.microphone.is_none() {
            remember_microphone_off(true);
        }
        clear_microphone(&mut warning.config);
        self.check_upload_before_start(warning.config, warning.permit, cx);
        cx.notify();
    }

    fn dismiss_microphone_warning(&mut self, cx: &mut Context<Self>) {
        self.cancel_deep_link_start();
        cx.defer(app_windows::restore_arranged_windows_if_idle);
        cx.notify();
    }

    fn check_upload_before_start(
        &mut self,
        mut config: recording::StartConfig,
        permit: RecordingStartPermit,
        cx: &mut Context<Self>,
    ) {
        use crate::settings_window::instant_resolution_label;
        let suggestion = config.instant_resolution_check().and_then(|check| {
            Some((
                instant_resolution_label(check.prompt.resolution)?,
                instant_resolution_label(check.maximum)?,
                check,
            ))
        });
        let Some((suggested, current, check)) = suggestion else {
            self.check_storage_before_start(config, false, permit, cx);
            return;
        };
        let prompt = permit
            .0
            .resolution_prompt
            .get_or_init(|| check.prompt.clone())
            .clone();
        let main = cx.global::<app_windows::AppWindows>().main;
        cx.spawn(async move |this, cx| {
            let lookup = cx
                .background_executor()
                .spawn(async move { check.reduces_output() });
            let limit = cx
                .background_executor()
                .timer(std::time::Duration::from_millis(250));
            let reduces_output = matches!(
                futures_util::future::select(lookup, limit).await,
                futures_util::future::Either::Left((true, _))
            );
            if !reduces_output || !prompt.still_recommended() {
                this.update(cx, |this, cx| {
                    this.check_storage_before_start(config, false, permit, cx);
                })
                .ok();
                return;
            }
            let receiver = cx.update(|cx| {
                if !permit.is_current(cx) {
                    return None;
                }
                app_windows::show_main_window(cx);
                cx.activate(true);
                main.update(cx, |_, window, cx| {
                    crate::editor_modal::choose_action(
                        tr::main::slow_upload::title(),
                        tr::main::slow_upload::body(),
                        &tr::main::slow_upload::use_resolution(suggested),
                        &tr::main::slow_upload::keep_resolution(current),
                        permit.prompt_cancellation(),
                        window,
                        cx,
                    )
                })
                .ok()
            });
            let choice = match receiver {
                Some(receiver) => receiver.await,
                None => None,
            };
            this.update(cx, |this, cx| {
                if !this.recording_start_is_current(&permit, cx) {
                    this.finish_recording_start(&permit);
                    return;
                }
                let Some(answer @ (0 | 1)) = choice else {
                    this.finish_recording_start(&permit);
                    cx.defer(app_windows::restore_arranged_windows_if_idle);
                    cx.notify();
                    return;
                };
                config.instant_resolution_choice = Some(prompt.choose(answer == 0));
                this.check_storage_before_start(config, false, permit, cx);
            })
            .ok();
        })
        .detach();
    }

    fn check_storage_before_start(
        &mut self,
        mut config: recording::StartConfig,
        acknowledged: bool,
        permit: RecordingStartPermit,
        cx: &mut Context<Self>,
    ) {
        if !self.recording_start_is_current(&permit, cx) {
            self.finish_recording_start(&permit);
            return;
        }
        if matches!(config.target, ScreenCaptureTarget::CameraOnly) {
            config.system_audio = false;
        }
        self.checking_storage = true;
        let main = cx.global::<app_windows::AppWindows>().main;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { recording::available_recording_storage() })
                .await;
            if !this
                .update(cx, |this, cx| {
                    if !this.recording_start_is_current(&permit, cx) {
                        this.finish_recording_start(&permit);
                        return false;
                    }
                    true
                })
                .unwrap_or(false)
            {
                return;
            }
            let storage = match result {
                Ok(storage) => storage,
                Err(error) => {
                    this.update(cx, |this, cx| {
                        if !this.recording_start_is_current(&permit, cx) {
                            this.finish_recording_start(&permit);
                            return;
                        }
                        this.finish_recording_start(&permit);
                        cx.defer(app_windows::restore_arranged_windows_if_idle);
                        this.session.update(cx, |session, cx| {
                            session.error = Some(tr::main::storage::check_failed(&error));
                            cx.notify();
                        });
                        cx.defer(app_windows::show_main_window);
                        if this.session.read(cx).editor_recording_target().is_some() {
                            cx.defer(app_windows::abort_editor_recording_flow);
                        }
                    })
                    .ok();
                    return;
                }
            };
            let can_start = storage.status() != cap_utils::disk_space::DiskSpaceStatus::Exhausted;
            if storage.status() == cap_utils::disk_space::DiskSpaceStatus::Ok
                || acknowledged && can_start
            {
                this.update(cx, |this, cx| {
                    if !this.recording_start_is_current(&permit, cx) {
                        this.finish_recording_start(&permit);
                        return;
                    }
                    cx.defer(move |cx| {
                        let allowed = main
                            .update(cx, |this, _, cx| {
                                let allowed = this.recording_start_is_current(&permit, cx);
                                this.finish_deep_link_start(&permit);
                                allowed
                            })
                            .unwrap_or(false);
                        if !allowed {
                            return;
                        }
                        app_windows::begin_recording(config, cx);
                    });
                })
                .ok();
                return;
            }
            let available = crate::i18n::decimal(format!(
                "{:.2}",
                storage.available_bytes as f64 / 1_073_741_824.0
            ));
            let detail = if can_start {
                tr::main::storage::can_start(&available)
            } else {
                tr::main::storage::blocked(&available)
            };
            let buttons = if can_start {
                vec![
                    gpui::PromptButton::ok(tr::main::storage::record_anyway()),
                    gpui::PromptButton::cancel(tr::common::go_back()),
                ]
            } else {
                vec![gpui::PromptButton::cancel(tr::common::ok())]
            };
            let receiver = cx.update(|cx| {
                if RecordingSession::global(cx).read(cx).phase != Phase::Idle
                    || !permit.is_current(cx)
                {
                    return Err(anyhow::anyhow!(
                        "Recording preparation is no longer current."
                    ));
                }
                app_windows::show_main_window(cx);
                cx.activate(true);
                main.update(cx, |_, window, cx| {
                    window.prompt(
                        gpui::PromptLevel::Warning,
                        tr::main::storage::title(),
                        Some(&detail),
                        &buttons,
                        cx,
                    )
                })
            });
            let confirmed = match receiver {
                Ok(receiver) => receiver.await == Ok(0) && can_start,
                Err(_) => false,
            };
            this.update(cx, |this, cx| {
                if !this.recording_start_is_current(&permit, cx) {
                    this.finish_recording_start(&permit);
                    return;
                }
                if confirmed {
                    this.check_storage_before_start(config, true, permit, cx);
                } else {
                    this.finish_recording_start(&permit);
                    cx.defer(app_windows::restore_arranged_windows_if_idle);
                    if this.session.read(cx).editor_recording_target().is_some() {
                        cx.defer(app_windows::abort_editor_recording_flow);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `await commands.focusWindow(target.id)` at the end of
    /// `selectWindowTarget` (`new-main/index.tsx:2431-2450`): picking a
    /// *window* from the list brings that window's application forward, so the
    /// thing about to be recorded is the thing on screen behind the overlay.
    /// `selectDisplayTarget` (`:2416-2429`) has no such call, and neither has a
    /// click on the overlay itself -- so this is wired to the window rows only.
    ///
    /// Deferred (so the overlays this selection opens go up first, the order
    /// the source awaits its calls in) and then run on the background executor:
    /// the Tauri command is an async command, and an AppKit activation inside
    /// this update would re-enter gpui's window callbacks.
    fn focus_selected_window(&self, cx: &mut Context<Self>) {
        let Some(window) = self.selected_window.as_ref() else {
            return;
        };
        let id = window.id.clone();
        cx.defer(move |cx: &mut gpui::App| {
            cx.background_executor()
                .spawn(async move {
                    crate::platform::focus_capture_target_window(&id);
                })
                .detach();
        });
    }

    // -- The editor record modal's device seams ------------------------------
    //
    // The Tauri editor modal reads and writes the *same* recording-options
    // store the main window uses (`useRecordingOptions` + `createCameraMutation`
    // + `setMicInput`, `ClipsSidebar.tsx:1084-1123`); in this app that store is
    // this window's state, so the modal reaches it through these.

    /// The camera the next recording will use, for whoever else renders it.
    pub fn camera_selection(&self) -> Option<&CameraOption> {
        self.camera.as_ref()
    }

    /// The microphone the next recording will use.
    pub fn system_audio(&self) -> bool {
        self.system_audio
    }

    pub fn microphone_selection(&self) -> Option<&MicrophoneOption> {
        self.microphone.as_ref()
    }

    pub(crate) fn device_snapshot(&self) -> &DeviceSnapshot {
        &self.devices
    }

    pub(crate) fn is_enumerating_devices(&self) -> bool {
        self.enumerating
    }

    pub(crate) fn suspend_device_restore(&mut self) {
        self.clear_mode_hover();
        self.device_restore_suspended = true;
        self.device_format_pending = None;
    }

    pub(crate) fn resume_device_restore(&mut self, cx: &mut Context<Self>) {
        self.device_restore_suspended = false;
        self.restore_recording_inputs(cx);
        if let Some(microphone) = &self.microphone {
            let name = microphone.name.clone();
            Feeds::global(cx).update(cx, |feeds, cx| feeds.set_microphone(Some(name), cx));
        }
    }

    fn restore_recording_inputs(&mut self, cx: &mut Context<Self>) {
        self.restore_camera_picture(cx);
        let Some(settings) = take_pending_recording_inputs(
            &mut self.pending_device_restore,
            self.enumerating,
            self.device_restore_suspended,
        ) else {
            return;
        };
        if let Some(id) = settings.camera_id {
            let camera = remembered_camera(&id, &self.devices.cameras);
            self.apply_camera_selection(Some(camera), Some(id), cx);
        }
        if let Some(name) = settings.microphone_name {
            let microphone = remembered_microphone(&name, &self.devices.microphones);
            self.apply_microphone_selection(Some(microphone), cx);
        }
    }

    /// Select (or clear) the camera -- the same wiring as the camera panel's
    /// rows: this window's state plus the app-scoped feed, which opens or
    /// closes the preview bubble.
    pub(crate) fn access_pill(
        &self,
        permission: OSPermission,
        cx: &gpui::App,
    ) -> Option<PillState> {
        let access = MediaAccess::global(cx);
        let access = access.read(cx);
        if access.allowed(permission) {
            return None;
        }
        Some(PillState::Access(if access.requesting(permission) {
            tr::main::device::pill::asking()
        } else if access.status(permission) == crate::permissions::OSPermissionStatus::Denied {
            tr::main::device::pill::allow_in_settings()
        } else {
            tr::main::device::pill::allow()
        }))
    }

    pub(crate) fn ensure_media_access(&mut self, permission: OSPermission, cx: &mut Context<Self>) {
        let access = MediaAccess::global(cx);
        if !access.read(cx).allowed(permission) {
            access.update(cx, |access, cx| access.request(permission, cx));
        }
    }

    pub fn set_camera_selection(&mut self, camera: Option<CameraOption>, cx: &mut Context<Self>) {
        let id = camera.as_ref().map(|camera| {
            camera
                .model_id
                .clone()
                .map(recording::DeviceOrModelID::ModelID)
                .unwrap_or_else(|| recording::DeviceOrModelID::DeviceID(camera.device_id.clone()))
        });
        self.pending_device_restore.camera_id = None;
        if !crate::store::set_recording_camera_id(id.as_ref()) {
            tracing::warn!("Could not save the selected camera");
        }
        if camera.is_none() {
            Feeds::global(cx).update(cx, |feeds, cx| feeds.set_camera_picture(None, cx));
        }
        self.apply_camera_selection(camera, id, cx);
    }

    /// Picks the saved picture again at launch, once devices are known and
    /// only when no camera was saved in its place.
    fn restore_camera_picture(&mut self, cx: &mut Context<Self>) {
        if self.camera_picture_restored || self.enumerating || self.device_restore_suspended {
            return;
        }
        self.camera_picture_restored = true;
        if self.pending_device_restore.camera_id.is_some() || self.camera.is_some() {
            return;
        }
        if let Some(choice) = crate::store::load().camera_picture
            && choice.selected
            && !self.camera_picture_selected(cx)
        {
            crate::camera_picture::select(choice.path, cx);
        }
    }

    pub(crate) fn camera_picture_selected(&self, cx: &gpui::App) -> bool {
        Feeds::global(cx).read(cx).camera_picture.is_some()
    }

    pub(crate) fn has_remembered_camera_picture(&self, cx: &gpui::App) -> bool {
        Feeds::global(cx)
            .read(cx)
            .remembered_camera_picture
            .is_some()
    }

    fn apply_camera_selection(
        &mut self,
        camera: Option<CameraOption>,
        id: Option<recording::DeviceOrModelID>,
        cx: &mut Context<Self>,
    ) {
        let selection =
            camera
                .as_ref()
                .zip(id.as_ref())
                .map(|(camera, id)| feeds::SelectedCamera {
                    id: id.clone(),
                    label: camera.label.clone(),
                    device_id: camera.device_id.clone(),
                    model_id: camera.model_id.clone(),
                });
        self.camera_id = id;
        self.camera = camera;
        Feeds::global(cx).update(cx, |feeds, cx| {
            let selected = selection.is_some();
            feeds.set_camera(selection, cx);
            if selected {
                feeds.resume_camera_preview(cx);
            }
        });
        cx.notify();
    }

    /// Select (or clear) the microphone -- state plus the app-scoped feed, the
    /// mic panel rows' wiring.
    pub fn set_microphone_selection(
        &mut self,
        microphone: Option<MicrophoneOption>,
        cx: &mut Context<Self>,
    ) {
        self.pending_device_restore.microphone_name = None;
        if !crate::store::set_recording_microphone_name(
            microphone.as_ref().map(|mic| mic.name.as_str()),
        ) {
            tracing::warn!("Could not save the selected microphone");
        }
        remember_microphone_off(microphone.is_none());
        self.apply_microphone_selection(microphone, cx);
    }

    fn apply_microphone_selection(
        &mut self,
        microphone: Option<MicrophoneOption>,
        cx: &mut Context<Self>,
    ) {
        let label = microphone.as_ref().map(|mic| mic.name.clone());
        self.microphone = microphone;
        Feeds::global(cx).update(cx, |feeds, cx| feeds.set_microphone(label, cx));
        cx.notify();
    }

    /// Toggle system audio capture -- the system-audio row is a plain flag,
    /// persisted as `recording_settings.systemAudio` like the Tauri app did.
    pub fn set_system_audio(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.system_audio != enabled {
            self.system_audio = enabled;
            if !crate::store::set_recording_system_audio(enabled) {
                tracing::warn!("Could not save the system audio setting");
            }
            cx.notify();
        }
    }
}

/// The main window is a non-activating panel on macOS, so a click no longer
/// brings Cap forward by itself. A window-level listener, because `.occlude()`
/// overlays (modals, the microphone warning) hide the root from element ones.
fn activate_on_click() -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        |_, (), window, _| {
            window.on_mouse_event(|_: &gpui::MouseDownEvent, phase, _, cx| {
                #[cfg(target_os = "macos")]
                if phase == gpui::DispatchPhase::Capture && !crate::platform::app_is_active() {
                    cx.activate(true);
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (phase, cx);
            });
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(target_os = "linux")]
struct ScreenshotRetry {
    bundle: std::path::PathBuf,
    turn: app_windows::CaptureTurn,
    copy: u64,
}

#[cfg(target_os = "linux")]
impl ScreenshotRetry {
    fn take_for_action(
        pending: &mut Option<Self>,
        copy: u64,
        retry: bool,
        focused: bool,
    ) -> Option<Self> {
        if retry && !focused {
            return None;
        }
        pending
            .take_if(|shown| shown.copy == copy)
            .filter(|_| retry)
    }

    fn current(&self, cx: &gpui::App) -> bool {
        self.turn.is_current(cx) && crate::screenshot_output::clipboard::is_latest(self.copy)
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn screenshot_retry_only_takes_the_shown_copy_on_a_focused_click() {
    let request = || {
        Some(ScreenshotRetry {
            bundle: "shot.cap".into(),
            turn: app_windows::CaptureTurn::default(),
            copy: 8,
        })
    };
    let mut pending = request();
    assert!(ScreenshotRetry::take_for_action(&mut pending, 8, true, false).is_none());
    for action in [true, false] {
        assert!(ScreenshotRetry::take_for_action(&mut pending, 7, action, true).is_none());
    }
    assert_eq!(
        ScreenshotRetry::take_for_action(&mut pending, 8, true, true)
            .unwrap()
            .copy,
        8
    );
    assert!(pending.is_none());
    let mut pending = request();
    assert!(ScreenshotRetry::take_for_action(&mut pending, 8, false, true).is_none());
    assert!(pending.is_none());
}

#[cfg(target_os = "linux")]
fn can_offer_copy(phase: Phase, controls: bool, cleanup_safe: bool, clean_capture: bool) -> bool {
    phase == Phase::Idle && !controls && cleanup_safe && !clean_capture
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_copy_retry_stays_out_of_capture_and_stop_controls() {
    assert!(can_offer_copy(Phase::Idle, false, true, false));
    for phase in [
        Phase::Starting,
        Phase::Recording { paused: false },
        Phase::Recording { paused: true },
        Phase::Stopping,
    ] {
        assert!(!can_offer_copy(phase, false, true, false));
    }
    assert!(!can_offer_copy(Phase::Idle, true, true, false));
    assert!(!can_offer_copy(Phase::Idle, false, false, false));
    assert!(!can_offer_copy(Phase::Idle, false, true, true));
}

#[cfg(target_os = "linux")]
impl MainWindow {
    fn can_offer_screenshot_copy(&self, cx: &gpui::App) -> bool {
        let session = self.session.read(cx);
        can_offer_copy(
            session.phase,
            session.controls_open,
            session.instant_cleanup_safe(),
            app_windows::clean_capture_owned(cx),
        )
    }

    // A Wayland portal can leave the captured app focused. Even a new
    // non-activating popup can take its keyboard on Mutter.
    pub(crate) fn offer_screenshot_copy(
        &mut self,
        bundle: std::path::PathBuf,
        turn: app_windows::CaptureTurn,
        copy: u64,
        cx: &mut Context<Self>,
    ) {
        if !self.can_offer_screenshot_copy(cx) {
            return;
        }
        self.screenshot_retry = Some(ScreenshotRetry { bundle, turn, copy });
        tracing::info!("screenshot copy retry offered in the main window");
        cx.notify();
    }

    fn render_screenshot_retry(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let retry = self.screenshot_retry.as_ref()?;
        if !retry.current(cx)
            || !self.can_offer_screenshot_copy(cx)
            || self.keyboard_nav_blocked(cx)
            || self.incomplete_recording.is_some()
        {
            return None;
        }
        let copy = retry.copy;
        let theme = self.theme;
        let action = |id: &'static str, label: &'static str, variant, retry: bool| {
            ui::Button::plain(&theme, id, variant, ui::ButtonSize::Sm)
                .label(label)
                .exposed()
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(shown) = ScreenshotRetry::take_for_action(
                        &mut this.screenshot_retry,
                        copy,
                        retry,
                        window.is_window_active(),
                    ) && shown.current(cx)
                        && this.can_offer_screenshot_copy(cx)
                    {
                        tracing::info!("retrying screenshot copy from the focused main window");
                        let copied = crate::screenshot_output::copy_after_capture(
                            shown.bundle,
                            shown.turn,
                            true,
                            cx,
                        );
                        cx.spawn(async move |_, _| {
                            if let Err(error) = copied.await {
                                tracing::warn!("screenshot copy retry failed: {error}");
                            }
                        })
                        .detach();
                    }
                    cx.notify();
                }))
        };
        Some(
            div()
                .id("screenshot-copy-retry")
                .absolute()
                .bottom(px(12.))
                .left(px(12.))
                .right(px(12.))
                .rounded(px(12.))
                .border_1()
                .border_color(theme.body_border(6))
                .bg(theme.gray_1)
                .p(px(12.))
                .shadow_lg()
                .occlude()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .gap(px(8.))
                .text_size(px(13.))
                .text_color(theme.gray_12)
                .child(tr::main::library::copy_screenshot_failed())
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(action(
                            "retry-screenshot-copy",
                            tr::menu::edit::copy(),
                            ui::ButtonVariant::Primary,
                            true,
                        ))
                        .child(action(
                            "dismiss-screenshot-copy",
                            tr::common::dismiss(),
                            ui::ButtonVariant::Gray,
                            false,
                        )),
                )
                .into_any_element(),
        )
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_appearance(window, cx);
        #[cfg(target_os = "linux")]
        let screenshot_retry = self.render_screenshot_retry(cx);
        #[cfg(not(target_os = "linux"))]
        let screenshot_retry = None::<gpui::AnyElement>;
        if self.keyboard_nav_blocked(cx) {
            ui::keyboard_nav::leave(window, cx);
        }
        self.keyboard_nav = ui::keyboard_nav::active(window, cx);
        // Nothing focused, or the search field still focused after its
        // picker closed, would leave the root's key handlers deaf.
        if window.focused(cx).is_none()
            || (self.panel.is_none() && self.search_input.read(cx).is_focused(window))
        {
            window.focus(&self.focus, cx);
        }
        let mode_info_focused = [Mode::Instant, Mode::Studio, Mode::Screenshot]
            .into_iter()
            .zip(&self.mode_info_focus)
            .find(|(_, focus)| self.keyboard_nav && focus.is_focused(window))
            .map(|(mode, _)| mode);
        if mode_info_focused.is_some() && mode_info_focused != self.mode_info_focused {
            self.mode_info_preview = None;
        }
        self.mode_info_focused = mode_info_focused;
        self.sync_header_label(window, cx);
        self.sync_tile_morph(window, cx);
        let theme = self.theme;
        let meter_active = self.panel.is_none()
            && self.microphone.is_some()
            && self.session.read(cx).phase == Phase::Idle;
        self.microphone_level.update(cx, |meter, cx| {
            meter.configure(
                meter_active,
                theme.blue_9.into(),
                gpui::transparent_black(),
                cx,
            );
        });
        let device_meter_active = self.microphone.is_some()
            && matches!(self.panel, Some(Panel::Device(DeviceMenu::Microphone)));
        self.device_microphone_level.update(cx, |meter, cx| {
            meter.configure(
                device_meter_active,
                theme.blue_500.into(),
                if theme.is_dark() {
                    gpui::hsla(0., 0., 1., 0.1)
                } else {
                    gpui::hsla(0., 0., 0., 0.07)
                },
                cx,
            );
        });

        div()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .when(self.window_corner_radius > 0., |shell| {
                shell.rounded(px(self.window_corner_radius))
            })
            // Opaque `bg-gray-1` with no material; a translucent tint over the
            // live `NSGlassEffectView`/`NSVisualEffectView` backdrop with one.
            .bg(theme.shell_bg())
            // Only the vibrancy path draws a shell border -- Liquid Glass sets
            // `border: 0`.
            .when_some(theme.shell_border(), |this, color| {
                this.border_1().border_color(color)
            })
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            // `body { font-weight: 500 }` (`ui-solid/src/main.css:189-192`). The shipping app renders
            // *everything* Medium unless a `font-*` class says otherwise, so
            // Medium -- not Regular -- is the inherited default at every root.
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.text_primary)
            .child(self.render_header(window, cx))
            .child(self.render_body(cx))
            .children(self.render_header_tooltip())
            .children(self.render_mode_hover(cx))
            .when(
                // The controls bar owns the live-recording UI; this overlay is
                // the fallback for when the bar window failed to open.
                {
                    let session = self.session.read(cx);
                    let show = session.phase != Phase::Idle && !session.controls_open;
                    #[cfg(target_os = "linux")]
                    let show = show
                        || (session.phase == Phase::Starting
                            && app_windows::floating::blank_window(cx));
                    show
                },
                |this| this.child(self.render_recording_overlay(cx)),
            )
            .when_some(
                self.incomplete_recording
                    .clone()
                    .filter(|_| self.session.read(cx).phase == Phase::Idle),
                |this, recording| this.child(self.render_recovery_toast(recording, cx)),
            )
            .children(screenshot_retry)
            .children(self.render_recording_options(cx))
            .when(app_windows::clean_capture_pending(cx), |this| {
                this.child(self.render_clean_capture_preflight(cx))
            })
            .when(self.microphone_warning.is_some(), |this| {
                this.child(self.render_microphone_warning(cx))
            })
            .when(self.sign_in_prompt.is_some(), |this| {
                this.child(self.render_sign_in_prompt(cx))
            })
            // A failed start has nowhere else to surface: the overlays are
            // gone by then and the bar closed itself.
            .when_some(self.idle_error(cx), |this, error| {
                this.child(self.render_idle_error(error, cx))
            })
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.app_menu_key(event, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "escape" && this.dismiss_main(cx) {
                    cx.stop_propagation();
                    return;
                }
                // The open recording settings popover owns the keys: a digit
                // must not pick a capture source behind it.
                if this.recording_options.is_some() {
                    return;
                }
                let blockers = this.tile_key_blockers(window, cx);
                let screenshot = this.effective_mode(cx) == Mode::Screenshot
                    && screenshot_mode_hooks(cx).is_none();
                if let Some(tile) =
                    tile_for_key(&event.keystroke, event.is_held, blockers, screenshot)
                {
                    this.activate_tile(tile, cx);
                    cx.stop_propagation();
                }
            }))
            .child(ui::keyboard_nav::pointer_watcher())
            .child(activate_on_click())
            .children(self.render_app_menu(cx))
    }
}

/// Linux shows the main window over a clean capture, so its recording errors
/// are read here and follow the app's language, as the idle and controls
/// views already do.
pub(crate) fn recording_overlay_error(error: String) -> String {
    if cfg!(target_os = "linux") {
        crate::i18n::messages::localize(&error)
    } else {
        error
    }
}

impl MainWindow {
    fn render_microphone_warning(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let checked = self
            .microphone_warning
            .as_ref()
            .is_some_and(|warning| warning.dont_show_again);
        let error = self
            .microphone_warning
            .as_ref()
            .and_then(|warning| warning.error.clone());
        div()
            .id("microphone-warning")
            .absolute()
            .inset_0()
            .when(cfg!(target_os = "linux"), |overlay| overlay.occlude())
            .when(cfg!(target_os = "windows"), |overlay| {
                overlay.top(px(HEADER_HEIGHT))
            })
            .when(self.window_corner_radius > 0., |overlay| {
                overlay.rounded(px(self.window_corner_radius))
            })
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.))
            .bg(theme.shell_bg())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .max_w(px(360.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.body_border(6))
                    .bg(theme.gray_1)
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .text_color(theme.gray_12)
                            .child(tr::main::mic_warning::title()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(theme.gray_11)
                            .child(tr::main::mic_warning::body()),
                    )
                    .child(
                        div()
                            .id("microphone-warning-dont-show-again")
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .py(px(4.))
                            .cursor_pointer()
                            .child(
                                div()
                                    .size(px(16.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(if checked { theme.blue_9 } else { theme.gray_7 })
                                    .bg(if checked { theme.blue_9 } else { theme.gray_2 })
                                    .when(checked, |this| {
                                        this.child(
                                            svg()
                                                .path("icons/check.svg")
                                                .size(px(14.))
                                                .text_color(rgb(0xffffff)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.gray_11)
                                    .child(tr::main::mic_warning::dont_show_again()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(warning) = &mut this.microphone_warning {
                                    warning.dont_show_again = !warning.dont_show_again;
                                    warning.error = None;
                                }
                                cx.notify();
                            })),
                    )
                    .when_some(error, |this, error| {
                        this.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.red_9)
                                .child(error),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(
                                ui::Button::plain(
                                    &theme,
                                    "confirm-without-microphone",
                                    ui::ButtonVariant::Blue,
                                    ui::ButtonSize::Lg,
                                )
                                .label(tr::main::mic_warning::record_without())
                                .on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.confirm_microphone_warning(cx)
                                    }),
                                ),
                            )
                            .child(
                                ui::Button::plain(
                                    &theme,
                                    "cancel-without-microphone",
                                    ui::ButtonVariant::Gray,
                                    ui::ButtonSize::Lg,
                                )
                                .label(tr::common::go_back())
                                .on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.dismiss_microphone_warning(cx)
                                    }),
                                ),
                            ),
                    ),
            )
    }

    pub fn show_sign_in_prompt(&mut self, kind: TargetType, cx: &mut Context<Self>) {
        self.show_sign_in_prompt_for(kind, None, cx);
    }

    fn show_sign_in_prompt_for(
        &mut self,
        kind: TargetType,
        mode: Option<Mode>,
        cx: &mut Context<Self>,
    ) {
        self.clear_mode_hover();
        self.sign_in_prompt = Some(SignInPrompt {
            kind,
            mode,
            error: None,
        });
        cx.notify();
    }

    fn dismiss_sign_in_prompt(&mut self, cx: &mut Context<Self>) {
        if self.sign_in_prompt.take().is_none() {
            return;
        }
        // Only the attempt this prompt started; one from Settings or an
        // editor keeps running.
        let sign_in = SignIn::global(cx);
        if matches!(
            sign_in.read(cx).pending_origin(),
            Some(SignInOrigin::Overlay(_))
        ) {
            sign_in.update(cx, |sign_in, cx| sign_in.cancel(cx));
        }
        cx.notify();
    }

    /// The dialog frame the sign-in prompt and the error card share: a dimmed
    /// backdrop over the home view (clicking it dismisses), and a raised card
    /// with an icon badge, a title and a close button.
    fn render_modal(
        &self,
        id: &'static str,
        badge: (&'static str, gpui::Rgba, gpui::Rgba),
        title: &'static str,
        on_dismiss: fn(&mut Self, &mut Context<Self>),
        body: gpui::AnyElement,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let (icon, badge_bg, badge_fg) = badge;
        div()
            .id(id)
            .absolute()
            .inset_0()
            .when(cfg!(target_os = "windows"), |overlay| {
                overlay.top(px(HEADER_HEIGHT))
            })
            .when(self.window_corner_radius > 0., |overlay| {
                overlay.rounded(px(self.window_corner_radius))
            })
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(14.))
            .bg(gpui::hsla(
                0.,
                0.,
                0.,
                if theme.is_dark() { 0.55 } else { 0.32 },
            ))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| on_dismiss(this, cx)))
            .child(
                div()
                    .id("modal-card")
                    .role(gpui::Role::Dialog)
                    .aria_label(title)
                    .relative()
                    .w_full()
                    .rounded(px(14.))
                    .border_1()
                    .border_color(theme.body_border(6))
                    .bg(theme.gray_1)
                    .shadow_lg()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .pr(px(24.))
                            .child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .size(px(36.))
                                    .rounded_full()
                                    .bg(badge_bg)
                                    .child(svg().path(icon).size(px(18.)).text_color(badge_fg)),
                            )
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.gray_12)
                                    .child(title),
                            ),
                    )
                    .child(body)
                    .child(
                        div()
                            .id("modal-close")
                            .role(gpui::Role::Button)
                            .aria_label(tr::common::close())
                            .absolute()
                            .top(px(10.))
                            .right(px(10.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(24.))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.gray_3))
                            .tooltip(move |_, cx| {
                                ui::Tooltip::new(&theme, tr::common::close()).view(cx)
                            })
                            .child(
                                svg()
                                    .path("icons/x.svg")
                                    .size(px(12.))
                                    .text_color(theme.gray_10),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                on_dismiss(this, cx);
                            })),
                    ),
            )
    }

    fn render_sign_in_prompt(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let pending = SignIn::global(cx).read(cx).is_pending();
        let error = self
            .sign_in_prompt
            .as_ref()
            .and_then(|prompt| prompt.error.clone())
            .filter(|_| !pending);

        let message = if pending {
            tr::main::sign_in::pending_message()
        } else {
            tr::main::sign_in::message()
        };
        let primary = if pending {
            ui::Button::plain(
                &theme,
                "sign-in-prompt-reopen",
                ui::ButtonVariant::Blue,
                ui::ButtonSize::Lg,
            )
            .label(tr::main::sign_in::open_browser_again())
            .full_width()
            .exposed()
            .on_click(cx.listener(|_, _, _, cx| {
                SignIn::global(cx).update(cx, |sign_in, cx| sign_in.reopen(cx));
            }))
        } else {
            ui::Button::plain(
                &theme,
                "sign-in-prompt-sign-in",
                ui::ButtonVariant::Blue,
                ui::ButtonSize::Lg,
            )
            .icon("icons/user-round.svg")
            .label(tr::main::sign_in::sign_in())
            .full_width()
            .exposed()
            .on_click(cx.listener(|this, _, _, cx| {
                let Some(prompt) = this.sign_in_prompt.as_mut() else {
                    return;
                };
                prompt.error = None;
                let origin = SignInOrigin::Overlay(prompt.kind);
                SignIn::global(cx).update(cx, |sign_in, cx| sign_in.start(origin, cx));
                cx.notify();
            }))
        };
        let secondary = if pending {
            div().child(
                ui::Button::plain(
                    &theme,
                    "sign-in-prompt-cancel",
                    ui::ButtonVariant::Gray,
                    ui::ButtonSize::Lg,
                )
                .label(tr::common::cancel())
                .full_width()
                .exposed()
                .on_click(cx.listener(|_, _, _, cx| {
                    SignIn::global(cx).update(cx, |sign_in, cx| sign_in.cancel(cx));
                })),
            )
        } else {
            div()
                .flex()
                .gap(px(8.))
                .child(
                    div().flex_1().child(
                        ui::Button::plain(
                            &theme,
                            "sign-in-prompt-studio",
                            ui::ButtonVariant::Gray,
                            ui::ButtonSize::Lg,
                        )
                        .label(tr::main::sign_in::use_studio())
                        .full_width()
                        .exposed()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let Some(prompt) = this.sign_in_prompt.take() else {
                                return;
                            };
                            this.set_mode(Mode::Studio, cx);
                            this.arm_overlay(prompt.kind, cx);
                        })),
                    ),
                )
                .child(
                    div().flex_1().child(
                        ui::Button::plain(
                            &theme,
                            "sign-in-prompt-dismiss",
                            ui::ButtonVariant::Gray,
                            ui::ButtonSize::Lg,
                        )
                        .label(tr::main::sign_in::not_now())
                        .full_width()
                        .exposed()
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss_sign_in_prompt(cx))),
                    ),
                )
        };

        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(19.))
                    .text_color(theme.gray_11)
                    .child(gpui::Text::new(
                        "sign-in-prompt-message".into(),
                        message.into(),
                    )),
            )
            .when_some(error, |this, error| {
                this.child(
                    div()
                        .rounded(px(8.))
                        .bg(theme.red_3)
                        .px(px(10.))
                        .py(px(7.))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(theme.red_11)
                        .child(gpui::Text::new("sign-in-prompt-error".into(), error.into())),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(primary)
                    .child(secondary),
            )
            .into_any_element();

        self.render_modal(
            "sign-in-prompt",
            ("icons/instant.svg", theme.blue_3, theme.blue_9),
            if pending {
                tr::main::sign_in::waiting()
            } else {
                tr::main::sign_in::title()
            },
            Self::dismiss_sign_in_prompt,
            body,
            cx,
        )
    }

    #[cfg(target_os = "linux")]
    fn floating_controls_prompt(
        &self,
        panel: app_windows::floating::Panel,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use app_windows::floating::{self, Panel};

        let theme = self.theme;
        let (title, body) = match panel {
            Panel::Busy => {
                return div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(
                        div()
                            .bg(theme.gray_1)
                            .p(px(16.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(13.))
                                    .child(tr::main::clean_capture::checking()),
                            )
                            .child(
                                ui::Button::body(
                                    &theme,
                                    "cancel-clean-capture",
                                    ui::ButtonVariant::Gray,
                                    ui::ButtonSize::Md,
                                )
                                .label(tr::common::cancel())
                                .on_click(cx.listener(
                                    |_, _, _, cx| cx.defer(app_windows::cancel_clean_capture),
                                )),
                            ),
                    )
                    .into_any_element();
            }
            Panel::Offer(backend) => (
                tr::main::clean_capture::controls(),
                Some(backend.description()),
            ),
            Panel::Login => (
                tr::main::clean_capture::login_title(),
                Some(tr::main::clean_capture::login()),
            ),
            Panel::Failed => (
                tr::main::clean_capture::failed_title(),
                Some(tr::main::clean_capture::failed()),
            ),
            Panel::Unprotected => (
                tr::main::clean_capture::visible_title(),
                Some(tr::main::clean_capture::visible_body()),
            ),
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .bg(theme.gray_1)
            .text_color(theme.gray_12)
            .when(self.window_corner_radius > 0., |overlay| {
                overlay.rounded(px(self.window_corner_radius))
            })
            .flex()
            .flex_col()
            .justify_center()
            .p(px(22.))
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .size(px(34.))
                            .flex()
                            .flex_shrink_0()
                            .justify_center()
                            .items_center()
                            .rounded(px(10.))
                            .bg(theme.blue_3)
                            .child(
                                svg()
                                    .path("icons/monitor.svg")
                                    .size(px(20.))
                                    .text_color(theme.blue_11),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    ),
            )
            .when_some(body, |view, body| {
                view.child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(theme.gray_11)
                        .child(body),
                )
            })
            .when(panel == Panel::Unprotected, |view| {
                view.child(
                    ui::Button::body(
                        &theme,
                        "record-with-visible-controls",
                        ui::ButtonVariant::Blue,
                        ui::ButtonSize::Lg,
                    )
                    .label(tr::main::clean_capture::visible_action())
                    .full_width()
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.defer(app_windows::confirm_unprotected_controls)
                    })),
                )
            })
            .when(matches!(panel, Panel::Offer(_)), |view| {
                view.child(
                    ui::Button::body(
                        &theme,
                        "enable-floating-controls",
                        ui::ButtonVariant::Blue,
                        ui::ButtonSize::Lg,
                    )
                    .label(tr::main::clean_capture::enable())
                    .full_width()
                    .on_click(cx.listener(|_, _, _, cx| cx.defer(floating::enable))),
                )
            })
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .items_center()
                    .justify_center()
                    .child(
                        ui::Button::body(
                            &theme,
                            "cancel-clean-capture",
                            ui::ButtonVariant::Gray,
                            ui::ButtonSize::Md,
                        )
                        .label(tr::common::cancel())
                        .on_click(
                            cx.listener(|_, _, _, cx| cx.defer(app_windows::cancel_clean_capture)),
                        ),
                    )
                    .when(!matches!(panel, Panel::Unprotected), |view| {
                        view.child(
                            ui::Button::body(
                                &theme,
                                "use-other-controls",
                                ui::ButtonVariant::Gray,
                                ui::ButtonSize::Md,
                            )
                            .label(tr::main::clean_capture::fallback())
                            .on_click(cx.listener(|_, _, _, cx| cx.defer(floating::use_fallback))),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_clean_capture_preflight(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        #[cfg(target_os = "linux")]
        if let Some(panel) = app_windows::floating::panel(cx) {
            return self.floating_controls_prompt(panel, cx);
        }
        let theme = self.theme;
        let countdown = app_windows::clean_capture_countdown(cx);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(self.window_corner_radius > 0., |overlay| {
                overlay.rounded(px(self.window_corner_radius))
            })
            .bg(theme.gray_1)
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(16.))
            .p(px(24.))
            .child(div().text_size(px(18.)).child(match countdown {
                Some(remaining) => tr::main::recording::starts_in(remaining),
                None => tr::main::clean_capture::title().to_string(),
            }))
            .when(countdown.is_none(), |panel| {
                panel
                    .child(
                        div()
                            .text_size(px(14.))
                            .child(app_windows::clean_capture_camera_message(cx)),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .child(app_windows::clean_capture_shortcut_message(cx)),
                    )
            })
            .child(
                div()
                    .id("cancel-clean-capture")
                    .rounded(px(8.))
                    .p(px(12.))
                    .bg(theme.gray_3)
                    .cursor_pointer()
                    .child(tr::common::cancel())
                    .on_click(
                        cx.listener(|_, _, _, cx| cx.defer(app_windows::cancel_clean_capture)),
                    ),
            )
            .into_any_element()
    }

    fn render_recovery_toast(
        &self,
        recording: library::IncompleteRecordingItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let pending = self.recovery_pending;
        let duration = recording.estimated_duration_secs.round() as u64;
        use crate::instant_integrity::Loss;
        let segments = match recording.loss {
            Some(Loss::Audio) => tr::main::recovery::incomplete_audio().to_string(),
            Some(Loss::Video) => tr::main::recovery::incomplete_video().to_string(),
            Some(Loss::Both) => tr::main::recovery::incomplete_both().to_string(),
            Some(Loss::Unverified) => tr::main::recovery::unverified().to_string(),
            None => recovery_segments_label(recording.segment_count, duration),
        };

        div()
            .id("recovery-toast")
            .absolute()
            .bottom(px(12.))
            .left(px(12.))
            .right(px(12.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.body_border(6))
            .bg(theme.gray_1)
            .px(px(12.))
            .py(px(10.))
            .shadow_lg()
            .occlude()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .size(px(6.))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(theme.red_9),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .line_height(px(14.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.gray_11)
                                            .child(tr::main::recovery::title()),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.gray_12)
                                    .child(
                                        crate::streaming_mode::title(
                                            crate::streaming_mode::TitleKind::Recording,
                                            &recording.pretty_name,
                                        )
                                        .into_owned(),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .line_height(px(15.))
                                    .text_color(theme.gray_10)
                                    .child(segments),
                            )
                            .when_some(self.recovery_error.clone(), |this, error| {
                                this.child(
                                    div()
                                        .mt(px(4.))
                                        .text_size(px(11.))
                                        .line_height(px(15.))
                                        .text_color(theme.red_11)
                                        .child(error),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                ui::Button::plain(
                                    &theme,
                                    "recover-incomplete-recording",
                                    ui::ButtonVariant::Primary,
                                    ui::ButtonSize::Sm,
                                )
                                .label(if pending {
                                    "..."
                                } else {
                                    tr::main::recovery::recover()
                                })
                                .disabled(pending)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.process_incomplete_recording(true, window, cx);
                                })),
                            )
                            .child(
                                ui::Button::plain(
                                    &theme,
                                    "discard-incomplete-recording",
                                    ui::ButtonVariant::Gray,
                                    ui::ButtonSize::Sm,
                                )
                                .label(tr::main::recovery::discard())
                                .disabled(pending)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.process_incomplete_recording(false, window, cx);
                                })),
                            ),
                    ),
            )
    }

    fn render_header(&self, _window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let radius = self.window_corner_radius;

        let header = div()
            .when(cfg!(target_os = "windows"), |header| {
                header.window_control_area(gpui::WindowControlArea::Drag)
            })
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(HEADER_HEIGHT))
            .flex_shrink_0()
            .when(radius > 0., |header| header.rounded_t(px(radius)))
            .bg(theme.header_bg())
            // `divide-y divide-gray-5` between header and body.
            .border_b_1()
            .border_color(theme.header_border())
            .when(!cfg!(target_os = "windows"), |header| {
                header.child(self.render_traffic_lights(cx))
            })
            .child(self.render_header_actions(cx));

        #[cfg(target_os = "windows")]
        let header = header.child(self.render_windows_caption_controls(_window, cx));

        header
    }

    #[cfg(target_os = "windows")]
    fn render_windows_caption_controls(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let dark = self.theme.is_dark();
        let foreground = Theme::with_alpha(
            rgb(if dark { 0xffffff } else { 0x12161f }),
            if window.is_window_active() { 0.8 } else { 0.4 },
        );
        let hover = gpui::rgba(if dark { 0xffffff0d } else { 0x0000000d });
        let pressed = gpui::rgba(if dark { 0xe9e9e908 } else { 0x00000008 });
        let button = |id: &'static str, icon: &'static str, height: f32| {
            div()
                .id(id)
                .group(id)
                .tab_index(0)
                .w(px(46.))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_default()
                .hover(move |style| {
                    style.bg(if id == "caption-close" {
                        rgb(0xc42b1c)
                    } else {
                        hover
                    })
                })
                .active(move |style| {
                    style.bg(if id == "caption-close" {
                        gpui::rgba(0xc42b1ce6)
                    } else {
                        pressed
                    })
                })
                .child(
                    svg()
                        .path(icon)
                        .id("caption-glyph")
                        .w(px(10.))
                        .h(px(height))
                        .text_color(foreground)
                        .when(id == "caption-close", |icon| {
                            icon.group_hover("caption-close", |style| {
                                style.text_color(gpui::white())
                            })
                            .group_active("caption-close", |style| style.text_color(gpui::white()))
                        }),
                )
        };

        div()
            .occlude()
            .flex()
            .h_full()
            .flex_shrink_0()
            .child(
                button("caption-minimize", "icons/caption-minimize-windows.svg", 1.)
                    .on_click(|_, window, _| window.minimize_window()),
            )
            .child(
                button("caption-close", "icons/caption-close-windows.svg", 10.).on_click(
                    cx.listener(|_, _, _, cx| {
                        cx.defer(app_windows::request_close_main);
                    }),
                ),
            )
    }

    fn render_traffic_lights(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // base, brightness(0.95), brightness(0.90) -- precomputed per light.
        let light = |base: u32,
                     hover: u32,
                     press: u32,
                     icon: &'static str,
                     icon_px: f32,
                     id: &'static str| {
            div()
                .id(id)
                .size(px(14.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(base))
                .hover(move |style| style.bg(rgb(hover)))
                .active(move |style| style.bg(rgb(press)))
                .cursor_default()
                .child(
                    svg()
                        .path(icon)
                        .size(px(icon_px))
                        .text_color(gpui::rgba(0x0000_0080))
                        .invisible()
                        .group_hover("traffic-lights", |style| style.visible()),
                )
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .h_full()
            .ml(px(12.))
            .flex_shrink_0()
            .group("traffic-lights")
            .child(
                light(
                    Theme::TRAFFIC_CLOSE,
                    0xf25a53,
                    0xe6564e,
                    "icons/traffic-close.svg",
                    10.,
                    "traffic-close",
                )
                // `getCurrentWindow().close()` in `CaptionControlsMacOS`, which
                // reaches `CapWindowId::Main`'s `CloseRequested` arm -- and
                // that arm *prevents* the close and hides the window
                // (`lib.rs:5644-5697`). With the tray present, closing the main
                // window must not quit Cap. Deferred out of the listener: the
                // hide path touches the window registry and orders the NSWindow
                // out, neither of which may happen inside this update.
                .on_click(cx.listener(|_, _, _window, cx| {
                    cx.defer(crate::app_windows::request_close_main);
                })),
            )
    }

    /// The teleported header content: Editor and Help on the left, a drag
    /// spacer, then Notes, Library and Settings on the right. 20px hit targets
    /// (`size-5`) 4px apart (`gap-1`), 8px from the window edges (`mx-2`).
    fn render_header_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let library_open = matches!(self.panel, Some(Panel::Library(_)));
        let actions =
            div()
                .flex()
                .flex_1()
                .items_center()
                .gap(px(HEADER_BUTTON_GAP))
                .mx(px(8.))
                .min_w_0()
                .child(self.header_button(0, false, cx).on_click(cx.listener(
                    |_, _, _, cx| cx.defer(crate::audio_project::open_blank_in_editor),
                )))
                .child(self.header_button(1, false, cx).on_click(cx.listener(
                    |_, _, _window, cx| {
                        cx.defer(app_windows::open_onboarding);
                    },
                )))
                .when(
                    self.session.read(cx).editor_recording_target().is_none(),
                    |this| this.child(self.render_plan_badge()),
                )
                // Keep drag handlers off the header root: starting native dragging
                // on a button's mouse-down consumes its later click.
                .child(div().id("drag-region").flex_1().min_w_0().h_full().when(
                    !cfg!(target_os = "windows"),
                    |region| {
                        region.on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                            window.start_window_move();
                        })
                    },
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(HEADER_BUTTON_GAP))
                        .flex_shrink_0()
                        .child(self.header_button(2, false, cx).on_click(cx.listener(
                            |_, _, _, cx| Self::open_notes(cx),
                        )))
                        .child(
                            self.header_button(3, library_open, cx)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if crate::library_window::enabled() {
                                        cx.defer(crate::library_window::open);
                                        return;
                                    }
                                    let kind = this.library_kind;
                                    this.open_panel(Panel::Library(kind), window, cx);
                                })),
                        )
                        .child(self.header_button(4, false, cx).on_click(cx.listener(
                            |_, _, _window, cx| {
                                cx.defer(|cx: &mut gpui::App| {
                                    app_windows::open_settings(
                                        crate::settings_window::Page::General,
                                        cx,
                                    )
                                });
                            },
                        ))),
                );

        #[cfg(target_os = "windows")]
        let actions = actions.h_full();
        #[cfg(target_os = "linux")]
        let actions = actions.child(self.render_app_menu_button(cx));

        actions
    }

    /// Every header action is the same icon button. Its name shows in the
    /// label tooltip on hover or keyboard focus. `active` keeps the fill on
    /// while the thing it opens is open.
    fn header_button(
        &self,
        slot: usize,
        active: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        let (id, icon) = HEADER_SLOTS[slot];
        let bounds = self.header_button_bounds[slot].clone();
        div()
            .id(id)
            .group(id)
            .relative()
            .when(cfg!(target_os = "windows"), |this| this.occlude())
            .track_focus(&self.header_focus[slot])
            .when(self.keyboard_nav, ui::keyboard_nav::ring)
            .role(gpui::Role::Button)
            .aria_label(header_label(slot))
            .flex()
            .items_center()
            .justify_center()
            .size(px(HEADER_BUTTON_SIZE))
            .flex_shrink_0()
            .rounded_full()
            .when(active, |this| this.bg(theme.body_hover_fill(3)))
            .hover(move |style| style.bg(theme.body_hover_fill(3)))
            // The next render feeds this to the label tooltip: animation
            // frames can only be requested while rendering.
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.header_pointer = Some(slot);
                } else if this.header_pointer == Some(slot) {
                    this.header_pointer = None;
                }
                cx.notify();
            }))
            .child(
                svg()
                    .path(icon)
                    .size(px(HEADER_ICON_SIZE))
                    .text_color(if active { theme.gray_12 } else { theme.gray_11 })
                    .group_hover(id, |style| style.text_color(theme.gray_12)),
            )
            .child(
                gpui::canvas(move |value, _, _| bounds.set(Some(value)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
    }

    /// The Linux app menu's button: last in the header, where GNOME and KDE
    /// apps keep their main menu, and drawn like every other header button.
    #[cfg(target_os = "linux")]
    fn render_app_menu_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        let slot = crate::linux_app_menu::HEADER_SLOT;
        let open = self.app_menu.open.is_some();
        let bounds = self.app_menu.bounds.clone();
        div()
            .id("app-menu")
            .group("app-menu")
            .relative()
            .track_focus(&self.app_menu.focus)
            .when(self.keyboard_nav, ui::keyboard_nav::ring)
            .role(gpui::Role::Button)
            .aria_label(crate::linux_app_menu::label())
            .flex()
            .items_center()
            .justify_center()
            .size(px(HEADER_BUTTON_SIZE))
            .flex_shrink_0()
            .rounded_full()
            .when(open, |this| this.bg(theme.body_hover_fill(3)))
            .hover(move |style| style.bg(theme.body_hover_fill(3)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.header_pointer = Some(slot);
                } else if this.header_pointer == Some(slot) {
                    this.header_pointer = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                if this.app_menu.open.is_some() {
                    this.close_app_menu(window, cx);
                } else {
                    this.open_app_menu(cx);
                }
            }))
            .child(
                svg()
                    .path("icons/header-menu.svg")
                    .size(px(HEADER_ICON_SIZE))
                    .text_color(if open { theme.gray_12 } else { theme.gray_11 })
                    .group_hover("app-menu", |style| style.text_color(theme.gray_12)),
            )
            .child(
                gpui::canvas(move |value, _, _| bounds.set(Some(value)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
    }

    #[cfg(target_os = "linux")]
    fn open_app_menu(&mut self, cx: &mut Context<Self>) {
        let Some(bounds) = self.app_menu.bounds.get() else {
            return;
        };
        let items = crate::linux_app_menu::items(&crate::updates::status(cx));
        self.app_menu.open = Some(ui::MenuState::anchored(bounds, &items));
        self.header_pointer = None;
        cx.notify();
    }

    #[cfg(target_os = "linux")]
    fn close_app_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.app_menu.open.take().is_some() {
            window.focus(&self.app_menu.focus, cx);
            cx.notify();
        }
    }

    /// The row runs once a frame without the menu is on screen: Check for
    /// updates can open a dialog that holds the main thread until it closes,
    /// and the menu must not stay painted behind it.
    #[cfg(target_os = "linux")]
    fn choose_app_menu_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_app_menu(window, cx);
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |_, cx| {
                cx.defer(move |cx| crate::linux_app_menu::choose(index, cx));
            });
        });
    }

    /// While the app menu is open it owns the keys: arrows move, Enter
    /// chooses, Escape closes, and nothing reaches the tiles behind it.
    #[cfg(target_os = "linux")]
    fn app_menu_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.app_menu.open.as_mut() else {
            return false;
        };
        match state.on_key(&event.keystroke.key) {
            ui::MenuKey::Moved => cx.notify(),
            ui::MenuKey::Commit(index) => self.choose_app_menu_row(index, window, cx),
            ui::MenuKey::Dismiss => self.close_app_menu(window, cx),
            ui::MenuKey::Ignored => {}
        }
        true
    }

    #[cfg(not(target_os = "linux"))]
    fn app_menu_key(
        &mut self,
        _event: &gpui::KeyDownEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> bool {
        false
    }

    #[cfg(target_os = "linux")]
    fn render_app_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.app_menu.open.as_ref()?;
        let items = crate::linux_app_menu::items(&crate::updates::status(cx));
        Some(
            ui::Menu::plain(&self.theme, "app-menu-list", items, state)
                .on_select(cx.listener(|this, index: &usize, window, cx| {
                    this.choose_app_menu_row(*index, window, cx);
                }))
                .on_dismiss(cx.listener(|this, _, window, cx| {
                    this.close_app_menu(window, cx);
                }))
                .into_any_element(),
        )
    }

    #[cfg(not(target_os = "linux"))]
    fn render_app_menu(&self, _cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        None
    }

    fn header_label_width(&mut self, label: &'static str, window: &Window) -> f32 {
        if let Some(width) = self.header_label_widths.get(label) {
            return *width;
        }
        let width = ui_text_width(label, HEADER_TOOLTIP_TEXT, window);
        self.header_label_widths.insert(label, width);
        width
    }

    fn measure_shortcut_fits(&mut self, window: &Window) {
        for index in 0..6 {
            let hotkey = if index < 3 {
                self.screenshot_hotkeys[index].as_ref()
            } else {
                self.extra_hotkeys[index - 3].as_ref()
            };
            let Some(text) = hotkey.map(crate::settings_pages::hotkey_inline_text) else {
                self.shortcut_fits[index] = true;
                continue;
            };
            let width = match self.shortcut_text_widths.get(&text) {
                Some(width) => *width,
                None => {
                    let width = ui_text_width(&text, TILE_SHORTCUT_TEXT, window);
                    self.shortcut_text_widths.insert(text, width);
                    width
                }
            };
            self.shortcut_fits[index] = width <= tile_shortcut_room(index < 2);
        }
    }

    fn hidden_shortcut(&self, index: usize, label: &str) -> Option<SharedString> {
        if self.tile_morph_level <= 0. || self.shortcut_fits[index] {
            return None;
        }
        let hotkey = if index < 3 {
            self.screenshot_hotkeys[index].as_ref()
        } else {
            self.extra_hotkeys[index - 3].as_ref()
        }?;
        Some(
            format!(
                "{label} \u{b7} {}",
                crate::settings_pages::hotkey_inline_text(hotkey)
            )
            .into(),
        )
    }

    fn measure_header_geometry(
        &mut self,
        window: &Window,
    ) -> [ui::hover_label::Geometry; HEADER_SLOTS.len()] {
        let widths: [f32; HEADER_SLOTS.len()] =
            std::array::from_fn(|slot| self.header_label_width(header_label(slot), window));
        std::array::from_fn(|slot| ui::hover_label::Geometry {
            center: self.header_button_bounds[slot]
                .get()
                .map_or(0., |bounds| f32::from(bounds.center().x)),
            width: widths[slot] + HEADER_TOOLTIP_PAD_X * 2. + 2.,
        })
    }

    /// The pointer wins over keyboard focus; focus opens without the
    /// hover delay.
    fn sync_header_label(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_width = f32::from(window.viewport_size().width);
        let focused = if self.keyboard_nav {
            self.header_focus
                .iter()
                .position(|focus| focus.is_focused(window))
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let focused = focused.or_else(|| {
            (self.keyboard_nav && self.app_menu.focus.is_focused(window))
                .then_some(crate::linux_app_menu::HEADER_SLOT)
        });
        let target = self.header_pointer.or(focused);
        // The open menu sits where the label would.
        #[cfg(target_os = "linux")]
        let target = target.filter(|_| self.app_menu.open.is_none());
        let immediate = self.header_pointer.is_none() && focused.is_some();
        let geometry = self.measure_header_geometry(window);
        self.header_geometry = geometry;
        #[cfg(target_os = "linux")]
        let app_menu_geometry = ui::hover_label::Geometry {
            center: self
                .app_menu
                .bounds
                .get()
                .map_or(0., |bounds| f32::from(bounds.center().x)),
            width: self.header_label_width(crate::linux_app_menu::label(), window)
                + HEADER_TOOLTIP_PAD_X * 2.
                + 2.,
        };
        let now = std::time::Instant::now();
        self.header_reduce_motion = cx.reduce_motion();
        self.header_label
            .set_reduce_motion(self.header_reduce_motion);
        self.header_label
            .set_target(target, immediate, now, |slot| {
                #[cfg(target_os = "linux")]
                if slot == crate::linux_app_menu::HEADER_SLOT {
                    return app_menu_geometry;
                }
                geometry[slot]
            });
        self.header_frame = self.header_label.frame(now);
        if self.header_frame.is_some_and(|frame| frame.animating) {
            window.request_animation_frame();
        }
    }

    fn header_slot_bounds(&self, slot: usize) -> Option<gpui::Bounds<gpui::Pixels>> {
        #[cfg(target_os = "linux")]
        if slot == crate::linux_app_menu::HEADER_SLOT {
            return self.app_menu.bounds.get();
        }
        self.header_button_bounds[slot].get()
    }

    fn header_slot_label(slot: usize) -> &'static str {
        #[cfg(target_os = "linux")]
        if slot == crate::linux_app_menu::HEADER_SLOT {
            return crate::linux_app_menu::label();
        }
        header_label(slot)
    }

    /// The label tooltip: a bubble under the hovered button with an arrow up
    /// at its icon, drawn over the window so it covers nothing in the header.
    /// Near a window edge the bubble shifts inward and the arrow stays on the
    /// icon.
    fn render_header_tooltip(&self) -> Option<impl IntoElement> {
        let frame = self.header_frame.filter(|frame| frame.open > 0.)?;
        let button = self.header_slot_bounds(frame.shown)?;
        let theme = self.theme;
        let (bg, text, border) = (theme.gray(12), theme.gray(1), theme.gray(3));
        let slide = if self.header_reduce_motion {
            0.
        } else {
            HEADER_TOOLTIP_SLIDE * (1. - frame.open)
        };
        let arrow_top = f32::from(button.bottom()) + HEADER_TOOLTIP_OFFSET - slide;
        let bubble_top = arrow_top + HEADER_TOOLTIP_ARROW_HEIGHT - 1.;
        let left_limit = HEADER_TOOLTIP_MARGIN;
        let right_limit = (self.window_width - HEADER_TOOLTIP_MARGIN - frame.width).max(left_limit);
        let bubble_left = (frame.center - frame.width / 2.).clamp(left_limit, right_limit);
        let arrow_left = frame.center - HEADER_TOOLTIP_ARROW_WIDTH / 2.;
        let label = |slot: usize, opacity: f32| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .opacity(opacity)
                .child(Self::header_slot_label(slot))
        };
        let fade_in = frame.previous.map_or(1., |(_, fade)| 1. - fade);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .opacity(frame.open)
                .child(
                    div()
                        .absolute()
                        .top(px(bubble_top))
                        .left(px(bubble_left))
                        .w(px(frame.width))
                        .h(px(HEADER_TOOLTIP_HEIGHT))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(border)
                        .bg(bg)
                        .shadow_lg()
                        .overflow_hidden()
                        .text_size(px(HEADER_TOOLTIP_TEXT))
                        .line_height(px(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(text)
                        .when_some(frame.previous, |this, (slot, fade)| {
                            this.child(label(slot, fade))
                        })
                        .child(label(frame.shown, fade_in)),
                )
                // The arrow's outline, then its fill one pixel inside and
                // overlapping the bubble's top border, so the two read as one
                // shape with no seam.
                .child(
                    svg()
                        .path("icons/tooltip-arrow.svg")
                        .absolute()
                        .top(px(arrow_top))
                        .left(px(arrow_left))
                        .w(px(HEADER_TOOLTIP_ARROW_WIDTH))
                        .h(px(HEADER_TOOLTIP_ARROW_HEIGHT))
                        .text_color(border),
                )
                .child(
                    svg()
                        .path("icons/tooltip-arrow.svg")
                        .absolute()
                        .top(px(arrow_top + 1.5))
                        .left(px(arrow_left + 1.))
                        .w(px(HEADER_TOOLTIP_ARROW_WIDTH - 2.))
                        .h(px(HEADER_TOOLTIP_ARROW_HEIGHT))
                        .text_color(bg),
                ),
        )
    }

    /// The library's three shelves, drawn in the mode pill's grammar: a glass
    /// track with the chosen segment lifted.
    fn render_library_tabs(
        &self,
        current: LibraryKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let tab = |kind: LibraryKind| {
            let selected = kind == current;
            div()
                .id(SharedString::from(format!("library-tab-{}", kind.id())))
                .tab_index(0)
                .when(self.keyboard_nav, ui::keyboard_nav::ring)
                .role(gpui::Role::Tab)
                .aria_label(kind.tab_label())
                .aria_selected(selected)
                .flex()
                .flex_auto()
                .min_w_0()
                .items_center()
                .justify_center()
                .h(px(26.))
                .px(px(8.))
                .rounded_full()
                .text_size(px(11.5))
                .text_color(if selected {
                    theme.gray_12
                } else {
                    theme.gray_11
                })
                .when(selected, |this| {
                    this.font_weight(FontWeight::MEDIUM)
                        .bg(if theme.is_dark() {
                            gpui::hsla(0., 0., 1., 0.24)
                        } else {
                            gpui::white()
                        })
                        .shadow(vec![
                            shadow(gpui::hsla(0., 0., 0., 0.12), 1., 3., 0., false),
                            shadow(gpui::hsla(0., 0., 0., 0.06), 0., 0., 0.5, false),
                        ])
                })
                .when(!selected, |this| {
                    this.hover(move |style| {
                        style
                            .bg(glass_tint(theme, 0.05, 0.07))
                            .text_color(theme.gray_12)
                    })
                })
                .child(div().truncate().child(kind.tab_label()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.panel != Some(Panel::Library(kind)) {
                        this.open_panel(Panel::Library(kind), window, cx);
                    }
                }))
        };
        div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(px(2.))
            .p(px(3.))
            .mx(px(8.))
            .mb(px(12.))
            .rounded_full()
            .bg(glass_tint(theme, 0.06, 0.09))
            .children(LibraryKind::ALL.map(tab))
    }

    fn render_notes_list(&self, notes: &[NoteRow], cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let today = chrono::Local::now().date_naive();
        let mut list = div().flex().flex_col().gap(px(6.)).w_full();
        for note in notes {
            let title = note.display_title();
            if !self.matches_search(&title) {
                continue;
            }
            let title = if note.title.trim().is_empty() {
                title
            } else {
                crate::streaming_mode::title(crate::streaming_mode::TitleKind::Note, &title)
                    .into_owned()
            };
            let local = crate::meetings_ui::documents::format::local(note.at);
            let when = format!(
                "{} · {}",
                crate::meetings_ui::documents::format::short_date(local.date(), today),
                crate::meetings_ui::documents::format::clock(local)
            );
            let id = note.id.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("library-note-{}", note.id)))
                    .when(self.keyboard_nav, ui::keyboard_nav::stop)
                    .role(gpui::Role::Button)
                    .aria_label(title.clone())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .w_full()
                    .h(px(DEVICE_ROW_HEIGHT))
                    .rounded(px(10.))
                    .map(|this| glass_button(this, theme, false))
                    .cursor_pointer()
                    .hover(move |style| style.bg(library_tile_hover(theme)))
                    .active(move |style| style.bg(glass_press(theme)))
                    .child(
                        svg()
                            .path("icons/notebook.svg")
                            .size(px(15.))
                            .flex_shrink_0()
                            .text_color(theme.gray_10),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(theme.gray_12)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(theme.gray_11)
                            .child(when),
                    )
                    .on_click(cx.listener(move |_, _, _window, cx| {
                        let id = id.clone();
                        cx.defer(move |cx| crate::meetings_ui::documents::open(Some(id), cx));
                    })),
            );
        }
        list
    }

    fn refresh_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let library = crate::meetings::Meetings::try_global(cx)
            .and_then(|meetings| meetings.update(cx, |meetings, _| meetings.library().cloned()));
        let Some(library) = library else {
            self.drop_library_images(window);
            self.library = Some(LibraryItems::Notes(Vec::new()));
            self.library_task = None;
            cx.notify();
            return;
        };
        self.library_task = Some(cx.spawn_in(window, async move |this, cx| {
            let notes = cx
                .background_executor()
                .spawn(async move { recent_notes(&library, LIBRARY_NOTES_LIMIT) })
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.panel != Some(Panel::Library(LibraryKind::Notes)) {
                    return;
                }
                this.drop_library_images(window);
                this.library = Some(LibraryItems::Notes(notes));
                cx.notify();
            })
            .ok();
        }));
    }

    fn idle_error(&self, cx: &gpui::App) -> Option<String> {
        let session = self.session.read(cx);
        visible_idle_error(
            session.phase,
            session.error.as_deref(),
            self.microphone_warning.is_some(),
        )
        .map(str::to_owned)
    }

    fn dismiss_idle_error(&mut self, cx: &mut Context<Self>) {
        let Some(shown) = self.idle_error(cx) else {
            return;
        };
        self.copied_error = None;
        self.session.update(cx, |session, cx| {
            if clear_shown_idle_error(session.phase, &mut session.error, &shown) {
                cx.notify();
            }
        });
    }

    fn render_idle_error(&self, error: String, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let copied = self.copied_error.as_deref() == Some(error.as_str());
        let title = if error == crate::recording::MICROPHONE_UNAVAILABLE {
            tr::message::recording::startup_failed()
        } else {
            tr::main::error::title()
        };
        let shown = crate::i18n::messages::localize(&error);
        let copy_text = shown.clone();

        let body = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                recording_error_text(shown)
                    .rounded(px(8.))
                    .bg(theme.gray_3)
                    .px(px(10.))
                    .py(px(8.))
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(theme.gray_12),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div().flex_1().child(
                            ui::Button::plain(
                                &theme,
                                "copy-recording-error",
                                ui::ButtonVariant::Gray,
                                ui::ButtonSize::Lg,
                            )
                            .icon(if copied {
                                "icons/check.svg"
                            } else {
                                "icons/copy.svg"
                            })
                            .label(if copied {
                                tr::common::copied()
                            } else {
                                tr::main::error::copy()
                            })
                            .full_width()
                            .exposed()
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        copy_text.clone(),
                                    ));
                                    this.copied_error = Some(error.clone());
                                    cx.notify();
                                },
                            )),
                        ),
                    )
                    .child(
                        div().flex_1().child(
                            ui::Button::plain(
                                &theme,
                                "dismiss-recording-error",
                                ui::ButtonVariant::Blue,
                                ui::ButtonSize::Lg,
                            )
                            .label(tr::common::dismiss())
                            .full_width()
                            .exposed()
                            .on_click(cx.listener(|this, _, _, cx| this.dismiss_idle_error(cx))),
                        ),
                    ),
            )
            .into_any_element();

        self.render_modal(
            "recording-error-panel",
            ("icons/triangle-alert.svg", theme.red_3, theme.red_9),
            title,
            Self::dismiss_idle_error,
            body,
            cx,
        )
    }

    /// Page root: `px-[13px] gap-2 pb-[8px]`.
    fn render_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .px(px(13.))
            .pb(px(8.))
            .gap(px(8.))
            // `.cap-window-body { color: var(--macos-settings-text) }` under
            // panel glass; `--text-primary` otherwise.
            .text_color(self.theme.body_text());

        // The logo/mode row is hidden while a picker is open -- the panel takes
        // the full body, exactly as `!activeMenu() && ...` does in index.tsx.
        match self.panel {
            Some(panel) => root.child(self.render_panel(panel, cx)),
            None => root.child(self.render_logo_row(cx)).child(
                div()
                    .id("home-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pb(px(4.))
                    .gap(px(8.))
                    .overflow_y_scroll()
                    // The meeting row only exists while notes record; it
                    // leads so it is never below the fold.
                    .children(self.render_meeting_row(cx))
                    .child(self.render_targets(cx))
                    .when(screenshot_mode_hooks(cx).is_some(), |this| {
                        this.child(self.render_lower_block(cx))
                    })
                    .when(
                        screenshot_mode_hooks(cx).is_none() && self.tile_morph_level < 1.,
                        |this| {
                            // Screenshot mode folds the device block away with the
                            // second tile row; the column's 8px gap goes with it.
                            let fold = self.tile_morph_level;
                            let natural = self.base_controls_height.get();
                            this.child(
                                div()
                                    .w_full()
                                    .flex_shrink_0()
                                    .when(fold > 0., |this| {
                                        this.h(px(natural * (1. - fold)))
                                            .mt(px(-8. * fold))
                                            .overflow_hidden()
                                            .opacity(1. - fold)
                                    })
                                    .child(self.render_base_controls(cx)),
                            )
                        },
                    )
                    .when(
                        screenshot_mode_hooks(cx).is_none() && self.tile_morph_level > 0.,
                        |this| {
                            this.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .w_full()
                                    .opacity(self.tile_morph_level)
                                    .child(self.render_after_screenshot(cx)),
                            )
                        },
                    ),
            ),
        }
    }

    /// The recording takeover, from index.tsx 3510-3529: an absolute overlay
    /// (`bg-gray-1/80 backdrop-blur-xs` -- the blur is skipped here, this gpui
    /// rev has no per-element backdrop blur hook) with the Stop button pinned
    /// to the bottom (`px-6 pb-8`, `h-11 rounded-xl bg-red-9`).
    fn render_recording_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let phase = self.session.read(cx).phase;
        let stopping = phase == Phase::Stopping;
        let starting = phase == Phase::Starting;
        let saving_percent = self.session.read(cx).saving_percent.filter(|_| stopping);
        let countdown = self.session.read(cx).countdown_remaining();
        #[cfg(target_os = "linux")]
        let countdown = countdown.filter(|_| !self.session.read(cx).waiting_for_native_share());
        let can_stop = !stopping && (!starting || countdown.is_some());
        #[cfg(target_os = "linux")]
        let can_resume = clean_capture_resume_available(
            phase,
            app_windows::clean_capture_active(cx),
            self.session.read(cx).clean_capture_controls_safe(),
        );
        #[cfg(not(target_os = "linux"))]
        let can_resume = false;

        let mut wash: Hsla = theme.gray_1.into();
        wash.a = 0.8;

        div()
            .absolute()
            .inset_0()
            .when(cfg!(target_os = "windows"), |overlay| {
                overlay.top(px(HEADER_HEIGHT))
            })
            .when(self.window_corner_radius > 0., |overlay| {
                overlay.rounded(px(self.window_corner_radius))
            })
            .flex()
            .flex_col()
            .justify_end()
            .px(px(24.))
            .pb(px(32.))
            .bg(wash)
            .when_some(countdown, |this, remaining| {
                this.child(div().mb(px(16.)).text_size(px(18.)).text_center().child(
                    if remaining == 0 {
                        tr::main::recording::starting().to_string()
                    } else {
                        tr::main::recording::starts_in(remaining)
                    },
                ))
            })
            .when_some(self.session.read(cx).error.clone(), |this, error| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .mb(px(8.))
                        .text_size(px(11.))
                        .text_color(theme.red_9)
                        .text_center()
                        .child(recording_overlay_error(error)),
                )
            })
            .when(can_resume, |this| {
                this.child(
                    div()
                        .mb(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .child(tr::main::recording::paused_notice())
                        .child(
                            div()
                                .id("resume-clean-recording")
                                .h(px(36.))
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(8.))
                                .border_1()
                                .border_color(theme.gray_5)
                                .bg(theme.gray_3)
                                .child(tr::main::recording::resume())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    #[cfg(target_os = "linux")]
                                    {
                                        let session = this.session.clone();
                                        cx.defer(move |cx| {
                                            if clean_capture_resume_available(
                                                session.read(cx).phase,
                                                app_windows::clean_capture_active(cx),
                                                session.read(cx).clean_capture_controls_safe(),
                                            ) {
                                                session.update(cx, |session, cx| {
                                                    session.toggle_pause(cx)
                                                });
                                            }
                                        });
                                    }
                                    #[cfg(not(target_os = "linux"))]
                                    let _ = (this, cx);
                                })),
                        ),
                )
            })
            .child(
                div()
                    .id("stop-recording")
                    .relative()
                    .overflow_hidden()
                    .h(px(44.))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .rounded(px(12.))
                    .bg(theme.red_9)
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(gpui::white())
                    // `disabled:opacity-60` while pending.
                    .when(!can_stop, |this| this.opacity(0.6))
                    .when(can_stop, |this| {
                        this.hover(|style| style.bg(theme.red_10))
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.session.update(cx, |session, cx| session.stop(cx));
                            }))
                    })
                    .when_some(saving_percent, |this, percent| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(gpui::relative(f32::from(percent) / 100.))
                                .rounded_l(px(12.))
                                .bg(gpui::white().opacity(0.16)),
                        )
                    })
                    .child(
                        svg()
                            .path("icons/stop-circle.svg")
                            .size(px(16.))
                            .text_color(gpui::white()),
                    )
                    .child(match (phase, saving_percent) {
                        (Phase::Starting, _) if countdown.is_some() => {
                            tr::main::recording::cancel().to_string()
                        }
                        (Phase::Starting, _) => tr::main::recording::starting().to_string(),
                        (Phase::Stopping, Some(percent)) => tr::main::recording::saving(percent),
                        (Phase::Stopping, None) => tr::main::recording::stopping().to_string(),
                        _ => tr::main::recording::stop().to_string(),
                    }),
            )
    }

    /// Shared panel chrome: a Back button, then either a title or a search
    /// field, then a scrolling body. `TargetMenuPanel` and `ModeInfoPanel` in
    /// the Tauri app are the same shape, so they share one implementation here.
    fn render_panel(&self, panel: Panel, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;

        // Mode info has a static title where the target and device panels put a
        // search field.
        let header_trailing = match panel {
            Panel::ModeInfo => div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.gray_11)
                .child(tr::main::mode::info::title())
                .into_any_element(),
            Panel::Library(kind) => self.render_library_header(kind, cx).into_any_element(),
            Panel::Device(_) if self.device_format_target.is_some() => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(theme.gray_11)
                .child(match self.device_format_target.as_ref().unwrap() {
                    DeviceFormatTarget::Camera(camera) => camera_label(&camera.label),
                    DeviceFormatTarget::Microphone(name) => name.clone(),
                })
                .into_any_element(),
            Panel::Device(_) | Panel::Target(_) => self.render_search_field(cx).into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .mt(px(12.))
                    // `min-h-[36px]`.
                    .h(px(36.))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("panel-back")
                            .when(self.keyboard_nav, ui::keyboard_nav::stop)
                            .role(gpui::Role::Button)
                            .aria_label(tr::common::back())
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .h(px(36.))
                            .px(px(8.))
                            .flex_shrink_0()
                            .rounded(px(6.))
                            .text_size(px(12.))
                            .text_color(theme.gray_11)
                            .child(
                                svg()
                                    .path("icons/move-left.svg")
                                    .size(px(12.))
                                    .text_color(theme.gray_11),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.gray_12)
                                    .child(tr::common::back()),
                            )
                            .hover(move |style| style.bg(glass_hover(theme)))
                            .active(move |style| style.bg(glass_press(theme)))
                            .on_click(cx.listener(|this, _, _window, cx| this.back_panel(cx))),
                    )
                    .child(header_trailing),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .pt(px(16.))
                    .overflow_hidden()
                    .when_some(
                        match panel {
                            Panel::Library(kind) => Some(kind),
                            _ => None,
                        },
                        |this, kind| this.child(self.render_library_tabs(kind, cx)),
                    )
                    .child(
                        div()
                            .id("panel-body")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .px(px(8.))
                            .gap(px(8.))
                            .overflow_y_scroll()
                            .child(match panel {
                                Panel::Device(menu) => {
                                    self.render_device_list(menu, cx).into_any_element()
                                }
                                Panel::Target(target) => {
                                    self.render_target_grid(target, cx).into_any_element()
                                }
                                Panel::ModeInfo => self.render_mode_info(cx).into_any_element(),
                                Panel::Library(kind) => {
                                    self.render_library_grid(kind, cx).into_any_element()
                                }
                            }),
                    ),
            )
    }

    pub(crate) fn close_panel(&mut self, cx: &mut Context<Self>) {
        self.arm_target_on_pick = None;
        self.input_poll_task = None;
        self.input_poll_generation = self.input_poll_generation.wrapping_add(1);
        self.device_format_target = None;
        self.device_formats = None;
        self.device_format_generation += 1;
        self.panel = None;
        self.search.clear();
        self.search_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.library_task = None;
        // `enabled: displayMenuOpen()` / `windowMenuOpen()` -- nothing polls
        // and nothing captures while no picker is on screen. A sweep already in
        // flight is left to land, the way a TanStack refetch is.
        self.target_poll_task = None;
        cx.notify();
    }

    fn back_panel(&mut self, cx: &mut Context<Self>) {
        if self.device_format_target.take().is_some() {
            self.device_formats = None;
            self.device_format_generation += 1;
            cx.notify();
        } else {
            self.close_panel(cx);
        }
    }

    pub(crate) fn show_recorder(&mut self, cx: &mut Context<Self>) {
        self.plan = PlanBadge::current();
        cx.notify();
        if self.panel.is_some() {
            self.close_panel(cx);
        }
    }

    fn dismiss_main(&mut self, cx: &mut Context<Self>) -> bool {
        if self.recording_options.take().is_some() {
            cx.notify();
        } else if self.microphone_warning.is_some() {
            self.dismiss_microphone_warning(cx);
        } else if self.sign_in_prompt.is_some() {
            self.dismiss_sign_in_prompt(cx);
        } else if self.idle_error(cx).is_some() {
            self.dismiss_idle_error(cx);
        } else if self.mode_hover.visible.is_some() {
            self.clear_mode_hover();
            cx.notify();
        } else if self.panel.is_some() {
            if self.search.is_empty() {
                self.back_panel(cx);
            } else {
                self.clear_search(cx);
            }
        } else if self.session.read(cx).editor_recording_target().is_some() {
            self.cancel_deep_link_start();
            cx.defer(app_windows::abort_editor_recording_flow);
        } else {
            return false;
        }
        true
    }

    pub fn open_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        self.recording_options = None;
        self.arm_target_on_pick = None;
        self.input_poll_task = None;
        self.input_poll_generation = self.input_poll_generation.wrapping_add(1);
        self.clear_mode_hover();
        self.device_format_target = None;
        self.device_formats = None;
        self.device_format_generation += 1;
        self.panel = Some(panel);
        self.search.clear();
        self.search_input
            .update(cx, |input, cx| input.set_text("", cx));
        if matches!(
            panel,
            Panel::Device(_) | Panel::Target(_) | Panel::Library(_)
        ) {
            let focus = self.search_input.read(cx).focus_handle();
            window.focus(&focus, cx);
        }
        if let Panel::Library(kind) = panel {
            self.refresh_library(kind, window, cx);
        } else {
            self.library_task = None;
        }
        // Opening a target picker re-reads the list immediately and then keeps
        // it fresh -- until this, the grid showed whatever `start_enumeration`
        // found at launch, so a window opened since was simply missing.
        match panel {
            Panel::Target(kind) => self.start_target_poll(kind, window, cx),
            _ => self.target_poll_task = None,
        }
        if let Panel::Device(menu) = panel {
            self.start_input_poll(menu, window, cx);
        }
        if panel == Panel::Device(DeviceMenu::Camera) {
            self.load_listed_camera_formats(cx);
        }
        if panel == Panel::ModeInfo {
            self.mode_info_opened_at = std::time::Instant::now();
            self.mode_info_preview = None;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(MODE_INFO_DRAW_DURATION)
                    .await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// The panel filter -- `ui::TextInput::search`.
    ///
    /// A real field now: caret movement, selection, click-to-position,
    /// double-click-a-word, the clipboard and undo all come from
    /// `TextInputState`. What stays here is the only part the component cannot
    /// know, which is that Escape clears the filter before it closes the panel.
    fn render_search_field(&self, cx: &mut Context<Self>) -> gpui::Div {
        self.search_input
            .update(cx, |input, _| input.set_placeholder(tr::common::search()));

        div().flex().flex_1().min_w_0().child(ui::TextInput::search(
            &self.theme,
            "panel-search",
            &self.search_input,
        ))
    }

    fn render_library_header(&self, kind: LibraryKind, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .items_center()
            .child(self.render_search_field(cx))
            // A blank project: no recording, a background to build on.
            .when(kind == LibraryKind::Recordings, |this| {
                this.child(
                    ui::Button::plain(
                        &theme,
                        "library-new-project",
                        ui::ButtonVariant::Gray,
                        ui::ButtonSize::Sm,
                    )
                    .label(tr::main::library::new_project())
                    .icon("icons/plus.svg")
                    .height(px(36.))
                    .on_click(cx.listener(|_, _, _window, cx| {
                        cx.defer(crate::audio_project::open_blank_in_editor);
                    })),
                )
            })
            .child(
                ui::Button::plain(
                    &theme,
                    "library-import",
                    ui::ButtonVariant::Gray,
                    ui::ButtonSize::Sm,
                )
                .label(kind.import_label())
                .icon("icons/import.svg")
                .height(px(36.))
                .when(kind == LibraryKind::Notes, |button| {
                    button.icon("icons/notebook.svg")
                })
                .on_click(cx.listener(move |_, _, _window, cx| {
                    // `importVideoFromPicker` / `importImageFromPicker`
                    // (`utils/importMedia.ts:58-86`). Deferred out of the
                    // listener because the picker task must start with a
                    // clean App borrow, like every other panel opener.
                    cx.defer(move |cx| match kind {
                        LibraryKind::Recordings => crate::import::pick_and_import_video(cx),
                        LibraryKind::Screenshots => crate::import::pick_and_import_image(cx),
                        LibraryKind::Notes => crate::meetings_ui::documents::open(None, cx),
                    });
                })),
            )
    }

    /// Re-scan whichever library panel is open -- the import pipeline's
    /// refresh seam: a finished import has to land in the panel the user is
    /// probably watching it from.
    pub fn refresh_open_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Panel::Library(kind)) = self.panel {
            self.refresh_library(kind, window, cx);
        }
        cx.notify();
    }

    fn refresh_library(&mut self, kind: LibraryKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.library_kind != kind {
            let id = kind.id().to_string();
            cx.background_executor()
                .spawn(async move { crate::store::update(|state| state.library_tab = Some(id)) })
                .detach();
        }
        self.library_kind = kind;
        if kind == LibraryKind::Notes {
            self.refresh_notes(window, cx);
            return;
        }
        self.library_task = Some(cx.spawn_in(window, async move |this, cx| {
            let (recordings, screenshots) = cx
                .background_executor()
                .spawn(async move {
                    match kind {
                        LibraryKind::Recordings => {
                            let items =
                                library::list_recordings_limited(library::LIBRARY_PANEL_LIMIT);
                            (Some(items), None)
                        }
                        LibraryKind::Screenshots | LibraryKind::Notes => {
                            let items =
                                library::list_screenshots_limited(library::LIBRARY_PANEL_LIMIT);
                            (None, Some(items))
                        }
                    }
                })
                .await;

            let thumbnails = match this.update_in(cx, |this, window, cx| {
                this.set_library(kind, recordings, screenshots, window, cx)
            }) {
                Ok(thumbnails) => thumbnails,
                Err(_) => return,
            };

            let (_decodes, results) = library::spawn_decode_pool(
                cx.background_executor(),
                thumbnails,
                |(index, path, version)| {
                    library::decode_thumbnail(&path).map(|image| (index, path, version, image))
                },
            );
            while let Ok(first) = results.recv_async().await {
                let mut batch = vec![first];
                batch.extend(results.try_iter());
                if this
                    .update_in(cx, |this, window, cx| {
                        for (index, path, version, image) in batch {
                            this.set_library_thumbnail(
                                kind, index, path, version, image, window, cx,
                            );
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    fn set_library(
        &mut self,
        kind: LibraryKind,
        recordings: Option<Vec<RecordingItem>>,
        screenshots: Option<Vec<ScreenshotItem>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(usize, std::path::PathBuf, Option<u128>)> {
        let mut cached_recordings: std::collections::HashMap<_, _> =
            std::collections::HashMap::new();
        let mut cached_screenshots: std::collections::HashMap<_, _> =
            std::collections::HashMap::new();
        match (kind, self.library.take()) {
            (LibraryKind::Recordings, Some(LibraryItems::Recordings(rows))) => {
                cached_recordings = rows
                    .into_iter()
                    .map(|row| (row.item.path.clone(), row))
                    .collect();
            }
            (LibraryKind::Screenshots, Some(LibraryItems::Screenshots(rows))) => {
                cached_screenshots = rows
                    .into_iter()
                    .map(|row| (row.item.path.clone(), row))
                    .collect();
            }
            (_, previous) => {
                self.library = previous;
                self.drop_library_images(window);
            }
        }
        let mut pending = Vec::new();
        self.library = Some(match kind {
            LibraryKind::Notes => LibraryItems::Notes(Vec::new()),
            LibraryKind::Recordings => LibraryItems::Recordings(
                recordings
                    .unwrap_or_default()
                    .into_iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let previous = cached_recordings.remove(&item.path);
                        let changed = previous.as_ref().is_none_or(|row| {
                            row.item.thumbnail != item.thumbnail
                                || row.item.thumbnail_version != item.thumbnail_version
                                || row.thumbnail_stale
                                || row.thumbnail.is_none()
                        });
                        if changed && let Some(path) = item.thumbnail.clone() {
                            pending.push((index, path, item.thumbnail_version));
                        }
                        LibraryRow {
                            item,
                            thumbnail: previous.and_then(|row| row.thumbnail),
                            thumbnail_stale: changed,
                        }
                    })
                    .collect(),
            ),
            LibraryKind::Screenshots => LibraryItems::Screenshots(
                screenshots
                    .unwrap_or_default()
                    .into_iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let previous = cached_screenshots.remove(&item.path);
                        let has_thumbnail =
                            previous.as_ref().is_some_and(|row| row.thumbnail.is_some());
                        let previous_stale =
                            previous.as_ref().is_some_and(|row| row.thumbnail_stale);
                        let changed = !library::screenshot_thumbnail_is_current(
                            &item,
                            previous.as_ref().map(|row| &row.item),
                            has_thumbnail,
                            previous_stale,
                        );
                        if changed && let Some(path) = item.thumbnail.clone() {
                            pending.push((index, path, item.thumbnail_version));
                        }
                        LibraryRow {
                            item,
                            thumbnail: previous.and_then(|row| row.thumbnail),
                            thumbnail_stale: changed,
                        }
                    })
                    .collect(),
            ),
        });
        for (_, row) in cached_recordings {
            if let Some(image) = row.thumbnail {
                let _ = window.drop_image(image);
            }
        }
        for (_, row) in cached_screenshots {
            if let Some(image) = row.thumbnail {
                let _ = window.drop_image(image);
            }
        }
        cx.notify();
        window.refresh();
        pending
    }

    fn set_library_thumbnail(
        &mut self,
        kind: LibraryKind,
        index: usize,
        path: std::path::PathBuf,
        version: Option<u128>,
        image: std::sync::Arc<gpui::RenderImage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let replaced = match (&mut self.library, kind) {
            (Some(LibraryItems::Recordings(rows)), LibraryKind::Recordings) => rows
                .get_mut(index)
                .filter(|row| row.item.thumbnail.as_deref() == Some(path.as_path()))
                .and_then(|row| {
                    row.thumbnail_stale = false;
                    row.thumbnail.replace(image)
                }),
            (Some(LibraryItems::Screenshots(rows)), LibraryKind::Screenshots) => rows
                .get_mut(index)
                .filter(|row| {
                    row.item.thumbnail.as_deref() == Some(path.as_path())
                        && row.item.thumbnail_version == version
                })
                .and_then(|row| {
                    row.thumbnail_stale = false;
                    row.thumbnail.replace(image)
                }),
            _ => None,
        };
        if let Some(old) = replaced {
            let _ = window.drop_image(old);
        }
        cx.notify();
        window.refresh();
    }

    fn drop_library_images(&mut self, window: &mut Window) {
        match self.library.take() {
            Some(LibraryItems::Recordings(rows)) => {
                for row in rows {
                    if let Some(image) = row.thumbnail {
                        let _ = window.drop_image(image);
                    }
                }
            }
            Some(LibraryItems::Screenshots(rows)) => {
                for row in rows {
                    if let Some(image) = row.thumbnail {
                        let _ = window.drop_image(image);
                    }
                }
            }
            Some(LibraryItems::Notes(_)) | None => {}
        }
    }

    fn render_library_grid(&self, kind: LibraryKind, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let grid = div().flex().flex_col().gap(px(8.)).w_full();

        if self.library.is_none() {
            let mut skeletons = Vec::new();
            for _ in 0..4 {
                skeletons.push(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(128.))
                        .rounded(px(8.))
                        .bg(theme.body_fill(3))
                        .into_any_element(),
                );
            }
            return grid.children(skeletons.chunks_mut(2).map(|pair| {
                let mut row = div().flex().flex_row().gap(px(8.)).w_full();
                for card in pair.iter_mut() {
                    row = row.child(std::mem::replace(card, div().into_any_element()));
                }
                if pair.len() == 1 {
                    row = row.child(div().flex_1());
                }
                row
            }));
        }

        if let (LibraryKind::Notes, Some(LibraryItems::Notes(notes))) = (kind, &self.library) {
            let list = self.render_notes_list(notes, cx);
            let shown = notes
                .iter()
                .any(|note| self.matches_search(&note.display_title()));
            if notes.is_empty() || (!shown && !self.search.is_empty()) {
                return grid.child(self.render_library_empty(kind, cx));
            }
            return grid.child(list);
        }

        let mut cards: Vec<gpui::AnyElement> = Vec::new();
        // Running imports lead the grid they will land in, the way an
        // in-progress recording leads the Tauri recordings list.
        for (index, entry) in crate::import::imports_snapshot(cx).iter().enumerate() {
            let wanted = match kind {
                LibraryKind::Recordings => entry.kind == crate::import::ImportKind::Video,
                LibraryKind::Screenshots => entry.kind == crate::import::ImportKind::Image,
                LibraryKind::Notes => false,
            };
            if wanted {
                cards.push(self.render_import_card(index, entry).into_any_element());
            }
        }
        match (kind, &self.library) {
            (LibraryKind::Recordings, Some(LibraryItems::Recordings(rows))) => {
                for row in rows {
                    if !self.matches_search(&row.item.pretty_name) {
                        continue;
                    }
                    cards.push(self.render_recording_card(row, cx).into_any_element());
                }
            }
            (LibraryKind::Screenshots, Some(LibraryItems::Screenshots(rows))) => {
                for row in rows {
                    if !self.matches_search(&row.item.pretty_name) {
                        continue;
                    }
                    cards.push(self.render_screenshot_card(row, cx).into_any_element());
                }
            }
            _ => {}
        }

        if cards.is_empty() {
            return grid.child(self.render_library_empty(kind, cx));
        }

        let view_all = kind.view_all_label();
        let page = kind.settings_page();
        cards.push(
            div()
                .id("library-view-all")
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h(px(LIBRARY_THUMB_HEIGHT))
                .items_center()
                .justify_center()
                .gap(px(8.))
                .rounded(px(LIBRARY_TILE_RADIUS))
                .map(|this| glass_button(this, theme, false))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.gray_12)
                .cursor_pointer()
                .hover(move |style| style.bg(library_tile_hover(theme)))
                .active(move |style| style.bg(glass_press(theme)))
                .child(
                    div()
                        .size(px(30.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(glass_tint(theme, 0.05, 0.1))
                        .child(
                            svg()
                                .path("icons/chevron-right.svg")
                                .size(px(14.))
                                .text_color(theme.gray_11),
                        ),
                )
                .child(view_all)
                .on_click(cx.listener(move |_, _, _window, cx| {
                    cx.defer(move |cx| match page {
                        Some(page) => app_windows::open_settings(page, cx),
                        None => crate::meetings_ui::documents::open(None, cx),
                    });
                }))
                .into_any_element(),
        );

        grid.children(cards.chunks_mut(2).map(|pair| {
            let mut row = div().flex().flex_row().gap(px(8.)).w_full().items_stretch();
            for card in pair.iter_mut() {
                row = row.child(std::mem::replace(card, div().into_any_element()));
            }
            if pair.len() == 1 {
                row = row.child(div().flex_1());
            }
            row
        }))
    }

    fn render_library_empty(&self, kind: LibraryKind, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let searching = !self.search.is_empty();
        let page = kind.settings_page();
        div()
            .flex()
            .flex_col()
            .w_full()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .py(px(32.))
            .child(
                svg()
                    .path(kind.empty_icon())
                    .size(px(20.))
                    .text_color(theme.gray_10),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.gray_12)
                    .child(if searching {
                        kind.no_match()
                    } else {
                        kind.empty_title()
                    }),
            )
            .when(!searching, |this| {
                this.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.gray_11)
                        .text_center()
                        .child(kind.empty_description()),
                )
                .child(
                    ui::Button::plain(
                        &theme,
                        "library-view-all-empty",
                        ui::ButtonVariant::Gray,
                        ui::ButtonSize::Sm,
                    )
                    .label(kind.view_all_label())
                    .on_click(cx.listener(move |_, _, _window, cx| {
                        cx.defer(move |cx| match page {
                            Some(page) => app_windows::open_settings(page, cx),
                            None => crate::meetings_ui::documents::open(None, cx),
                        });
                    })),
                )
            })
    }

    /// The importing card: `ImportProgress.tsx`'s ring drawn in the library
    /// card's shell, with the clips-badge pill relabelled "Importing" -- the
    /// same look the library's in-progress recordings wear.
    fn render_import_card(
        &self,
        index: usize,
        entry: &crate::import::ImportProgress,
    ) -> impl IntoElement {
        let theme = self.theme;
        let converting = entry.stage == crate::import::ImportStage::Converting;
        let ring = {
            let ring =
                ui::CircularProgress::new(px(36.), px(3.), theme.gray(4), theme.blue_9.into());
            if converting {
                ring.progress(entry.progress as f32)
                    .label(theme.gray_12.into(), px(9.))
            } else {
                ring.indeterminate()
            }
        };

        library_tile(div().id(("library-importing", index)), theme)
            .child(
                library_thumb_frame(theme)
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(glass_tint(theme, 0.03, 0.06))
                    .child(ring)
                    .child(library_thumb_rim(theme))
                    .child(library_badge(tr::main::library::importing())),
            )
            .child(library_caption(
                theme,
                crate::streaming_mode::title(
                    crate::streaming_mode::TitleKind::Recording,
                    &entry.pretty_name,
                )
                .into_owned(),
                Some(entry.message.clone()),
            ))
    }

    fn render_recording_card(
        &self,
        row: &LibraryRow<RecordingItem>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let item = &row.item;
        let path = item.path.clone();
        let studio = item.mode == library::RecordingMode::Studio;
        let sharing = item.sharing.clone();
        let mode = item.mode;
        let active = self
            .session
            .read(cx)
            .active_project_dir()
            .map(std::path::Path::to_path_buf);
        let opens_editor = item.opens_editor(active.as_deref());
        let subtitle = item.upload.as_ref().map_or_else(
            || {
                item.status
                    .error()
                    .and_then(crate::instant_integrity::Loss::from_message)
                    .map_or_else(
                        || item.mode.label().to_string(),
                        crate::instant_integrity::Loss::local_warning,
                    )
            },
            |upload| {
                upload.last_error.as_deref().map_or_else(
                    || upload.label().to_string(),
                    crate::i18n::messages::localize,
                )
            },
        );
        let actions = self.render_recording_card_actions(item, cx);

        self.library_card(
            gpui::ElementId::Path(item.path.as_path().into()),
            row.thumbnail.clone(),
            if item.audio_only {
                "icons/microphone.svg"
            } else {
                "icons/square-play.svg"
            },
            crate::streaming_mode::title(
                crate::streaming_mode::TitleKind::Recording,
                &item.pretty_name,
            )
            .into_owned(),
            Some(subtitle),
            item.clip_count,
            cx.listener(move |_, _, _window, cx| {
                if studio && opens_editor {
                    let path = path.clone();
                    cx.defer(move |cx| app_windows::open_editor(path, cx));
                } else if !studio && let Some(url) = &sharing {
                    crate::instant_integrity::open_link(&path, url, cx);
                } else if !studio {
                    library::open_recording_folder(&path, mode, cx);
                }
            }),
            actions,
            theme,
        )
    }

    fn render_recording_card_actions(
        &self,
        item: &RecordingItem,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let path = item.path.clone();
        let mode = item.mode;
        let sharing = item.sharing.clone();
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(2.));
        let active = self
            .session
            .read(cx)
            .active_project_dir()
            .map(std::path::Path::to_path_buf);
        if item.opens_editor(active.as_deref()) {
            let editor = path.clone();
            row = row.child(self.library_action(
                "lib-rec-edit",
                "icons/edit.svg",
                tr::settings::recordings::edit(),
                cx.listener(move |_, _, _window, cx| {
                    let editor = editor.clone();
                    cx.defer(move |cx| app_windows::open_editor(editor, cx));
                }),
            ));
        }
        if let Some(url) = sharing {
            let link_project = path.clone();
            row = row.child(self.library_action(
                "lib-rec-link",
                "icons/link.svg",
                tr::settings::recordings::open_link(),
                move |_, _, cx| crate::instant_integrity::open_link(&link_project, &url, cx),
            ));
        }
        if item
            .upload
            .as_ref()
            .is_some_and(crate::upload::queue::UploadState::can_retry)
        {
            let retry_path = path.clone();
            row = row.child(self.library_action(
                "lib-rec-retry",
                "icons/rotate-ccw.svg",
                tr::settings::recordings::retry_upload(),
                cx.listener(move |_, _, window, cx| {
                    let path = retry_path.clone();
                    cx.spawn_in(window, async move |this, cx| {
                        let Ok(task) = cx.update(|_, cx| {
                            gpui_tokio::Tokio::spawn(cx, crate::upload::queue::retry(path))
                        }) else {
                            return;
                        };
                        if let Err(error) =
                            task.await.unwrap_or_else(|error| Err(error.to_string()))
                        {
                            tracing::warn!(%error, "Upload retry deferred");
                        }
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.refresh_open_library(window, cx)
                        });
                    })
                    .detach();
                }),
            ));
        }
        if item.audio_only {
            let audio = path.clone();
            row = row.child(self.library_action(
                "lib-rec-save-audio",
                "icons/download.svg",
                tr::settings::recordings::save_audio(),
                move |_, window, cx| {
                    crate::audio_project::save_audio_as(audio.clone(), window, cx);
                },
            ));
        }
        let folder = path.clone();
        row = row.child(self.library_action(
            "lib-rec-folder",
            "icons/folder.svg",
            tr::settings::screenshots::open_folder(),
            move |_, _, cx| library::open_recording_folder(&folder, mode, cx),
        ));
        // The recording being captured or finalized owns its folder; the
        // delete itself refuses it too.
        if library::is_recording_in_progress(&path) {
            return row;
        }
        row.child(self.library_action(
            "lib-rec-delete",
            "icons/trash.svg",
            tr::settings::recordings::delete(),
            cx.listener(move |this, _, window, cx| {
                this.delete_library_recording(path.clone(), window, cx);
            }),
        ))
    }

    fn render_screenshot_card(
        &self,
        row: &LibraryRow<ScreenshotItem>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let item = &row.item;
        let png = item.path.clone();
        let actions = self.render_screenshot_card_actions(item, cx);
        self.library_card(
            gpui::ElementId::Path(item.path.as_path().into()),
            row.thumbnail.clone(),
            "icons/image.svg",
            crate::streaming_mode::title(
                crate::streaming_mode::TitleKind::Screenshot,
                &item.pretty_name,
            )
            .into_owned(),
            None,
            0,
            move |_, _, cx| {
                let png = png.clone();
                cx.defer(move |cx| app_windows::open_screenshot_editor(png, cx));
            },
            actions,
            theme,
        )
    }

    fn render_screenshot_card_actions(
        &self,
        item: &ScreenshotItem,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let name = item.pretty_name.clone();
        let bundle = item.bundle.clone();
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(2.))
            .child(self.library_action(
                "lib-ss-copy",
                "icons/copy.svg",
                tr::settings::screenshots::copy(),
                {
                    let bundle = bundle.clone();
                    move |_, _, cx| {
                        let copied = crate::screenshot_output::copy_bundle(bundle.clone(), cx);
                        cx.spawn(async move |_| {
                            if let Err(error) = copied.await {
                                tracing::warn!("copying screenshot failed: {error}");
                                crate::platform::alert_dialog(
                                    tr::main::library::copy_screenshot_failed(),
                                    &error,
                                );
                            }
                        })
                        .detach();
                    }
                },
            ))
            .child(self.library_action(
                "lib-ss-save",
                "icons/download.svg",
                tr::settings::screenshots::save_as(),
                cx.listener({
                    let bundle = bundle.clone();
                    move |this, _, window, cx| {
                        this.save_screenshot(bundle.clone(), name.clone(), window, cx);
                    }
                }),
            ))
            .when_some(item.hdr_original.clone(), |actions, hdr| {
                let name = item.pretty_name.clone();
                actions.child(self.library_action(
                    "lib-ss-save-hdr",
                    "icons/hdr.svg",
                    tr::settings::screenshots::save_hdr_original(),
                    cx.listener(move |_, _, window, cx| {
                        crate::screenshot::save_original(hdr.clone(), name.clone(), window, cx);
                    }),
                ))
            })
            .child(self.library_action(
                "lib-ss-open",
                "icons/folder.svg",
                tr::settings::screenshots::open_folder(),
                {
                    let bundle = bundle.clone();
                    move |_, _, cx| library::reveal_path(&bundle, cx)
                },
            ))
            .child(self.library_action(
                "lib-ss-delete",
                "icons/trash.svg",
                tr::settings::screenshots::delete(),
                cx.listener(move |this, _, window, cx| {
                    this.delete_library_screenshot(bundle.clone(), window, cx);
                }),
            ))
    }

    fn library_action(
        &self,
        id: impl Into<gpui::ElementId>,
        icon: &'static str,
        label: &'static str,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label)
            .tooltip(move |_, cx| ui::Tooltip::new(&theme, label).view(cx))
            .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
            .flex_1()
            .h(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .hover(move |style| style.bg(glass_hover(theme)))
            .active(move |style| style.bg(glass_press(theme)))
            .child(svg().path(icon).size(px(14.)).text_color(theme.gray_11))
            .on_click(on_click)
    }

    #[allow(clippy::too_many_arguments)]
    fn library_card(
        &self,
        id: impl Into<gpui::ElementId>,
        thumbnail: Option<std::sync::Arc<gpui::RenderImage>>,
        fallback: &'static str,
        label: String,
        subtitle: Option<String>,
        clip_count: u32,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
        actions: impl IntoElement,
        theme: Theme,
    ) -> impl IntoElement {
        let veil = thumbnail
            .is_some()
            .then(|| crate::streaming_mode::veil(LIBRARY_THUMB_RADIUS, theme.gray_2.into()))
            .flatten();
        let thumb = match thumbnail {
            Some(image) => {
                use gpui::StyledImage as _;
                img(image)
                    .size_full()
                    .rounded(px(LIBRARY_THUMB_RADIUS))
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element()
            }
            None => library_placeholder(theme, fallback).into_any_element(),
        };

        library_tile(div().id(id), theme)
            .child(
                div()
                    .id("library-card-open")
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .child(
                        library_thumb_frame(theme)
                            .child(thumb)
                            .children(veil)
                            .child(library_thumb_rim(theme))
                            .when(clip_count > 1, |this| {
                                this.child(library_badge(tr::main::library::clips(
                                    clip_count as usize,
                                )))
                            }),
                    )
                    .child(library_caption(theme, label, subtitle))
                    .on_click(on_click),
            )
            .child(actions)
    }

    fn delete_library_recording(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |_, cx| {
            if !crate::platform::confirm_dialog(
                "Cap",
                tr::main::delete_recording_confirm(),
                tr::common::yes(),
                tr::common::no(),
                false,
            ) {
                return;
            }
            let Ok(editor_closing) =
                cx.update(|_, cx| crate::app_windows::delete_closing_open_editor(&path, cx))
            else {
                return;
            };
            if editor_closing {
                return;
            }
            let Ok(task) = cx.update(|_, cx| {
                gpui_tokio::Tokio::spawn(cx, crate::upload::queue::delete_recording(path.clone()))
            }) else {
                return;
            };
            let deleted = task.await.unwrap_or_else(|error| Err(error.to_string()));
            if let Err(error) = deleted {
                tracing::error!(path = %path.display(), "deleting the recording failed: {error}");
                crate::platform::alert_dialog(tr::dialog::delete_recording::failed_title(), &error);
                return;
            }
            app_windows::finish_library_recording_delete(cx);
        })
        .detach();
    }

    fn delete_library_screenshot(
        &mut self,
        bundle: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = app_windows::screenshot_editor_key(&bundle);
        cx.spawn_in(window, async move |_this, cx| {
            if !crate::platform::confirm_dialog(
                "Cap",
                tr::main::delete_screenshot_confirm(),
                tr::common::yes(),
                tr::common::no(),
                false,
            ) {
                return;
            }
            let deleted = cx
                .background_executor()
                .spawn({
                    let bundle = bundle.clone();
                    async move { library::delete_screenshot(&bundle) }
                })
                .await;
            if let Err(error) = deleted {
                tracing::error!(path = %bundle.display(), "deleting the screenshot failed: {error}");
                return;
            }
            app_windows::finish_library_screenshot_delete(key, cx);
        })
        .detach();
    }

    fn save_screenshot(
        &mut self,
        bundle: std::path::PathBuf,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let extension = crate::screenshot_output::OutputSettings::load()
            .file_format
            .extension();
        cx.spawn_in(window, async move |this, cx| {
            let dest = crate::platform::save_file_panel_async(
                &format!("{name}.{extension}"),
                &[extension],
                cx,
            )
            .await;
            if this.update_in(cx, |_, _, _| ()).is_err() {
                return;
            }
            let Some(dest) = dest else {
                return;
            };
            let Ok(saved) = this.update_in(cx, |_, _, cx| {
                crate::screenshot_output::save_bundle_to(bundle, dest, cx)
            }) else {
                return;
            };
            if let Err(error) = saved.await {
                tracing::error!("saving screenshot failed: {error}");
                crate::platform::alert_dialog(
                    tr::recordings_overlay::progress::save_failed(),
                    &error,
                );
            }
        })
        .detach();
    }

    /// Case-insensitive substring match, the same test the Tauri panels filter
    /// on before they highlight the matched run.
    /// The Library perf bench types into the panel's search field.
    pub(crate) fn bench_set_search(&mut self, text: &str, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |input, cx| input.set_text(text.to_string(), cx));
        self.search = text.to_string();
        cx.notify();
    }

    pub(crate) fn matches_search(&self, haystack: &str) -> bool {
        if self.search.is_empty() {
            return true;
        }
        haystack
            .to_lowercase()
            .contains(&self.search.to_lowercase())
    }

    /// The filter field's own events. Escape is the panel's, not the field's:
    /// the first one clears the filter, a second one leaves -- which is why
    /// `TextInputState` emits `Cancelled` instead of deciding.
    fn on_search_event(
        &mut self,
        input: Entity<ui::TextInputState>,
        event: &ui::TextInputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            ui::TextInputEvent::Changed => {
                self.search = input.read(cx).text().to_string();
                cx.notify();
            }
            ui::TextInputEvent::Cancelled => {
                self.dismiss_main(cx);
            }
            _ => {}
        }
    }

    fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search.clear();
        self.search_input
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }

    fn render_device_list(&self, menu: DeviceMenu, cx: &mut Context<Self>) -> gpui::Div {
        if self.device_format_target.is_some() {
            return self.render_device_formats(menu, cx);
        }
        let theme = self.theme;
        let list = div().flex().flex_col().gap(px(4.)).w_full();

        if self.enumerating {
            return list.child(
                div()
                    .py(px(24.))
                    .w_full()
                    .text_size(px(14.))
                    .text_color(theme.gray_11)
                    .child(tr::common::loading()),
            );
        }

        let list = list.children(self.render_access_banner(menu, cx));

        // The "none" row is always offered and is never filtered out -- it is
        // how you turn the device off, not a search result.
        let mut rows = vec![
            self.render_device_list_row(
                SharedString::from(format!("{}-none", menu.id_name())),
                "icons/circle-x.svg",
                menu.none_label().to_string(),
                None,
                match menu {
                    DeviceMenu::Camera => {
                        self.camera.is_none() && !self.camera_picture_selected(cx)
                    }
                    DeviceMenu::Microphone => self.microphone.is_none(),
                },
                None,
                cx.listener(move |this, _, _window, cx| {
                    if !this.device_changes_allowed(cx) {
                        return;
                    }
                    match menu {
                        DeviceMenu::Camera => {
                            this.set_camera_selection(None, cx);
                        }
                        DeviceMenu::Microphone => {
                            this.set_microphone_selection(None, cx);
                        }
                    }
                    this.finish_device_pick(menu, false, cx);
                }),
            )
            .into_any_element(),
        ];

        let mut matched = 0usize;
        match menu {
            DeviceMenu::Camera => {
                for camera in self
                    .devices
                    .cameras
                    .iter()
                    .filter(|camera| self.matches_search(&camera.label))
                {
                    matched += 1;
                    let selected = self
                        .camera
                        .as_ref()
                        .is_some_and(|selected| selected.device_id == camera.device_id);
                    let chosen = camera.clone();

                    rows.push(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(4.))
                            .w_full()
                            .child(
                                self.render_device_list_row(
                                    SharedString::from(format!("camera-{}", camera.device_id)),
                                    menu.icon(),
                                    camera.label.clone(),
                                    // The applied format lands a moment after
                                    // the camera opens; until then the row
                                    // keeps its available line, so it never
                                    // changes height.
                                    selected
                                        .then(|| {
                                            Feeds::global(cx)
                                                .read(cx)
                                                .applied_device_settings()
                                                .camera
                                                .map(|settings| {
                                                    DeviceFormat::Camera(settings).label()
                                                })
                                        })
                                        .flatten()
                                        .or_else(|| {
                                            camera.best_format.map(|format| {
                                                tr::main::device::format::available(
                                                    format.describe(),
                                                )
                                            })
                                        }),
                                    selected,
                                    None,
                                    cx.listener(move |this, _, _window, cx| {
                                        if !this.device_changes_allowed(cx) {
                                            return;
                                        }
                                        this.ensure_media_access(OSPermission::Camera, cx);
                                        this.set_camera_selection(Some(chosen.clone()), cx);
                                        this.finish_device_pick(menu, true, cx);
                                    }),
                                )
                                .flex_1()
                                .min_w_0(),
                            )
                            .child(self.render_device_format_button(
                                DeviceFormatTarget::Camera(camera.clone()),
                                cx,
                            ))
                            .into_any_element(),
                    );
                }
                if self.matches_search(tr::main::device::picture::label()) {
                    rows.push(self.render_camera_picture_row(cx).into_any_element());
                }
            }
            DeviceMenu::Microphone => {
                for mic in self
                    .devices
                    .microphones
                    .iter()
                    .filter(|mic| self.matches_search(&mic.name))
                {
                    matched += 1;
                    let selected = self
                        .microphone
                        .as_ref()
                        .is_some_and(|selected| selected.name == mic.name);
                    let chosen = mic.clone();

                    rows.push(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(4.))
                            .w_full()
                            .child(
                                self.render_device_list_row(
                                    SharedString::from(format!("mic-{}", mic.name)),
                                    menu.icon(),
                                    mic.name.clone(),
                                    selected
                                        .then(|| {
                                            Feeds::global(cx)
                                                .read(cx)
                                                .applied_device_settings()
                                                .microphone
                                                .map(|settings| {
                                                    DeviceFormat::Microphone(settings).label()
                                                })
                                        })
                                        .flatten()
                                        .or_else(|| {
                                            mic.describe().map(tr::main::device::format::available)
                                        }),
                                    selected,
                                    selected.then(|| self.device_microphone_level.clone()),
                                    cx.listener(move |this, _, _window, cx| {
                                        if !this.device_changes_allowed(cx) {
                                            return;
                                        }
                                        this.ensure_media_access(OSPermission::Microphone, cx);
                                        this.set_microphone_selection(Some(chosen.clone()), cx);
                                        this.finish_device_pick(menu, true, cx);
                                    }),
                                )
                                .flex_1()
                                .min_w_0(),
                            )
                            .child(self.render_device_format_button(
                                DeviceFormatTarget::Microphone(mic.name.clone()),
                                cx,
                            ))
                            .into_any_element(),
                    );
                }
            }
        }

        let list = list.child(grouped_list(theme, rows, 34.));
        if matched == 0 {
            list.child(self.render_empty_state(menu.empty_message(!self.search.is_empty())))
        } else {
            list
        }
    }

    fn open_device_formats(&mut self, target: DeviceFormatTarget, cx: &mut Context<Self>) {
        if !self.device_changes_allowed(cx) {
            return;
        }
        self.device_format_generation += 1;
        let generation = self.device_format_generation;
        self.device_format_value = Some(match &target {
            DeviceFormatTarget::Camera(camera) => DeviceFormat::Camera(
                crate::store::RecordingDeviceSettings::for_camera(
                    &camera.device_id,
                    camera.model_id.as_ref(),
                )
                .unwrap_or_default(),
            ),
            DeviceFormatTarget::Microphone(name) => DeviceFormat::Microphone(
                crate::store::RecordingDeviceSettings::for_microphone(name).unwrap_or_default(),
            ),
        });
        self.device_format_target = Some(target.clone());
        self.device_format_notice = None;
        let should_query = match &target {
            DeviceFormatTarget::Camera(camera) => camera.formats.is_empty(),
            DeviceFormatTarget::Microphone(_) => true,
        };
        self.device_formats = match &target {
            DeviceFormatTarget::Camera(camera) => Some(Ok(std::iter::once(DeviceFormat::Camera(
                Default::default(),
            ))
            .chain(
                camera
                    .formats
                    .iter()
                    .map(|format| DeviceFormat::Camera(format.settings())),
            )
            .collect())),
            _ => None,
        };
        if should_query {
            cx.spawn(async move |this, cx| {
                let (formats, camera_formats, notice) = cx
                    .background_executor()
                    .spawn(async move {
                        match target {
                            DeviceFormatTarget::Camera(camera) => {
                                let formats = devices::camera_formats(&camera.device_id);
                                let metadata = formats.as_ref().ok().cloned();
                                let (choices, notice) = camera_format_choices(formats);
                                (Ok(choices), metadata, notice)
                            }
                            DeviceFormatTarget::Microphone(name) => {
                                let formats = devices::microphone_formats(&name).map(|formats| {
                                    std::iter::once(DeviceFormat::Microphone(Default::default()))
                                        .chain(formats.into_iter().map(DeviceFormat::Microphone))
                                        .collect()
                                });
                                (formats, None, None)
                            }
                        }
                    })
                    .await;
                this.update(cx, |this, cx| {
                    if this.device_format_generation != generation
                        || this.device_format_target.is_none()
                    {
                        return;
                    }
                    if let Some(formats) = camera_formats
                        && let Some(DeviceFormatTarget::Camera(camera)) = &this.device_format_target
                        && !this.devices.update_camera_formats(camera, formats)
                    {
                        this.device_formats =
                            Some(Err(tr::main::device::format::camera_changed().into()));
                        cx.notify();
                        return;
                    }
                    this.device_format_notice = notice;
                    this.device_formats = Some(formats);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Fills in the formats of listed cameras off the main thread, so each row
    /// can show what it offers. Discovery on Windows leaves them empty because
    /// opening an unused camera can block (#5369). The selected camera is left
    /// alone while its preview may hold the device. A camera that answered, or
    /// never answers, is not asked again while it stays connected.
    fn load_listed_camera_formats(&mut self, cx: &mut Context<Self>) {
        if !cfg!(windows) {
            return;
        }
        let cameras = &self.devices.cameras;
        // Runs on menu open and on each camera list change while it is open, so
        // a camera unplugged since its read is asked again when it returns.
        self.camera_format_loads
            .retain(|id| cameras.iter().any(|camera| &camera.device_id == id));
        let selected = self.camera.as_ref().map(|camera| camera.device_id.clone());
        let pending: Vec<CameraOption> = self
            .devices
            .cameras
            .iter()
            .filter(|camera| {
                camera.formats.is_empty()
                    && selected.as_ref() != Some(&camera.device_id)
                    && !self.camera_format_loads.contains(&camera.device_id)
            })
            .cloned()
            .collect();
        for camera in pending {
            self.camera_format_loads.insert(camera.device_id.clone());
            cx.spawn(async move |this, cx| {
                let device_id = camera.device_id.clone();
                let formats = cx
                    .background_executor()
                    .spawn(async move { devices::camera_formats(&device_id) })
                    .await;
                this.update(cx, |this, cx| {
                    let filled = formats
                        .is_ok_and(|formats| this.devices.update_camera_formats(&camera, formats));
                    if filled {
                        cx.notify();
                    } else {
                        // Gone or unreadable for now: the next menu open asks again.
                        this.camera_format_loads.remove(&camera.device_id);
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn device_format_target_selected(&self, target: &DeviceFormatTarget) -> bool {
        match target {
            DeviceFormatTarget::Camera(camera) => self
                .camera
                .as_ref()
                .is_some_and(|selected| selected.device_id == camera.device_id),
            DeviceFormatTarget::Microphone(name) => self
                .microphone
                .as_ref()
                .is_some_and(|selected| selected.name == *name),
        }
    }

    fn choose_device_format(&mut self, format: DeviceFormat, cx: &mut Context<Self>) {
        if !self.device_changes_allowed(cx) {
            return;
        }
        let Some(target) = self.device_format_target.clone() else {
            return;
        };
        if !self
            .device_formats
            .as_ref()
            .and_then(|formats| formats.as_ref().ok())
            .is_some_and(|formats| formats.contains(&format))
        {
            return;
        }
        self.device_format_notice = None;
        if !self.device_format_target_selected(&target) {
            self.complete_device_format_save(&target, format, cx);
            return;
        }
        let feeds = Feeds::global(cx);
        let epoch = feeds.update(cx, |feeds, cx| match format {
            DeviceFormat::Camera(settings) => {
                feeds.set_camera_with_settings(feeds.camera.clone(), Some(settings), cx)
            }
            DeviceFormat::Microphone(settings) => {
                feeds.set_microphone_with_settings(feeds.microphone.clone(), Some(settings), cx)
            }
        });
        self.device_format_pending = Some(PendingDeviceFormat {
            target,
            format,
            epoch,
        });
        let result = match format {
            DeviceFormat::Camera(_) => feeds.read(cx).camera_configuration_result(epoch),
            DeviceFormat::Microphone(_) => feeds.read(cx).microphone_configuration_result(epoch),
        };
        self.finish_device_format_change(result, cx);
        cx.notify();
    }

    fn finish_device_format_change(
        &mut self,
        result: Option<Result<(), String>>,
        cx: &mut Context<Self>,
    ) {
        let still_owned = !self.device_restore_suspended
            && self.session.read(cx).phase == Phase::Idle
            && self
                .device_format_pending
                .as_ref()
                .is_some_and(|pending| self.device_format_target_selected(&pending.target));
        let Some(result) = complete_format_request(
            &mut self.device_format_pending,
            result,
            still_owned,
            save_device_format,
        ) else {
            return;
        };
        match result {
            Ok(format) => {
                self.device_format_value = Some(format);
                self.device_format_notice = None;
            }
            Err(error) => {
                self.device_format_notice = Some(error.clone());
                self.session.update(cx, |session, cx| {
                    session.error = Some(tr::main::device::format::apply_failed(&error));
                    cx.notify();
                });
            }
        }
        cx.notify();
    }

    fn complete_device_format_save(
        &mut self,
        target: &DeviceFormatTarget,
        format: DeviceFormat,
        cx: &mut Context<Self>,
    ) {
        if save_device_format(target, format) {
            self.device_format_value = Some(format);
            self.device_format_notice = None;
        } else {
            let error = tr::main::device::format::save_failed().to_string();
            self.device_format_notice = Some(error.clone());
            self.session.update(cx, |session, cx| {
                session.error = Some(error);
                cx.notify();
            });
        }
        cx.notify();
    }

    fn render_device_formats(&self, menu: DeviceMenu, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let applied = self
            .device_format_target
            .as_ref()
            .filter(|target| self.device_format_target_selected(target))
            .and_then(|target| {
                let settings = Feeds::global(cx).read(cx).applied_device_settings();
                match target {
                    DeviceFormatTarget::Camera(_) => settings.camera.map(DeviceFormat::Camera),
                    DeviceFormatTarget::Microphone(_) => {
                        settings.microphone.map(DeviceFormat::Microphone)
                    }
                }
            });
        let device = self
            .device_format_target
            .as_ref()
            .map(|target| match target {
                DeviceFormatTarget::Camera(camera) => camera_label(&camera.label),
                DeviceFormatTarget::Microphone(name) => name.clone(),
            });
        let caption = |text: SharedString, color: Hsla| {
            div()
                .px(px(4.))
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(color)
                .child(text)
        };

        let rows: Vec<gpui::AnyElement> = match &self.device_formats {
            // Placeholders the height of real rows, so the list does not jump
            // when the formats arrive.
            None => (0..3usize)
                .map(|index| {
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(8.))
                        .min_h(px(36.))
                        .child(
                            div()
                                .w(px(88. - index as f32 * 12.))
                                .h(px(10.))
                                .rounded_full()
                                .bg(glass_tint(theme, 0.08, 0.12)),
                        )
                        .child(
                            div()
                                .w(px(36.))
                                .h(px(10.))
                                .rounded_full()
                                .bg(glass_tint(theme, 0.05, 0.08)),
                        )
                        .into_any_element()
                })
                .collect(),
            Some(Err(_)) => Vec::new(),
            Some(Ok(formats)) => formats
                .iter()
                .enumerate()
                .map(|(index, format)| {
                    let format = *format;
                    self.render_device_format_row(
                        index,
                        format,
                        self.device_format_value == Some(format),
                        applied == Some(format),
                        cx,
                    )
                    .into_any_element()
                })
                .collect(),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .px(px(4.))
                    .child(
                        div()
                            .size(px(32.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .map(|this| glass_button(this, theme, false))
                            .child(
                                svg()
                                    .path(menu.icon())
                                    .size(px(16.))
                                    .text_color(theme.gray_11),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .children(device.map(|device| {
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.gray_12)
                                    .child(device)
                            }))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(theme.gray_10)
                                    .child(match (applied, &self.device_formats) {
                                        (Some(format), _) => {
                                            tr::main::device::format::current(format.label())
                                        }
                                        (None, None) => {
                                            tr::main::device::format::loading().to_string()
                                        }
                                        (None, Some(_)) => {
                                            tr::main::device::format::preferred().to_string()
                                        }
                                    }),
                            ),
                    ),
            )
            .when(!rows.is_empty(), |this| {
                this.child(grouped_list(theme, rows, 8.))
            })
            .when_some(
                self.device_formats
                    .as_ref()
                    .and_then(|formats| formats.as_ref().err()),
                |this, error| this.child(caption(error.clone().into(), theme.amber_11.into())),
            )
            .when(self.device_format_pending.is_some(), |this| {
                this.child(caption(
                    tr::main::device::format::applying().into(),
                    theme.gray_11.into(),
                ))
            })
            .when_some(self.device_format_notice.as_ref(), |this, notice| {
                this.child(caption(notice.clone().into(), theme.amber_11.into()))
            })
    }

    fn render_device_format_row(
        &self,
        index: usize,
        format: DeviceFormat,
        chosen: bool,
        applied: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        let (primary, secondary) = format.parts();
        div()
            .id(("device-format", index))
            .when(self.keyboard_nav, ui::keyboard_nav::stop)
            .role(gpui::Role::Button)
            .aria_label(format.label())
            .aria_selected(chosen)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .min_h(px(36.))
            .w_full()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |style| style.bg(glass_hover(theme)))
            .active(move |style| style.bg(glass_press(theme)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(theme.gray_12)
                    .when(applied, |this| this.font_weight(FontWeight::MEDIUM))
                    .child(primary),
            )
            .children(secondary.map(|secondary| {
                div()
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .text_color(theme.gray_10)
                    .child(secondary)
            }))
            .child(div().size(px(14.)).flex_shrink_0().when(chosen, |this| {
                this.child(
                    svg()
                        .path("icons/check.svg")
                        .size(px(14.))
                        .text_color(theme.blue_500),
                )
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.choose_device_format(format, cx)))
    }

    fn finish_device_pick(&mut self, menu: DeviceMenu, picked: bool, cx: &mut Context<Self>) {
        let arm = device_pick_arms(self.arm_target_on_pick, menu, picked);
        self.close_panel(cx);
        if let Some(target) = arm {
            self.arm_target(target, cx);
        }
    }

    fn render_camera_picture_row(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let selected = self.camera_picture_selected(cx);
        let remembered = self.has_remembered_camera_picture(cx);
        let enabled = self.device_changes_allowed(cx);
        let row = self
            .render_device_list_row(
                SharedString::from("camera-picture"),
                "icons/image.svg",
                if remembered {
                    tr::main::device::picture::label()
                } else {
                    tr::main::device::picture::choose()
                }
                .to_string(),
                Some(tr::main::device::picture::detail().to_string()),
                selected,
                None,
                cx.listener(move |this, _, window, cx| {
                    if !this.device_changes_allowed(cx) {
                        return;
                    }
                    if !this.camera_picture_selected(cx) {
                        crate::camera_picture::select_or_choose(window, cx);
                    }
                    this.close_panel(cx);
                }),
            )
            .flex_1()
            .min_w_0();
        div()
            .flex()
            .flex_row()
            .gap(px(4.))
            .w_full()
            .child(row)
            .when(remembered, |this| {
                this.child(
                    div()
                        .id("camera-picture-change")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(32.))
                        .flex_shrink_0()
                        .rounded(px(9.))
                        .role(gpui::Role::Button)
                        .aria_label(tr::main::device::picture::change())
                        .tooltip(move |_, cx| {
                            ui::Tooltip::new(&theme, tr::main::device::picture::change()).view(cx)
                        })
                        .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                        .when(enabled, |button| {
                            button
                                .cursor_pointer()
                                .hover(move |style| style.bg(glass_hover(theme)))
                                .active(move |style| style.bg(glass_press(theme)))
                        })
                        .when(!enabled, |button| button.opacity(0.45))
                        .child(
                            svg()
                                .path("icons/pencil.svg")
                                .size(px(14.))
                                .text_color(theme.gray_10),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.device_changes_allowed(cx) {
                                crate::camera_picture::choose(window, cx);
                            }
                            this.close_panel(cx);
                        })),
                )
            })
    }

    fn render_device_format_button(
        &self,
        target: DeviceFormatTarget,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        let enabled = self.device_changes_allowed(cx);
        let name = match &target {
            DeviceFormatTarget::Camera(camera) => format!("camera-format-{}", camera.device_id),
            DeviceFormatTarget::Microphone(name) => format!("mic-format-{name}"),
        };
        div()
            .id(SharedString::from(name))
            .flex()
            .items_center()
            .justify_center()
            .w(px(32.))
            .flex_shrink_0()
            .rounded(px(9.))
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .hover(move |style| style.bg(glass_hover(theme)))
                    .active(move |style| style.bg(glass_press(theme)))
            })
            .when(!enabled, |button| button.opacity(0.45))
            .child(
                svg()
                    .path("icons/settings-2.svg")
                    .size(px(15.))
                    .text_color(theme.gray_10),
            )
            .on_click(
                cx.listener(move |this, _, _, cx| this.open_device_formats(target.clone(), cx)),
            )
    }

    /// The width one target card gets, computed rather than flexed.
    ///
    /// Two columns inside `render_body`'s `px-[13px]` and the panel body's
    /// `px-2`, with an 8px gutter: `(W - 26 - 16 - 8) / 2`. A `flex_1` card
    /// carrying three lines of text re-measures its children every layout pass,
    /// which is fine for four cards and catastrophic for the forty a window
    /// picker routinely holds, so the grid states the width and the cards take
    /// it with `flex_none`.
    fn target_card_width(&self) -> f32 {
        (MAIN_WINDOW_WIDTH - 50.) / 2.
    }

    /// `TargetMenuGrid`: two columns of cards.
    ///
    /// Each card leads with a live 320x180 capture of the display or window
    /// (`target_thumbnails`), falling back to the target's icon on `gray-4` --
    /// which is exactly what the Tauri card does before its thumbnail arrives
    /// or when the `<img>` errors (`TargetCard.tsx:367-374`).
    fn render_target_grid(&self, target: TargetType, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let grid = div().flex().flex_col().gap(px(8.)).w_full();

        if self.enumerating {
            return grid.child(
                div()
                    .py(px(24.))
                    .w_full()
                    .text_size(px(14.))
                    .text_color(theme.gray_11)
                    .child(tr::common::loading()),
            );
        }

        let mut cards: Vec<gpui::AnyElement> = Vec::new();

        match target {
            TargetType::Display => {
                for display in self
                    .devices
                    .displays
                    .iter()
                    .filter(|display| self.matches_search(&display.label))
                {
                    let selected = self
                        .selected_display
                        .as_ref()
                        .is_some_and(|current| current.id == display.id);
                    let chosen = display.clone();

                    cards.push(
                        self.render_target_card(
                            SharedString::from(format!("display-{}", display.id)),
                            self.thumbnails.display(&display.id),
                            "icons/screen.svg",
                            display.label.clone(),
                            None,
                            display.describe_refresh_rate(),
                            selected,
                            cx.listener(move |this, _, _window, cx| {
                                this.selected_display = Some(chosen.clone());
                                this.screenshot_hidden_target = None;
                                this.target = Some(TargetType::Display);
                                this.end_capture_mode(cx);
                                this.close_panel(cx);
                                this.sync_overlays(cx);
                            }),
                        )
                        .into_any_element(),
                    );
                }
            }
            TargetType::Window => {
                for window in self.devices.windows.iter().filter(|w| {
                    self.matches_search(&w.shown_label()) || self.matches_search(&w.shown_app())
                }) {
                    let selected = self
                        .selected_window
                        .as_ref()
                        .is_some_and(|current| current.id == window.id);
                    let chosen = window.clone();

                    cards.push(
                        self.render_target_card(
                            SharedString::from(format!("window-{}", window.id)),
                            self.thumbnails.window(&window.id),
                            "icons/window.svg",
                            window.shown_label(),
                            Some(window.shown_app()),
                            window.describe_metadata(),
                            selected,
                            cx.listener(move |this, _, _window, cx| {
                                this.selected_window = Some(chosen.clone());
                                this.screenshot_hidden_target = None;
                                this.target = Some(TargetType::Window);
                                this.end_capture_mode(cx);
                                this.close_panel(cx);
                                this.sync_overlays(cx);
                                this.focus_selected_window(cx);
                            }),
                        )
                        .into_any_element(),
                    );
                }
            }
            // Area, Camera Only and Audio Only have nothing to pick between.
            TargetType::Area | TargetType::CameraOnly | TargetType::AudioOnly => {}
        }

        if cards.is_empty() {
            return grid.child(
                self.render_empty_state(match (target, self.search.is_empty()) {
                    (TargetType::Display, true) => tr::main::target::no_displays(),
                    (TargetType::Display, false) => tr::main::target::no_matching_displays(),
                    (_, true) => tr::main::target::no_windows(),
                    (_, false) => tr::main::target::no_matching_windows(),
                }),
            );
        }

        // Two columns, laid out as rows of two. The cards carry their own
        // width (`target_card_width`), so a lone trailing card keeps half the
        // row without needing a spacer to hold the other half open.
        grid.children(
            cards
                .into_iter()
                .collect::<Vec<_>>()
                .chunks_mut(2)
                .map(|pair| {
                    let mut row = div().flex().flex_row().gap(px(8.)).w_full().items_stretch();
                    for card in pair.iter_mut() {
                        row = row.child(std::mem::replace(card, div().into_any_element()));
                    }
                    row
                })
                .collect::<Vec<_>>(),
        )
    }

    /// `TargetCard`: a 76px (`h-19`) thumbnail area over three 11px lines.
    #[allow(clippy::too_many_arguments)]
    fn render_target_card(
        &self,
        id: SharedString,
        thumb: target_thumbnails::TargetThumb,
        icon: &'static str,
        label: String,
        subtitle: Option<String>,
        metadata: Option<String>,
        selected: bool,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;

        div()
            .id(id)
            .when(self.keyboard_nav, ui::keyboard_nav::stop)
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .aria_selected(selected)
            .flex()
            .flex_col()
            .w(px(self.target_card_width()))
            .flex_none()
            .min_w_0()
            .gap(px(2.))
            .p(px(4.))
            .cursor_pointer()
            .rounded(px(LIBRARY_TILE_RADIUS))
            .map(|this| glass_button(this, theme, selected))
            .when(selected, |this| this.border_color(theme.blue_8))
            .hover(move |style| {
                style.bg(if selected {
                    Theme::with_alpha(theme.blue_9, 0.2)
                } else {
                    library_tile_hover(theme)
                })
            })
            .active(move |style| style.bg(capture_press_fill(theme, selected)))
            .child(target_thumbnails::render_thumbnail_slot(thumb, icon, theme))
            .child(
                library_caption(theme, label, subtitle).children(metadata.map(|metadata| {
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(theme.gray_10)
                        .child(metadata)
                })),
            )
            .on_click(on_click)
    }

    fn render_mode_info(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let paper = crate::onboarding_window::Paper::new(&theme);
        let effective_mode = self.effective_mode(cx);
        let locked = self.session.read(cx).editor_recording_target().is_some();
        let opened_at = self.mode_info_opened_at;
        let still = cx.reduce_motion() || opened_at.elapsed() >= MODE_INFO_DRAW_DURATION;
        let shown = self
            .mode_info_preview
            .or(self.mode_info_focused)
            .unwrap_or(effective_mode);
        let detail = crate::onboarding_window::mode_detail(shown);

        let cards = div().flex().flex_row().gap(px(6.)).w_full().children(
            [Mode::Instant, Mode::Studio, Mode::Screenshot]
                .into_iter()
                .enumerate()
                .map(|(index, mode)| {
                    let selected = mode == effective_mode;
                    let hover_border: Hsla = if theme.is_dark() {
                        theme.gray_8
                    } else {
                        theme.gray_7
                    }
                    .into();

                    div()
                        .id(SharedString::from(mode.panel_title()))
                        .when(self.keyboard_nav, |this| {
                            ui::keyboard_nav::stop(this.track_focus(&self.mode_info_focus[index]))
                        })
                        .role(gpui::Role::Button)
                        .aria_label(mode.display_name())
                        .aria_selected(selected)
                        .when(locked && !selected, |this| this.opacity(0.5))
                        .flex()
                        .flex_col()
                        .items_center()
                        .flex_auto()
                        .gap(px(2.))
                        .pt(px(10.))
                        .pb(px(12.))
                        .px(px(4.))
                        .rounded(px(16.))
                        .border(px(1.5))
                        .border_color(if selected { paper.accent } else { paper.track })
                        .bg(paper.card)
                        .when(!selected, |this| {
                            this.hover(move |style| style.border_color(hover_border))
                        })
                        .child(crate::doodle::doodle(
                            crate::onboarding_window::mode_doodle(mode),
                            paper.palette(),
                            opened_at + std::time::Duration::from_millis(index as u64 * 150),
                            still,
                            64.,
                            56.,
                        ))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(paper.ink)
                                .child(mode.display_name()),
                        )
                        .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                            let preview = if *hovered {
                                Some(mode)
                            } else if this.mode_info_preview == Some(mode) {
                                None
                            } else {
                                return;
                            };
                            if this.mode_info_preview != preview {
                                this.mode_info_preview = preview;
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.set_mode(mode, cx);
                            this.close_panel(cx);
                        }))
                }),
        );

        let features =
            div()
                .flex()
                .flex_col()
                .gap(px(9.))
                .children(detail.features.iter().enumerate().map(|(index, feature)| {
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(9.))
                        .child(crate::doodle::doodle(
                            &crate::onboarding_doodles::TICK,
                            paper.palette(),
                            opened_at + std::time::Duration::from_millis(500 + index as u64 * 120),
                            still,
                            16.,
                            16.,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(paper.ink)
                                .child(feature()),
                        )
                }));

        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .w_full()
            .child(cards)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .px(px(6.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(paper.ink)
                                            .child((detail.title)()),
                                    )
                                    .when(shown == effective_mode, |this| {
                                        this.child(
                                            div()
                                                .px(px(7.))
                                                .py(px(1.))
                                                .rounded_full()
                                                .bg(Hsla {
                                                    a: 0.12,
                                                    ..paper.accent
                                                })
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(paper.accent)
                                                .child(tr::main::mode::info::current()),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(paper.soft)
                                    .child((detail.tagline)()),
                            ),
                    )
                    .child(features),
            )
    }

    fn render_access_banner(
        &self,
        menu: DeviceMenu,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let permission = menu.permission();
        let access = MediaAccess::global(cx);
        let access = access.read(cx);
        if access.allowed(permission) {
            return None;
        }
        let theme = self.theme;
        let denied = access.status(permission) == crate::permissions::OSPermissionStatus::Denied;
        let requesting = access.requesting(permission);
        let noun = match menu {
            DeviceMenu::Camera => "camera",
            DeviceMenu::Microphone => "microphone",
        };
        let message = match (menu, denied, requesting) {
            (DeviceMenu::Camera, true, _) => tr::main::device::access::camera_denied(),
            (DeviceMenu::Microphone, true, _) => tr::main::device::access::microphone_denied(),
            (_, false, true) => tr::common::choose_allow_prompt(),
            (DeviceMenu::Camera, false, false) => tr::main::device::access::camera_needed(),
            (DeviceMenu::Microphone, false, false) => tr::main::device::access::microphone_needed(),
        };
        let label = if denied {
            tr::main::device::access::open_system_settings()
        } else if requesting {
            tr::main::device::pill::asking()
        } else {
            crate::media_access::action_label(access.status(permission))
        };
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .mb(px(4.))
                .rounded(px(10.))
                .bg(theme.amber_3)
                .border_1()
                .border_color(theme.amber_6)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(theme.amber_11)
                        .child(message),
                )
                .child(
                    ui::Button::body(
                        &theme,
                        SharedString::from(format!("{noun}-access")),
                        ui::ButtonVariant::Primary,
                        ui::ButtonSize::Xs,
                    )
                    .label(label)
                    .disabled(requesting)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ensure_media_access(permission, cx);
                    })),
                )
                .into_any_element(),
        )
    }

    fn render_empty_state(&self, message: impl Into<SharedString>) -> gpui::AnyElement {
        div()
            .py(px(24.))
            .w_full()
            .text_size(px(14.))
            .text_color(self.theme.gray_11)
            .child(message.into())
            .into_any_element()
    }

    /// `CameraListItem` / `MicrophoneListItem`: `px-3 py-2.5`, `rounded-lg`,
    /// 14px label over an optional 11px detail line indented `pl-7`.
    ///
    /// Selection is `bg-blue-500` with white text -- note that is the custom
    /// `--blue-500`, not `blue-9` used by the pills; the two are different
    /// colours.
    // Mirrors the web list-item's prop list; a struct would rename, not reduce.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_device_list_row(
        &self,
        id: SharedString,
        icon: &'static str,
        label: String,
        detail: Option<String>,
        selected: bool,
        // `MicrophoneListItem`'s live level bar. Only the selected
        // microphone row gets one.
        audio_level: Option<Entity<ui::MicrophoneLevel>>,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        let accent = Hsla::from(theme.blue_500);

        div()
            .id(id)
            .when(self.keyboard_nav, ui::keyboard_nav::stop)
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .aria_selected(selected)
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .px(px(8.))
            .py(px(6.))
            .min_h(px(36.))
            .w_full()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |style| style.bg(glass_hover(theme)))
            .active(move |style| style.bg(glass_press(theme)))
            .child(
                svg()
                    .path(icon)
                    .size(px(16.))
                    .flex_shrink_0()
                    .text_color(theme.gray_11),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(theme.gray_12)
                            .child(label),
                    )
                    .children(detail.map(|detail| {
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(theme.gray_10)
                            .child(detail)
                    }))
                    .when_some(audio_level.filter(|_| selected), |this, level| {
                        this.child(level)
                    }),
            )
            .when(selected, |this| {
                this.child(
                    svg()
                        .path("icons/check.svg")
                        .size(px(14.))
                        .flex_shrink_0()
                        .text_color(accent),
                )
            })
            .on_click(on_click)
    }

    fn render_logo_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let recording_clip = self.session.read(cx).editor_recording_target().is_some();
        div()
            .flex()
            .flex_row()
            .items_start()
            .justify_between()
            .mt(px(LOGO_ROW_TOP))
            .flex_shrink_0()
            .child(
                // As tall as the mode pill, so the logo centres on the row of
                // mode icons rather than on the pill plus its label.
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(px(MODE_PILL_HEIGHT))
                    .when(!recording_clip, |this| this.child(self.render_logo()))
                    .when(recording_clip, |this| {
                        this.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(div().text_size(px(13.)).child(tr::main::clip::record_new()))
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(self.theme.gray_11)
                                        .child(tr::main::clip::add_to_project()),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(self.render_mode_pill(cx))
                    .child(
                        div()
                            .text_size(px(9.))
                            .line_height(px(11.))
                            .text_color(self.theme.gray_11)
                            .child(match self.mode_hover.target() {
                                Some(mode) if self.mode_caption_follows_hover(cx) => {
                                    mode.header_title()
                                }
                                _ => self.effective_mode(cx).header_title(),
                            }),
                    ),
            )
    }

    /// The plan badge: Personal is `text-[0.6rem] ml-2 rounded-lg border
    /// border-gray-5 px-1 py-0.5 bg-gray-3 hover:bg-gray-5`, a button; Pro and
    /// Commercial are a non-interactive span on `--blue-400`. Which one
    /// applies is [`PlanBadge::current`], the license query's resolution.
    fn render_plan_badge(&self) -> impl IntoElement {
        let theme = self.theme;

        let badge = div()
            .id("plan-badge")
            .when(cfg!(target_os = "windows"), |this| this.occlude())
            .flex()
            .items_center()
            .flex_shrink_0()
            .ml(px(4.))
            .h(px(18.))
            .px(px(6.))
            .rounded(px(6.))
            .text_size(px(10.5))
            .line_height(px(14.));

        match self.plan {
            PlanBadge::Personal => badge
                .tab_index(0)
                .when(self.keyboard_nav, ui::keyboard_nav::ring)
                .role(gpui::Role::Button)
                .aria_label(tr::main::plan::personal())
                .border_1()
                .border_color(theme.body_border(5))
                .bg(theme.body_fill(3))
                .text_color(theme.gray_12)
                .child(tr::main::plan::personal())
                .hover(|style| style.bg(theme.body_hover_fill(5)))
                .on_click(|_, _, cx| {
                    cx.open_url(crate::auth::PRICING_URL);
                }),
            PlanBadge::Pro | PlanBadge::Commercial => badge
                .bg(theme.blue_9)
                .text_color(gpui::white())
                .child(if self.plan == PlanBadge::Commercial {
                    tr::main::plan::commercial()
                } else {
                    "Pro"
                }),
        }
    }

    /// This goes through `img()`, not `svg()`. The two take different paths in
    /// gpui: `svg()` keeps only the alpha and tints it with one colour, which
    /// would flatten the badge, the three blue rings and the wordmark into a
    /// single silhouette, whereas `img()` rasterises through resvg and keeps
    /// the colour. `img()` also renders at `SMOOTH_SVG_SCALE_FACTOR` (2x), so
    /// the 103px-wide source becomes a 206px raster -- more than the 168 device
    /// pixels an 84px lockup needs on a 2x display. Keep the SVG's declared
    /// size at 1x: the sprite sampler has no mipmaps, so a 4x source shrinks
    /// about 5x on screen and its edges alias.
    ///
    /// The app ships two files rather than recolouring one, so this picks the
    /// same way it does.
    fn render_logo(&self) -> impl IntoElement {
        img(if self.theme.is_dark() {
            "icons/logo-full-dark.svg"
        } else {
            "icons/logo-full.svg"
        })
        .w(px(84.))
        .h(px(84. * 40. / 103.))
        .flex_shrink_0()
    }

    #[cfg(debug_assertions)]
    pub(crate) fn debug_show_hover(&mut self, button: Mode, cx: &mut Context<Self>) {
        self.mode_hover = ModeHoverState::default();
        self.mode_hover.trigger = Some(button);
        self.mode_hover.visible = Some(button);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    #[cfg(debug_assertions)]
    pub(crate) fn debug_clear_hover(&mut self) {
        self.clear_mode_hover();
    }

    /// The caption under the mode pill names whichever mode the pointer is
    /// on, so the hover card below it never has to cover that name.
    fn mode_caption_follows_hover(&self, cx: &gpui::App) -> bool {
        self.panel.is_none()
            && self.session.read(cx).phase == Phase::Idle
            && self.session.read(cx).editor_recording_target().is_none()
    }

    pub(crate) fn clear_mode_hover(&mut self) {
        self.mode_hover_task = None;
        self.mode_hover = ModeHoverState::default();
    }

    fn update_mode_hover(&mut self, mode: Mode, card: bool, hovered: bool, cx: &mut Context<Self>) {
        let previous = self.mode_hover.target();
        self.mode_hover.update(mode, card, hovered);
        let target = self.mode_hover.target();
        if target == previous {
            return;
        }
        self.mode_hover_task = None;
        if target == self.mode_hover.visible {
            return;
        }
        if target.is_some() {
            self.mode_hover.visible = None;
            cx.notify();
        }
        let delay = std::time::Duration::from_millis(if target.is_some() { 120 } else { 80 });
        self.mode_hover_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                if this.mode_hover.target() == target {
                    this.mode_hover.visible = target;
                    cx.notify();
                }
            });
        }));
    }

    fn render_mode_hover(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let mode = self.mode_hover.visible?;
        if self.panel.is_some() || self.session.read(cx).phase != Phase::Idle {
            return None;
        }
        let index = match mode {
            Mode::Instant => 0,
            Mode::Studio => 1,
            Mode::Screenshot => 2,
        };
        let bounds = self.mode_hover_bounds[index].get()?;
        Some(
            gpui::anchored()
                .anchor(gpui::Anchor::TopRight)
                .position(gpui::point(
                    bounds.right(),
                    bounds.bottom() + px(MODE_HOVER_CARD_OFFSET),
                ))
                .snap_to_window_with_margin(px(12.))
                .child(
                    div()
                        .id("mode-hover-card")
                        .occlude()
                        .on_hover(cx.listener(move |this, hovered, _, cx| {
                            this.update_mode_hover(mode, true, *hovered, cx);
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_mode_hover();
                            cx.notify();
                        }))
                        .child(ModeHoverCard {
                            mode,
                            theme: self.theme,
                        }),
                ),
        )
    }

    /// `Mode.tsx`: `p-1.5 gap-2 rounded-full border border-gray-5 bg-gray-3`,
    /// 28px round buttons (`size-7`). Selected gets `bg-gray-7` plus a 2px
    /// `blue-500` ring offset 1px against `gray-1`.
    fn render_mode_pill(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let selected_mode = self.effective_mode(cx);
        let locked = self.session.read(cx).editor_recording_target().is_some();

        let button = |mode: Mode, id: &'static str, index: usize| {
            let selected = mode == selected_mode;
            let bounds = self.mode_hover_bounds[index].clone();
            div()
                .id(SharedString::from(id))
                .tab_index(0)
                .when(self.keyboard_nav, ui::keyboard_nav::ring)
                .role(gpui::Role::Button)
                .aria_label(mode.panel_title())
                .aria_selected(selected)
                .relative()
                .on_hover(cx.listener(move |this, hovered, _, cx| {
                    this.update_mode_hover(mode, false, *hovered, cx);
                }))
                .when(locked && !selected, |this| this.opacity(0.5))
                .flex()
                .items_center()
                .justify_center()
                .w(px(34.))
                .h(px(28.))
                .rounded_full()
                // A segmented control's selected segment, as macOS raises
                // it: a lifted capsule over the track.
                .when(selected, |this| {
                    this.bg(if theme.is_dark() {
                        gpui::hsla(0., 0., 1., 0.24)
                    } else {
                        gpui::white()
                    })
                    .shadow(vec![
                        shadow(gpui::hsla(0., 0., 0., 0.12), 1., 3., 0., false),
                        shadow(gpui::hsla(0., 0., 0., 0.06), 0., 0., 0.5, false),
                    ])
                })
                .child(
                    gpui::canvas(move |value, _, _| bounds.set(Some(value)), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .child(
                    svg()
                        .path(mode.icon())
                        .size(px(mode.icon_size()))
                        .text_color(theme.gray_12),
                )
                .when(!selected, |this| {
                    this.hover(move |style| style.bg(glass_tint(theme, 0.05, 0.07)))
                })
                .on_click(cx.listener(move |this, _, _window, cx| {
                    if this.session.read(cx).editor_recording_target().is_some() {
                        return;
                    }
                    this.set_mode(mode, cx);
                    cx.defer(app_windows::refresh_target_overlays);
                }))
        };

        div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .p(px(3.))
            .rounded_full()
            .bg(glass_tint(theme, 0.06, 0.09))
            .child(button(Mode::Instant, "mode-instant", 0))
            .child(button(Mode::Studio, "mode-studio", 1))
            .child(button(Mode::Screenshot, "mode-screenshot", 2))
            // `absolute -left-1.5 -top-2 p-1 rounded-full bg-gray-5`, hanging
            // off the pill's top-left corner.
            .child(
                div()
                    .id("mode-info")
                    .tab_index(0)
                    .when(self.keyboard_nav, ui::keyboard_nav::ring)
                    .role(gpui::Role::Button)
                    .aria_label(tr::main::mode::info_tooltip())
                    .tooltip(move |_, cx| {
                        ui::Tooltip::new(&theme, tr::main::mode::info_tooltip()).view(cx)
                    })
                    .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                    .absolute()
                    .left(px(-6.))
                    .top(px(-8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(4.))
                    .rounded_full()
                    .bg(theme.body_fill(5))
                    .child(
                        svg()
                            .path("icons/info.svg")
                            .size(px(10.))
                            .text_color(theme.gray_12),
                    )
                    .hover(|style| style.opacity(0.5))
                    .on_click(cx.listener(|this, _, window, cx| {
                        // What shipping new-main actually does: it passes
                        // `onInfoClick` into `Mode.tsx`, so the dot opens the
                        // in-window info panel -- `showWindow("ModeSelect")` is
                        // `Mode.tsx`'s *fallback*, and nothing in the shipping
                        // frontend reaches it. The standalone window exists
                        // here for parity (`CAP_GPUI_AUTO_MODE_SELECT` opens
                        // it), but the dot mirrors the observed behavior.
                        this.open_panel(Panel::ModeInfo, window, cx);
                    })),
            )
    }

    fn render_targets(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Screenshot mode folds the second row away, unless the screenshot
        // features fill it: then the row stays and its tiles cross-fade.
        let morph = self.tile_morph_level;
        let full = screenshot_mode_hooks(cx).is_some();
        div()
            .flex()
            .flex_col()
            .w_full()
            .flex_shrink_0()
            .child(
                div()
                    .px(px(4.))
                    .mb(px(8.))
                    .text_size(px(10.))
                    .line_height(px(14.))
                    .text_color(self.theme.gray_11)
                    .child(tr::main::target::heading()),
            )
            .child(self.render_source_row(
                [SourceTile::Display, SourceTile::Window, SourceTile::Area],
                cx,
            ))
            .when(full, |this| this.child(self.render_second_row(morph, cx)))
            .when(!full && morph < 1., |this| {
                this.child(
                    div()
                        .mt(px(8. * (1. - morph)))
                        .when(morph > 0., |this| {
                            this.h(px(TILE_ROW_HEIGHT * (1. - morph)))
                                .overflow_hidden()
                                .opacity(1. - morph)
                        })
                        .child(self.render_source_row(
                            [SourceTile::Camera, SourceTile::Audio, SourceTile::Notes],
                            cx,
                        )),
                )
            })
    }

    fn render_second_row(&self, morph: f32, cx: &mut Context<Self>) -> gpui::Div {
        const RECORDING: [SourceTile; 3] =
            [SourceTile::Camera, SourceTile::Audio, SourceTile::Notes];
        let row = div().relative().mt(px(8.)).w_full();
        if morph <= 0. {
            return row.child(self.render_source_row(RECORDING, cx));
        }
        let mut screenshot = div().flex().flex_row().gap(px(8.)).items_stretch().w_full();
        for slot in 0..3 {
            screenshot = screenshot.child(self.render_screenshot_tile(slot, cx));
        }
        if morph >= 1. {
            return row.child(screenshot);
        }
        let recording = self.render_source_row(RECORDING, cx);
        row.child(recording.opacity(1. - morph))
            .child(screenshot.absolute().inset_0().opacity(morph))
    }

    fn render_screenshot_tile(&self, slot: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let (tile, icon, label) = match slot {
            0 => (
                SourceTile::Camera,
                "icons/tile-scrolling.svg",
                tr::main::target::scrolling(),
            ),
            1 => (
                SourceTile::Audio,
                "icons/tile-text.svg",
                tr::main::target::read_text(),
            ),
            _ => (
                SourceTile::Notes,
                "icons/tile-timer.svg",
                tr::main::target::timer(),
            ),
        };
        let id = ["scrolling-tile", "text-tile", "timer-tile"][slot];
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(10.))
            .map(|this| glass_button(this, theme, false))
            .child(
                self.tile_body(id, icon, label, false, false)
                    .aria_label(label)
                    .when_some(self.hidden_shortcut(slot + 3, label), |this, text| {
                        this.tooltip(move |_, cx| ui::Tooltip::new(&theme, text.clone()).view(cx))
                            .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_screenshot_tile(slot, cx);
                    })),
            )
            .child(self.render_tile_number(tile, false))
            .children(
                self.extra_hotkeys[slot]
                    .as_ref()
                    .filter(|_| self.shortcut_fits[slot + 3])
                    .map(|hotkey| self.shortcut_chip(hotkey, 5.)),
            )
            .into_any_element()
    }

    fn screenshot_tile_slot(&self, tile: SourceTile, cx: &gpui::App) -> Option<usize> {
        screenshot_mode_hooks(cx)?;
        if self.effective_mode(cx) != Mode::Screenshot {
            return None;
        }
        match tile {
            SourceTile::Camera => Some(0),
            SourceTile::Audio => Some(1),
            SourceTile::Notes => Some(2),
            _ => None,
        }
    }

    fn run_screenshot_tile(&mut self, slot: usize, cx: &mut Context<Self>) {
        if let Some(hooks) = screenshot_mode_hooks(cx) {
            let run = hooks.tiles[slot].run;
            cx.defer(run);
        }
    }

    fn render_lower_block(&self, cx: &mut Context<Self>) -> gpui::Div {
        let morph = self.tile_morph_level;
        let block = div().relative().w_full().flex_shrink_0();
        if morph <= 0. {
            return block.child(self.render_base_controls(cx));
        }
        if morph >= 1. {
            return block
                .h(px(self.base_controls_height.get()))
                .child(self.render_screenshot_block(cx));
        }
        block
            .child(
                div()
                    .opacity(1. - morph)
                    .child(self.render_base_controls(cx)),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(morph)
                    .child(self.render_screenshot_block(cx)),
            )
    }

    fn render_screenshot_block(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let hooks = screenshot_mode_hooks(cx);
        let bound = self
            .screenshot_hotkeys
            .iter()
            .chain(&self.extra_hotkeys)
            .filter(|hotkey| hotkey.is_some())
            .count();
        let freeze = hooks.and_then(|hooks| hooks.freeze);
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .h(px(18.))
                    .px(px(4.))
                    .text_size(px(10.))
                    .line_height(px(14.))
                    .child(div().min_w_0().truncate().text_color(theme.gray_11).child(
                        tr::main::after_capture::summary(&after_capture_phrase(&self.after_steps)),
                    ))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.gray_9)
                            .child("\u{b7}"),
                    )
                    .child(
                        div()
                            .id("after-capture-change")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_color(theme.blue_11)
                            .hover(|style| style.opacity(0.8))
                            .child(tr::main::after_capture::change())
                            .on_click(cx.listener(|_, _, _, cx| {
                                if let Some(hooks) = screenshot_mode_hooks(cx) {
                                    cx.defer(hooks.open_after_capture_settings);
                                }
                            })),
                    ),
            )
            .child(
                div().flex().flex_col().child(
                    self.render_device_row(
                        "shot-shortcuts-row",
                        "icons/hotkeys.svg",
                        tr::main::after_shot::shortcuts().to_string(),
                        if bound == 0 {
                            PillState::Accent(tr::main::after_shot::set_up())
                        } else {
                            PillState::Label(tr::main::after_shot::edit())
                        },
                        None,
                        cx,
                    )
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.defer(app_windows::open_screenshot_shortcuts);
                    })),
                ),
            )
            .child(
                div().flex().flex_col().child(
                    self.render_device_row(
                        "shot-freeze-row",
                        "icons/tile-freeze.svg",
                        tr::main::after_capture::freeze().to_string(),
                        if self.freeze_on {
                            PillState::On
                        } else {
                            PillState::Off
                        },
                        None,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(freeze) = freeze {
                            (freeze.set)(!this.freeze_on);
                            this.freeze_on = (freeze.get)();
                            cx.notify();
                        }
                    })),
                ),
            )
            .child(
                div().flex().flex_col().child(
                    self.render_device_row(
                        "shot-recent-row",
                        "icons/tile-recent.svg",
                        tr::main::after_capture::recent().to_string(),
                        PillState::Label(tr::main::after_capture::open()),
                        None,
                        cx,
                    )
                    .on_click(cx.listener(|_, _, _, cx| {
                        if let Some(hooks) = screenshot_mode_hooks(cx) {
                            cx.defer(hooks.open_recent);
                        }
                    })),
                ),
            )
    }

    fn render_source_row(&self, tiles: [SourceTile; 3], cx: &mut Context<Self>) -> gpui::Div {
        let mut row = div().flex().flex_row().gap(px(8.)).items_stretch().w_full();
        for tile in tiles {
            row = row.child(self.render_source_tile(tile, cx));
        }
        row
    }

    /// Screenshot mode shows only the tiles a screenshot can capture. The
    /// grid eases between the two layouts, or switches at once under reduced
    /// motion.
    fn sync_tile_morph(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = if self.effective_mode(cx) == Mode::Screenshot {
            1.
        } else {
            0.
        };
        let now = std::time::Instant::now();
        let first = self.tile_morph.since.is_none()
            && self.tile_morph_level == 0.
            && want == 1.
            && !self.tile_morph_started;
        self.tile_morph_started = true;
        let animate = !first && !cx.reduce_motion();
        if (self.tile_morph.to != want && want == 1.)
            || (!self.screenshot_hooks_loaded && screenshot_mode_hooks(cx).is_some())
        {
            self.reload_screenshot_prefs(cx);
        }
        self.measure_shortcut_fits(window);
        self.tile_morph.aim(want, now, animate);
        let (level, animating) = self.tile_morph.level(now);
        self.tile_morph_level = level;
        if animating {
            window.request_animation_frame();
        }
    }

    /// Settings' "After a screenshot" choice and the screenshot shortcuts,
    /// read again whenever either may have changed.
    pub(crate) fn reload_screenshot_prefs(&mut self, cx: &mut Context<Self>) {
        self.post_screenshot = crate::screenshot_card::settings::Settings::load().after;
        self.screenshot_hotkeys = load_screenshot_hotkeys();
        if let Some(hooks) = screenshot_mode_hooks(cx) {
            let raw = crate::store::hotkeys_raw();
            self.extra_hotkeys = hooks.tiles.map(|tile| {
                raw.get(tile.store_key)
                    .and_then(crate::store::hotkey_from_value)
            });
            self.after_steps = (hooks.after_capture)();
            self.freeze_on = hooks.freeze.is_some_and(|freeze| (freeze.get)());
            self.screenshot_hooks_loaded = true;
        }
        cx.notify();
    }

    /// The Copy and Editor rows switch the same after-capture actions as
    /// Settings; one that would leave nothing happening is refused.
    fn set_after_screenshot(
        &mut self,
        action: crate::screenshot_card::settings::Action,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(next) =
            crate::screenshot_card::settings_ui::switch_from_main_window(action, on)
        {
            self.post_screenshot = next;
            cx.defer(app_windows::reload_open_settings);
        }
        cx.notify();
    }

    fn render_after_screenshot(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::screenshot_card::settings::Action;
        let copies = self.post_screenshot.copy;
        let opens = self.post_screenshot.open_editor;
        let bound = self
            .screenshot_hotkeys
            .iter()
            .filter(|hotkey| hotkey.is_some())
            .count();
        let pill = |on: bool| if on { PillState::On } else { PillState::Off };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(18.))
                    .px(px(4.))
                    .text_size(px(10.))
                    .line_height(px(14.))
                    .text_color(self.theme.gray_11)
                    .child(tr::main::after_shot::heading()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        self.render_device_row(
                            "after-shot-copy",
                            "icons/row-copy.svg",
                            tr::main::after_shot::copy().to_string(),
                            pill(copies),
                            None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_after_screenshot(Action::Copy, !copies, cx);
                        })),
                    )
                    .child(
                        self.render_device_row(
                            "after-shot-editor",
                            "icons/header-editor.svg",
                            tr::main::after_shot::editor().to_string(),
                            pill(opens),
                            None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_after_screenshot(Action::OpenEditor, !opens, cx);
                        })),
                    )
                    .child(
                        self.render_device_row(
                            "after-shot-shortcuts",
                            "icons/hotkeys.svg",
                            tr::main::after_shot::shortcuts().to_string(),
                            if bound == 0 {
                                PillState::Accent(tr::main::after_shot::set_up())
                            } else {
                                PillState::Label(tr::main::after_shot::edit())
                            },
                            None,
                            cx,
                        )
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.defer(app_windows::open_screenshot_shortcuts);
                        })),
                    ),
            )
    }

    fn render_tile_shortcut(&self, tile: SourceTile) -> Option<gpui::Div> {
        let index = match tile {
            SourceTile::Display => 0,
            SourceTile::Window => 1,
            SourceTile::Area => 2,
            _ => return None,
        };
        if self.tile_morph_level <= 0. {
            return None;
        }
        if !self.shortcut_fits[index] {
            return None;
        }
        let hotkey = self.screenshot_hotkeys[index].as_ref()?;
        Some(self.shortcut_chip(hotkey, 5.))
    }

    fn shortcut_chip(&self, hotkey: &crate::store::Hotkey, right: f32) -> gpui::Div {
        div()
            .absolute()
            .top(px(4.))
            .right(px(right))
            .text_size(px(TILE_SHORTCUT_TEXT))
            .line_height(px(12.))
            .text_color(self.theme.gray_9)
            .opacity(self.tile_morph_level)
            .child(crate::settings_pages::hotkey_inline_text(hotkey))
    }

    /// Screenshot mode cannot use Camera or Audio: put either aside while it
    /// is on, and arm it again when a recording mode comes back, unless
    /// another tile was picked meanwhile.
    fn fit_target_to_mode(&mut self, cx: &mut Context<Self>) {
        if self.mode == Mode::Screenshot {
            if let Some(target @ (TargetType::CameraOnly | TargetType::AudioOnly)) = self.target {
                self.screenshot_hidden_target = Some(target);
                self.target = None;
                self.sync_overlays(cx);
            }
        } else if let Some(target) = self.screenshot_hidden_target.take()
            && self.target.is_none()
        {
            self.target = Some(target);
            self.sync_overlays(cx);
        }
    }

    fn render_source_tile(&self, tile: SourceTile, cx: &mut Context<Self>) -> gpui::AnyElement {
        match tile.target() {
            Some(target) if target.chevron_panel().is_some() => {
                self.render_split_target(target, tile, cx)
                    .into_any_element()
            }
            Some(target) => self.render_target_tile(target, tile, cx).into_any_element(),
            None => self.render_notes_tile(cx).into_any_element(),
        }
    }

    fn render_tile_number(&self, tile: SourceTile, selected: bool) -> gpui::Div {
        let theme = self.theme;
        div()
            .absolute()
            .top(px(4.))
            .left(px(7.))
            .text_size(px(9.5))
            .line_height(px(12.))
            .text_color(if selected {
                Theme::with_alpha(theme.blue_10, 0.7)
            } else {
                theme.gray_9.into()
            })
            .child(tile.number_label())
    }

    /// Display, Window, Camera and Audio are split controls: the tile plus a
    /// 20px chevron button, sharing one rounded border.
    fn render_split_target(
        &self,
        target: TargetType,
        tile: SourceTile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let selected = self.target == Some(target);
        let dropdown_id = SharedString::from(format!("{}-dropdown", target.label()));
        let chip = self.render_tile_shortcut(tile);
        let has_chip = chip.is_some();

        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(10.))
            .map(|this| glass_button(this, theme, selected))
            .child(self.target_button_inner(target, true, cx))
            .child(
                div()
                    .id(dropdown_id.clone())
                    .when(self.keyboard_nav, ui::keyboard_nav::stop)
                    .role(gpui::Role::Button)
                    .aria_label(match target {
                        TargetType::Display => "Choose a display",
                        TargetType::Window => "Choose a window",
                        TargetType::AudioOnly => "Choose a microphone",
                        _ => "Choose a camera",
                    })
                    .flex()
                    .w(px(TILE_CHEVRON_WIDTH))
                    .rounded_r(px(9.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(if has_chip { 18. } else { 10. }))
                            .bottom(px(10.))
                            .w(px(1.))
                            .bg(if selected {
                                Theme::with_alpha(theme.blue_9, 0.25)
                            } else {
                                glass_tint(theme, 0.08, 0.1)
                            }),
                    )
                    .relative()
                    .child(
                        svg()
                            .path("icons/tile-chevron.svg")
                            .size(px(14.))
                            .text_color(if selected {
                                theme.blue_10
                            } else {
                                theme.gray_10
                            }),
                    )
                    .hover(move |style| style.bg(capture_hover_fill(theme, selected)))
                    .active(move |style| style.bg(capture_press_fill(theme, selected)))
                    .tooltip(move |_, cx| {
                        ui::Tooltip::new(
                            &theme,
                            match target {
                                TargetType::Display => tr::main::target::choose_display(),
                                TargetType::Window => tr::main::target::choose_window(),
                                TargetType::AudioOnly => tr::main::target::choose_microphone(),
                                _ => tr::main::target::choose_camera(),
                            },
                        )
                        .view(cx)
                    })
                    .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let Some(panel) = target.chevron_panel() else {
                            return;
                        };
                        this.open_panel(panel, window, cx);
                        if matches!(panel, Panel::Device(_)) {
                            this.arm_target_on_pick = Some(target);
                        }
                    })),
            )
            .child(self.render_tile_number(tile, selected))
            .children(chip)
    }

    /// Area is a plain tile with its own border.
    fn render_target_tile(
        &self,
        target: TargetType,
        tile: SourceTile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let selected = self.target == Some(target);

        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(10.))
            .map(|this| glass_button(this, theme, selected))
            .child(self.target_button_inner(target, false, cx))
            .child(self.render_tile_number(tile, selected))
            .children(self.render_tile_shortcut(tile))
    }

    fn render_notes_tile(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let label = tr::main::target::start_note();
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(10.))
            .map(|this| glass_button(this, theme, false))
            .child(
                self.tile_body("notes-tile", "icons/tile-notes.svg", label, false, false)
                    .aria_label(label)
                    .on_click(cx.listener(|_, _, _, cx| Self::start_note(cx))),
            )
            .child(self.render_tile_number(SourceTile::Notes, false))
    }

    fn tile_body(
        &self,
        id: impl Into<gpui::ElementId>,
        icon: &'static str,
        label: &'static str,
        selected: bool,
        split: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        let icon_color = if selected {
            theme.blue_10
        } else {
            theme.gray_10
        };
        let label_color = if selected {
            theme.blue_11
        } else {
            theme.gray_12
        };
        div()
            .id(id)
            .when(self.keyboard_nav, ui::keyboard_nav::stop)
            .role(gpui::Role::Button)
            .aria_selected(selected)
            .flex()
            .flex_1()
            .min_w_0()
            .flex_col()
            .items_center()
            .justify_end()
            .gap(px(4.))
            .py(px(8.))
            .px(px(TILE_LABEL_INSET))
            .when(split, |this| this.rounded_l(px(9.)))
            .when(!split, |this| this.rounded(px(9.)))
            .hover(move |style| style.bg(capture_hover_fill(theme, selected)))
            .active(move |style| style.bg(capture_press_fill(theme, selected)))
            .child(
                svg()
                    .path(icon)
                    .size(px(20.))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(label_color)
                    .child(label),
            )
    }

    fn target_button_inner(
        &self,
        target: TargetType,
        split: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.target == Some(target);
        let theme = self.theme;
        let index = match target {
            TargetType::Display => Some(0),
            TargetType::Window => Some(1),
            TargetType::Area => Some(2),
            _ => None,
        };
        self.tile_body(
            SharedString::from(target.label()),
            target.icon(),
            target.display_label(),
            selected,
            split,
        )
        .aria_label(target.label())
        .when_some(
            index.and_then(|index| self.hidden_shortcut(index, target.display_label())),
            |this, text| {
                this.tooltip(move |_, cx| ui::Tooltip::new(&theme, text.clone()).view(cx))
                    .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
            },
        )
        .on_click(cx.listener(move |this, _, _window, cx| {
            if !this.shoot_directly(target, cx) {
                this.toggle_target(target, cx);
            }
        }))
    }

    /// Screenshot mode: the Display tile captures the display under the
    /// pointer at once, as the shortcut and the menu do. A display armed from
    /// the chevron's list keeps its own Take Screenshot, so a click on the
    /// armed tile still cancels it.
    fn shoot_directly(&mut self, target: TargetType, cx: &mut Context<Self>) -> bool {
        if self.target == Some(target)
            || screenshot_mode_hooks(cx).is_none()
            || self.effective_mode(cx) != Mode::Screenshot
        {
            return false;
        }
        #[cfg(target_os = "linux")]
        let wayland = app_windows::uses_wayland();
        #[cfg(not(target_os = "linux"))]
        let wayland = false;
        let Some(action) = direct_screenshot_action(target, wayland) else {
            return false;
        };
        cx.defer(move |cx| crate::screenshot_entry::run(action, cx));
        true
    }

    /// A tile click. `toggleTargetMode`: clicking the armed tile again is a
    /// cancel, which takes the overlays down with it.
    fn toggle_target(&mut self, target: TargetType, cx: &mut Context<Self>) {
        self.screenshot_hidden_target = None;
        self.target = if self.target == Some(target) {
            None
        } else {
            Some(target)
        };
        // The tile picks by hovering: a window chosen from its dropdown
        // earlier would otherwise stay locked in, and the highlight would
        // ignore the window under the pointer.
        if target == TargetType::Window {
            self.selected_window = None;
        }
        self.end_capture_mode(cx);
        self.sync_overlays(cx);
        cx.notify();
    }

    fn arm_target(&mut self, target: TargetType, cx: &mut Context<Self>) {
        self.screenshot_hidden_target = None;
        self.target = Some(target);
        self.end_capture_mode(cx);
        self.sync_overlays(cx);
        cx.notify();
    }

    fn open_notes(cx: &mut Context<Self>) {
        cx.defer(|cx| crate::meetings_ui::documents::open(None, cx));
    }

    /// Notes opens already listening, or opens the active/offered note without
    /// replacing it. Does not overwrite the saved Notes start preference.
    fn start_note(cx: &mut Context<Self>) {
        cx.defer(Self::start_note_in_app);
    }

    fn start_note_in_app(cx: &mut gpui::App) {
        let active = crate::meetings_ui::live::active(cx);
        match NoteStart::for_click(active.is_some()) {
            NoteStart::OpenLive => {
                crate::meetings_ui::documents::open(active.map(|meeting| meeting.doc_id), cx);
            }
            NoteStart::Record => {
                crate::meetings_ui::documents::start_listening(
                    crate::meetings::StartSource::Manual,
                    cx,
                );
            }
        }
    }

    fn activate_tile(&mut self, tile: SourceTile, cx: &mut Context<Self>) {
        if let Some(slot) = self.screenshot_tile_slot(tile, cx) {
            self.run_screenshot_tile(slot, cx);
            return;
        }
        match tile.target() {
            Some(target) => {
                if !self.shoot_directly(target, cx) {
                    self.toggle_target(target, cx);
                }
            }
            None => match NoteStart::for_key() {
                NoteStart::OpenLive => Self::open_notes(cx),
                NoteStart::Record => Self::start_note(cx),
            },
        }
    }

    fn tile_key_blockers(&self, window: &Window, cx: &gpui::App) -> TileKeyBlockers {
        TileKeyBlockers {
            text_focused: self.search_input.read(cx).is_focused(window),
            menu_open: self.panel.is_some() || self.mode_hover.visible.is_some(),
            prompt_open: self.microphone_warning.is_some()
                || self.sign_in_prompt.is_some()
                || self.idle_error(cx).is_some()
                || app_windows::clean_capture_pending(cx),
            recording: self.session.read(cx).phase != Phase::Idle,
        }
    }

    /// `BaseControls`: camera, microphone, system audio.
    fn render_base_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let measured = self.base_controls_height.clone();
        div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .flex_shrink_0()
            .child(
                gpui::canvas(
                    move |bounds, _, _| measured.set(bounds.size.height.as_f32()),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .h(px(18.))
                    .px(px(4.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(10.))
                            .line_height(px(14.))
                            .text_color(self.theme.gray_11)
                            .child(tr::main::device::heading()),
                    )
                    .child(
                        div()
                            .id("open-teleprompter")
                            .role(gpui::Role::Button)
                            .rounded(px(4.))
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .text_size(px(10.))
                            .line_height(px(14.))
                            .text_color(self.theme.blue_11)
                            .hover(|style| style.opacity(0.8))
                            .when(self.keyboard_nav, ui::keyboard_nav::stop)
                            .child(tr::main::device::open_teleprompter())
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.defer(app_windows::open_teleprompter);
                            })),
                    ),
            )
            .child(
                div().flex().flex_col().child(
                    self.render_device_row(
                        "camera-row",
                        "icons/camera.svg",
                        if self.camera_picture_selected(cx) {
                            tr::main::device::picture::label().into()
                        } else {
                            self.camera
                                .as_ref()
                                .map(|camera| camera_label(&camera.label))
                                .unwrap_or_else(|| tr::main::device::no_camera().into())
                        },
                        if self.camera_picture_selected(cx) {
                            PillState::On
                        } else if self.camera.is_some()
                            && let Some(pill) = self.access_pill(OSPermission::Camera, cx)
                        {
                            pill
                        } else if self.camera.is_some() {
                            if self.devices.cameras.iter().any(|camera| {
                                Some(&camera.device_id)
                                    == self.camera.as_ref().map(|selected| &selected.device_id)
                            }) {
                                PillState::On
                            } else {
                                PillState::Disconnected
                            }
                        } else {
                            PillState::Off
                        },
                        Some(DeviceMenu::Camera),
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        // Through `open_panel`, so the filter field takes focus
                        // the way it already does for the display and window
                        // panels -- before the field was real there was nothing
                        // to focus into.
                        if !this.enumerating && this.device_changes_allowed(cx) {
                            this.open_panel(Panel::Device(DeviceMenu::Camera), window, cx);
                        }
                    })),
                ),
            )
            .child(
                div().flex().flex_col().child(
                    self.render_device_row(
                        "microphone-row",
                        "icons/tile-audio.svg",
                        self.microphone
                            .as_ref()
                            .map(|mic| mic.name.clone())
                            .unwrap_or_else(|| tr::main::device::no_microphone().into()),
                        if self.microphone.is_some()
                            && let Some(pill) = self.access_pill(OSPermission::Microphone, cx)
                        {
                            pill
                        } else if self.microphone.is_some() {
                            if self.devices.microphones.iter().any(|microphone| {
                                Some(&microphone.name)
                                    == self.microphone.as_ref().map(|selected| &selected.name)
                            }) {
                                PillState::On
                            } else {
                                PillState::Disconnected
                            }
                        } else {
                            PillState::Off
                        },
                        Some(DeviceMenu::Microphone),
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        // Through `open_panel`, so the filter field takes focus
                        // the way it already does for the display and window
                        // panels -- before the field was real there was nothing
                        // to focus into.
                        if !this.enumerating && this.device_changes_allowed(cx) {
                            this.open_panel(Panel::Device(DeviceMenu::Microphone), window, cx);
                        }
                    })),
                ),
            )
            .child(div().flex().flex_col().child(self.render_system_audio_row(cx)))
    }

    /// `DEVICE_ROW_CLASS`: 42px tall, `rounded-lg`, `border-gray-6`, `bg-gray-2`,
    /// `pl-3 pr-1.5 gap-2.5`.
    pub(crate) fn render_device_row(
        &self,
        id: &'static str,
        icon: &'static str,
        label: String,
        pill: PillState,
        menu: Option<DeviceMenu>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        self.device_row_shell(id, icon, label, menu)
            .child(
                div()
                    .id(SharedString::from(format!("{id}-toggle")))
                    .child(pill.render(theme))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        let Some(menu) = menu else {
                            return;
                        };
                        if this.enumerating || !this.device_changes_allowed(cx) {
                            cx.stop_propagation();
                            return;
                        }
                        let permission = menu.permission();
                        let selected = match menu {
                            DeviceMenu::Camera => this.camera.is_some(),
                            DeviceMenu::Microphone => this.microphone.is_some(),
                        };
                        if selected && !MediaAccess::global(cx).read(cx).allowed(permission) {
                            cx.stop_propagation();
                            this.ensure_media_access(permission, cx);
                            return;
                        }
                        match menu {
                            DeviceMenu::Camera
                                if this.camera.is_some() || this.camera_picture_selected(cx) =>
                            {
                                cx.stop_propagation();
                                this.set_camera_selection(None, cx);
                            }
                            DeviceMenu::Microphone if this.microphone.is_some() => {
                                cx.stop_propagation();
                                this.set_microphone_selection(None, cx);
                            }
                            _ => {}
                        }
                    })),
            )
            .group(id)
    }

    /// System audio: a switch rather than a picker, with the recording
    /// settings button standing beside the row as a control of its own. A
    /// click anywhere else on the row flips the switch too, as the whole row
    /// did before.
    fn render_system_audio_row(&self, cx: &mut Context<Self>) -> gpui::Div {
        let theme = self.theme;
        let allowed = self.device_changes_allowed(cx);
        let open = self.recording_options.is_some();
        let row = self
            .device_row_shell(
                "system-audio-row",
                "icons/screen.svg",
                crate::recording_options::system_audio_label().into(),
                None,
            )
            .w_auto()
            .flex_1()
            .min_w_0()
            .child(crate::recording_options::switch(
                &theme,
                "system-audio",
                self.system_audio,
                !allowed,
                cx.listener(|this, _, _, cx| {
                    if this.device_changes_allowed(cx) {
                        this.set_system_audio(!this.system_audio, cx);
                    }
                }),
            ))
            .on_click(cx.listener(|this, _, _window, cx| {
                if this.device_changes_allowed(cx) {
                    this.set_system_audio(!this.system_audio, cx);
                }
            }))
            .group("system-audio-row");
        let cog = crate::recording_options::cog_button(
            &theme,
            "system-audio",
            open,
            self.recording_options_cog.clone(),
            move |button| {
                glass_button(button, theme, false)
                    .size(px(DEVICE_ROW_HEIGHT))
                    .rounded(px(10.))
                    // The row's resting fill plus its hover and press washes.
                    .when(open, |button| button.bg(glass_tint(theme, 0.12, 0.17)))
                    .when(!open, |button| {
                        button.hover(move |style| style.bg(glass_tint(theme, 0.09, 0.13)))
                    })
                    .active(move |style| style.bg(glass_tint(theme, 0.12, 0.17)))
            },
            cx.listener(|this, _, _, cx| {
                this.recording_options = match this.recording_options {
                    Some(_) => None,
                    None => Some(crate::recording_options::Options::load()),
                };
                cx.notify();
            }),
        );
        div()
            .flex()
            .flex_row()
            .gap(px(8.))
            .w_full()
            .child(row)
            .child(cog)
    }

    fn render_recording_options(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let Some(options) = self.recording_options else {
            return Vec::new();
        };
        // The row it belongs to folds away in screenshot mode, under a panel
        // and while recording.
        if self.effective_mode(cx) == Mode::Screenshot
            || self.panel.is_some()
            || self.session.read(cx).phase != Phase::Idle
        {
            return Vec::new();
        }
        let Some(popover) = crate::recording_options::popover(
            &self.theme,
            "main-recording-options",
            options,
            &self.recording_options_cog,
            // As wide as the device rows, from the row's left edge to the cog's
            // right edge.
            MAIN_WINDOW_WIDTH - 26.,
            None,
            cx.listener(|this, change: &crate::recording_options::Change, _, cx| {
                if let Some(options) = this.recording_options.as_mut() {
                    options.apply(*change, cx);
                }
                cx.notify();
            }),
            cx.listener(|this, _, _, cx| {
                this.recording_options = None;
                cx.notify();
                cx.defer(app_windows::open_recording_settings);
            }),
            cx.listener(|this, _: &(), _, cx| {
                this.recording_options = None;
                cx.notify();
            }),
        ) else {
            return Vec::new();
        };
        let theme = self.theme;
        let scrim = div()
            .id("main-recording-options-scrim")
            .absolute()
            .inset_0()
            .when(cfg!(target_os = "windows"), |overlay| {
                overlay.top(px(HEADER_HEIGHT))
            })
            .when(self.window_corner_radius > 0., |overlay| {
                overlay.rounded(px(self.window_corner_radius))
            })
            .occlude()
            .bg(gpui::hsla(
                0.,
                0.,
                0.,
                if theme.is_dark() { 0.55 } else { 0.32 },
            ))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.recording_options = None;
                cx.notify();
            }));
        vec![scrim.into_any_element(), popover.into_any_element()]
    }

    /// The device row without its trailing control: icon, label, the glass
    /// fill and its hover and press washes.
    fn device_row_shell(
        &self,
        id: &'static str,
        icon: &'static str,
        label: String,
        menu: Option<DeviceMenu>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;

        div()
            .id(SharedString::from(id))
            .when(self.keyboard_nav, ui::keyboard_nav::stop)
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .pl(px(12.))
            .pr(px(6.))
            .w_full()
            .h(px(DEVICE_ROW_HEIGHT))
            .rounded(px(10.))
            .map(|this| glass_button(this, theme, false))
            .cursor_default()
            .overflow_hidden()
            .child(
                div()
                    .id(SharedString::from(format!("{id}-hover")))
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(9.))
                    .group_hover(id, move |style| style.bg(capture_hover_fill(theme, false)))
                    .group_active(id, move |style| style.bg(capture_press_fill(theme, false))),
            )
            .when(menu == Some(DeviceMenu::Microphone), |this| {
                this.child(
                    self.microphone_level.clone().cached(
                        gpui::StyleRefinement::default()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    ),
                )
            })
            .child(
                svg()
                    .path(icon)
                    .size(px(16.))
                    .flex_shrink_0()
                    .text_color(theme.gray_11),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.gray_12)
                    .truncate()
                    .child(label),
            )
    }
}

/// `black/N` -- Tailwind's slash-alpha over the two absolute colours, which
/// come from neither the Radix palette nor the material tokens.
fn black_alpha(alpha: f32) -> Hsla {
    let mut color = gpui::black();
    color.a = alpha;
    color
}

/// `CAP_GPUI_AUTO_OVERLAY=display|window|area|camera`, the harness's stand-in
/// for clicking a target tile.
pub fn auto_overlay_kind() -> Option<TargetType> {
    match std::env::var("CAP_GPUI_AUTO_OVERLAY").ok()?.as_str() {
        "display" => Some(TargetType::Display),
        "window" => Some(TargetType::Window),
        "area" => Some(TargetType::Area),
        "camera" => Some(TargetType::CameraOnly),
        "audio" => Some(TargetType::AudioOnly),
        _ => None,
    }
}

pub(crate) fn auto_window_title() -> Option<String> {
    std::env::var("CAP_GPUI_AUTO_WINDOW")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn window_matches(window: &crate::devices::WindowOption, title: &str) -> bool {
    window.label == title
}

/// `CAP_GPUI_AUTO_DISPLAY=<n>`: the overlay on the n-th display as listed,
/// where a person would click; the first overlay without it.
fn auto_display() -> Option<scap_targets::DisplayId> {
    let index = std::env::var("CAP_GPUI_AUTO_DISPLAY").ok()?.parse::<usize>().ok()?;
    scap_targets::Display::list().get(index).map(|display| display.id())
}

/// `CAP_GPUI_AUTO_AREA=x,y,width,height`, the harness's stand-in for drawing a
/// crop with the mouse.
fn auto_area_rect() -> Option<crate::target_overlay::AreaRect> {
    crate::target_overlay::AreaRect::parse(&std::env::var("CAP_GPUI_AUTO_AREA").ok()?)
}

/// `InfoPill` + `TargetSelectInfoPill`: 24px tall, min 40px wide, `px-2.5`,
/// `rounded-full`, 11px medium text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PillState {
    On,
    Off,
    Disconnected,
    /// The device is picked but macOS has not given Cap access: the pill is
    /// the button that asks (or opens System Settings).
    Access(&'static str),
    Label(&'static str),
    /// A call to action in the accent colour, such as Record.
    Accent(&'static str),
}

impl PillState {
    pub(crate) fn render(self, theme: Theme) -> impl IntoElement {
        let (bg, fg, text) = match self {
            Self::On => (
                Hsla::from(theme.editor.accent_fill),
                gpui::white(),
                tr::main::device::pill::on(),
            ),
            Self::Off => (
                theme.body_fill(5),
                Hsla::from(theme.gray_12),
                tr::main::device::pill::off(),
            ),
            Self::Disconnected => (
                theme.body_fill(5),
                Hsla::from(theme.gray_12),
                tr::main::device::pill::not_connected(),
            ),
            Self::Access(label) => (Hsla::from(theme.amber_3), Hsla::from(theme.amber_11), label),
            Self::Label(label) => (theme.body_fill(5), Hsla::from(theme.gray_11), label),
            Self::Accent(label) => (Hsla::from(theme.blue_9), gpui::white(), label),
        };

        div()
            .flex()
            .items_center()
            .justify_center()
            .h(px(24.))
            .min_w(px(40.))
            .px(px(10.))
            .flex_shrink_0()
            .rounded_full()
            .bg(bg)
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .child(text)
    }
}

/// The recovery toast's `3 segments · ~2m 5s` line, one message per shape so
/// each language can order and pluralize it.
fn recovery_segments_label(count: usize, duration: u64) -> String {
    let duration = if duration == 0 {
        return tr::main::recovery::segments(count);
    } else if duration < 60 {
        tr::main::recovery::duration_seconds(duration)
    } else if duration.is_multiple_of(60) {
        tr::main::recovery::duration_minutes(duration / 60)
    } else {
        tr::main::recovery::duration_minutes_seconds(duration / 60, duration % 60)
    };
    tr::main::recovery::segments_with_duration(count, duration)
}

const ERROR_TEXT_MAX_HEIGHT: f32 = 132.;

fn recording_error_text(error: String) -> impl IntoElement + Styled {
    div()
        .id("recording-error-text")
        .w_full()
        .min_w_0()
        .min_h_0()
        .max_h(px(ERROR_TEXT_MAX_HEIGHT))
        .text_size(px(12.))
        .line_height(px(16.))
        .whitespace_normal()
        .overflow_scroll()
        .child(gpui::Text::new(
            "recording-error-message".into(),
            error.into(),
        ))
}

#[cfg(any(target_os = "linux", test))]
fn clean_capture_resume_available(phase: Phase, active: bool, paused_acknowledged: bool) -> bool {
    active && phase == (Phase::Recording { paused: true }) && paused_acknowledged
}

fn visible_idle_error(phase: Phase, error: Option<&str>, microphone_warning: bool) -> Option<&str> {
    error.filter(|_| phase == Phase::Idle && !microphone_warning)
}

fn clear_shown_idle_error(phase: Phase, current: &mut Option<String>, shown: &str) -> bool {
    if phase != Phase::Idle || current.as_deref() != Some(shown) {
        return false;
    }
    *current = None;
    true
}

#[cfg(test)]
mod remembered_device_tests {
    use super::*;

    fn camera(device: &str, model: Option<&str>) -> CameraOption {
        CameraOption {
            device_id: device.to_string(),
            model_id: model.map(|model| cap_camera::ModelID::try_from(model.to_string()).unwrap()),
            label: format!("Camera {device}"),
            best_format: None,
            formats: Vec::new(),
        }
    }

    #[test]
    fn restores_model_identity_after_device_id_changes() {
        let candidates = [
            camera("other", Some("other:model")),
            camera("new-id", Some("same:model")),
        ];
        let model = cap_camera::ModelID::try_from("same:model".to_string()).unwrap();
        let restored = remembered_camera(&recording::DeviceOrModelID::ModelID(model), &candidates);
        assert_eq!(restored, candidates[1]);
        assert_eq!(
            remembered_camera(
                &recording::DeviceOrModelID::DeviceID("other".into()),
                &candidates
            ),
            candidates[0]
        );
    }

    #[test]
    fn missing_camera_and_microphone_never_select_another_device() {
        let cameras = [camera("unrequested", None)];
        let missing = recording::DeviceOrModelID::DeviceID("remembered".into());
        let restored = remembered_camera(&missing, &cameras);
        assert_eq!(restored.device_id, "remembered");
        assert_ne!(restored, cameras[0]);
        assert_eq!(restored.label, "");
        assert_eq!(
            camera_label(&restored.label),
            tr::main::device::fallback_camera()
        );
        assert_eq!(camera_label(&cameras[0].label), cameras[0].label);

        let microphones = [MicrophoneOption {
            name: "Unrequested microphone".into(),
            sample_rate: Some(48000),
            channels: Some(2),
        }];
        let restored = remembered_microphone("Remembered microphone", &microphones);
        assert_eq!(restored.name, "Remembered microphone");
        assert_eq!(restored.sample_rate, None);
        assert_eq!(
            remembered_microphone("Unrequested microphone", &microphones),
            microphones[0]
        );
    }

    fn start_config(
        target: ScreenCaptureTarget,
        camera: recording::DeviceOrModelID,
        microphone: &str,
    ) -> recording::StartConfig {
        recording::StartConfig {
            mode: recording::RecordingMode::Studio,
            instant_account: None,
            instant_resolution_choice: None,
            target,
            microphone: Some(microphone.to_string()),
            camera: Some(camera),
            device_settings: crate::store::RecordingDeviceSettings::default(),
            input_readiness: feeds::InputReadiness::default(),
            system_audio: false,
            excluded_windows: Vec::new(),
            camera_feed: None,
            mic_feed: None,
            mic_meter: None,
            camera_picture: None,
            #[cfg(target_os = "linux")]
            linux_instant_picture: None,
            #[cfg(target_os = "linux")]
            linux_instant_camera: None,
            start_gate: None,
        }
    }

    fn display_target() -> ScreenCaptureTarget {
        ScreenCaptureTarget::Display {
            id: "1".parse().unwrap(),
        }
    }

    fn connected_devices() -> DeviceSnapshot {
        DeviceSnapshot {
            cameras: vec![camera("connected-camera", Some("046d:08e5"))],
            microphones: vec![MicrophoneOption {
                name: "Connected microphone".into(),
                sample_rate: None,
                channels: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_live_preview_survives_a_scan_that_misses_the_selected_camera() {
        use futures_util::FutureExt as _;
        let selected = camera("connected-camera", Some("046d:08e5"));
        let camera = recording::DeviceOrModelID::DeviceID(selected.device_id.clone());
        for mut devices in [connected_devices(), DeviceSnapshot::default()] {
            let mut config = start_config(display_target(), camera.clone(), "Missing microphone");
            config.input_readiness.camera = Some(std::future::pending().boxed().shared());

            skip_disconnected_inputs(
                &mut config,
                &mut devices,
                Some(devices::InputSnapshot::Cameras(Vec::new())),
                Some(&selected),
                Some(false),
                false,
            );
            assert_eq!(config.camera.as_ref(), Some(&camera));
            assert!(config.input_readiness.camera.is_some());
            assert_eq!(devices.cameras, std::slice::from_ref(&selected));
            assert!(config.microphone.is_none());
        }
    }

    #[test]
    fn another_live_camera_cannot_replace_the_missing_selection() {
        let missing = recording::DeviceOrModelID::DeviceID("unplugged-camera".into());
        let mut config = start_config(display_target(), missing, "Connected microphone");
        let mut devices = connected_devices();
        skip_disconnected_inputs(
            &mut config,
            &mut devices,
            Some(devices::InputSnapshot::Cameras(Vec::new())),
            Some(&camera("other-camera", None)),
            Some(true),
            false,
        );
        assert!(config.camera.is_none());
        assert!(devices.cameras.is_empty());
    }

    #[test]
    fn a_start_checks_a_fresh_scan_rather_than_the_launch_lists() {
        use futures_util::FutureExt as _;
        let camera = recording::DeviceOrModelID::DeviceID("connected-camera".into());

        let mut unplugged_since_launch = connected_devices();
        let mut config = start_config(display_target(), camera.clone(), "Connected microphone");
        config.input_readiness.camera = Some(std::future::pending().boxed().shared());
        config.input_readiness.microphone = Some(std::future::pending().boxed().shared());
        skip_disconnected_inputs(
            &mut config,
            &mut unplugged_since_launch,
            Some(devices::InputSnapshot::Cameras(Vec::new())),
            None,
            Some(false),
            false,
        );
        assert!(config.camera.is_none());
        assert!(config.microphone.is_none());
        assert!(config.input_readiness.camera.is_none());
        assert!(config.input_readiness.microphone.is_none());
        assert!(unplugged_since_launch.cameras.is_empty());

        let mut plugged_in_since_launch = DeviceSnapshot::default();
        let mut config = start_config(display_target(), camera.clone(), "Connected microphone");
        skip_disconnected_inputs(
            &mut config,
            &mut plugged_in_since_launch,
            Some(devices::InputSnapshot::Cameras(connected_devices().cameras)),
            None,
            Some(true),
            false,
        );
        assert_eq!(config.camera, Some(camera));
        assert_eq!(config.microphone.as_deref(), Some("Connected microphone"));
        assert_eq!(plugged_in_since_launch.cameras, connected_devices().cameras);
    }

    #[test]
    fn a_start_skips_remembered_inputs_that_are_unplugged() {
        let unplugged_model = cap_camera::ModelID::try_from("1234:5678".to_string()).unwrap();
        for camera in [
            recording::DeviceOrModelID::DeviceID("unplugged-camera".into()),
            recording::DeviceOrModelID::ModelID(unplugged_model),
        ] {
            let mut config = start_config(display_target(), camera, "Unplugged microphone");
            skip_disconnected_inputs(
                &mut config,
                &mut connected_devices(),
                None,
                None,
                Some(false),
                false,
            );
            assert!(config.camera.is_none());
            assert!(config.microphone.is_none());
        }
    }

    #[test]
    fn a_missing_remembered_microphone_stays_selected_until_confirmation() {
        let camera = recording::DeviceOrModelID::DeviceID("connected-camera".into());
        let mut config = start_config(display_target(), camera, "Unplugged microphone");
        let mut devices = connected_devices();
        skip_disconnected_inputs(&mut config, &mut devices, None, None, Some(false), true);
        assert_eq!(config.microphone.as_deref(), Some("Unplugged microphone"));
        assert!(should_confirm_microphone(Some(false), true));
    }

    #[test]
    fn a_start_keeps_connected_inputs() {
        let connected_model = cap_camera::ModelID::try_from("046d:08e5".to_string()).unwrap();
        for camera in [
            recording::DeviceOrModelID::DeviceID("connected-camera".into()),
            recording::DeviceOrModelID::ModelID(connected_model),
        ] {
            let mut config = start_config(display_target(), camera.clone(), "Connected microphone");
            skip_disconnected_inputs(
                &mut config,
                &mut connected_devices(),
                None,
                None,
                Some(true),
                false,
            );
            assert_eq!(config.camera, Some(camera));
            assert_eq!(config.microphone.as_deref(), Some("Connected microphone"));
        }
    }

    #[test]
    fn camera_only_still_requires_its_camera() {
        let unplugged = recording::DeviceOrModelID::DeviceID("unplugged-camera".into());
        let mut config = start_config(
            ScreenCaptureTarget::CameraOnly,
            unplugged.clone(),
            "Unplugged microphone",
        );
        skip_disconnected_inputs(
            &mut config,
            &mut connected_devices(),
            None,
            None,
            Some(false),
            false,
        );
        assert_eq!(config.camera, Some(unplugged));
        assert!(config.microphone.is_none());
    }

    #[test]
    fn confirming_without_a_link_microphone_keeps_the_requested_camera() {
        use futures_util::FutureExt as _;
        let camera = recording::DeviceOrModelID::DeviceID("link-camera".into());
        let mut config = start_config(display_target(), camera.clone(), "Missing microphone");
        config.input_readiness.microphone = Some(std::future::pending().boxed().shared());
        clear_microphone(&mut config);
        assert!(config.microphone.is_none());
        assert!(config.mic_feed.is_none());
        assert!(config.input_readiness.microphone.is_none());
        assert_eq!(config.camera, Some(camera));
    }

    #[test]
    fn confirms_an_unchosen_or_missing_microphone_but_not_one_turned_off() {
        assert!(should_confirm_microphone(None, false));
        assert!(!should_confirm_microphone(None, true));
        for turned_off in [false, true] {
            assert!(!should_confirm_microphone(Some(true), turned_off));
            assert!(should_confirm_microphone(Some(false), turned_off));
        }
    }

    #[test]
    fn a_live_microphone_missing_from_the_picker_keeps_its_pending_setup() {
        use futures_util::FutureExt as _;
        let camera = recording::DeviceOrModelID::DeviceID("connected-camera".into());
        let mut config = start_config(display_target(), camera, "Exclusive input");
        config.input_readiness.microphone = Some(std::future::pending().boxed().shared());
        skip_disconnected_inputs(
            &mut config,
            &mut connected_devices(),
            None,
            None,
            Some(true),
            false,
        );
        assert_eq!(config.microphone.as_deref(), Some("Exclusive input"));
        assert!(config.input_readiness.microphone.is_some());
        assert!(!should_confirm_microphone(Some(true), false));
    }

    #[test]
    fn a_reconnected_microphone_retries_only_a_lost_device() {
        use futures_util::FutureExt as _;
        let camera = recording::DeviceOrModelID::DeviceID("connected-camera".into());
        for (error, retry) in [
            ("DeviceNotFound", true),
            ("BuildStream: No such device", true),
            ("Microphone permission denied", false),
            ("Device selection changed before it was ready", false),
        ] {
            let mut config = start_config(display_target(), camera.clone(), "Reconnected input");
            let failed: feeds::InputReady = std::future::ready(Err(error.into())).boxed().shared();
            assert!(failed.clone().now_or_never().unwrap().is_err());
            config.input_readiness.microphone = Some(failed);
            skip_disconnected_inputs(
                &mut config,
                &mut connected_devices(),
                None,
                None,
                Some(true),
                true,
            );
            assert_eq!(config.microphone.as_deref(), Some("Reconnected input"));
            assert_eq!(
                config.input_readiness.microphone.is_none(),
                retry,
                "{error}"
            );
        }
    }

    #[test]
    fn unplugging_the_only_audio_source_blocks_start_with_or_without_confirmation() {
        let camera = recording::DeviceOrModelID::DeviceID("connected-camera".into());
        for confirm in [true, false] {
            let mut config = start_config(
                ScreenCaptureTarget::AudioOnly,
                camera.clone(),
                "Missing input",
            );
            skip_disconnected_inputs(
                &mut config,
                &mut connected_devices(),
                None,
                None,
                Some(false),
                confirm,
            );
            assert!(missing_audio_source(&config, Some(false)));
            config.system_audio = true;
            assert!(!missing_audio_source(&config, Some(false)));
        }
    }

    #[test]
    fn closing_before_enumeration_defers_saved_inputs_until_reopen_once() {
        let saved = crate::store::RecordingInputSettings {
            camera_id: Some(recording::DeviceOrModelID::DeviceID(
                "remembered-camera".into(),
            )),
            microphone_name: Some("Remembered microphone".into()),
        };
        let mut pending = saved.clone();
        assert!(take_pending_recording_inputs(&mut pending, true, false).is_none());
        assert!(take_pending_recording_inputs(&mut pending, false, true).is_none());
        assert_eq!(pending, saved);
        let reopened = take_pending_recording_inputs(&mut pending, false, false).unwrap();
        assert_eq!(reopened, saved);
        assert!(take_pending_recording_inputs(&mut pending, false, false).is_none());
    }

    #[test]
    fn explicit_off_during_suspended_restore_is_not_reversed_on_reopen() {
        let mut pending = crate::store::RecordingInputSettings {
            camera_id: Some(recording::DeviceOrModelID::DeviceID("old-camera".into())),
            microphone_name: Some("Remembered microphone".into()),
        };
        assert!(take_pending_recording_inputs(&mut pending, false, true).is_none());
        pending.camera_id = None;
        assert!(take_pending_recording_inputs(&mut pending, true, false).is_none());
        let reopened = take_pending_recording_inputs(&mut pending, false, false).unwrap();
        assert!(reopened.camera_id.is_none());
        assert_eq!(
            reopened.microphone_name.as_deref(),
            Some("Remembered microphone")
        );
        assert!(take_pending_recording_inputs(&mut pending, false, false).is_none());
    }
}

#[cfg(test)]
mod device_format_tests {
    use super::*;

    fn pending() -> Option<PendingDeviceFormat> {
        Some(PendingDeviceFormat {
            target: DeviceFormatTarget::Microphone("Desk".into()),
            format: DeviceFormat::Microphone(
                cap_recording::feeds::microphone::MicrophoneDeviceSettings {
                    sample_rate: Some(48_000),
                    channels: Some(1),
                },
            ),
            epoch: 7,
        })
    }

    #[test]
    fn format_preference_is_saved_once_after_readiness_not_while_pending() {
        let mut request = pending();
        let mut writes = Vec::new();
        assert!(
            complete_format_request(&mut request, None, true, |_, _| panic!(
                "pending input cannot save"
            ))
            .is_none()
        );
        assert!(request.is_some());
        let result = complete_format_request(&mut request, Some(Ok(())), true, |target, format| {
            writes.push((target.clone(), format));
            true
        })
        .unwrap()
        .unwrap();
        assert!(request.is_none());
        assert_eq!(
            writes,
            vec![(DeviceFormatTarget::Microphone("Desk".into()), result)]
        );
        assert!(
            complete_format_request(&mut request, Some(Ok(())), true, |_, _| panic!(
                "duplicate acknowledgement cannot save"
            ))
            .is_none()
        );
    }

    #[test]
    fn failed_or_unowned_format_acknowledgements_do_not_save() {
        for (result, owned) in [
            (Err("input disconnected".into()), true),
            (Ok(()), false),
            (Err("selection changed".into()), false),
        ] {
            let mut request = pending();
            let completion = complete_format_request(&mut request, Some(result), owned, |_, _| {
                panic!("failed or stale input cannot save")
            });
            assert!(request.is_none());
            if owned {
                assert!(completion.unwrap().is_err());
            } else {
                assert!(completion.is_none());
            }
        }
    }

    #[test]
    fn missing_microphone_during_format_change_explains_how_to_recover() {
        use cap_recording::feeds::microphone::SetInputError::{BuildStream, DeviceNotFound};

        for (cause, expected) in [
            (
                DeviceNotFound,
                tr::message::recording::microphone_unavailable(),
            ),
            (
                BuildStream("ALSA: No such device (19)".into()),
                tr::message::recording::microphone_unavailable(),
            ),
            (
                BuildStream("Invalid argument".into()),
                "BuildStream: Invalid argument",
            ),
        ] {
            let mut request = pending();
            let error = complete_format_request(
                &mut request,
                Some(Err(cause.to_string())),
                true,
                |_, _| panic!("a failed microphone cannot save its format"),
            )
            .unwrap()
            .unwrap_err();
            assert_eq!(error, expected);
            assert!(request.is_none());
        }
    }

    #[test]
    fn format_save_error_does_not_report_success() {
        let mut request = pending();
        let error = complete_format_request(&mut request, Some(Ok(())), true, |_, _| false)
            .unwrap()
            .unwrap_err();
        assert!(error.contains("Could not save"));
        assert!(request.is_none());
    }
}

fn confirmed_discard_still_applies(
    shown: Option<&std::path::Path>,
    confirmed: &std::path::Path,
    action_pending: bool,
    phase: Phase,
) -> bool {
    phase == Phase::Idle && !action_pending && shown == Some(confirmed)
}

#[cfg(test)]
mod confirmed_discard_tests {
    use super::{Phase, confirmed_discard_still_applies};
    use std::path::Path;

    #[test]
    fn discards_the_recording_the_card_still_shows() {
        let asked = Path::new("/recordings/a.cap");
        assert!(confirmed_discard_still_applies(
            Some(asked),
            asked,
            false,
            Phase::Idle
        ));
    }

    #[test]
    fn keeps_everything_when_a_recording_started_while_the_question_was_open() {
        let asked = Path::new("/recordings/a.cap");
        for phase in [
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            assert!(!confirmed_discard_still_applies(
                Some(asked),
                asked,
                false,
                phase
            ));
        }
    }

    #[test]
    fn keeps_a_recording_the_card_changed_to_while_the_question_was_open() {
        let asked = Path::new("/recordings/a.cap");
        assert!(!confirmed_discard_still_applies(
            Some(Path::new("/recordings/b.cap")),
            asked,
            false,
            Phase::Idle
        ));
        assert!(!confirmed_discard_still_applies(
            None,
            asked,
            false,
            Phase::Idle
        ));
    }

    #[test]
    fn waits_out_an_action_already_running_on_the_card() {
        let asked = Path::new("/recordings/a.cap");
        assert!(!confirmed_discard_still_applies(
            Some(asked),
            asked,
            true,
            Phase::Idle
        ));
    }
}

#[cfg(test)]
mod recording_start_permit_tests {
    use super::*;

    fn link_permit() -> RecordingStartPermit {
        RecordingStartPermit::prepare(Phase::Idle, false, false).unwrap()
    }

    #[test]
    fn link_start_waits_only_for_first_enumeration() {
        assert_eq!(link_start_devices(false, false), LinkStartDevices::Ready);
        assert_eq!(link_start_devices(true, false), LinkStartDevices::Wait);
        assert_eq!(link_start_devices(true, true), LinkStartDevices::NotReady);
        assert_eq!(link_start_devices(false, true), LinkStartDevices::NotReady);
    }

    #[test]
    fn queued_link_start_resumes_once_with_its_permit() {
        let permit = link_permit();
        let mut slot = LinkStartSlot::default();
        slot.queue(7, permit.clone(), Task::ready(()));
        let (config, resumed) = slot.take().unwrap();
        assert_eq!(config, 7);
        assert!(resumed.same(&permit));
        assert!(slot.take().is_none());
    }

    #[test]
    fn cancelled_link_start_is_not_resumed_when_devices_arrive() {
        let mut slot = LinkStartSlot::default();
        slot.queue(7, link_permit(), Task::ready(()));
        slot.clear();
        assert!(slot.take().is_none());
    }

    #[test]
    fn expired_link_start_is_not_resumed_and_others_are_kept() {
        let permit = link_permit();
        let other = link_permit();
        let mut slot = LinkStartSlot::default();
        slot.queue(7, permit.clone(), Task::ready(()));
        assert!(!slot.expire(&other));
        assert!(slot.expire(&permit));
        assert!(!slot.expire(&permit));
        assert!(slot.take().is_none());
    }

    #[test]
    fn start_dispatch_rejects_owned_inputs_before_any_side_effect() {
        for phase in [
            Phase::Idle,
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            for owned in [false, true] {
                for preparing in [false, true] {
                    let mut inputs = ("original camera", "original microphone");
                    let result = RecordingStartPermit::prepare(phase, owned, preparing).map(|_| {
                        inputs = ("requested camera", "requested microphone");
                    });
                    let allowed = phase == Phase::Idle && !owned && !preparing;
                    assert_eq!(result.is_ok(), allowed);
                    assert_eq!(
                        inputs,
                        if allowed {
                            ("requested camera", "requested microphone")
                        } else {
                            ("original camera", "original microphone")
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn rejected_start_does_not_revoke_the_request_that_owns_preparation() {
        let current = RecordingStartPermit::prepare(Phase::Idle, false, false).unwrap();
        assert!(RecordingStartPermit::prepare(Phase::Idle, false, true).is_err());
        assert!(current.allows(Phase::Idle, false));
    }

    #[test]
    fn cancelled_permit_blocks_preview_storage_prompt_and_final_handoff_callbacks() {
        for stop_before in 0..5 {
            let permit = RecordingStartPermit::prepare(Phase::Idle, false, false).unwrap();
            let callbacks: [_; 5] = std::array::from_fn(|_| permit.clone());
            let mut started = false;
            for (step, callback) in callbacks.iter().enumerate() {
                if step == stop_before {
                    permit.cancel();
                }
                if !callback.allows(Phase::Idle, false) {
                    continue;
                }
                if step == callbacks.len() - 1 {
                    started = true;
                }
            }
            assert!(!started);
        }
    }

    #[test]
    fn observing_transition_or_clean_ownership_permanently_revokes_a_request() {
        for (phase, owned) in [
            (Phase::Starting, false),
            (Phase::Recording { paused: false }, false),
            (Phase::Stopping, false),
            (Phase::Idle, true),
        ] {
            let permit = RecordingStartPermit::prepare(Phase::Idle, false, false).unwrap();
            assert!(!permit.allows(phase, owned));
            assert!(!permit.allows(Phase::Idle, false));
        }
    }

    #[test]
    fn stale_completion_cannot_revoke_a_later_start_permit() {
        let previous = RecordingStartPermit::prepare(Phase::Idle, false, false).unwrap();
        let completion = previous.clone();
        assert!(completion.same(&previous));
        previous.cancel();
        let current = RecordingStartPermit::prepare(Phase::Idle, false, false).unwrap();
        assert!(!completion.same(&current));
        completion.cancel();
        assert!(current.allows(Phase::Idle, false));
    }

    #[gpui::test]
    fn stopping_preflight_dismisses_only_its_own_resolution_prompt(cx: &mut gpui::TestAppContext) {
        use futures_util::FutureExt as _;

        let cx = cx.add_empty_window();
        let prompt = |permit: &RecordingStartPermit, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                crate::editor_modal::choose_action(
                    "Upload fell behind",
                    "Reduce resolution?",
                    "Use 720p",
                    "Keep 1080p",
                    permit.prompt_cancellation(),
                    window,
                    cx,
                )
            })
        };
        let first = link_permit();
        let response = prompt(&first, cx);
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.has_active_prompt()));
        let unrelated = link_permit();
        assert_eq!(prompt(&unrelated, cx).now_or_never(), Some(None));
        unrelated.cancel();
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.has_active_prompt()));

        let mut retained = Some(first.clone());
        assert!(RecordingStartPermit::cancel_current(&mut retained));
        cx.run_until_parked();
        assert!(!cx.update(|window, _| window.has_active_prompt()));
        assert_eq!(response.now_or_never(), Some(Some(2)));

        let second = link_permit();
        let response = prompt(&second, cx);
        first.cancel();
        cx.run_until_parked();
        assert!(cx.update(|window, _| window.has_active_prompt()));
        second.cancel();
        cx.run_until_parked();
        assert_eq!(response.now_or_never(), Some(Some(2)));
    }

    #[test]
    fn cancel_current_rejects_queued_callbacks_after_rearm() {
        let first = RecordingStartPermit::prepare(Phase::Idle, false, false).unwrap();
        let callbacks: [_; 3] = std::array::from_fn(|_| first.clone());
        let mut retained = Some(first);
        assert!(RecordingStartPermit::cancel_current(&mut retained));
        assert!(retained.is_none());
        retained = Some(RecordingStartPermit::prepare(Phase::Idle, false, false).unwrap());

        for callback in callbacks {
            assert!(!callback.allows(Phase::Idle, false));
            assert!(!retained.as_ref().unwrap().same(&callback));
            callback.cancel();
            assert!(retained.as_ref().unwrap().allows(Phase::Idle, false));
        }
        assert!(RecordingStartPermit::cancel_current(&mut retained));
        assert!(!RecordingStartPermit::cancel_current(&mut retained));
    }

    #[test]
    fn editor_recording_mode_does_not_change_the_normal_preference() {
        for preferred in [Mode::Instant, Mode::Studio, Mode::Screenshot] {
            assert_eq!(
                effective_recording_mode(preferred, None, true),
                Mode::Studio
            );
            assert_eq!(effective_recording_mode(preferred, None, false), preferred);
        }
    }

    #[test]
    fn a_capture_command_mode_wins_without_changing_the_preference() {
        let modes = [Mode::Instant, Mode::Studio, Mode::Screenshot];
        for preferred in modes {
            for capture in modes {
                assert_eq!(
                    effective_recording_mode(preferred, Some(capture), false),
                    capture
                );
                assert_eq!(
                    effective_recording_mode(preferred, Some(capture), true),
                    Mode::Studio
                );
            }
        }
    }

    #[test]
    fn record_commands_record_whatever_the_saved_mode() {
        assert_eq!(Mode::Studio.for_recording(), Mode::Studio);
        assert_eq!(Mode::Instant.for_recording(), Mode::Instant);
        assert_eq!(Mode::Screenshot.for_recording(), Mode::Studio);
    }

    #[test]
    fn the_library_opens_on_the_tab_last_used() {
        let saved = |tab: Option<&str>| crate::store::PersistedState {
            library_tab: tab.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(
            LibraryKind::remembered(&saved(None)),
            LibraryKind::Recordings
        );
        for kind in LibraryKind::ALL {
            let state = saved(Some(kind.id()));
            let json = serde_json::to_string(&state).unwrap();
            let read: crate::store::PersistedState = serde_json::from_str(&json).unwrap();
            assert_eq!(LibraryKind::remembered(&read), kind);
        }
        assert_eq!(
            LibraryKind::remembered(&saved(Some("albums"))),
            LibraryKind::Recordings
        );
        // A state file written before the tab was remembered (0.6.x).
        let old: crate::store::PersistedState =
            serde_json::from_str(r#"{"camera_window":null,"editor_window":null}"#).unwrap();
        assert_eq!(LibraryKind::remembered(&old), LibraryKind::Recordings);
    }
}

#[cfg(test)]
mod mode_hover_tests {
    use super::{Mode, ModeHoverState};

    #[test]
    fn moving_between_trigger_and_card_keeps_the_card_open_in_either_event_order() {
        for enter_first in [false, true] {
            let mut hover = ModeHoverState::default();
            hover.update(Mode::Studio, false, true);
            hover.visible = Some(Mode::Studio);
            if enter_first {
                hover.update(Mode::Studio, true, true);
                hover.update(Mode::Studio, false, false);
            } else {
                hover.update(Mode::Studio, false, false);
                hover.update(Mode::Studio, true, true);
            }
            assert_eq!(hover.target(), Some(Mode::Studio));
            hover.update(Mode::Studio, true, false);
            assert_eq!(hover.target(), None);
        }
    }

    #[test]
    fn late_leave_from_previous_trigger_does_not_dismiss_the_new_mode() {
        let mut hover = ModeHoverState::default();
        hover.update(Mode::Instant, false, true);
        hover.update(Mode::Studio, false, true);
        hover.update(Mode::Instant, false, false);
        assert_eq!(hover.target(), Some(Mode::Studio));
        hover.update(Mode::Studio, false, false);
        assert_eq!(hover.target(), None);
    }

    #[test]
    fn switching_from_a_card_to_another_mode_does_not_restore_the_removed_card() {
        let mut hover = ModeHoverState::default();
        hover.update(Mode::Instant, true, true);
        hover.visible = Some(Mode::Instant);
        hover.update(Mode::Studio, false, true);
        assert_eq!(hover.target(), Some(Mode::Studio));
        hover.update(Mode::Studio, false, false);
        assert_eq!(hover.target(), None);
        hover.update(Mode::Instant, true, false);
        assert_eq!(hover.target(), None);
    }
}

#[cfg(test)]
mod recording_error_panel_tests {
    use super::*;

    #[test]
    fn clean_capture_resume_requires_the_acknowledged_active_paused_session() {
        for phase in [
            Phase::Idle,
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            for active in [false, true] {
                for acknowledged in [false, true] {
                    assert_eq!(
                        clean_capture_resume_available(phase, active, acknowledged),
                        active && acknowledged && phase == (Phase::Recording { paused: true }),
                    );
                }
            }
        }
    }

    #[test]
    fn long_error_keeps_bounded_scrollable_text() {
        let mut element = recording_error_text("Requested microphone unavailable. ".repeat(200));
        let style = element.style();
        assert_eq!(
            style.max_size.height,
            Some(px(ERROR_TEXT_MAX_HEIGHT).into())
        );
        assert_eq!(style.min_size.height, Some(px(0.).into()));
        assert_eq!(style.overflow.x, Some(gpui::Overflow::Scroll));
        assert_eq!(style.overflow.y, Some(gpui::Overflow::Scroll));
    }

    #[test]
    fn unbroken_error_keeps_both_scroll_axes() {
        let mut element = recording_error_text("x".repeat(8192));
        let style = element.style();
        assert_eq!(
            style.max_size.height,
            Some(px(ERROR_TEXT_MAX_HEIGHT).into())
        );
        assert_eq!(style.overflow.x, Some(gpui::Overflow::Scroll));
        assert_eq!(style.overflow.y, Some(gpui::Overflow::Scroll));
    }

    #[test]
    fn microphone_warning_takes_priority_over_an_earlier_idle_error() {
        let error = Some("Previous recording failed");
        assert_eq!(visible_idle_error(Phase::Idle, error, true), None);
        assert_eq!(visible_idle_error(Phase::Idle, error, false), error);
        assert_eq!(visible_idle_error(Phase::Starting, error, false), None);
    }

    #[test]
    fn dismiss_clears_only_matching_idle_error() {
        let shown = "Requested microphone unavailable. ".repeat(200);
        let mut current = Some(shown.clone());
        assert!(clear_shown_idle_error(Phase::Idle, &mut current, &shown));
        assert!(current.is_none());
        assert!(!clear_shown_idle_error(Phase::Idle, &mut current, &shown));
    }

    #[test]
    fn stale_dismiss_retains_new_error() {
        let mut current = Some("A different failure".to_owned());
        assert!(!clear_shown_idle_error(
            Phase::Idle,
            &mut current,
            "Old failure"
        ));
        assert_eq!(current.as_deref(), Some("A different failure"));
    }

    #[test]
    fn dismiss_never_clears_active_or_unconfirmed_cleanup_error() {
        for phase in [
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            let mut current = Some("Capture cleanup is unconfirmed".to_owned());
            assert!(!clear_shown_idle_error(
                phase,
                &mut current,
                "Capture cleanup is unconfirmed",
            ));
            assert_eq!(current.as_deref(), Some("Capture cleanup is unconfirmed"));
        }
    }
}

#[cfg(test)]
mod recovery_label_tests {
    use super::recovery_segments_label;

    fn replaced(segment_count: usize, duration: u64) -> String {
        let duration_label = if duration == 0 {
            String::new()
        } else if duration < 60 {
            format!(" · ~{duration}s")
        } else if duration.is_multiple_of(60) {
            format!(" · ~{}m", duration / 60)
        } else {
            format!(" · ~{}m {}s", duration / 60, duration % 60)
        };
        format!(
            "{} segment{}{}",
            segment_count,
            if segment_count == 1 { "" } else { "s" },
            duration_label
        )
    }

    #[test]
    fn english_matches_the_assembled_label() {
        for count in [0, 1, 2, 7] {
            for duration in [0, 1, 45, 59, 60, 61, 125, 180, 3_599, 3_600] {
                assert_eq!(
                    recovery_segments_label(count, duration),
                    replaced(count, duration),
                    "{count} segments, {duration}s"
                );
            }
        }
    }
}

#[cfg(test)]
mod library_notes_tests {
    use super::{LibraryKind, newest_notes};
    use cap_meetings::library::{DocKind, DocMeta};
    use chrono::{Duration, TimeZone, Utc};

    fn doc(id: &str, minutes: i64, trashed: bool) -> DocMeta {
        let at = Utc.with_ymd_and_hms(2026, 11, 13, 9, 0, 0).unwrap() + Duration::minutes(minutes);
        let mut meta = DocMeta::new(id.to_string(), DocKind::Meeting, at);
        meta.title = id.to_uppercase();
        if trashed {
            meta.trashed_at = Some(at);
        }
        meta
    }

    #[test]
    fn notes_are_newest_first_without_trash_and_capped() {
        let docs = vec![
            doc("a", 0, false),
            doc("c", 20, false),
            doc("gone", 30, true),
            doc("b", 10, false),
        ];
        let ids: Vec<_> = newest_notes(docs.clone(), 10)
            .into_iter()
            .map(|note| note.id)
            .collect();
        assert_eq!(ids, ["c", "b", "a"]);
        assert_eq!(newest_notes(docs, 2).len(), 2);
    }

    #[test]
    fn library_has_three_tabs_and_notes_open_the_notes_window() {
        assert_eq!(
            LibraryKind::ALL,
            [
                LibraryKind::Recordings,
                LibraryKind::Screenshots,
                LibraryKind::Notes
            ]
        );
        assert!(LibraryKind::Notes.settings_page().is_none());
        assert!(LibraryKind::Recordings.settings_page().is_some());
    }
}

#[cfg(test)]
mod tile_key_tests {
    use super::*;

    fn press(key: &str) -> gpui::Keystroke {
        gpui::Keystroke::parse(key).unwrap()
    }

    #[test]
    fn number_keys_follow_the_tile_order() {
        let tiles: Vec<_> = ["1", "2", "3", "4", "5", "6"]
            .into_iter()
            .map(|key| tile_for_key(&press(key), false, TileKeyBlockers::default(), false))
            .collect();
        assert_eq!(
            tiles,
            SourceTile::ALL.map(Some).to_vec(),
            "1 Display, 2 Window, 3 Area, 4 Camera, 5 Audio, 6 Notes"
        );
        assert_eq!(SourceTile::Camera.target(), Some(TargetType::CameraOnly));
        assert_eq!(SourceTile::Audio.target(), Some(TargetType::AudioOnly));
        assert_eq!(SourceTile::Notes.target(), None);
        for key in ["0", "7", "9", "a", "space"] {
            assert_eq!(
                tile_for_key(&press(key), false, TileKeyBlockers::default(), false),
                None,
                "{key}"
            );
        }
    }

    #[test]
    fn every_tile_but_area_has_a_chevron() {
        assert_eq!(
            TargetType::Display.chevron_panel(),
            Some(Panel::Target(TargetType::Display))
        );
        assert_eq!(
            TargetType::Window.chevron_panel(),
            Some(Panel::Target(TargetType::Window))
        );
        assert_eq!(
            TargetType::CameraOnly.chevron_panel(),
            Some(Panel::Device(DeviceMenu::Camera))
        );
        assert_eq!(
            TargetType::AudioOnly.chevron_panel(),
            Some(Panel::Device(DeviceMenu::Microphone))
        );
        assert_eq!(TargetType::Area.chevron_panel(), None);
    }

    #[test]
    fn a_device_picked_from_a_tile_chevron_arms_that_tile() {
        let audio = Some(TargetType::AudioOnly);
        let camera = Some(TargetType::CameraOnly);
        let mic = DeviceMenu::Microphone;
        let cam = DeviceMenu::Camera;
        assert_eq!(device_pick_arms(audio, mic, true), audio);
        assert_eq!(device_pick_arms(camera, cam, true), camera);
        assert_eq!(device_pick_arms(None, mic, true), None);
        assert_eq!(device_pick_arms(None, cam, true), None);
        assert_eq!(device_pick_arms(audio, mic, false), None);
        assert_eq!(device_pick_arms(camera, cam, false), None);
        assert_eq!(device_pick_arms(camera, mic, true), None);
        assert_eq!(device_pick_arms(audio, cam, true), None);
    }

    #[test]
    fn modified_or_repeated_presses_are_not_tile_clicks() {
        for key in ["cmd-1", "ctrl-2", "alt-3", "shift-4", "fn-5", "secondary-6"] {
            assert_eq!(
                tile_for_key(&press(key), false, TileKeyBlockers::default(), false),
                None,
                "{key}"
            );
        }
        assert_eq!(
            tile_for_key(&press("1"), true, TileKeyBlockers::default(), false),
            None
        );
    }

    #[test]
    fn screenshot_mode_keeps_display_window_and_area_on_their_numbers() {
        let shown: Vec<_> = SourceTile::ALL
            .into_iter()
            .filter(|tile| tile.shown(true))
            .collect();
        assert_eq!(
            shown,
            [SourceTile::Display, SourceTile::Window, SourceTile::Area]
        );
        for (key, tile) in [
            ("1", SourceTile::Display),
            ("2", SourceTile::Window),
            ("3", SourceTile::Area),
        ] {
            assert_eq!(
                tile_for_key(&press(key), false, TileKeyBlockers::default(), true),
                Some(tile)
            );
        }
        for key in ["4", "5", "6"] {
            assert_eq!(
                tile_for_key(&press(key), false, TileKeyBlockers::default(), true),
                None,
                "{key} has no tile in screenshot mode"
            );
        }
        assert!(SourceTile::ALL.into_iter().all(|tile| tile.shown(false)));
    }

    #[test]
    fn the_tile_grid_eases_between_layouts_and_reverses_from_where_it_is() {
        let start = std::time::Instant::now();
        let mut morph = TileMorph {
            from: 0.,
            to: 0.,
            since: None,
        };
        morph.aim(1., start, true);
        let (mid, moving) = morph.level(start + TILE_MORPH / 2);
        assert!(mid > 0. && mid < 1. && moving);
        morph.aim(0., start + TILE_MORPH / 2, true);
        assert!((morph.level(start + TILE_MORPH / 2).0 - mid).abs() < 1e-5);
        assert_eq!(morph.level(start + TILE_MORPH * 3), (0., false));
        morph.aim(1., start, false);
        assert_eq!(morph.level(start), (1., false));
    }

    #[test]
    fn a_focused_field_menu_prompt_or_recording_blocks_the_keys() {
        let blocked = [
            TileKeyBlockers {
                text_focused: true,
                ..Default::default()
            },
            TileKeyBlockers {
                menu_open: true,
                ..Default::default()
            },
            TileKeyBlockers {
                prompt_open: true,
                ..Default::default()
            },
            TileKeyBlockers {
                recording: true,
                ..Default::default()
            },
        ];
        for blockers in blocked {
            for tile in SourceTile::ALL {
                assert_eq!(
                    tile_for_key(&press(tile.number_label()), false, blockers, false),
                    None,
                    "{tile:?} with {blockers:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod after_screenshot_tests {
    use super::*;
    use crate::screenshot_card::settings::{Action, AfterCapture};

    #[test]
    fn the_two_switches_change_only_their_own_action() {
        let card = AfterCapture::NEW_INSTALL;
        let copying = card.with(Action::Copy, true).expect("allowed");
        assert!(copying.copy && copying.show_card && !copying.open_editor);
        let both = copying.with(Action::OpenEditor, true).expect("allowed");
        assert!(both.copy && both.open_editor && both.show_card);
        assert_eq!(both.with(Action::Copy, false), Some(AfterCapture {
            copy: false,
            ..both
        }));
        let only_copy = AfterCapture {
            copy: true,
            ..AfterCapture::NONE
        };
        assert_eq!(only_copy.with(Action::Copy, false), None);
    }

    #[test]
    fn tile_shortcuts_fit_beside_the_icon_only_when_short() {
        let split = tile_shortcut_room(true);
        let plain = tile_shortcut_room(false);
        // A four-glyph macOS chord such as ⌃⌥⌘3 is about 32px at the tile text
        // size: it fits on every tile, Display and Window included.
        assert!(plain > 32. && split > plain, "{split} {plain}");
        // "Alt+Shift+1" at the tile text size is about 50px: wider than either
        // room, so Windows and Linux move it to the tooltip.
        assert!(split < 50.);
    }

    #[test]
    fn the_summary_line_reads_as_one_sentence() {
        assert_eq!(after_capture_phrase(&[]), "keep it in Recent");
        assert_eq!(after_capture_phrase(&[AfterStep::ShowCard]), "show a card");
        assert_eq!(
            after_capture_phrase(&[AfterStep::ShowCard, AfterStep::Copy]),
            "show a card and copy it"
        );
        assert_eq!(
            after_capture_phrase(&[AfterStep::ShowCard, AfterStep::Copy, AfterStep::Save]),
            "show a card, copy it and save it"
        );
        assert_eq!(
            tr::main::after_capture::summary(&after_capture_phrase(&[
                AfterStep::ShowCard,
                AfterStep::Copy
            ])),
            "After a screenshot: show a card and copy it"
        );
    }

    #[test]
    fn tile_chips_read_like_the_shortcuts_page() {
        let hotkey = crate::store::Hotkey {
            code: "Digit4".to_string(),
            meta: false,
            ctrl: false,
            alt: true,
            shift: true,
        };
        let chip = crate::settings_pages::hotkey_inline_text(&hotkey);
        #[cfg(target_os = "macos")]
        assert_eq!(chip, "\u{2325}\u{21e7}4");
        assert!(chip.ends_with('4'));
    }

    #[test]
    fn header_slots_place_editor_far_left_and_notes_with_right_icons() {
        let ids = HEADER_SLOTS.map(|(id, _)| id);
        assert_eq!(ids, ["editor", "help", "notes", "library", "settings"]);
        assert_eq!(header_label(0), tr::main::header::editor());
        assert_eq!(header_label(1), tr::main::header::help());
        assert_eq!(header_label(2), tr::main::header::notes());
        assert_eq!(header_label(3), tr::main::header::library());
        assert_eq!(header_label(4), tr::main::header::settings());
    }

    #[test]
    fn notes_tile_click_starts_a_note_and_key_six_opens_notes() {
        assert_eq!(SourceTile::for_key("6"), Some(SourceTile::Notes));
        assert_eq!(SourceTile::Notes.target(), None);
        assert_eq!(NoteStart::for_click(false), NoteStart::Record);
        assert_eq!(NoteStart::for_click(true), NoteStart::OpenLive);
        assert_eq!(NoteStart::for_key(), NoteStart::OpenLive);
    }

    #[gpui::test]
    fn start_note_tile_leaves_saved_notes_start_preference_unchanged(
        cx: &mut gpui::TestAppContext,
    ) {
        use cap_meetings::settings::StartChoice;
        let dir = tempfile::tempdir().unwrap();
        let meetings = cx.update(|cx| {
            let meetings = crate::meetings::Meetings::install_for_tests(
                Default::default(),
                dir.path().join("calendar"),
                cx,
            );
            crate::meetings_ui::documents::remember_start(StartChoice::Blank, cx);
            meetings
        });
        cx.update(MainWindow::start_note_in_app);
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| meetings.read(cx).settings().notes.start),
            StartChoice::Blank
        );
    }
}
