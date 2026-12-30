//! The settings window: sidebar, General page, Tauri-compatible store.
//!
//! Transcribed from `apps/desktop/src/routes/(window-chrome)/settings.tsx`
//! (the shell), `settings/general.tsx` (the page), `settings/Setting.tsx` (the
//! section/card/row primitives) and the `[data-macos-native-material="settings"]`
//! block of `apps/desktop/src/styles/theme.css`, which is what actually sizes
//! this window's chrome -- most of the Tailwind on the elements is overridden
//! there, so the CSS wins wherever the two disagree and the quoted rule next to
//! each metric says which one it is.
//!
//! Every value the General page writes goes into the same tauri-plugin-store
//! file the shipping app uses, one key at a time, through
//! [`crate::store::set_store_setting`].

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{
    AppContext as _, Bounds, Context, Entity, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Point, Render, RenderImage, ScrollAnchor,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, div, img,
    prelude::FluentBuilder, px, rgb, svg,
};
use serde_json::Value;

use crate::theme::LocaleFont as _;
use crate::{
    devices::WindowOption,
    i18n::{self, tr},
    library::{self, RecordingItem, RecordingMode, ScreenshotItem},
    main_window::Mode,
    sign_in::{SignIn, SignInEvent, SignInOrigin, SignInOutcome},
    store::{
        self, AppTheme, DEFAULT_PROJECT_NAME_TEMPLATE, DEFAULT_SERVER_URL, GENERAL_SETTINGS,
        GeneralSettings, INSTANT_RESOLUTION_TIERS, MainWindowStartBehaviour, PostDeletionBehaviour,
        RECORDING_START_SAFETY, SettingsEnum, StudioFrameRate, StudioQuality, StudioQualityChoice,
        UpdateChannel, UpdateDownloadPolicy, WindowCaptureStyle, WindowExclusion,
    },
    theme::Theme,
    ui,
};

/// `.inner_size(782.0, 775.0)` / `.min_inner_size(780.0, 560.0)` on the
/// `ShowCapWindow::Settings` builder in `windows.rs`.
pub const SETTINGS_WIDTH: f32 = 782.;
pub const SETTINGS_HEIGHT: f32 = 775.;
pub const SETTINGS_MIN_WIDTH: f32 = 780.;
pub const SETTINGS_MIN_HEIGHT: f32 = 560.;
const MAX_PROFILE_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// `CapWindowId::Settings::traffic_lights_position` -- `Some(Some(
/// LogicalPosition::new(22.0, 22.0)))`. Unlike the main window these are the
/// *real* AppKit buttons, repositioned; `(window-chrome).tsx` returns `null`
/// for its own header on the settings route, so there is nothing hand-drawn to
/// mirror here. The Tauri inset resolves to a top-left of
/// `(inset.x, inset.y / 2 + 4)` (see `editor_window::TRAFFIC_LIGHTS` for the
/// `position_window_controls` derivation), and gpui takes the literal
/// top-left: (22, 22) -> (22, 15).
pub const TRAFFIC_LIGHTS: Point<Pixels> = Point {
    x: px(22.),
    y: px(15.),
};

/// AppKit's titled-window shadow uses a 16px contour; a larger content mask
/// leaves a transparent crescent between the settings window and its shadow.
pub const SETTINGS_MATERIAL_RADIUS: f64 = 16.;

// -- Sidebar/content metrics, all `:root` custom properties -----------------

/// `--macos-settings-sidebar-width: 227px`.
const SIDEBAR_WIDTH: f32 = 227.;
/// `--macos-settings-sidebar-padding-x: 10px`.
const SIDEBAR_PADDING_X: f32 = 10.;
/// `--macos-settings-content-padding-x: 16px`.
const CONTENT_PADDING_X: f32 = 16.;
/// `.cap-settings-window-spacer { height: calc(
///  var(--macos-settings-window-header-height) -
///  var(--macos-settings-sidebar-wrapper-padding)) }` -- 52 - 8. The strip the
/// repositioned traffic lights sit in.
const SIDEBAR_SPACER: f32 = 44.;

/// The sidebar list, in `settingsItems` order. `href` is the route segment,
/// which is also what `showWindow({ Settings: { page } })` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Quality,
    Shortcuts,
    Cli,
    Recordings,
    Screenshots,
    Annotate,
    Meetings,
    Automations,
    Transcription,
    Integrations,
    License,
    Experimental,
    Feedback,
    Changelog,
}

impl Page {
    pub const ALL: &'static [Page] = &[
        Page::General,
        Page::Quality,
        Page::Shortcuts,
        Page::Cli,
        Page::Recordings,
        Page::Screenshots,
        Page::Annotate,
        Page::Meetings,
        Page::Automations,
        Page::Transcription,
        Page::Integrations,
        Page::License,
        Page::Experimental,
        Page::Feedback,
        Page::Changelog,
    ];

    /// The `name` field. Note "Shortcuts" for the `hotkeys` route -- the label
    /// and the route disagree in the shipping app.
    fn label(self) -> &'static str {
        match self {
            Self::General => tr::settings::nav::general(),
            Self::Quality => tr::settings::nav::quality(),
            Self::Shortcuts => tr::settings::nav::shortcuts(),
            Self::Cli => tr::settings::nav::cli(),
            Self::Recordings => tr::settings::nav::recordings(),
            Self::Screenshots => tr::settings::nav::screenshots(),
            Self::Annotate => tr::settings::nav::annotate(),
            Self::Meetings => tr::settings::meetings::nav(),
            Self::Automations => tr::settings::nav::automations(),
            Self::Transcription => tr::settings::nav::transcription(),
            Self::Integrations => tr::settings::nav::integrations(),
            Self::License => tr::settings::nav::license(),
            Self::Experimental => tr::settings::nav::experimental(),
            Self::Feedback => tr::settings::nav::feedback(),
            Self::Changelog => tr::settings::nav::changelog(),
        }
    }

    /// The `href`, i.e. the `page` argument of `showWindow`.
    pub fn slug(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Quality => "quality",
            Self::Shortcuts => "hotkeys",
            Self::Cli => "cli",
            Self::Recordings => "recordings",
            Self::Screenshots => "screenshots",
            Self::Annotate => "annotate",
            Self::Meetings => "meetings",
            Self::Automations => "automations",
            Self::Transcription => "transcription",
            Self::Integrations => "integrations",
            Self::License => "license",
            Self::Experimental => "experimental",
            Self::Feedback => "feedback",
            Self::Changelog => "changelog",
        }
    }

    /// The `icon` field. Cap's own icon set where the TSX uses `IconCap*`,
    /// Lucide's where it uses `IconLucide*` -- except Screenshots, whose
    /// `IconLucideImage` is served by the Cap picture glyph already embedded
    /// for the main window's screenshots button.
    fn icon(self) -> &'static str {
        match self {
            Self::General => "icons/settings.svg",
            Self::Experimental => "icons/settings-2.svg",
            Self::Shortcuts => "icons/hotkeys.svg",
            Self::Cli => "icons/terminal.svg",
            Self::Quality => "icons/gauge.svg",
            Self::Recordings => "icons/square-play.svg",
            Self::Screenshots => "icons/image.svg",
            Self::Annotate => "icons/pencil.svg",
            Self::Meetings => "icons/users.svg",
            Self::Automations => "icons/zap.svg",
            Self::Transcription => "icons/captions.svg",
            Self::Integrations => "icons/unplug.svg",
            Self::License => "icons/gift.svg",
            Self::Feedback => "icons/message-square-plus.svg",
            Self::Changelog => "icons/bell.svg",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|page| page.slug() == slug)
    }
}

/// A popup list standing in for the native `Menu.popup()` the selects use.
///
/// The variants from `S3Provider` down belong to the pages in
/// `settings_pages.rs`, whose option lists and commits live there
/// (`pages_menu_items` / `pages_choose`); the `usize` payloads are the rule
/// index and, where present, the condition/action index within it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuKind {
    AgentTools(Option<usize>),
    Countdown,
    /// Settings › Screenshots: the self-timer interval and crosshair mode,
    /// popups as the reference shows them.
    ScreenshotTimer,
    CrosshairMode,
    MainWindowStart,
    WindowCapture,
    PostDeletion,
    CaptureHistoryKeep,
    MaxFps,
    Language,
    /// The excluded-windows card's Add button, whose menu is the live window
    /// list rather than a fixed option set.
    AddWindow,
    /// The S3 config page's Storage Provider select.
    S3Provider,
    /// Screenshots › Wallpaper: Desktop, Image or Color.
    CaptureWallpaper,
    AutomationTrigger(usize),
    AutomationMatchMode(usize),
    AutomationConditionType(usize, usize),
    AutomationConditionTarget(usize, usize),
    AutomationConditionMode(usize, usize),
    AutomationActionType(usize, usize),
    AutomationClipboardSource(usize, usize),
    AutomationWebhookMethod(usize, usize),
    AutomationExportFormat(usize, usize),
    AutomationExportResolution(usize, usize),
    AutomationExportFps(usize, usize),
    AutomationExportCompression(usize, usize),
    AutomationPreset(usize, usize),
    Meetings(crate::meetings_ui::settings::MeetingsMenu),
    ScreenshotOutput(screenshot_output_page::OutputMenu),
    ScreenshotCard(crate::screenshot_card::settings_ui::CardMenu),
    TextRecognitionLanguage,
}

struct OpenMenu {
    kind: MenuKind,
    return_focus: Option<FocusHandle>,
    /// Anchor, row count and keyboard highlight. `Menu.popup()` with no
    /// position argument opens at the pointer, so the origin is the faithful
    /// anchor; the highlight is what makes arrows and Enter work.
    state: ui::MenuState,
}

const FRAME_RATE_OPTIONS: &[(StudioFrameRate, Label)] = &[
    (
        StudioFrameRate::Fixed(24),
        tr::settings::quality::studio::frame_rate::fps_24,
    ),
    (
        StudioFrameRate::Fixed(25),
        tr::settings::quality::studio::frame_rate::fps_25,
    ),
    (
        StudioFrameRate::Fixed(30),
        tr::settings::quality::studio::frame_rate::fps_30,
    ),
    (
        StudioFrameRate::Fixed(60),
        tr::settings::quality::studio::frame_rate::fps_60,
    ),
    (
        StudioFrameRate::Fixed(120),
        tr::settings::quality::studio::frame_rate::fps_120,
    ),
    (
        StudioFrameRate::Fixed(144),
        tr::settings::quality::studio::frame_rate::fps_144,
    ),
    (
        StudioFrameRate::Fixed(165),
        tr::settings::quality::studio::frame_rate::fps_165,
    ),
    (
        StudioFrameRate::Fixed(240),
        tr::settings::quality::studio::frame_rate::fps_240,
    ),
    (
        StudioFrameRate::MatchDisplay,
        tr::settings::quality::studio::frame_rate::match_display,
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrameRateCeiling {
    max_fps: u32,
    match_display: bool,
}

fn frame_rate_ceiling_for(studio_max_fps: u32, x11_session: bool) -> FrameRateCeiling {
    if x11_session {
        FrameRateCeiling {
            max_fps: 60,
            match_display: false,
        }
    } else {
        FrameRateCeiling {
            max_fps: studio_max_fps,
            match_display: true,
        }
    }
}

fn frame_rate_ceiling() -> FrameRateCeiling {
    #[cfg(target_os = "linux")]
    {
        frame_rate_ceiling_for(
            cap_recording::MAX_STUDIO_FPS,
            !crate::app_windows::uses_wayland(),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        frame_rate_ceiling_for(cap_recording::MAX_STUDIO_FPS, false)
    }
}

fn frame_rate_options(
    ceiling: FrameRateCeiling,
) -> impl Iterator<Item = &'static (StudioFrameRate, Label)> {
    FRAME_RATE_OPTIONS
        .iter()
        .filter(move |(rate, _)| match rate {
            StudioFrameRate::Fixed(fps) => *fps <= ceiling.max_fps,
            StudioFrameRate::MatchDisplay => ceiling.match_display,
        })
}

fn shown_frame_rate(current: StudioFrameRate, ceiling: FrameRateCeiling) -> StudioFrameRate {
    match current {
        StudioFrameRate::MatchDisplay if !ceiling.match_display => {
            StudioFrameRate::Fixed(ceiling.max_fps)
        }
        StudioFrameRate::Fixed(fps) if fps > ceiling.max_fps => {
            StudioFrameRate::Fixed(ceiling.max_fps)
        }
        _ => current,
    }
}

/// The Countdown select's options.
const COUNTDOWN_OPTIONS: &[(u32, fn() -> &'static str)] = &[
    (0, tr::settings::general::recording::countdown::off),
    (3, tr::settings::general::recording::countdown::seconds_3),
    (5, tr::settings::general::recording::countdown::seconds_5),
    (10, tr::settings::general::recording::countdown::seconds_10),
];

type Label = fn() -> &'static str;

const STUDIO_QUALITY_TIERS: &[(StudioQuality, Label, Label)] = &[
    (
        StudioQuality::Balanced,
        tr::settings::quality::studio::balanced,
        tr::settings::quality::studio::balanced_description,
    ),
    (
        StudioQuality::Compatibility,
        tr::settings::quality::studio::compatibility,
        tr::settings::quality::studio::compatibility_description,
    ),
    (
        StudioQuality::Ultra,
        tr::settings::quality::studio::ultra,
        tr::settings::quality::studio::ultra_description,
    ),
];

pub(crate) fn instant_resolution_label(width: u32) -> Option<&'static str> {
    INSTANT_RESOLUTION_TIERS
        .iter()
        .find(|(value, _, _)| *value == width)
        .map(|(_, label, _)| *label)
}

// Linux has no way to keep another app's window out of a capture: the
// ScreenCast portal hands Cap the composited output, and X11 capture reads
// the root window. The recorder only takes the list on macOS, so on Linux
// the section would be a control that does nothing.
const SHOWS_EXCLUDED_WINDOWS: bool = cfg!(not(target_os = "linux"));

/// The General page's Excluded windows section, rendered only where a
/// recording can honour it.
fn excluded_windows_section<T>(render: impl FnOnce() -> T) -> Option<T> {
    SHOWS_EXCLUDED_WINDOWS.then(render)
}

const RESOLUTION_NAMES: &[(u32, &str)] = &[
    (1280, "720p"),
    (1920, "1080p"),
    (2560, "1440p"),
    (3840, "4K"),
    (4096, "4K"),
    (5120, "5K"),
    (6016, "6K"),
    (6144, "6K"),
    (7680, "8K"),
];

fn resolution_name(width: u32, height: u32) -> Option<&'static str> {
    let (long, short) = (width.max(height), width.min(height));
    let sixteen_by_nine = (u64::from(long) * 9).abs_diff(u64::from(short) * 16) <= 16;
    if !sixteen_by_nine && (long, short) != (4096, 2160) {
        return None;
    }
    RESOLUTION_NAMES
        .iter()
        .find(|(named, _)| *named == long)
        .map(|(_, name)| *name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StudioResolution {
    width: u32,
    height: u32,
    several_displays: bool,
}

fn studio_resolution(display_sizes: &[Option<(u32, u32)>]) -> Option<StudioResolution> {
    display_sizes
        .iter()
        .flatten()
        .filter(|(width, height)| *width > 0 && *height > 0)
        .map(|&(width, height)| {
            cap_recording::studio_recording::studio_display_recording_size(width, height)
        })
        .max_by_key(|&(width, height)| u64::from(width) * u64::from(height))
        .map(|(width, height)| StudioResolution {
            width,
            height,
            several_displays: display_sizes.len() > 1,
        })
}

fn read_studio_resolution() -> Option<StudioResolution> {
    let sizes: Vec<_> = scap_targets::Display::list()
        .iter()
        .map(|display| {
            display
                .physical_size()
                .map(|size| (size.width() as u32, size.height() as u32))
        })
        .collect();
    studio_resolution(&sizes)
}

#[cfg(any(target_os = "linux", test))]
fn apply_studio_resolution(
    current: &mut Option<StudioResolution>,
    read: Option<StudioResolution>,
) -> bool {
    if *current == read {
        return false;
    }
    *current = read;
    true
}

#[derive(Clone, Copy)]
enum InstantQualityNotice {
    SaveFailed,
}

/// `UPDATE_CHANNEL_OPTIONS`.
const UPDATE_CHANNEL_DESCRIPTIONS: &[(UpdateChannel, fn() -> &'static str)] = &[
    (
        UpdateChannel::Stable,
        tr::settings::general::updates::stable_description,
    ),
    (
        UpdateChannel::Nightly,
        tr::settings::general::updates::nightly_description,
    ),
];

/// The three theme previews (`~/assets/theme-previews/*.jpg`), keyed the way
/// `AppearanceSection`'s `previews` map is.
fn theme_preview(theme: AppTheme) -> &'static str {
    match theme {
        AppTheme::System => "images/auto.jpg",
        AppTheme::Light => "images/light.jpg",
        AppTheme::Dark => "images/dark.jpg",
    }
}

/// Which text field an event came from, so one handler can serve all three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    ProjectName,
    ServerUrl,
    /// The Recordings page's filter.
    RecordingsSearch,
    ScreenshotsSearch,
}

// ---------------------------------------------------------------------------
// The Recordings page (`settings/recordings.tsx`)
// ---------------------------------------------------------------------------

/// `PAGE_SIZE` (`recordings.tsx:64`).
const RECORDINGS_PAGE_SIZE: usize = 20;

/// `hasActiveRecording`'s poll: `refetchInterval` returns 2000 while anything
/// in the list is still being written.
const RECORDINGS_POLL: Duration = Duration::from_millis(2000);

/// `Tabs` (`recordings.tsx:47-62`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordingsTab {
    All,
    Instant,
    Studio,
}

impl RecordingsTab {
    const ALL: &'static [RecordingsTab] = &[Self::All, Self::Instant, Self::Studio];

    /// The tab's `id`, which for the two mode tabs is the mode's own
    /// serialized name -- `emptyMessage()` interpolates it directly.
    fn id(self) -> &'static str {
        match self.mode() {
            Some(mode) => mode.slug(),
            None => "all",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => tr::settings::recordings::show_all(),
            Self::Instant => "Instant",
            Self::Studio => "Studio",
        }
    }

    /// `Show all` has no glyph; the other two carry the mode's own.
    fn icon(self) -> Option<&'static str> {
        self.mode().map(RecordingMode::icon)
    }

    /// What `data.filter(r => r.meta.mode === activeTab())` compares against;
    /// `None` for the tab that filters nothing.
    fn mode(self) -> Option<RecordingMode> {
        match self {
            Self::All => None,
            Self::Instant => Some(RecordingMode::Instant),
            Self::Studio => Some(RecordingMode::Studio),
        }
    }
}

/// One row: the scanned recording, plus its thumbnail once the background
/// decode lands -- the Recents shape, for the same reason (the bundle's
/// `display.jpg` is a native-resolution JPEG and must not be decoded on the UI
/// thread).
struct RecordingRow {
    item: RecordingItem,
    size_bytes: Option<u64>,
    thumbnail: Option<Arc<RenderImage>>,
    thumbnail_stale: bool,
}

impl RecordingRow {
    fn pending_thumbnail(&self) -> Option<&Path> {
        self.item
            .thumbnail
            .as_deref()
            .filter(|_| self.thumbnail_stale)
    }

    fn pending_size(&self) -> Option<&Path> {
        self.size_bytes.is_none().then_some(&self.item.path)
    }
}

/// The size a refreshed row keeps: the previous measurement, unless the
/// recording changed since it was taken. A new thumbnail or thumbnail
/// version is the scan's signal that the bundle was edited, so its old size
/// no longer describes it and the row is measured again. The same goes for
/// a status, clip-count or audio-only change, and an in-progress recording
/// is still growing, so its size is never kept across a poll.
fn kept_recording_size(previous: Option<&RecordingRow>, item: &RecordingItem) -> Option<u64> {
    previous
        .filter(|row| {
            !item.status.is_in_progress()
                && row.item.status == item.status
                && row.item.clip_count == item.clip_count
                && row.item.audio_only == item.audio_only
                && row.item.thumbnail == item.thumbnail
                && row.item.thumbnail_version == item.thumbnail_version
        })
        .and_then(|row| row.size_bytes)
}

/// Everything the page owns. The Solid route keeps this in a `createQuery` plus
/// three signals; the lifetimes are the same, they just live on the window here.
struct Recordings {
    /// The scan. `None` until the first one lands -- which the page draws the
    /// same as an empty library, because `recordings.data && length > 0` is
    /// false for both and the route has no loading branch.
    items: Option<Vec<RecordingRow>>,
    tab: RecordingsTab,
    /// The filter field. `search()` is mirrored here so the filter math reads a
    /// plain `String`.
    search_input: Entity<ui::TextInputState>,
    search: String,
    /// `visibleCount`, reset to `PAGE_SIZE` by a tab or search change.
    visible_count: usize,
    /// The scan task. Dropping it cancels, so a refresh that arrives mid-scan
    /// replaces the old one rather than racing it.
    scan: Option<gpui::Task<()>>,
    sizes: Option<gpui::Task<()>>,
    /// The thumbnail decode for the rows on screen, replaced whenever more of
    /// them come into view.
    decode: Option<gpui::Task<()>>,
    /// The 2s poll, armed only while something in the list is still being
    /// written (`refetchInterval`).
    tick: Option<gpui::Task<()>>,
}

impl Recordings {
    fn new(search_input: Entity<ui::TextInputState>) -> Self {
        Self {
            items: None,
            tab: RecordingsTab::All,
            search_input,
            search: String::new(),
            visible_count: RECORDINGS_PAGE_SIZE,
            scan: None,
            sizes: None,
            decode: None,
            tick: None,
        }
    }

    /// `trimmedSearch()`.
    fn trimmed_search(&self) -> &str {
        self.search.trim()
    }

    /// `visibleRecordings()` over `filteredRecordings()`: the tab, then the
    /// case-insensitive substring.
    fn visible_rows(&self) -> VisibleRows {
        let query = self.trimmed_search().to_lowercase();
        visible_rows(
            self.items
                .iter()
                .flatten()
                .map(|row| matches_recording_filters(&row.item, self.tab, &query)),
            !query.is_empty(),
            self.visible_count,
        )
    }

    fn pending_thumbnails(&self) -> Vec<(usize, PathBuf)> {
        pending_thumbnail_decodes(
            self.items.as_deref().unwrap_or_default(),
            &self.visible_rows().indices,
            RecordingRow::pending_thumbnail,
        )
    }

    /// Visible rows with no size yet, the way `pending_thumbnails` queues
    /// only rows still missing a thumbnail: a search keystroke, tab switch
    /// or Load more must not re-walk bundles already measured.
    fn pending_sizes(&self) -> Vec<PathBuf> {
        pending_thumbnail_decodes(
            self.items.as_deref().unwrap_or_default(),
            &self.visible_rows().indices,
            RecordingRow::pending_size,
        )
        .into_iter()
        .map(|(_, path)| path)
        .collect()
    }
}

/// One row against the tab and the already-lowercased, already-trimmed query.
fn matches_recording_filters(item: &RecordingItem, tab: RecordingsTab, query: &str) -> bool {
    if let Some(mode) = tab.mode()
        && item.mode != mode
    {
        return false;
    }
    query.is_empty() || item.pretty_name.to_lowercase().contains(query)
}

struct ScreenshotRow {
    item: ScreenshotItem,
    thumbnail: Option<Arc<RenderImage>>,
}

impl ScreenshotRow {
    fn pending_thumbnail(&self) -> Option<&Path> {
        self.item
            .thumbnail
            .as_deref()
            .filter(|_| self.thumbnail.is_none())
    }
}

struct Screenshots {
    items: Option<Vec<ScreenshotRow>>,
    search_input: Entity<ui::TextInputState>,
    search: String,
    visible_count: usize,
    scan: Option<gpui::Task<()>>,
    decode: Option<gpui::Task<()>>,
}

impl Screenshots {
    fn new(search_input: Entity<ui::TextInputState>) -> Self {
        Self {
            items: None,
            search_input,
            search: String::new(),
            visible_count: RECORDINGS_PAGE_SIZE,
            scan: None,
            decode: None,
        }
    }

    fn trimmed_search(&self) -> &str {
        self.search.trim()
    }

    fn visible_rows(&self) -> VisibleRows {
        let query = self.trimmed_search().to_lowercase();
        visible_rows(
            self.items.iter().flatten().map(|row| {
                query.is_empty() || row.item.pretty_name.to_lowercase().contains(&query)
            }),
            !query.is_empty(),
            self.visible_count,
        )
    }

    fn pending_thumbnails(&self) -> Vec<(usize, PathBuf)> {
        pending_thumbnail_decodes(
            self.items.as_deref().unwrap_or_default(),
            &self.visible_rows().indices,
            ScreenshotRow::pending_thumbnail,
        )
    }
}

/// The rows a list paints, as indices into the unfiltered scan, so the list and
/// its thumbnail decode agree on what is on screen.
struct VisibleRows {
    indices: Vec<usize>,
    /// `filteredRecordings().length`, which the empty state and "Load more"
    /// read.
    matching: usize,
}

fn visible_rows(
    matches: impl IntoIterator<Item = bool>,
    has_search: bool,
    visible_count: usize,
) -> VisibleRows {
    let mut indices: Vec<usize> = matches
        .into_iter()
        .enumerate()
        .filter_map(|(index, matched)| matched.then_some(index))
        .collect();
    let matching = indices.len();
    indices.truncate(visible_recordings_len(matching, has_search, visible_count));
    VisibleRows { indices, matching }
}

/// The `(row, thumbnail)` decode jobs for the visible rows only. A library can
/// hold thousands of items while the page paints twenty; rows further down are
/// queued when "Load more", a tab, or a search brings them on screen.
fn pending_thumbnail_decodes<R>(
    rows: &[R],
    visible: &[usize],
    pending: impl Fn(&R) -> Option<&Path>,
) -> Vec<(usize, PathBuf)> {
    visible
        .iter()
        .filter_map(|&index| pending(rows.get(index)?).map(|path| (index, path.to_path_buf())))
        .collect()
}

/// `visibleRecordings()`: an active search shows every match, unpaginated.
fn visible_recordings_len(total: usize, has_search: bool, visible_count: usize) -> usize {
    if has_search {
        total
    } else {
        total.min(visible_count)
    }
}

/// `hasMoreRecordings()`.
fn has_more_recordings(total: usize, has_search: bool, visible_count: usize) -> bool {
    !has_search && total > visible_count
}

/// `setVisibleCount(count => Math.min(count + PAGE_SIZE, filtered.length))`.
fn load_more_count(visible_count: usize, total: usize) -> usize {
    (visible_count + RECORDINGS_PAGE_SIZE).min(total)
}

fn search_may_have_changed(event: &ui::TextInputEvent) -> bool {
    matches!(
        event,
        ui::TextInputEvent::Changed | ui::TextInputEvent::Cancelled
    )
}

/// `emptyMessage()`.
fn recordings_empty_message(tab: RecordingsTab, trimmed_search: &str) -> &'static str {
    match (tab, trimmed_search.is_empty()) {
        (RecordingsTab::All, true) => tr::settings::recordings::empty::all(),
        (RecordingsTab::All, false) => tr::settings::recordings::empty::all_matching(),
        (RecordingsTab::Instant, true) => tr::settings::recordings::empty::instant(),
        (RecordingsTab::Instant, false) => tr::settings::recordings::empty::instant_matching(),
        (RecordingsTab::Studio, true) => tr::settings::recordings::empty::studio(),
        (RecordingsTab::Studio, false) => tr::settings::recordings::empty::studio_matching(),
    }
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct UserProfile {
    name: Option<String>,
    email: Option<String>,
    image_url: Option<String>,
}

fn signed_in_profile_session() -> Option<(Option<String>, String, String)> {
    let token = store::auth_snapshot().token?;
    let user_id = store::store_section("auth")
        .get("user_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some((user_id, token, crate::auth::server_url()))
}

fn cached_user_profile(
    user_id: Option<&str>,
    cached: &serde_json::Map<String, Value>,
) -> Option<UserProfile> {
    let cached_user_id = match cached.get("userId")? {
        Value::Null => None,
        Value::String(value) => Some(value.as_str()),
        _ => return None,
    };
    if cached_user_id != user_id {
        return None;
    }
    serde_json::from_value(cached.get("profile")?.clone()).ok()
}

fn account_name(signed_in: bool, profile: Option<&UserProfile>) -> String {
    if !signed_in {
        return tr::settings::sidebar::click_to_sign_in().to_string();
    }
    let Some(profile) = profile else {
        return tr::settings::sidebar::signed_in().to_string();
    };
    let present = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    if let Some(name) = present(&profile.name) {
        return crate::streaming_mode::person(&name).into_owned();
    }
    if let Some(email) = present(&profile.email) {
        return crate::streaming_mode::email(&email).into_owned();
    }
    tr::settings::sidebar::signed_in().to_string()
}

async fn fetch_user_profile() -> Result<UserProfile, crate::auth::AuthApiError> {
    let response =
        crate::auth::authed_request(reqwest::Method::GET, "/api/desktop/user/profile", None)
            .await?;
    if !response.status().is_success() {
        return Err(crate::auth::AuthApiError::Other(format!(
            "Profile fetch returned {}",
            response.status()
        )));
    }
    response
        .json::<UserProfile>()
        .await
        .map_err(|error| crate::auth::AuthApiError::Other(error.to_string()))
}

async fn fetch_profile_image() -> Result<Arc<RenderImage>, crate::auth::AuthApiError> {
    let response = crate::auth::authed_request(
        reqwest::Method::GET,
        "/api/desktop/user/profile/image",
        None,
    )
    .await?;
    if !response.status().is_success() {
        return Err(crate::auth::AuthApiError::Other(format!(
            "Profile image fetch returned {}",
            response.status()
        )));
    }
    if response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .is_some_and(|value| {
            value.to_str().map_or(true, |value| {
                !value.to_ascii_lowercase().starts_with("image/")
            })
        })
    {
        return Err(crate::auth::AuthApiError::Other(
            "Invalid profile image response".to_string(),
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_PROFILE_IMAGE_BYTES as u64)
    {
        return Err(crate::auth::AuthApiError::Other(
            "Profile image is too large".to_string(),
        ));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| crate::auth::AuthApiError::Other(error.to_string()))?;
    if bytes.len() > MAX_PROFILE_IMAGE_BYTES {
        return Err(crate::auth::AuthApiError::Other(
            "Profile image is too large".to_string(),
        ));
    }
    let image = image::load_from_memory(&bytes)
        .map_err(|error| crate::auth::AuthApiError::Other(error.to_string()))?;
    Ok(library::rgba_to_render_image(image.into_rgba8()))
}

pub struct SettingsWindow {
    pub(crate) theme: Theme,
    pub(crate) page: Page,
    pub(crate) settings: GeneralSettings,
    menu: Option<OpenMenu>,
    pub(crate) page_scroll: ScrollHandle,
    instant_quality_anchor: ScrollAnchor,
    studio_quality_anchor: ScrollAnchor,
    quality_scroll_request: Option<Mode>,
    /// Shortcuts' Screenshots group, which Set up in the main window opens at.
    pub(crate) screenshot_shortcuts_anchor: ScrollAnchor,
    pub(crate) screenshot_shortcuts_scroll_request: bool,
    /// General's Recording section, which the recording settings popover's
    /// More settings opens at.
    recording_anchor: ScrollAnchor,
    recording_scroll_request: bool,
    screenshots_anchor: ScrollAnchor,
    screenshots_scroll_request: bool,
    has_cap_pro: bool,
    pub(crate) open_at_login: bool,
    pub(crate) plan_refresh_pending: bool,
    pub(crate) plan_refresh_failed: bool,
    pub(crate) tool_key_listening: Option<crate::screenshot_tools::KeySlot>,
    instant_quality_notice: Option<InstantQualityNotice>,
    studio_quality_save_failed: bool,
    studio_resolution: Option<StudioResolution>,
    #[cfg(target_os = "linux")]
    studio_resolution_task: Option<gpui::Task<()>>,
    /// Everything the pages in `settings_pages.rs` own -- their fetch state,
    /// drafts and text-input entities.
    pub(crate) pages: crate::settings_pages::PagesState,
    output: screenshot_output_page::OutputPageState,
    /// Drafts for the two text fields. Both are Save/Update-committed in the
    /// shipping page too, so the store only sees them on the button.
    project_name: String,
    server_url: String,
    /// The real fields. `ui::TextInputState` owns the caret, the selection,
    /// the clipboard and the field-scoped undo; the drafts above stay because
    /// Save/Update are the commit, not Return.
    project_name_input: Entity<ui::TextInputState>,
    server_url_input: Entity<ui::TextInputState>,
    _field_events: [gpui::Subscription; 4],
    /// The Recordings page.
    recordings: Recordings,
    screenshots: Screenshots,
    pub(crate) capture_output: crate::settings_capture_output::CaptureOutputState,
    /// `Collapsible` under the project-name input, with the content's measured
    /// height so the reveal animates a real layout property.
    placeholders: ui::CollapsibleState,
    /// Keeps the collapsible repainting while its height animates. Dropping it
    /// cancels, so a re-toggle mid-flight replaces the ticker rather than
    /// racing it -- the main window's resize rule.
    placeholders_task: Option<gpui::Task<()>>,
    warnings_reset: Option<gpui::Task<()>>,
    /// The zoom slider's track rect, captured during prepaint -- the row is
    /// inside a resizable pane, so it cannot be computed.
    slider_track: Rc<Cell<Option<Bounds<Pixels>>>>,
    slider_dragging: bool,
    bitrate_slider_track: Rc<Cell<Option<Bounds<Pixels>>>>,
    bitrate_slider_dragging: bool,
    pub(crate) screenshot_card: crate::screenshot_card::settings_ui::PageState,
    /// `commands.listCaptureWindows()`, for the excluded-windows menu.
    windows: Vec<WindowOption>,
    /// Key handling for Cmd-W lives on the root, which needs a focus handle of
    /// its own so the window has something focused when nothing else does.
    pub(crate) focus: FocusHandle,
    _sign_in_subscriptions: [gpui::Subscription; 2],
    user_profile: Option<UserProfile>,
    profile_image: Option<Arc<RenderImage>>,
    keyboard_nav: bool,
    _keyboard_nav: gpui::Subscription,
}

impl SettingsWindow {
    pub fn new(page: Page, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        let theme = Theme::for_window(window, cx, true);
        Self::new_with_theme(page, theme, window, cx)
    }

    pub(crate) fn new_with_theme(
        page: Page,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = GeneralSettings::load();
        let user_profile = signed_in_profile_session().and_then(|(user_id, _, _)| {
            cached_user_profile(user_id.as_deref(), &store::store_section("user_profile"))
        });

        // The Tauri app's close button and Cmd-W both go through the window's
        // own close, and `CapWindowId::Settings`'s `Destroyed` arm calls
        // `restore_main_and_target_select_windows`. Same here: whichever way
        // the window goes away, the main window comes back.
        window.on_window_should_close(cx, |_window, cx| {
            cx.defer(crate::app_windows::settings_closed);
            true
        });
        // Open at login can change in System Settings or Task Manager while
        // this window is open.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() && crate::login_item::supported() {
                let on = crate::login_item::enabled();
                if on != this.open_at_login {
                    this.open_at_login = on;
                    cx.notify();
                }
            }
        })
        .detach();

        // Both fields are built up front so their focus handles outlive a page
        // change, and because `TextInputState`'s blur listener needs a window.
        let project_name_input = cx.new(|cx| {
            let mut input = ui::TextInputState::single_line(window, cx);
            input.set_text(
                settings
                    .default_project_name_template
                    .clone()
                    .unwrap_or_else(|| DEFAULT_PROJECT_NAME_TEMPLATE.to_string()),
                cx,
            );
            input
        });
        let server_url_input = cx.new(|cx| {
            let mut input = ui::TextInputState::single_line(window, cx);
            input.set_text(settings.server_url.clone(), cx);
            input
        });
        let recordings_search = cx.new(|cx| ui::TextInputState::single_line(window, cx));
        let screenshots_search = cx.new(|cx| ui::TextInputState::single_line(window, cx));
        let field_events = [
            cx.subscribe(&project_name_input, |this, input, event, cx| {
                this.on_field_event(Field::ProjectName, input, event, cx)
            }),
            cx.subscribe(&server_url_input, |this, input, event, cx| {
                this.on_field_event(Field::ServerUrl, input, event, cx)
            }),
            cx.subscribe_in(
                &recordings_search,
                window,
                |this, input, event, window, cx| {
                    this.on_field_event(Field::RecordingsSearch, input.clone(), event, cx);
                    if search_may_have_changed(event) {
                        this.decode_visible_recordings(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &screenshots_search,
                window,
                |this, input, event, window, cx| {
                    this.on_field_event(Field::ScreenshotsSearch, input.clone(), event, cx);
                    if search_may_have_changed(event) {
                        this.decode_visible_screenshots(window, cx);
                    }
                },
            ),
        ];

        let sign_in = SignIn::global(cx);
        let sign_in_subscriptions = [
            cx.observe_in(&sign_in, window, |_, _, window, cx| {
                cx.notify();
                window.refresh();
            }),
            cx.subscribe_in(&sign_in, window, |this, _, event, window, cx| match event {
                SignInEvent::Finished {
                    outcome: SignInOutcome::SignedIn,
                    ..
                } => this.refresh_user_profile(window, cx),
                SignInEvent::AccountRefreshed => {
                    this.has_cap_pro = store::auth_snapshot().is_upgraded();
                    cx.notify();
                    window.refresh();
                }
                SignInEvent::Finished { .. } => {}
            }),
        ];

        let pages = crate::settings_pages::PagesState::new(window, cx);
        let output = screenshot_output_page::OutputPageState::new(window, cx);
        let page_scroll = ScrollHandle::new();
        let capture_output = crate::settings_capture_output::CaptureOutputState::load(&page_scroll);
        #[cfg(debug_assertions)]
        if let Some(y) = std::env::var("CAP_GPUI_SETTINGS_SCROLL_Y")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
        {
            schedule_settings_scroll_y(page, &page_scroll, y, window);
        }
        let keyboard_nav = ui::keyboard_nav::install(window, cx, |this: &Self, _| {
            this.menu.is_some() || this.shortcut_listening()
        });

        Self {
            theme,
            page,
            pages,
            project_name: settings
                .default_project_name_template
                .clone()
                .unwrap_or_else(|| DEFAULT_PROJECT_NAME_TEMPLATE.to_string()),
            server_url: settings.server_url.clone(),
            settings,
            menu: None,
            instant_quality_anchor: ScrollAnchor::for_handle(page_scroll.clone()),
            studio_quality_anchor: ScrollAnchor::for_handle(page_scroll.clone()),
            screenshot_shortcuts_anchor: ScrollAnchor::for_handle(page_scroll.clone()),
            screenshot_shortcuts_scroll_request: false,
            recording_anchor: ScrollAnchor::for_handle(page_scroll.clone()),
            recording_scroll_request: false,
            screenshots_anchor: ScrollAnchor::for_handle(page_scroll.clone()),
            screenshots_scroll_request: false,
            page_scroll,
            quality_scroll_request: None,
            has_cap_pro: store::auth_snapshot().is_upgraded(),
            open_at_login: crate::login_item::supported() && crate::login_item::enabled(),
            plan_refresh_pending: false,
            plan_refresh_failed: false,
            tool_key_listening: None,
            instant_quality_notice: None,
            studio_quality_save_failed: false,
            #[cfg(not(target_os = "linux"))]
            studio_resolution: read_studio_resolution(),
            #[cfg(target_os = "linux")]
            studio_resolution: None,
            #[cfg(target_os = "linux")]
            studio_resolution_task: None,
            project_name_input,
            server_url_input,
            _field_events: field_events,
            recordings: Recordings::new(recordings_search),
            screenshots: Screenshots::new(screenshots_search),
            output,
            capture_output,
            placeholders: ui::CollapsibleState::new(false),
            placeholders_task: None,
            warnings_reset: None,
            slider_track: Rc::new(Cell::new(None)),
            slider_dragging: false,
            bitrate_slider_track: Rc::new(Cell::new(None)),
            bitrate_slider_dragging: false,
            screenshot_card: Default::default(),
            windows: Vec::new(),
            focus: cx.focus_handle(),
            _sign_in_subscriptions: sign_in_subscriptions,
            user_profile,
            profile_image: None,
            keyboard_nav: false,
            _keyboard_nav: keyboard_nav,
        }
    }

    /// Enumerate capture windows for the excluded-windows menu.
    ///
    /// Same reason `MainWindow::start_enumeration` is not called from `new`:
    /// a task spawned inside `open_window`'s builder closure updates the model
    /// without ever scheduling a frame.
    pub fn start_enumeration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_user_profile(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let windows = cx
                .background_executor()
                .spawn(async { crate::devices::DeviceSnapshot::enumerate().windows })
                .await;
            this.update(cx, |this, cx| {
                this.windows = windows;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn focus_root(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// Re-target an already-open window, the way `showWindow({ Settings: {
    /// page } })` navigates a live one.
    pub fn set_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != page {
            self.page_scroll = ScrollHandle::new();
            self.instant_quality_anchor = ScrollAnchor::for_handle(self.page_scroll.clone());
            self.studio_quality_anchor = ScrollAnchor::for_handle(self.page_scroll.clone());
            self.screenshot_shortcuts_anchor = ScrollAnchor::for_handle(self.page_scroll.clone());
            self.recording_anchor = ScrollAnchor::for_handle(self.page_scroll.clone());
            self.screenshots_anchor = ScrollAnchor::for_handle(self.page_scroll.clone());
            self.capture_output.anchor_to(&self.page_scroll);
        }
        self.quality_scroll_request = None;
        self.screenshot_shortcuts_scroll_request = false;
        self.recording_scroll_request = false;
        self.screenshots_scroll_request = false;
        self.capture_output.clear_wallpaper_scroll();
        self.screenshot_card.clear_scroll_request();
        self.instant_quality_notice = None;
        self.studio_quality_save_failed = false;
        #[cfg(not(target_os = "linux"))]
        {
            self.studio_resolution = read_studio_resolution();
        }
        self.has_cap_pro = store::auth_snapshot().is_upgraded();
        self.shortcuts_cancel(cx);
        self.tool_key_listening = None;
        self.page = page;
        self.menu = None;
        // The store may have changed under us while the window was in the
        // background (the Tauri app writing, or a recording updating a
        // window position).
        self.settings = GeneralSettings::load();
        self.page_shown(window, cx);
        cx.notify();
    }

    /// General, scrolled to its Recording section.
    pub fn show_recording_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::General {
            self.set_page(Page::General, window, cx);
        }
        self.recording_scroll_request = true;
        cx.notify();
    }

    pub fn show_screenshot_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::General {
            self.set_page(Page::General, window, cx);
        }
        self.screenshots_scroll_request = true;
        cx.notify();
    }

    pub fn show_quality_settings(
        &mut self,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if mode == Mode::Screenshot {
            return;
        }
        if self.page != Page::Quality {
            self.set_page(Page::Quality, window, cx);
        }
        self.quality_scroll_request = Some(mode);
        cx.notify();
    }

    /// Whatever the newly shown page has to fetch.
    ///
    /// The Recordings page's `createQuery` runs on mount and again on every
    /// remount, which is what navigating to it is. Leaving the page drops the
    /// scan and the poll -- `@tanstack/solid-query` stops refetching for an
    /// unmounted observer, and a poll running behind a page nobody is looking
    /// at is filesystem work for nothing.
    ///
    /// Called from the window's own open path rather than from `new` for the
    /// [`Self::start_enumeration`] reason: a task spawned inside
    /// `open_window`'s builder closure updates the model without ever
    /// scheduling a frame.
    pub fn page_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pages_shown(window, cx);
        #[cfg(target_os = "linux")]
        if self.page == Page::Quality {
            self.refresh_studio_resolution(cx);
        }
        if matches!(self.page, Page::Quality | Page::License) {
            self.refresh_plan(window, cx);
        }
        if self.page == Page::Recordings {
            self.screenshots.scan = None;
            self.screenshots.decode = None;
            self.refresh_recordings(window, cx);
            return;
        }
        if self.page == Page::Screenshots {
            self.recordings.scan = None;
            self.recordings.decode = None;
            self.recordings.sizes = None;
            self.recordings.tick = None;
            self.refresh_screenshots(window, cx);
            return;
        }
        self.recordings.scan = None;
        self.recordings.decode = None;
        self.recordings.sizes = None;
        self.recordings.tick = None;
        self.screenshots.scan = None;
        self.screenshots.decode = None;
    }

    #[cfg(target_os = "linux")]
    fn refresh_studio_resolution(&mut self, cx: &mut Context<Self>) {
        self.studio_resolution_task = Some(cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async { read_studio_resolution() })
                .await;
            this.update(cx, |this, cx| {
                if apply_studio_resolution(&mut this.studio_resolution, read) {
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// The `recordings` query: scan the library on the background executor,
    /// then decode the visible rows' thumbnails there through
    /// [`library::spawn_decode_pool`].
    ///
    /// Same two-stage shape as the main window's Recents (`refresh_recents`):
    /// the list lands first so the rows can paint with their grey placeholder,
    /// and each thumbnail replaces its own row's as it arrives. A library with
    /// several hundred bundles is several hundred `read_dir` + JSON parses and
    /// as many native-resolution JPEG decodes; none of it may happen on the UI
    /// thread.
    pub fn refresh_recordings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Recordings {
            return;
        }

        self.recordings.scan = Some(cx.spawn_in(window, async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async { library::list_recordings() })
                .await;
            tracing::info!(count = items.len(), "scanned the recordings library");

            this.update_in(cx, |this, window, cx| {
                this.set_recordings(items, window, cx);
                this.measure_visible_recordings(window, cx);
                let pending = this.recordings.pending_thumbnails();
                this.decode_recording_thumbnails(pending, window, cx);
            })
            .ok();
        }));
    }

    /// After "Load more", a tab, or a search: decode whatever just came on
    /// screen. With nothing new the running batch, and the poll it arms when it
    /// finishes, are left alone.
    fn decode_visible_recordings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.measure_visible_recordings(window, cx);
        let pending = self.recordings.pending_thumbnails();
        if !pending.is_empty() {
            self.decode_recording_thumbnails(pending, window, cx);
        }
    }

    fn measure_visible_recordings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.recordings.pending_sizes();
        if paths.is_empty() {
            return;
        }
        self.recordings.sizes = Some(cx.spawn_in(window, async move |this, cx| {
            let sizes = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| {
                            let size = crate::recording_size::bytes(&path).ok();
                            (path, size)
                        })
                        .collect::<std::collections::HashMap<_, _>>()
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                for row in this.recordings.items.iter_mut().flatten() {
                    if let Some(size) = sizes.get(&row.item.path) {
                        row.size_bytes = *size;
                    }
                }
                cx.notify();
                window.refresh();
            })
            .ok();
        }));
    }

    /// Replaces the running batch rather than adding a second pool: its
    /// unfinished rows are still pending, so `pending` re-queues the ones that
    /// are still on screen.
    fn decode_recording_thumbnails(
        &mut self,
        pending: Vec<(usize, PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recordings.decode = Some(cx.spawn_in(window, async move |this, cx| {
            let (_decodes, results) =
                library::spawn_decode_pool(cx.background_executor(), pending, |(index, path)| {
                    library::decode_thumbnail(&path).map(|image| (index, path, image))
                });
            while let Ok(first) = results.recv_async().await {
                let mut batch = vec![first];
                batch.extend(results.try_iter());
                if this
                    .update_in(cx, |this, window, cx| {
                        for (index, path, image) in batch {
                            let Some(row) = this
                                .recordings
                                .items
                                .as_mut()
                                .and_then(|rows| rows.get_mut(index))
                            else {
                                continue;
                            };
                            // A refresh may have landed while this decode was in
                            // flight, and the row at this index may now be a
                            // different recording.
                            if row.item.thumbnail.as_deref() != Some(path.as_path()) {
                                continue;
                            }
                            if let Some(old) = row.thumbnail.replace(image) {
                                let _ = window.drop_image(old);
                            }
                            row.thumbnail_stale = false;
                        }
                        cx.notify();
                        // An unfocused window only repaints when asked.
                        window.refresh();
                    })
                    .is_err()
                {
                    return;
                }
            }

            this.update_in(cx, |this, window, cx| this.arm_recordings_poll(window, cx))
                .ok();
        }));
    }

    /// Install a scan result. A row whose thumbnail still has to be decoded is
    /// left `thumbnail_stale` until it is on screen.
    ///
    /// `reconcile: "path"` on the query is doing real work here: the 2s poll
    /// re-runs the whole scan, and a row that is still in the library must keep
    /// the image it already has. Without that every tick blanked all five
    /// thumbnails and re-decoded them one by one, which is visible as a flicker
    /// (found on the first fixture run). A row that has gone away releases its
    /// image from the sprite atlas, the same explicit drop `set_recents` does.
    ///
    fn set_recordings(
        &mut self,
        items: Vec<RecordingItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cached: std::collections::HashMap<_, _> = self
            .recordings
            .items
            .take()
            .into_iter()
            .flatten()
            .map(|row| (row.item.path.clone(), row))
            .collect();

        let rows: Vec<RecordingRow> = items
            .into_iter()
            .map(|item| {
                let previous = cached.remove(&item.path);
                let changed = previous.as_ref().is_none_or(|row| {
                    row.item.thumbnail != item.thumbnail
                        || row.item.thumbnail_version != item.thumbnail_version
                        || row.thumbnail_stale
                        || row.thumbnail.is_none()
                });
                let size_bytes = kept_recording_size(previous.as_ref(), &item);
                let thumbnail = previous.and_then(|row| row.thumbnail);
                RecordingRow {
                    item,
                    size_bytes,
                    thumbnail,
                    thumbnail_stale: changed,
                }
            })
            .collect();

        for (_, row) in cached {
            if let Some(image) = row.thumbnail {
                let _ = window.drop_image(image);
            }
        }

        self.recordings.items = Some(rows);
        cx.notify();
        // The settings window is not necessarily the active one while a
        // recording is being written into the library, and an inactive gpui
        // window does not repaint from a background-driven model update.
        window.refresh();
    }

    /// `refetchInterval: data.some(hasActiveRecording) ? 2000 : false` -- armed
    /// at the end of a scan, so a recording that finishes stops the poll and a
    /// recording that starts restarts it.
    fn arm_recordings_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self
            .recordings
            .items
            .iter()
            .flatten()
            .any(|row| row.item.is_active());
        if !active || self.page != Page::Recordings {
            self.recordings.tick = None;
            return;
        }
        self.recordings.tick = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(RECORDINGS_POLL).await;
            this.update_in(cx, |this, window, cx| this.refresh_recordings(window, cx))
                .ok();
        }));
    }

    /// The row's own delete: `ask(..)`, then the guarded recursive delete, then
    /// a refetch.
    ///
    /// The alert runs in a spawned task rather than in the click handler: it
    /// spins AppKit's modal run loop, which re-enters gpui's window callbacks
    /// for as long as it is up, and doing that with the App RefCell held is the
    /// `place_overlay_panel` failure. gpui's foreground executor is the main
    /// thread, which is where `NSAlert` has to run, so the task is both the
    /// right thread and the right borrow state.
    fn delete_recording(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |_, cx| {
            let confirmed = crate::platform::confirm_dialog(
                "Cap",
                tr::main::delete_recording_confirm(),
                tr::common::yes(),
                tr::common::no(),
                false,
            );
            if !confirmed {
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
            tracing::info!(path = %path.display(), "deleted a recording");

            cx.update(|_, cx| cx.defer(crate::app_windows::refresh_library_after_delete))
                .ok();
        })
        .detach();
    }

    pub fn refresh_screenshots(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::Screenshots {
            return;
        }

        self.screenshots.scan = Some(cx.spawn_in(window, async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async { library::list_screenshots() })
                .await;
            tracing::info!(count = items.len(), "scanned the screenshots library");

            this.update_in(cx, |this, window, cx| {
                this.set_screenshots(items, window, cx);
                let pending = this.screenshots.pending_thumbnails();
                this.decode_screenshot_thumbnails(pending, window, cx);
            })
            .ok();
        }));
    }

    fn decode_visible_screenshots(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self.screenshots.pending_thumbnails();
        if !pending.is_empty() {
            self.decode_screenshot_thumbnails(pending, window, cx);
        }
    }

    fn decode_screenshot_thumbnails(
        &mut self,
        pending: Vec<(usize, PathBuf)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.screenshots.decode = Some(cx.spawn_in(window, async move |this, cx| {
            let (_decodes, results) =
                library::spawn_decode_pool(cx.background_executor(), pending, |(index, path)| {
                    library::decode_thumbnail(&path).map(|image| (index, path, image))
                });
            while let Ok(first) = results.recv_async().await {
                let mut batch = vec![first];
                batch.extend(results.try_iter());
                if this
                    .update_in(cx, |this, window, cx| {
                        for (index, path, image) in batch {
                            let Some(row) = this
                                .screenshots
                                .items
                                .as_mut()
                                .and_then(|rows| rows.get_mut(index))
                            else {
                                continue;
                            };
                            if row.item.thumbnail.as_deref() != Some(path.as_path()) {
                                continue;
                            }
                            if let Some(old) = row.thumbnail.replace(image) {
                                let _ = window.drop_image(old);
                            }
                        }
                        cx.notify();
                        window.refresh();
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    fn set_screenshots(
        &mut self,
        items: Vec<ScreenshotItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self
            .screenshots
            .items
            .take()
            .into_iter()
            .flatten()
            .filter_map(|row| row.thumbnail.map(|image| (row.item, image)))
            .collect();
        let (rows, unused) = reuse_screenshot_images(previous, items);
        let rows: Vec<ScreenshotRow> = rows
            .into_iter()
            .map(|(item, thumbnail)| ScreenshotRow { item, thumbnail })
            .collect();

        for image in unused {
            let _ = window.drop_image(image);
        }

        self.screenshots.items = Some(rows);
        cx.notify();
        window.refresh();
    }

    fn delete_screenshot(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let key = crate::app_windows::screenshot_editor_key(&path);
        cx.spawn_in(window, async move |_this, cx| {
            let confirmed = crate::platform::confirm_dialog(
                "Cap",
                tr::main::delete_screenshot_confirm(),
                tr::common::yes(),
                tr::common::no(),
                false,
            );
            if !confirmed {
                return;
            }

            let deleted = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { library::delete_screenshot(&path) }
                })
                .await;
            if let Err(error) = deleted {
                tracing::error!(path = %path.display(), "deleting the screenshot failed: {error}");
                return;
            }
            crate::app_windows::finish_library_screenshot_delete(key, cx);
        })
        .detach();
    }

    fn save_screenshot(
        &mut self,
        bundle: PathBuf,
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

    /// The Edit button on a `Failed` studio recording, which asks first.
    fn open_editor_confirmed(
        &mut self,
        path: PathBuf,
        confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !confirm {
            // Deferred: opening a window paints it synchronously, which would
            // double-lease the app from inside this update.
            cx.defer(move |cx| crate::app_windows::open_editor(path, cx));
            return;
        }
        cx.spawn_in(window, async move |_this, cx| {
            let confirmed = crate::platform::confirm_dialog(
                tr::settings::recordings::corrupted_title(),
                tr::settings::recordings::corrupted_body(),
                tr::settings::prompt::ok(),
                tr::common::cancel(),
                true,
            );
            if !confirmed {
                return;
            }
            // Deferred inside the update for the same reason the direct arm
            // defers: `open_window` paints synchronously.
            cx.update(|_window, cx| cx.defer(move |cx| crate::app_windows::open_editor(path, cx)))
                .ok();
        })
        .detach();
    }

    fn sync_appearance(&mut self, window: &Window, cx: &gpui::App) {
        self.theme.refresh(window, cx, true);
    }

    // -- Writes ------------------------------------------------------------

    /// `handleChange` in general.tsx: update the in-memory copy, then the
    /// store. Written synchronously on the main thread -- the store is a few
    /// kilobytes and the write is a read-modify-write, so pushing it to the
    /// background executor would let two quick toggles interleave and lose
    /// one.
    pub(crate) fn write(&mut self, key: &'static str, value: Value, cx: &mut Context<Self>) {
        if !store::set_store_setting(GENERAL_SETTINGS, key, value) {
            // The store refused (unparseable file); reload so the UI shows
            // what is actually on disk rather than the change that did not
            // land.
            self.settings = GeneralSettings::load();
        }
        cx.notify();
    }

    pub(crate) fn write_bool(&mut self, key: &'static str, value: bool, cx: &mut Context<Self>) {
        self.write(key, Value::Bool(value), cx);
    }

    fn write_u32(&mut self, key: &'static str, value: u32, cx: &mut Context<Self>) {
        self.write(key, Value::from(value), cx);
    }

    pub(crate) fn write_enum<T: SettingsEnum>(
        &mut self,
        key: &'static str,
        value: T,
        cx: &mut Context<Self>,
    ) {
        self.write(key, Value::String(value.as_json().to_string()), cx);
    }

    fn write_excluded(&mut self, windows: Vec<WindowExclusion>, cx: &mut Context<Self>) {
        self.settings.excluded_windows = windows;
        let json = store::excluded_windows_to_json(&self.settings.excluded_windows);
        self.write("excludedWindows", json, cx);
    }

    /// The `Collapsible` under the project-name input.
    ///
    /// The height animates over the content's *measured* height, which is what
    /// Kobalte's `--kb-collapsible-content-height` is, so a ticker has to keep
    /// the window repainting for the 200ms the keyframe runs -- gpui only
    /// renders on invalidation. Assigning over the previous task drops it,
    /// cancelling a toggle still in flight.
    fn toggle_placeholders(&mut self, cx: &mut Context<Self>) {
        self.placeholders.toggle();
        self.placeholders_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let more = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.placeholders.is_animating()
                    })
                    .unwrap_or(false);
                if !more {
                    return;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(8))
                    .await;
            }
        }));
        cx.notify();
    }

    // -- Menus -------------------------------------------------------------

    pub(crate) fn open_menu(
        &mut self,
        kind: MenuKind,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The menu's arrows / Home / End / Enter / Escape are handled by the
        // root's `on_key_down`, and a focused text field would consume all of
        // them first -- its bindings sit deeper in the dispatch path. Opening
        // a menu therefore takes focus back, which is also what clicking a
        // `<button>` does to a focused `<input>` in the webview.
        let return_focus = ui::keyboard_nav::active(window, cx)
            .then(|| window.focused(cx))
            .flatten();
        let focus = self.focus.clone();
        window.focus(&focus, cx);
        let items = self.menu_items(kind);
        self.menu = Some(OpenMenu {
            kind,
            return_focus,
            state: ui::MenuState::new(origin, &items),
        });
        cx.notify();
    }

    /// Arrows / Home / End / Enter / Escape on an open menu -- the Kobalte
    /// `Select` contract. Returns whether the key was consumed.
    fn menu_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.menu.as_mut() else {
            return false;
        };
        let kind = menu.kind;
        match menu.state.on_key(key) {
            ui::MenuKey::Moved => {
                cx.notify();
                true
            }
            ui::MenuKey::Commit(index) => {
                self.choose(kind, index, window, cx);
                true
            }
            ui::MenuKey::Dismiss => {
                self.close_menu(window, cx);
                cx.notify();
                true
            }
            ui::MenuKey::Ignored => false,
        }
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take()
            && ui::keyboard_nav::active(window, cx)
            && self.focus.is_focused(window)
            && let Some(focus) = menu.return_focus
        {
            window.focus(&focus, cx);
        }
    }

    /// One row per option, check-marked when it is the value in force.
    fn menu_items(&self, kind: MenuKind) -> Vec<ui::MenuItem> {
        match kind {
            MenuKind::Countdown => {
                let current = self.settings.recording_countdown.unwrap_or(0);
                COUNTDOWN_OPTIONS
                    .iter()
                    .map(|(value, label)| ui::MenuItem::new(label(), *value == current))
                    .collect()
            }
            MenuKind::ScreenshotTimer => capture_section::timer_menu_items(),
            MenuKind::CrosshairMode => capture_section::crosshair_menu_items(),
            MenuKind::MaxFps => {
                let current =
                    shown_frame_rate(self.settings.studio_frame_rate(), frame_rate_ceiling());
                frame_rate_options(frame_rate_ceiling())
                    .map(|(rate, label)| ui::MenuItem::new(label(), *rate == current))
                    .collect()
            }
            MenuKind::Language => {
                let current = self.language_preference();
                i18n::Preference::options()
                    .map(|option| ui::MenuItem::new(language_label(option), option == current))
                    .collect()
            }
            MenuKind::MainWindowStart => {
                enum_items(self.settings.main_window_recording_start_behaviour)
            }
            MenuKind::WindowCapture => enum_items(self.settings.window_capture_style),
            MenuKind::PostDeletion => enum_items(self.settings.post_deletion_behaviour),
            MenuKind::CaptureHistoryKeep => {
                let current = crate::capture_history::keep();
                crate::capture_history::Keep::ALL
                    .iter()
                    .map(|keep| ui::MenuItem::new(keep.label(), *keep == current))
                    .collect()
            }
            MenuKind::AddWindow => self
                .available_windows()
                .into_iter()
                .map(|window| ui::MenuItem::new(window_option_label(&window), false))
                .collect(),
            MenuKind::Meetings(menu) => self.meetings_menu_items(menu),
            MenuKind::ScreenshotOutput(menu) => self.output_menu_items(menu),
            MenuKind::ScreenshotCard(menu) => self.screenshot_card_menu_items(menu),
            MenuKind::TextRecognitionLanguage => self.text_recognition_language_items(),
            MenuKind::CaptureWallpaper => self.capture_wallpaper_menu_items(),
            kind => self.pages_menu_items(kind),
        }
    }

    fn choose(
        &mut self,
        kind: MenuKind,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_menu(window, cx);
        match kind {
            MenuKind::Countdown => {
                if let Some((value, _)) = COUNTDOWN_OPTIONS.get(index) {
                    self.settings.recording_countdown = Some(*value);
                    self.write_u32("recordingCountdown", *value, cx);
                }
            }
            MenuKind::ScreenshotTimer => capture_section::choose_timer(index, cx),
            MenuKind::CrosshairMode => capture_section::choose_crosshair(index, cx),
            MenuKind::MaxFps => {
                if let Some((rate, _)) = frame_rate_options(frame_rate_ceiling()).nth(index) {
                    self.select_studio_frame_rate(*rate, cx);
                }
            }
            MenuKind::Language => {
                if let Some(option) = i18n::Preference::options().nth(index) {
                    self.settings.ui_language = Some(option.setting().to_string());
                    self.write(i18n::SETTING_KEY, Value::from(option.setting()), cx);
                    let preference = self.language_preference();
                    cx.defer(move |cx: &mut gpui::App| i18n::apply(preference, cx));
                }
            }
            MenuKind::MainWindowStart => {
                if let Some(value) = MainWindowStartBehaviour::ALL.get(index) {
                    self.settings.main_window_recording_start_behaviour = *value;
                    self.write_enum("mainWindowRecordingStartBehaviour", *value, cx);
                }
            }
            MenuKind::WindowCapture => {
                if let Some(value) = WindowCaptureStyle::ALL.get(index) {
                    self.settings.window_capture_style = *value;
                    self.write_enum("windowCaptureStyle", *value, cx);
                }
            }
            MenuKind::CaptureHistoryKeep => {
                if let Some(keep) = crate::capture_history::Keep::ALL.get(index) {
                    if !crate::capture_history::set_keep(*keep) {
                        tracing::error!("saving Keep history failed");
                    }
                    crate::tray::refresh_previous(cx);
                }
            }
            MenuKind::PostDeletion => {
                if let Some(value) = PostDeletionBehaviour::ALL.get(index) {
                    self.settings.post_deletion_behaviour = *value;
                    self.write_enum("postDeletionBehaviour", *value, cx);
                }
            }
            MenuKind::AddWindow => {
                let Some(option) = self.available_windows().get(index).cloned() else {
                    return;
                };
                // `handleAddWindow`: the title is only recorded when there is
                // no bundle id to match on.
                let mut next = self.settings.excluded_windows.clone();
                next.push(WindowExclusion {
                    bundle_identifier: None,
                    owner_name: Some(option.app.clone()),
                    window_title: Some(option.label.clone()),
                });
                self.write_excluded(next, cx);
            }
            MenuKind::Meetings(menu) => self.meetings_choose(menu, index, window, cx),
            MenuKind::ScreenshotOutput(menu) => self.output_choose(menu, index, cx),
            MenuKind::ScreenshotCard(menu) => self.screenshot_card_choose(menu, index, window, cx),
            MenuKind::TextRecognitionLanguage => self.choose_text_recognition_language(index),
            MenuKind::CaptureWallpaper => self.choose_capture_wallpaper(index, cx),
            kind => self.pages_choose(kind, index, window, cx),
        }
        cx.notify();
    }

    /// `availableWindows`: everything not already covered by an exclusion.
    /// The `ostype === "windows"` narrowing is not reproduced -- this app is
    /// macOS-only so far.
    fn available_windows(&self) -> Vec<WindowOption> {
        self.windows
            .iter()
            .filter(|window| {
                !self
                    .settings
                    .excluded_windows
                    .iter()
                    .any(|exclusion| matches_exclusion(exclusion, window))
            })
            .cloned()
            .collect()
    }

    /// `missingDefaultExclusions`, which drives the amber warning.
    fn missing_default_exclusions(&self) -> Vec<WindowExclusion> {
        store::default_excluded_windows()
            .into_iter()
            .filter(|default| {
                !self
                    .settings
                    .excluded_windows
                    .iter()
                    .any(|entry| covers_default_exclusion(entry, default))
            })
            .collect()
    }
}

/// Each catalog under its own name; System default names the language it
/// resolves to, in that language.
fn language_label(option: i18n::Preference) -> SharedString {
    match option {
        i18n::Preference::System => {
            tr::settings::general::language::system_default(i18n::system().endonym()).into()
        }
        i18n::Preference::Fixed(locale) => SharedString::new_static(locale.endonym()),
    }
}

fn enum_items<T: SettingsEnum>(current: T) -> Vec<ui::MenuItem> {
    T::ALL
        .iter()
        .map(|value| ui::MenuItem::new(value.label(), *value == current))
        .collect()
}

/// `getWindowOptionLabel`: `owner • title`, title dropped when it repeats the
/// owner.
fn window_option_label(window: &WindowOption) -> String {
    if window.label.is_empty() || window.label == window.app {
        window.app.clone()
    } else {
        format!("{} • {}", window.app, window.label)
    }
}

/// `matchesExclusion` in general.tsx.
fn matches_exclusion(exclusion: &WindowExclusion, window: &WindowOption) -> bool {
    // Nothing here carries a bundle identifier yet (`scap-targets` reports the
    // owning app's name), so the bundle branch can only ever miss.
    let owner_match = exclusion
        .owner_name
        .as_ref()
        .is_some_and(|owner| *owner == window.app);

    if let (Some(_), Some(title)) = (&exclusion.owner_name, &exclusion.window_title) {
        return owner_match && *title == window.label;
    }
    if owner_match {
        return true;
    }
    exclusion
        .window_title
        .as_ref()
        .is_some_and(|title| *title == window.label)
}

/// `coversDefaultExclusion`.
fn covers_default_exclusion(entry: &WindowExclusion, default: &WindowExclusion) -> bool {
    if entry == default {
        return true;
    }
    if default.window_title.is_some() && entry.window_title == default.window_title {
        return true;
    }
    if default.bundle_identifier.is_some() && entry.bundle_identifier == default.bundle_identifier {
        return true;
    }
    if default.owner_name.is_some() && entry.owner_name == default.owner_name {
        return entry.window_title.is_none() || entry.window_title == default.window_title;
    }
    false
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_appearance(window, cx);
        self.keyboard_nav = ui::keyboard_nav::active(window, cx);
        let theme = self.theme;
        if self.page == Page::Quality
            && let Some(mode) = self.quality_scroll_request.take()
        {
            match mode {
                Mode::Instant => self.instant_quality_anchor.scroll_to(window, cx),
                Mode::Studio => self.studio_quality_anchor.scroll_to(window, cx),
                Mode::Screenshot => {}
            }
            window.request_animation_frame();
        }
        if self.page == Page::Shortcuts
            && std::mem::take(&mut self.screenshot_shortcuts_scroll_request)
        {
            self.screenshot_shortcuts_anchor.scroll_to(window, cx);
            window.request_animation_frame();
        }
        if self.page == Page::General && std::mem::take(&mut self.recording_scroll_request) {
            self.recording_anchor.scroll_to(window, cx);
            window.request_animation_frame();
        }
        if self.page == Page::General && std::mem::take(&mut self.screenshots_scroll_request) {
            self.screenshots_anchor.scroll_to(window, cx);
            window.request_animation_frame();
        }
        if self.page == Page::General
            && let Some(anchor) = self.capture_output.take_wallpaper_scroll()
        {
            anchor.scroll_to(window, cx);
            window.request_animation_frame();
        }

        self.scroll_to_after_capture(window, cx);

        let shell = div()
            .track_focus(&self.focus)
            .child(ui::keyboard_nav::pointer_watcher())
            // `(window-chrome).tsx` binds Cmd-W to `getCurrentWindow().close()`
            // for every chrome window. Escape is not bound there and is not
            // bound here.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let keystroke = &event.keystroke;
                // An open menu takes arrows, Home/End, Enter and Escape first
                // -- the Kobalte `Select` contract. Everything else, and every
                // key at all when no menu is open, falls through.
                if this.menu_key(&keystroke.key, window, cx) {
                    return;
                }
                // The Shortcuts page's listen mode eats every key while it
                // is armed (hotkeys.tsx's window keydown listener).
                if this.shortcuts_capture_key(keystroke, cx) {
                    return;
                }
                if this.tool_key_capture(keystroke, cx) {
                    return;
                }
                // Ctrl+W on Linux, where the platform modifier is Super.
                let close = if cfg!(target_os = "linux") {
                    keystroke.modifiers.control
                } else {
                    keystroke.modifiers.platform
                };
                if close && keystroke.key == "w" {
                    cx.defer(crate::app_windows::close_settings);
                }
            }))
            .on_modifiers_changed(cx.listener(
                |this, event: &gpui::ModifiersChangedEvent, _window, cx| {
                    this.shortcuts_modifiers_changed(event.modifiers, cx);
                },
            ))
            .size_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .rounded(px(theme
                .settings_window_radius()
                .min(SETTINGS_MATERIAL_RADIUS as f32)))
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .font_weight(FontWeight::NORMAL)
            .text_color(theme.settings_text());

        #[cfg(target_os = "windows")]
        let shell = shell
            .flex_col()
            .child(
                div()
                    .h(px(36.))
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .bg(theme.header_bg())
                    .border_b_1()
                    .border_color(theme.header_border())
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .child(ui::windows_caption_controls(
                        theme,
                        window.is_window_active(),
                        window.is_maximized(),
                        true,
                        true,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_sidebar(cx))
                    .child(self.render_content(window, cx)),
            );

        #[cfg(not(target_os = "windows"))]
        let shell = shell
            .child(self.render_sidebar(cx))
            .child(self.render_content(window, cx));

        // GNOME and other compositors without server-side decorations leave
        // the frame to the app; without this the window had no way to close.
        #[cfg(target_os = "linux")]
        let shell = shell.when(
            matches!(
                window.window_decorations(),
                gpui::Decorations::Client { .. }
            ),
            |shell| shell.child(linux_close_button(theme)),
        );

        shell
            // Painted last so it lands over the page: the select menus, and
            // the drag layer the zoom slider needs while the button is held.
            .children(self.render_menu(cx))
            .children(self.render_slider_drag_layer(cx))
            .children(self.render_bitrate_drag_layer(cx))
            .children(self.render_output_overlays(cx))
            .children(self.render_card_size_drag_layer(cx))
            .children(self.render_capture_output_drag_layer(cx))
            .children(crate::keylat::probe())
    }
}

#[cfg(target_os = "linux")]
fn linux_close_button(theme: Theme) -> impl IntoElement {
    div()
        .id("settings-close")
        .absolute()
        .top(px(10.))
        .right(px(10.))
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .occlude()
        .hover(move |style| style.bg(theme.settings_sidebar_bg()))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.defer(crate::app_windows::close_settings))
        .child(
            svg()
                .path("icons/x.svg")
                .size(px(14.))
                .text_color(theme.settings_text()),
        )
}

impl SettingsWindow {
    // -- Sidebar -----------------------------------------------------------

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;

        div()
            .flex()
            .flex_col()
            .h_full()
            // `width/min-width/max-width: var(--macos-settings-sidebar-width)`.
            .w(px(SIDEBAR_WIDTH))
            .flex_shrink_0()
            .bg(theme.settings_sidebar_bg())
            .child(
                // `.cap-settings-window-spacer`, the strip the traffic lights
                // sit in. `data-tauri-drag-region` on the sidebar makes it a
                // drag handle; AppKit already drags the top ~28pt of a
                // transparent titlebar, this covers the rest of the strip.
                div()
                    .id("settings-drag")
                    .h(px(SIDEBAR_SPACER))
                    .flex_shrink_0()
                    .w_full()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.start_window_move();
                    }),
            )
            .child(self.render_profile(cx))
            .child(self.render_nav(cx))
            .child(self.render_account(cx))
    }

    fn render_profile(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let signed_in = store::auth_snapshot().signed_in();
        let avatar = match self.profile_image.clone() {
            Some(image) if signed_in => {
                use gpui::StyledImage as _;
                crate::streaming_mode::veiled(
                    img(image)
                        .size(px(32.))
                        .flex_shrink_0()
                        .object_fit(gpui::ObjectFit::Cover)
                        .rounded_full(),
                    gpui::size(px(32.), px(32.)),
                    16.,
                    theme.gray_2.into(),
                )
            }
            _ => div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(32.))
                .flex_shrink_0()
                .rounded_full()
                .bg(theme.settings_fill())
                .child(
                    svg()
                        .path("icons/user-round.svg")
                        .size(px(16.))
                        .text_color(theme.settings_muted()),
                )
                .into_any_element(),
        };

        div()
            .id("settings-profile")
            .flex()
            .flex_row()
            .items_center()
            // `.cap-settings-profile { gap: 8px; min-height: 44px; margin: 0
            //  var(--macos-settings-sidebar-padding-x) 16px; padding: 6px 4px;
            //  border-radius: 8px }`
            .gap(px(8.))
            .min_h(px(44.))
            .mx(px(SIDEBAR_PADDING_X))
            .mb(px(16.))
            .px(px(4.))
            .py(px(6.))
            .rounded(px(8.))
            .role(gpui::Role::Button)
            .aria_label(account_name(signed_in, self.user_profile.as_ref()))
            .cursor_pointer()
            .hover(move |style| style.bg(theme.settings_hover()))
            .active(move |style| style.bg(theme.settings_selection()))
            .child(avatar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    // `.cap-settings-profile-copy { gap: 2px }`
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .line_height(px(15.))
                            .child(account_name(signed_in, self.user_profile.as_ref())),
                    )
                    .child(
                        // `text-[11px] leading-[13px] text-gray-10`
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .line_height(px(13.))
                            .text_color(theme.settings_muted())
                            .child(tr::settings::sidebar::account()),
                    ),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                if store::auth_snapshot().signed_in() {
                    cx.open_url(&format!("{}/dashboard", crate::auth::server_url()));
                } else {
                    this.toggle_sign_in(window, cx);
                }
            }))
    }

    fn render_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;

        div()
            .id("settings-nav")
            .role(gpui::Role::TabList)
            .flex()
            .flex_col()
            // `.cap-settings-nav { padding: 0 var(--sidebar-padding-x)
            //  var(--sidebar-padding-x); overflow-y: auto }`, `space-y-1`.
            .px(px(SIDEBAR_PADDING_X))
            .pb(px(SIDEBAR_PADDING_X))
            .gap(px(2.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(Page::ALL.iter().copied().map(|page| {
                let selected = page == self.page;
                div()
                    .id(SharedString::from(page.slug()))
                    .when(self.keyboard_nav, ui::keyboard_nav::stop)
                    .role(gpui::Role::Tab)
                    .aria_label(page.label())
                    .aria_selected(selected)
                    .flex()
                    .flex_row()
                    .items_center()
                    // `.cap-settings-nav-item { height: 32px; padding: 6px;
                    //  border-radius: 8px }`, `gap-1.5 text-[13px]`.
                    .h(px(30.))
                    .px(px(6.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .text_size(px(13.))
                    .when(selected, |this| {
                        this.bg(Theme::with_alpha(
                            rgb(Theme::SETTINGS_ACCENT),
                            if theme.is_dark() { 0.22 } else { 0.12 },
                        ))
                        .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!selected, |this| {
                        this.hover(|style| style.bg(theme.settings_hover()))
                    })
                    .child(
                        svg()
                            .path(page.icon())
                            .size(px(16.))
                            .flex_shrink_0()
                            .text_color(if selected {
                                rgb(Theme::SETTINGS_ACCENT).into()
                            } else {
                                theme.settings_muted()
                            }),
                    )
                    .child(page.label())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Navigating *is* a remount in the Solid router, so the
                        // new page's query runs -- `set_page` carries that.
                        this.set_page(page, window, cx);
                    }))
            }))
    }

    fn render_account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let (update_label, update_ready) = match crate::updates::status(cx) {
            crate::updates::UpdateStatus::Idle | crate::updates::UpdateStatus::Available { .. } => {
                (
                    tr::settings::sidebar::check_for_updates().to_string(),
                    false,
                )
            }
            crate::updates::UpdateStatus::Checking => (
                tr::settings::sidebar::checking_for_updates().to_string(),
                false,
            ),
            crate::updates::UpdateStatus::Downloading {
                version,
                fraction: Some(fraction),
            } => (
                tr::settings::sidebar::downloading_progress(
                    version,
                    (fraction * 100.).round() as u32,
                ),
                false,
            ),
            crate::updates::UpdateStatus::Downloading { version, .. } => {
                (tr::settings::sidebar::downloading(version), false)
            }
            crate::updates::UpdateStatus::Ready { version }
            | crate::updates::UpdateStatus::Installed { version, .. } => {
                (tr::settings::sidebar::restart_to_update(version), true)
            }
            crate::updates::UpdateStatus::Installing { version } => {
                (tr::settings::sidebar::installing(version), false)
            }
        };

        let update_links = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(6.))
            .mb(px(8.))
            .text_size(px(12.))
            .text_color(theme.settings_muted())
            .child(
                div()
                    .id("settings-version")
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
            )
            .child(
                div()
                    .id("settings-previous-versions")
                    .role(gpui::Role::Link)
                    .aria_label(tr::settings::sidebar::previous_versions())
                    .child(tr::settings::sidebar::previous_versions())
                    .hover(|style| style.text_color(theme.settings_text()))
                    .on_click(|_, _, cx| cx.open_url("https://cap.so/download/versions")),
            )
            .child(
                div()
                    .id("settings-check-updates")
                    .role(gpui::Role::Button)
                    .aria_label(update_label.clone())
                    .max_w_full()
                    .truncate()
                    .cursor_pointer()
                    .when(update_ready, |link| {
                        link.text_color(theme.editor.accent_ink)
                    })
                    .hover(|style| style.text_color(theme.settings_text()))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if update_ready {
                            crate::updates::install_and_relaunch(cx);
                        } else {
                            crate::updates::check_manually(cx);
                        }
                    }))
                    .child(update_label),
            );

        div()
            .flex()
            .flex_col()
            // `.cap-settings-account { padding: 8px var(--sidebar-padding-x)
            //  var(--sidebar-padding-x); border-top: 1px solid
            //  var(--macos-settings-border) }`
            .pt(px(8.))
            .px(px(SIDEBAR_PADDING_X))
            .pb(px(SIDEBAR_PADDING_X))
            .border_t_1()
            .border_color(theme.settings_border())
            .child(update_links)
            .child({
                let signed_in = store::auth_snapshot().signed_in();
                let (variant, label) = if SignIn::global(cx).read(cx).is_pending() {
                    (
                        ui::ButtonVariant::Gray,
                        tr::settings::sidebar::cancel_sign_in(),
                    )
                } else if signed_in {
                    (ui::ButtonVariant::Gray, tr::settings::sidebar::sign_out())
                } else {
                    (ui::ButtonVariant::Primary, tr::settings::sidebar::sign_in())
                };
                self.button(
                    "settings-sign-in",
                    (variant, None),
                    label,
                    false,
                    cx,
                    |this, window, cx| this.toggle_sign_in(window, cx),
                )
                .full_width()
                .height(px(34.))
                .exposed()
            })
    }

    fn toggle_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sign_in = SignIn::global(cx);
        if sign_in.read(cx).is_pending() {
            sign_in.update(cx, |sign_in, cx| sign_in.cancel(cx));
            return;
        }
        if store::auth_snapshot().signed_in() {
            self.clear_local_auth(window, cx);
            return;
        }
        sign_in.update(cx, |sign_in, cx| sign_in.start(SignInOrigin::Settings, cx));
    }

    pub(crate) fn refresh_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.plan_refresh_pending || !store::auth_snapshot().signed_in() {
            return;
        }
        self.plan_refresh_pending = true;
        self.plan_refresh_failed = false;
        cx.spawn_in(window, async move |this, cx| {
            let result = gpui_tokio::Tokio::spawn(cx, crate::auth::update_auth_plan()).await;
            this.update_in(cx, |this, window, cx| {
                this.plan_refresh_pending = false;
                this.plan_refresh_failed = !matches!(result, Ok(Ok(())));
                this.has_cap_pro = store::auth_snapshot().is_upgraded();
                crate::meetings_ui::cap_ai::account_changed(cx);
                cx.notify();
                window.refresh();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn clear_local_auth(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !crate::auth::sign_out() {
            tracing::error!("failed to clear the auth session");
            return false;
        }
        self.reset_feedback_session(window, cx);
        crate::meetings_ui::cap_ai::account_changed(cx);
        self.has_cap_pro = store::auth_snapshot().is_upgraded();
        self.instant_quality_notice = None;
        if !store::set_store_value("user_profile", Value::Null) {
            tracing::error!("failed to clear the cached user profile");
        }
        self.user_profile = None;
        if let Some(image) = self.profile_image.take() {
            let _ = window.drop_image(image);
        }
        cx.notify();
        window.refresh();
        true
    }

    fn refresh_user_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.has_cap_pro = store::auth_snapshot().is_upgraded();
        self.instant_quality_notice = None;
        let Some(profile_session) = signed_in_profile_session() else {
            return;
        };
        let user_id = profile_session.0.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(task) = cx.update(|_, cx| gpui_tokio::Tokio::spawn(cx, fetch_user_profile()))
            else {
                return;
            };
            let Ok(result) = task.await else {
                return;
            };
            let profile = match result {
                Ok(profile) => profile,
                Err(crate::auth::AuthApiError::InvalidAuthentication) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if signed_in_profile_session().as_ref() == Some(&profile_session) {
                            this.clear_local_auth(window, cx);
                        }
                    });
                    return;
                }
                Err(error) => {
                    tracing::warn!("loading account profile: {error}");
                    return;
                }
            };
            let image_url = profile
                .image_url
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            let Ok(true) = this.update_in(cx, |this, window, cx| {
                if signed_in_profile_session().as_ref() != Some(&profile_session) {
                    return false;
                }
                if !store::set_store_value(
                    "user_profile",
                    serde_json::json!({
                        "userId": &user_id,
                        "profile": &profile,
                        "updatedAt": chrono::Utc::now().timestamp_millis(),
                    }),
                ) {
                    tracing::warn!("failed to cache the user profile");
                }
                this.user_profile = Some(profile);
                if let Some(image) = this.profile_image.take() {
                    let _ = window.drop_image(image);
                }
                cx.notify();
                window.refresh();
                true
            }) else {
                return;
            };
            let Some(image_url) = image_url else {
                return;
            };
            let Ok(task) = cx.update(|_, cx| gpui_tokio::Tokio::spawn(cx, fetch_profile_image()))
            else {
                return;
            };
            let Ok(result) = task.await else {
                return;
            };
            match result {
                Ok(image) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if signed_in_profile_session().as_ref() != Some(&profile_session)
                            || this
                                .user_profile
                                .as_ref()
                                .and_then(|profile| profile.image_url.as_deref())
                                .map(str::trim)
                                != Some(image_url.as_str())
                        {
                            return;
                        }
                        if let Some(old) = this.profile_image.replace(image) {
                            let _ = window.drop_image(old);
                        }
                        cx.notify();
                        window.refresh();
                    });
                }
                Err(crate::auth::AuthApiError::InvalidAuthentication) => {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if signed_in_profile_session().as_ref() == Some(&profile_session) {
                            this.clear_local_auth(window, cx);
                        }
                    });
                }
                Err(error) => tracing::warn!("loading account profile image: {error}"),
            }
        })
        .detach();
    }

    // -- Content pane ------------------------------------------------------

    fn render_content(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(theme.settings_content_bg())
            // `divide-x divide-gray-3` on the shell, remapped to
            // `var(--macos-settings-border)` under Liquid Glass.
            .border_l_1()
            .border_color(theme.settings_divider())
            .child(
                div()
                    .id("settings-page")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.page_scroll)
                    // `.cap-settings-page > .px-6 { max-width: none; padding:
                    //  18px var(--macos-settings-content-padding-x) 28px }`,
                    //  and `space-y-7` between sections.
                    .pt(px(18.))
                    .px(px(CONTENT_PADDING_X))
                    .pb(px(28.))
                    .gap(px(28.))
                    .children(match self.page {
                        Page::General => self.render_general(window, cx),
                        Page::Quality => self.render_recording_quality(cx),
                        Page::Recordings => self.render_recordings(cx),
                        Page::Screenshots => self.render_screenshots(cx),
                        Page::Annotate => self.render_annotate_page(cx),
                        Page::Meetings => self.render_meetings(window, cx),
                        Page::Shortcuts => self.render_shortcuts(cx),
                        Page::Cli => self.render_cli(cx),
                        Page::Automations => self.render_automations(cx),
                        Page::Transcription => self.render_transcription(cx),
                        Page::Integrations => self.render_integrations(cx),
                        Page::License => self.render_license(cx),
                        Page::Experimental => self.render_experimental(cx),
                        Page::Feedback => self.render_feedback(cx),
                        Page::Changelog => self.render_changelog(cx),
                    }),
            )
    }

    // -- The Recordings page -----------------------------------------------

    /// `settings/recordings.tsx`.
    ///
    /// The header is a `<Section>` with an Import button; below it a filter bar
    /// (three tab pills and the search field) and the bordered list, which is
    /// replaced wholesale by "No recordings found" when the library is empty.
    fn render_recordings(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        // `variant="gray" size="sm" class="h-[36px] px-3 gap-1.5"` --
        // `importVideoFromPicker` (`recordings.tsx:192-215`), through this
        // build's own remux pipeline.
        let settings = self
            .button(
                "recordings-settings",
                (ui::ButtonVariant::Gray, Some("icons/settings.svg")),
                tr::recording_options::settings(),
                false,
                cx,
                |this, window, cx| this.show_recording_settings(window, cx),
            )
            .height(px(36.))
            .into_any_element();
        let import = self
            .button(
                "recordings-import",
                (ui::ButtonVariant::Gray, Some("icons/import.svg")),
                tr::settings::recordings::import(),
                false,
                cx,
                |_, _, cx| crate::import::pick_and_import_video(cx),
            )
            .height(px(36.))
            .into_any_element();
        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(settings)
            .child(import)
            .into_any_element();

        // `when={recordings.data && recordings.data.length > 0}`: an empty
        // library and a scan still in flight take the same branch, because the
        // route has no loading state of its own.
        let empty_library = self
            .recordings
            .items
            .as_ref()
            .is_none_or(|items| items.is_empty());

        let children = if empty_library {
            vec![
                self.empty_library_message(Page::Recordings.icon(), tr::settings::recordings::empty_library())
                    .into_any_element(),
            ]
        } else {
            vec![
                self.render_recordings_filters(cx).into_any_element(),
                self.render_recordings_list(cx).into_any_element(),
            ]
        };

        vec![
            self.section(
                tr::settings::recordings::title(),
                Some(tr::settings::recordings::description()),
                Some(actions),
                children,
            )
            .into_any_element(),
        ]
    }

    fn render_screenshots(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let settings = div()
            .debug_selector(|| "screenshots-settings".into())
            .child(self.button(
                "screenshots-settings",
                (ui::ButtonVariant::Gray, Some("icons/settings.svg")),
                tr::settings::screenshots::screenshot_settings(),
                false,
                cx,
                |this, window, cx| this.show_screenshot_settings(window, cx),
            ))
            .into_any_element();

        let empty_library = self
            .screenshots
            .items
            .as_ref()
            .is_none_or(|items| items.is_empty());

        let mut children = if empty_library {
            vec![
                self.empty_library_message(
                    Page::Screenshots.icon(),
                    tr::settings::screenshots::empty_library(),
                )
                .child(self.screenshots_import_button(cx))
                .into_any_element(),
            ]
        } else {
            vec![
                self.render_screenshots_toolbar(cx).into_any_element(),
                self.render_screenshots_list(cx).into_any_element(),
            ]
        };

        if crate::screenshot::hdr_capture_supported() {
            let label = tr::settings::screenshots::hdr::label();
            let row = self.setting_row(
                label,
                Some(tr::settings::screenshots::hdr::description()),
                self.toggle(
                    "capture-hdr-screenshots",
                    label,
                    self.settings.capture_hdr_screenshots,
                    cx,
                    |this, cx| {
                        let enabled = !this.settings.capture_hdr_screenshots;
                        this.settings.capture_hdr_screenshots = enabled;
                        this.write_bool(store::CAPTURE_HDR_SCREENSHOTS_KEY, enabled, cx);
                    },
                )
                .into_any_element(),
            );
            children.insert(0, self.rows(vec![row]).into_any_element());
        }

        vec![
            self.section(
                tr::settings::screenshots::title(),
                Some(tr::settings::screenshots::description()),
                Some(settings),
                children,
            )
            .into_any_element(),
        ]
    }

    fn screenshots_import_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let button = self
            .button(
                "screenshots-import",
                (ui::ButtonVariant::Gray, Some("icons/import.svg")),
                tr::settings::screenshots::import(),
                false,
                cx,
                |_, _, cx| crate::import::pick_and_import_image(cx),
            )
            .height(px(32.));
        div()
            .debug_selector(|| "screenshots-import".into())
            .child(button)
    }

    fn render_screenshots_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        self.screenshots
            .search_input
            .update(cx, |input, _| input.set_placeholder(tr::common::search()));
        let search = div()
            .debug_selector(|| "screenshots-search".into())
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .child(
                ui::TextInput::search(&theme, "screenshots-search", &self.screenshots.search_input)
                    .height(px(32.))
                    .radius(px(8.))
                    .bg(theme.settings_card_bg())
                    .border(theme.settings_border())
                    .text_color(theme.settings_text())
                    .placeholder_color(theme.settings_muted()),
            );

        div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .gap(px(8.))
            .child(search)
            .child(self.screenshots_import_button(cx))
    }

    fn render_screenshots_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let rows = self.screenshots.items.as_deref().unwrap_or_default();
        let VisibleRows {
            indices,
            matching: total,
        } = self.screenshots.visible_rows();
        let has_search = !self.screenshots.trimmed_search().is_empty();
        let visible = indices.len();
        let more = has_more_recordings(total, has_search, self.screenshots.visible_count);

        let mut items = Vec::with_capacity(visible);
        for (index, row) in indices.into_iter().map(|row| &rows[row]).enumerate() {
            items.push(
                self.render_screenshot_row(row, index + 1 == visible, cx)
                    .into_any_element(),
            );
        }

        div()
            .flex()
            .flex_col()
            .relative()
            .rounded(px(10.))
            .border_1()
            .border_color(theme.settings_border())
            .bg(theme.settings_card_bg())
            .overflow_hidden()
            .when(total == 0, |this| {
                this.child(self.recordings_message(if has_search {
                    tr::settings::screenshots::empty_matching()
                } else {
                    tr::settings::screenshots::empty()
                }))
            })
            .child(div().flex().flex_col().w_full().children(items))
            .when(more, |this| {
                this.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_center()
                        .p(px(12.))
                        .border_t_1()
                        .border_color(theme.settings_border())
                        .child(self.button(
                            "screenshots-load-more",
                            (ui::ButtonVariant::Gray, None),
                            tr::settings::screenshots::load_more(),
                            false,
                            cx,
                            |this, window, cx| {
                                let total = this.screenshots.visible_rows().matching;
                                this.screenshots.visible_count =
                                    load_more_count(this.screenshots.visible_count, total);
                                this.decode_visible_screenshots(window, cx);
                                cx.notify();
                            },
                        )),
                )
            })
    }

    fn render_screenshot_row(
        &self,
        row: &ScreenshotRow,
        last: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let item = &row.item;
        let name = item.pretty_name.clone();
        let bundle = item.bundle.clone();

        let thumbnail = match row.thumbnail.clone() {
            Some(image) => {
                use gpui::StyledImage as _;
                crate::streaming_mode::veiled(
                    img(image)
                        .size(px(48.))
                        .flex_shrink_0()
                        .object_fit(gpui::ObjectFit::Cover)
                        .rounded(px(4.)),
                    gpui::size(px(48.), px(48.)),
                    4.,
                    theme.gray_2.into(),
                )
            }
            None => div()
                .size(px(44.))
                .mr(px(16.))
                .flex_shrink_0()
                .rounded(px(4.))
                .bg(theme.gray_10)
                .into_any_element(),
        };

        let left = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(20.))
            .flex_1()
            .min_w_0()
            .child(thumbnail)
            .child(
                div().w_full().truncate().text_size(px(14.)).child(
                    crate::streaming_mode::title(
                        crate::streaming_mode::TitleKind::Screenshot,
                        &item.pretty_name,
                    )
                    .into_owned(),
                ),
            );

        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(self.row_button(
                "screenshot-copy",
                "icons/copy.svg",
                tr::settings::screenshots::copy(),
                false,
                cx,
                {
                    let bundle = bundle.clone();
                    move |_this, _window, cx| {
                        let copied = crate::screenshot_output::copy_bundle(bundle.clone(), cx);
                        cx.spawn(async move |_, _| {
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
            .child(self.row_button(
                "screenshot-save",
                "icons/download.svg",
                tr::settings::screenshots::save_as(),
                false,
                cx,
                {
                    let bundle = bundle.clone();
                    move |this, window, cx| {
                        this.save_screenshot(bundle.clone(), name.clone(), window, cx);
                    }
                },
            ))
            .when_some(item.hdr_original.clone(), |actions, hdr| {
                let name = item.pretty_name.clone();
                actions.child(self.row_button(
                    "screenshot-save-hdr",
                    "icons/hdr.svg",
                    tr::settings::screenshots::save_hdr_original(),
                    false,
                    cx,
                    move |_, window, cx| {
                        crate::screenshot::save_original(hdr.clone(), name.clone(), window, cx);
                    },
                ))
            })
            .child(self.row_button(
                "screenshot-folder",
                "icons/folder.svg",
                tr::settings::screenshots::open_folder(),
                false,
                cx,
                move |_this, _window, cx| library::reveal_path(&bundle, cx),
            ))
            .child(self.row_button(
                "screenshot-delete",
                "icons/trash.svg",
                tr::settings::screenshots::delete(),
                false,
                cx,
                {
                    let path = item.path.clone();
                    move |this, window, cx| this.delete_screenshot(path.clone(), window, cx)
                },
            ));

        div()
            .id(gpui::ElementId::Path(item.path.as_path().into()))
            .flex()
            .flex_row()
            .justify_between()
            .items_center()
            .w_full()
            .p(px(12.))
            .when(!last, |this| {
                this.border_b_1().border_color(theme.settings_border())
            })
            .child(left)
            .child(actions)
            .on_click({
                let png = item.path.clone();
                move |_, _, cx| {
                    let png = png.clone();
                    cx.defer(move |cx| crate::app_windows::open_screenshot_editor(png, cx));
                }
            })
    }

    fn empty_library_message(
        &self,
        icon: &'static str,
        message: impl Into<SharedString>,
    ) -> gpui::Div {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(220.))
            .w_full()
            .gap(px(12.))
            .items_center()
            .justify_center()
            .rounded(px(12.))
            .bg(theme.settings_card_bg())
            .child(
                div()
                    .size(px(40.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.settings_fill())
                    .child(
                        svg()
                            .path(icon)
                            .size(px(18.))
                            .text_color(theme.settings_muted()),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme.settings_muted())
                    .child(message.into()),
            )
    }

    /// Both empty states: `text-center text-(--text-tertiary) absolute flex
    /// items-center justify-center w-full h-full`. Absolute over the page in
    /// the TSX; here it is a flow child that fills the space the list would
    /// have taken, which is what that absolute box resolves to.
    fn recordings_message(&self, message: impl Into<SharedString>) -> gpui::Div {
        div()
            .flex()
            .flex_1()
            .min_h(px(200.))
            .w_full()
            .items_center()
            .justify_center()
            .text_color(self.theme.settings_muted())
            .child(message.into())
    }

    /// The filter bar: `flex flex-col gap-3 pb-4 w-full border-b border-gray-2`.
    fn render_recordings_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        self.recordings
            .search_input
            .update(cx, |input, _| input.set_placeholder(tr::common::search()));
        let active = self.recordings.tab;

        let tabs = div()
            // `flex flex-wrap gap-3 items-center`
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .children(RecordingsTab::ALL.iter().copied().map(|tab| {
                let selected = tab == active;
                div()
                    .id(SharedString::from(tab.id()))
                    // `flex gap-1.5 items-center p-2 px-3 border rounded-full`
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .py(px(8.))
                    .px(px(12.))
                    .rounded_full()
                    .border_1()
                    // `border-gray-5` on both states, remapped to the settings
                    // border by the material.
                    .border_color(theme.settings_border())
                    .map(|this| {
                        if selected {
                            // `bg-gray-5 cursor-default`
                            this.bg(theme.settings_fill()).cursor_default()
                        } else {
                            // `bg-transparent hover:bg-gray-3`
                            this.cursor_pointer()
                                .hover(|style| style.bg(theme.settings_fill()))
                        }
                    })
                    // `size-3`, and `invert dark:invert-0` -- a dark glyph on
                    // the light theme and a light one on the dark, which is
                    // what the page's own text colour already is.
                    .children(tab.icon().map(|icon| {
                        svg()
                            .path(icon)
                            .size(px(12.))
                            .flex_shrink_0()
                            .text_color(theme.settings_text())
                    }))
                    // `text-xs text-gray-12`
                    .child(div().text_size(px(12.)).child(tab.label()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.recordings.tab = tab;
                        // `createEffect(() => { activeTab(); ...
                        //  setVisibleCount(PAGE_SIZE) })`
                        this.recordings.visible_count = RECORDINGS_PAGE_SIZE;
                        this.decode_visible_recordings(window, cx);
                        cx.notify();
                    }))
            }));

        // `relative w-full max-w-[260px] h-[36px] flex items-center` with the
        // magnifier absolutely placed at `left-2` and the input padded past it.
        // `ui::TextInput::search` draws the same glyph as a flow child at the
        // same offset, so the overlay is not reproduced -- there is nothing for
        // it to overlay.
        let search = div().flex().flex_row().items_center().w(px(260.)).child(
            ui::TextInput::search(&theme, "recordings-search", &self.recordings.search_input)
                .height(px(36.))
                // `<Input>` is `rounded-lg bg-gray-2`, and the settings
                // material paints `.bg-gray-2` as the card surface.
                .radius(px(8.))
                .bg(theme.settings_card_bg())
                .border(theme.settings_border())
                .text_color(theme.settings_text())
                .placeholder_color(theme.settings_muted()),
        );

        div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(12.))
            .pb(px(16.))
            .border_b_1()
            .border_color(theme.settings_border())
            .child(tabs)
            .child(search)
    }

    /// The list: `flex relative flex-col flex-1 rounded-xl border bg-gray-2
    /// border-gray-3`, with the "Load more" footer under it.
    fn render_recordings_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let rows = self.recordings.items.as_deref().unwrap_or_default();
        let VisibleRows {
            indices,
            matching: total,
        } = self.recordings.visible_rows();
        let has_search = !self.recordings.trimmed_search().is_empty();
        let visible = indices.len();
        let more = has_more_recordings(total, has_search, self.recordings.visible_count);

        // Built up front rather than in a `.children(map(..))`: the closure
        // would have to hold `cx` across every row, which it cannot.
        let mut items = Vec::with_capacity(visible);
        for (index, row) in indices.into_iter().map(|row| &rows[row]).enumerate() {
            // `not-last:border-b` counts the *rendered* rows, so the border
            // stops at the last visible one rather than the last matching one.
            items.push(
                self.render_recording_row(row, index + 1 == visible, cx)
                    .into_any_element(),
            );
        }

        div()
            .flex()
            .flex_col()
            .relative()
            // `rounded-xl`, which the settings material takes to 10px.
            .rounded(px(10.))
            .border_1()
            .border_color(theme.settings_border())
            .bg(theme.settings_card_bg())
            .overflow_hidden()
            .when(total == 0, |this| {
                this.child(self.recordings_message(recordings_empty_message(
                    self.recordings.tab,
                    self.recordings.trimmed_search(),
                )))
            })
            .child(div().flex().flex_col().w_full().children(items))
            .when(more, |this| {
                this.child(
                    // `flex justify-center p-3 border-t border-gray-3`
                    div()
                        .flex()
                        .flex_row()
                        .justify_center()
                        .p(px(12.))
                        .border_t_1()
                        .border_color(theme.settings_border())
                        .child(self.button(
                            "recordings-load-more",
                            (ui::ButtonVariant::Gray, None),
                            tr::settings::recordings::load_more(),
                            false,
                            cx,
                            |this, window, cx| {
                                let total = this.recordings.visible_rows().matching;
                                this.recordings.visible_count =
                                    load_more_count(this.recordings.visible_count, total);
                                this.decode_visible_recordings(window, cx);
                                cx.notify();
                            },
                        )),
                )
            })
    }

    /// One `<RecordingItem>`: `flex flex-row justify-between p-3 items-center
    /// w-full`, bordered from every row but the last.
    fn render_recording_row(
        &self,
        row: &RecordingRow,
        last: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let item = &row.item;
        // `studioCompleteCheck()`: the only rows whose body is a button.
        let active = crate::session::RecordingSession::active_project_dir_in(cx);
        let opens_editor = item.opens_editor(active.as_deref());
        let path = item.path.clone();

        let thumbnail = match row.thumbnail.clone() {
            // `object-cover rounded-sm size-12`
            Some(image) => {
                use gpui::StyledImage as _;
                crate::streaming_mode::veiled(
                    img(image)
                        .size(px(48.))
                        .flex_shrink_0()
                        .object_fit(gpui::ObjectFit::Cover)
                        .rounded(px(4.)),
                    gpui::size(px(48.), px(48.)),
                    4.,
                    theme.gray_2.into(),
                )
            }
            // `<img onError>`'s fallback: `mr-4 rounded-sm bg-gray-10 size-11`.
            // `bg-gray-10` is not one of the steps the settings material
            // remaps, so it keeps its Radix value.
            None => div()
                .size(px(44.))
                .mr(px(16.))
                .flex_shrink_0()
                .rounded(px(4.))
                .bg(theme.gray_10)
                .when(row.item.audio_only, |this| {
                    this.flex().items_center().justify_center().child(
                        gpui::svg()
                            .path("icons/microphone.svg")
                            .size(px(18.))
                            .text_color(theme.gray_1),
                    )
                })
                .into_any_element(),
        };

        let left = div()
            // `flex gap-5 items-center`
            .flex()
            .flex_row()
            .items_center()
            .gap(px(20.))
            .flex_1()
            .min_w_0()
            .child(thumbnail)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .min_w_0()
                    .child(
                        div().w_full().truncate().text_size(px(14.)).child(
                            crate::streaming_mode::title(
                                crate::streaming_mode::TitleKind::Recording,
                                &item.pretty_name,
                            )
                            .into_owned(),
                        ),
                    )
                    .child(self.render_recording_badges(item, row.size_bytes)),
            );

        div()
            .id(gpui::ElementId::Path(item.path.as_path().into()))
            .flex()
            .flex_row()
            .justify_between()
            .items_center()
            .w_full()
            .p(px(12.))
            .when(!last, |this| {
                this.border_b_1().border_color(theme.settings_border())
            })
            .map(|this| {
                if opens_editor {
                    this.cursor_pointer()
                        .hover(|style| style.bg(theme.settings_fill()))
                } else {
                    this.cursor_default()
                }
            })
            .child(left)
            .child(self.render_recording_actions(item, cx))
            .when(opens_editor, |this| {
                this.on_click(cx.listener(move |_this, _, _window, cx| {
                    let path = path.clone();
                    tracing::info!(path = %path.display(), "opening a recording in the editor");
                    // Deferred: opening a window paints it synchronously, and
                    // doing that inside a click handler would double-lease the
                    // app.
                    cx.defer(move |cx| crate::app_windows::open_editor(path, cx));
                }))
            })
    }

    /// The badge row: `flex space-x-1`, each pill `px-2 py-0.5 gap-1.5
    /// font-medium text-[11px] text-gray-12 rounded-full w-fit`.
    fn render_recording_badges(
        &self,
        item: &RecordingItem,
        size_bytes: Option<u64>,
    ) -> impl IntoElement {
        let theme = self.theme;

        let pill = |bg: Hsla| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_none()
                .gap(px(6.))
                .px(px(8.))
                .py(px(2.))
                .rounded_full()
                .bg(bg)
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.settings_text())
        };
        // `size-2.5` on every badge glyph.
        let glyph = |icon: &'static str| {
            svg()
                .path(icon)
                .size(px(10.))
                .flex_shrink_0()
                .text_color(theme.settings_text())
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(
                // `bg-blue-100` for instant, `bg-gray-4` for studio.
                pill(match item.mode {
                    RecordingMode::Instant => Hsla::from(theme.blue_100),
                    RecordingMode::Studio => theme.settings_fill(),
                })
                .child(glyph(item.mode.icon()))
                .child(item.mode.label()),
            )
            .when_some(size_bytes, |this, bytes| {
                this.child(
                    pill(theme.settings_fill())
                        .child(crate::recordings_overlay::format_size(bytes)),
                )
            })
            .when_some(item.upload.clone(), |this, upload| {
                let label = upload.label();
                let message = upload
                    .last_error
                    .as_deref()
                    .map_or_else(|| label.to_string(), crate::i18n::messages::localize);
                this.child(
                    pill(theme.settings_fill())
                        .id("recording-upload-status")
                        .child(label)
                        .tooltip(move |_, cx| {
                            ui::Tooltip::new(&theme, message.clone())
                                .style(ui::TooltipStyle::Light)
                                .view(cx)
                        }),
                )
            })
            .when(item.clip_count > 1, |this| {
                this.child(
                    pill(theme.settings_fill())
                        .child(tr::main::library::clips(item.clip_count as usize)),
                )
            })
            .when(item.status.is_in_progress(), |this| {
                this.child(
                    pill(Hsla::from(theme.blue_500))
                        .child(glyph("icons/record-fill.svg"))
                        .child(tr::settings::recordings::in_progress()),
                )
            })
            .when_some(item.status.error().map(str::to_string), |this, error| {
                this.child(
                    // The badge is wrapped in a `<CapTooltip>` whose content is
                    // the error string.
                    pill(Hsla::from(theme.red_9))
                        .id("recording-failed")
                        .child(glyph("icons/warning-bold.svg"))
                        .child(tr::settings::recordings::failed())
                        .tooltip(move |_window, cx| {
                            ui::Tooltip::new(&theme, error.clone())
                                .style(ui::TooltipStyle::Light)
                                .view(cx)
                        }),
                )
            })
    }

    /// The row's right-hand button group: `flex gap-2 items-center`.
    ///
    /// Studio rows get Open link (when shared) and Edit; instant rows get
    /// Reupload and Open link; both get Open recording bundle and Delete.
    fn render_recording_actions(
        &self,
        item: &RecordingItem,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mode = item.mode;
        let path = item.path.clone();
        let sharing = item.sharing.clone();
        let failed = item.status.error().is_some();
        let active = crate::session::RecordingSession::active_project_dir_in(cx);
        let in_progress = !item.opens_editor(active.as_deref());

        let mut actions = div().flex().flex_row().items_center().gap(px(8.));

        if mode == RecordingMode::Studio {
            if let Some(link) = sharing.clone() {
                actions = actions.child(self.row_button(
                    "recording-link",
                    "icons/link.svg",
                    tr::settings::recordings::open_link(),
                    false,
                    cx,
                    move |_this, _window, cx| cx.open_url(&link),
                ));
            }
            let editor_path = path.clone();
            actions = actions.child(self.row_button(
                "recording-edit",
                "icons/edit.svg",
                tr::settings::recordings::edit(),
                // `disabled={status === "InProgress"}`
                in_progress,
                cx,
                move |this, window, cx| {
                    this.open_editor_confirmed(editor_path.clone(), failed, window, cx)
                },
            ));
        }

        if mode == RecordingMode::Instant {
            let retry_path = path.clone();
            actions = actions.child(
                self.row_button(
                    "recording-reupload",
                    "icons/rotate-ccw.svg",
                    tr::settings::recordings::retry_upload(),
                    !item
                        .upload
                        .as_ref()
                        .is_some_and(crate::upload::queue::UploadState::can_retry),
                    cx,
                    move |_, window, cx| {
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
                                this.refresh_recordings(window, cx)
                            });
                        })
                        .detach();
                    },
                ),
            );
            if let Some(link) = sharing {
                let link_project = path.clone();
                actions = actions.child(self.row_button(
                    "recording-instant-link",
                    "icons/link.svg",
                    tr::settings::recordings::open_link(),
                    false,
                    cx,
                    move |_this, _window, cx| {
                        crate::instant_integrity::open_link(&link_project, &link, cx)
                    },
                ));
            }
        }

        let folder_path = path.clone();
        actions = actions.child(self.row_button(
            "recording-folder",
            "icons/folder.svg",
            tr::settings::recordings::open_bundle(),
            false,
            cx,
            move |_this, _window, cx| library::open_recording_folder(&folder_path, mode, cx),
        ));
        actions.child(self.row_button(
            "recording-delete",
            "icons/trash.svg",
            tr::settings::recordings::delete(),
            // The recording being captured or finalized owns its folder.
            library::is_recording_in_progress(&path),
            cx,
            move |this, window, cx| this.delete_recording(path.clone(), window, cx),
        ))
    }

    /// `TooltipIconButton`: `p-2.5 opacity-70 hover:opacity-100 rounded-full
    /// hover:bg-gray-3 dark:hover:bg-gray-5 disabled:pointer-events-none
    /// disabled:opacity-45`, around a `size-4` glyph -- 36px of hit area.
    ///
    /// `onClick` calls `e.stopPropagation()` before the handler, because the
    /// row around it is itself a button. gpui's equivalent is to stop the
    /// *mouse-down* propagating: a click listener only fires for an element
    /// that saw the press, so blocking the press at this element leaves the
    /// row's click unarmed while this button's own still fires (its
    /// click-tracking listener is registered after the custom one and therefore
    /// runs first in the bubble phase).
    fn row_button(
        &self,
        id: impl Into<gpui::ElementId>,
        icon: &'static str,
        tooltip: &'static str,
        disabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let theme = self.theme;

        div()
            .id(id.into())
            .flex()
            .items_center()
            .justify_center()
            .size(px(36.))
            .flex_shrink_0()
            .rounded_full()
            .opacity(if disabled { 0.45 } else { 0.7 })
            .child(
                svg()
                    .path(icon)
                    .size(px(16.))
                    .text_color(theme.settings_text()),
            )
            .when(!disabled, |this| {
                this.cursor_pointer()
                    .hover(|style| style.opacity(1.).bg(theme.settings_fill()))
                    .tooltip(move |_window, cx| {
                        ui::Tooltip::new(&theme, tooltip)
                            .style(ui::TooltipStyle::Light)
                            .view(cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
            })
    }

    // -- The General page --------------------------------------------------

    fn render_general(&self, window: &Window, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut sections = Vec::with_capacity(13);
        sections.push(self.render_appearance(cx).into_any_element());
        sections.push(self.render_language(cx).into_any_element());
        sections.push(self.render_app_section(cx).into_any_element());
        sections.extend([
            div()
                .id("settings-recording-section")
                .anchor_scroll(Some(self.recording_anchor.clone()))
                .child(self.render_recording(cx))
                .into_any_element(),
            self.render_storage(cx).into_any_element(),
            self.render_project_name(window, cx).into_any_element(),
        ]);
        sections.extend(excluded_windows_section(|| {
            self.render_excluded_windows(cx).into_any_element()
        }));
        sections.extend([
            self.render_updates(cx).into_any_element(),
            self.render_self_host(window, cx).into_any_element(),
            self.render_privacy(cx).into_any_element(),
            self.render_url_api(cx),
            self.render_other(cx).into_any_element(),
            self.render_screenshots_settings(cx),
        ]);
        sections
    }

    fn render_screenshots_settings(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut sections = vec![self.render_after_capture(cx)];
        sections.push(tag_debug(
            "settings-screenshots-files",
            self.render_files_section(cx).into_any_element(),
        ));
        sections.extend(tag_first_debug(
            "settings-screenshots-capture",
            self.render_capture_settings(cx),
        ));
        sections.push(tag_debug(
            "settings-screenshots-all-in-one",
            self.render_all_in_one_settings(cx),
        ));
        sections.extend(tag_first_debug(
            "settings-screenshots-capture-output",
            self.render_capture_output(cx),
        ));
        sections.extend(tag_first_debug(
            "settings-screenshots-text-recognition",
            self.render_text_recognition(cx),
        ));
        sections.extend(tag_first_debug(
            "settings-screenshots-pinned",
            crate::pinned_screenshots::settings::section(self, cx),
        ));
        sections.push(tag_debug(
            "settings-screenshots-history",
            self.render_capture_history(cx).into_any_element(),
        ));
        sections.extend(tag_first_debug(
            "settings-screenshots-card",
            self.render_screenshot_card(cx),
        ));
        sections.push(tag_debug(
            "settings-screenshots-sounds",
            self.render_sounds_section(cx).into_any_element(),
        ));

        div()
            .id("settings-screenshots-section")
            .debug_selector(|| "settings-screenshots-section".into())
            .anchor_scroll(Some(self.screenshots_anchor.clone()))
            .flex()
            .flex_col()
            .gap(px(16.))
            .pt(px(20.))
            .border_t_1()
            .border_color(self.theme.settings_divider())
            .child(
                div()
                    .px(px(4.))
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.settings_text())
                    .child(tr::settings::screenshots::title()),
            )
            .child(div().flex().flex_col().gap(px(28.)).children(sections))
            .into_any_element()
    }

    /// `AppearanceSection` -- `theme`.
    fn render_appearance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.theme;

        let tiles = div()
            // `grid grid-cols-3 gap-3`
            .flex()
            .flex_row()
            .gap(px(12.))
            .children(AppTheme::ALL.iter().copied().map(|option| {
                let selected = option == current;
                div()
                    .id(SharedString::from(option.as_json()))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w_full()
                            // `aspect-[5/3]`, which gpui cannot express: this
                            // is the height the tile has at the window's
                            // default 782 width (see the README).
                            .h(px(93.))
                            .rounded(px(8.))
                            .overflow_hidden()
                            .border_2()
                            .border_color(if selected {
                                theme.blue_9.into()
                            } else {
                                Hsla::from(theme.gray_4)
                            })
                            .when(!selected, |this| {
                                this.hover(|style| style.border_color(Hsla::from(theme.gray_6)))
                            })
                            .child(img(theme_preview(option)).size_full()),
                    )
                    .child(
                        // `text-xs font-medium`, gray-12 when selected and
                        // gray-10 -- i.e. muted -- when not.
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if selected {
                                theme.settings_text()
                            } else {
                                theme.settings_muted()
                            })
                            .child(option.label()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.settings.theme == option {
                            return;
                        }
                        this.settings.theme = option;
                        this.write_enum("theme", option, cx);
                        crate::theme::set_preference(option, cx);
                        crate::theme::apply_native(window, cx);
                        this.theme.refresh(window, cx, true);
                        cx.defer(|cx: &mut gpui::App| crate::app_windows::broadcast_theme(cx));
                    }))
            }));

        self.section(
            tr::settings::general::appearance::title(),
            Some(tr::settings::general::appearance::description()),
            None,
            vec![self.card(true).child(tiles).into_any_element()],
        )
    }

    fn language_preference(&self) -> i18n::Preference {
        i18n::Preference::from_setting(self.settings.ui_language.as_deref())
    }

    /// `uiLanguage`, a GPUI-only setting.
    fn render_language(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = language_label(self.language_preference());
        self.section(
            tr::settings::general::language::title(),
            Some(tr::settings::general::language::description()),
            None,
            vec![
                self.rows(vec![
                    self.setting_row(
                        tr::settings::general::language::label(),
                        None,
                        self.select("ui-language", label, MenuKind::Language, cx)
                            .into_any_element(),
                    ),
                ])
                .into_any_element(),
            ],
        )
    }

    /// The App section: the Dock row where there is a Dock, Open at login
    /// where Cap can register for it, and `enableNotifications`.
    fn render_app_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = Vec::new();
        if shows_dock_row() {
            rows.push(
                self.setting_row(
                    tr::settings::general::app::dock_icon::label(),
                    Some(tr::settings::general::app::dock_icon::description()),
                    // The row is the *inverse* of the stored key.
                    self.toggle(
                        "hide-dock-icon",
                        tr::settings::general::app::dock_icon::label(),
                        !self.settings.hide_dock_icon,
                        cx,
                        |this, cx| {
                            this.settings.hide_dock_icon = !this.settings.hide_dock_icon;
                            let value = this.settings.hide_dock_icon;
                            this.write_bool("hideDockIcon", value, cx);
                            // `GeneralSettingsStore::set` -> the store
                            // listener -> `schedule_macos_dock_visibility_sync`.
                            // Deferred past the debounced write, which is
                            // what the sync then reads back.
                            cx.defer(|cx: &mut gpui::App| crate::menus::schedule_dock_sync(cx));
                        },
                    )
                    .into_any_element(),
                ),
            );
        }
        rows.extend(self.menu_bar_icon_row(cx));
        rows.extend(self.render_open_at_login(cx));
        rows.push(
            self.setting_row(
                tr::settings::general::app::notifications::label(),
                Some(tr::settings::general::app::notifications::description()),
                self.toggle(
                    "enable-notifications",
                    tr::settings::general::app::notifications::label(),
                    self.settings.enable_notifications,
                    cx,
                    |this, cx| {
                        // The Tauri handler asks for the notification
                        // permission before enabling; nothing here
                        // posts notifications yet, so there is nothing
                        // to ask for.
                        this.settings.enable_notifications = !this.settings.enable_notifications;
                        let value = this.settings.enable_notifications;
                        this.write_bool("enableNotifications", value, cx);
                    },
                )
                .into_any_element(),
            ),
        );
        self.section(
            tr::settings::general::app::title(),
            Some(tr::settings::general::app::description()),
            None,
            vec![self.rows(rows).into_any_element()],
        )
    }

    fn render_open_at_login(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !crate::login_item::supported() {
            return None;
        }
        Some(
            self.setting_row(
                tr::settings::general::app::open_at_login::label(),
                Some(crate::login_item::setting_description()),
                self.toggle(
                    "open-at-login",
                    tr::settings::general::app::open_at_login::label(),
                    self.open_at_login,
                    cx,
                    |this, cx| {
                        let want = !this.open_at_login;
                        let changed = crate::login_item::set(want).is_ok();
                        this.open_at_login = crate::login_item::enabled();
                        cx.notify();
                        if !changed {
                            cx.spawn(async move |_, _| {
                                crate::platform::alert_dialog(
                                    tr::login_item::failed_title(),
                                    tr::login_item::failed_message(),
                                );
                            })
                            .detach();
                        }
                    },
                )
                .into_any_element(),
            ),
        )
    }

    fn menu_bar_icon_row(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !cfg!(any(
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        )) {
            return None;
        }
        let (label, description) = if cfg!(target_os = "windows") {
            (
                tr::settings::general::app::menu_bar_icon::label_windows(),
                tr::settings::general::app::menu_bar_icon::description_windows(),
            )
        } else if cfg!(target_os = "linux") {
            (
                tr::settings::general::app::menu_bar_icon::label_linux(),
                linux_tray_description(cx),
            )
        } else {
            (
                tr::settings::general::app::menu_bar_icon::label(),
                tr::settings::general::app::menu_bar_icon::description(),
            )
        };
        Some(
            self.setting_row(
                label,
                Some(description),
                self.toggle(
                    "show-menu-bar-icon",
                    label,
                    !self.settings.hide_menu_bar_icon,
                    cx,
                    |this, cx| {
                        let hidden = !this.settings.hide_menu_bar_icon;
                        this.settings.hide_menu_bar_icon = hidden;
                        this.write_bool(store::HIDE_MENU_BAR_ICON_KEY, hidden, cx);
                        let shown = !this.settings.hide_menu_bar_icon;
                        cx.defer(move |cx: &mut gpui::App| crate::tray::set_visible(shown, cx));
                    },
                )
                .into_any_element(),
            ),
        )
    }

    fn select_instant_resolution(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((resolution, _, _)) = INSTANT_RESOLUTION_TIERS.get(index).copied() else {
            return;
        };
        self.has_cap_pro = store::auth_snapshot().is_upgraded();
        if self.instant_resolution_locked(resolution) {
            cx.open_url(crate::auth::PRICING_URL);
            cx.notify();
            return;
        }
        if store::set_store_setting(
            GENERAL_SETTINGS,
            "instantModeMaxResolution",
            Value::from(resolution),
        ) {
            self.settings.instant_mode_max_resolution = resolution;
            self.instant_quality_notice = None;
        } else {
            self.instant_quality_notice = Some(InstantQualityNotice::SaveFailed);
        }
        cx.notify();
    }

    fn render_recording_quality(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        vec![
            self.render_studio_quality(cx).into_any_element(),
            self.render_instant_quality(cx).into_any_element(),
            self.section(
                tr::settings::quality::sharing::title(),
                None,
                None,
                vec![
                    self.rows(vec![
                        self.setting_row(
                            tr::settings::quality::sharing::auto_open(),
                            Some(tr::settings::quality::sharing::auto_open_description()),
                            self.toggle(
                                "auto-open-links",
                                tr::settings::quality::sharing::auto_open(),
                                !self.settings.disable_auto_open_links,
                                cx,
                                |this, cx| {
                                    this.settings.disable_auto_open_links =
                                        !this.settings.disable_auto_open_links;
                                    this.write_bool(
                                        "disableAutoOpenLinks",
                                        this.settings.disable_auto_open_links,
                                        cx,
                                    );
                                },
                            )
                            .into_any_element(),
                        ),
                    ])
                    .into_any_element(),
                ],
            )
            .into_any_element(),
        ]
    }

    fn instant_resolution_locked(&self, resolution: u32) -> bool {
        !self.has_cap_pro && resolution > cap_recording::FREE_INSTANT_MODE_MAX_RESOLUTION
    }

    fn render_instant_quality(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let effective = self.settings.instant_resolution_limit(self.has_cap_pro);
        let summary = INSTANT_RESOLUTION_TIERS
            .iter()
            .find(|(value, _, _)| *value == effective)
            .map(|(_, _, summary)| summary())
            .unwrap_or_default();
        let description =
            if self.has_cap_pro || effective < cap_recording::FREE_INSTANT_MODE_MAX_RESOLUTION {
                summary
            } else {
                tr::settings::quality::instant::free_plan()
            };

        let options = INSTANT_RESOLUTION_TIERS
            .iter()
            .map(|(value, label, _)| {
                let mut option = ui::SegmentOption::new(*label, *value == effective);
                if self.instant_resolution_locked(*value) {
                    option.icon = Some("icons/lock.svg".into());
                }
                option
            })
            .collect();

        let resolution = div()
            .id("settings-instant-quality")
            .anchor_scroll(Some(self.instant_quality_anchor.clone()))
            .child(
                ui::SettingRow::settings(
                    &theme,
                    tr::settings::quality::instant::max_resolution(),
                    None,
                    self.segmented_raw("instant-resolution", options, cx, |this, index, cx| {
                        this.select_instant_resolution(index, cx)
                    })
                    .item_padding(px(6.), px(0.))
                    .into_any_element(),
                )
                .description(description),
            );

        let auto_label = tr::settings::quality::instant::auto_resolution();
        let auto = self.setting_row(
            auto_label,
            Some(tr::settings::quality::instant::auto_resolution_description()),
            self.toggle(
                "instant-auto-resolution",
                auto_label,
                self.settings.instant_mode_auto_resolution,
                cx,
                |this, cx| {
                    let enabled = !this.settings.instant_mode_auto_resolution;
                    if store::set_store_setting(
                        GENERAL_SETTINGS,
                        store::INSTANT_MODE_AUTO_RESOLUTION_KEY,
                        Value::Bool(enabled),
                    ) {
                        this.settings.instant_mode_auto_resolution = enabled;
                        this.instant_quality_notice = None;
                    } else {
                        this.instant_quality_notice = Some(InstantQualityNotice::SaveFailed);
                    }
                    cx.notify();
                },
            )
            .into_any_element(),
        );
        let mut rows = vec![resolution.into_any_element(), auto];
        if let Some(InstantQualityNotice::SaveFailed) = self.instant_quality_notice {
            rows.push(
                div()
                    .p(px(12.))
                    .text_size(px(12.))
                    .text_color(Hsla::from(theme.amber_11))
                    .child(tr::settings::quality::save_failed())
                    .into_any_element(),
            );
        }

        self.section(
            tr::settings::quality::instant::title(),
            Some(tr::settings::quality::instant::description()),
            None,
            vec![self.rows(rows).into_any_element()],
        )
    }

    fn select_studio_quality(&mut self, choice: StudioQualityChoice, cx: &mut Context<Self>) {
        self.studio_quality_save_failed = !store::set_studio_quality_choice(choice);
        if !self.studio_quality_save_failed {
            match choice {
                StudioQualityChoice::Tier(quality) => {
                    self.settings.studio_recording_quality = quality;
                    self.settings.studio_custom_video_bitrate = false;
                }
                StudioQualityChoice::Custom { mbps } => {
                    self.settings.studio_recording_quality = StudioQuality::Balanced;
                    self.settings.studio_custom_video_bitrate = true;
                    self.settings.studio_video_bitrate_mbps = Some(mbps);
                }
            }
        }
        cx.notify();
    }

    fn select_studio_frame_rate(&mut self, rate: StudioFrameRate, cx: &mut Context<Self>) {
        if store::set_studio_frame_rate(rate) {
            let (max_fps, match_display) = match rate {
                StudioFrameRate::Fixed(fps) => (fps, false),
                StudioFrameRate::MatchDisplay => (store::MATCH_DISPLAY_STORED_FPS, true),
            };
            self.settings.max_fps = max_fps;
            self.settings.max_fps_match_display = match_display;
        } else {
            self.settings = GeneralSettings::load();
        }
        cx.notify();
    }

    fn render_studio_frame_rate(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let ceiling = frame_rate_ceiling();
        let current = shown_frame_rate(self.settings.studio_frame_rate(), ceiling);
        let label = frame_rate_options(ceiling)
            .find(|(rate, _)| *rate == current)
            .map(|(_, label)| label().to_string())
            .unwrap_or_else(|| self.settings.max_fps.to_string());
        let description: SharedString = match current {
            StudioFrameRate::MatchDisplay => {
                tr::settings::quality::studio::frame_rate::description_match(ceiling.max_fps).into()
            }
            StudioFrameRate::Fixed(fps) if fps > 60 => {
                tr::settings::quality::studio::frame_rate::description_high().into()
            }
            StudioFrameRate::Fixed(_) => {
                tr::settings::quality::studio::frame_rate::description().into()
            }
        };
        ui::SettingRow::settings(
            &self.theme,
            tr::settings::quality::studio::frame_rate::label(),
            None,
            self.select("max-fps", label, MenuKind::MaxFps, cx)
                .into_any_element(),
        )
        .description(description)
        .into_any_element()
    }

    fn custom_bitrate_choice(&self) -> StudioQualityChoice {
        StudioQualityChoice::Custom {
            mbps: self.settings.studio_video_bitrate_mbps.unwrap_or_else(|| {
                cap_recording::balanced_studio_video_bitrate_for_display(
                    &scap_targets::Display::primary(),
                    self.settings.max_fps,
                ) / 1_000_000
            }),
        }
    }

    fn set_custom_bitrate(&mut self, mbps: u32, cx: &mut Context<Self>) {
        let mbps = mbps.clamp(
            store::MIN_STUDIO_VIDEO_BITRATE_MBPS,
            store::MAX_STUDIO_VIDEO_BITRATE_MBPS,
        );
        if self.settings.studio_video_bitrate_mbps != Some(mbps) {
            self.settings.studio_video_bitrate_mbps = Some(mbps);
            cx.notify();
        }
    }

    fn save_custom_bitrate(&mut self, cx: &mut Context<Self>) {
        if let StudioQualityChoice::Custom { mbps } = self.settings.studio_quality_choice() {
            self.select_studio_quality(StudioQualityChoice::Custom { mbps }, cx);
        }
    }

    fn set_custom_bitrate_from(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(fraction) = self
            .bitrate_slider_track
            .get()
            .and_then(|track| ui::fraction_from_x(position.x, track))
        else {
            return;
        };
        self.set_custom_bitrate(bitrate_mbps_at(fraction), cx);
    }

    fn render_bitrate_drag_layer(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.bitrate_slider_dragging {
            return None;
        }
        Some(
            ui::Slider::drag_layer(
                "bitrate-slider-drag",
                cx.listener(|this, event: &gpui::MouseMoveEvent, _window, cx| {
                    this.set_custom_bitrate_from(event.position, cx);
                }),
                cx.listener(|this, _, _window, cx| {
                    this.bitrate_slider_dragging = false;
                    this.save_custom_bitrate(cx);
                }),
            )
            .into_any_element(),
        )
    }

    fn render_studio_bitrate(&self, mbps: u32, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = self.theme;
        let slider = ui::Slider::new(
            "bitrate-slider",
            bitrate_fraction(mbps),
            self.bitrate_slider_track.clone(),
        )
        .flex()
        .track(px(5.), theme.settings_fill())
        .fill(Hsla::from(theme.blue_9))
        .thumb(
            px(16.),
            if theme.is_dark() {
                Hsla::from(theme.gray_12)
            } else {
                Hsla::from(theme.gray_1)
            },
            Some(theme.settings_border()),
        )
        .thumb_top(px(-6.))
        .on_drag_start(
            cx.listener(|this, event: &gpui::MouseDownEvent, _window, cx| {
                this.bitrate_slider_dragging = true;
                this.set_custom_bitrate_from(event.position, cx);
            }),
        );

        self.setting_row(
            tr::settings::quality::studio::bitrate(),
            Some(tr::settings::quality::studio::bitrate_description()),
            div()
                .id("studio-bitrate")
                .tab_index(0)
                .aria_label(tr::settings::quality::studio::bitrate())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .w(px(220.))
                .child(slider)
                .child(
                    div()
                        .w(px(64.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .text_size(px(12.))
                        .text_color(theme.settings_muted())
                        .child(tr::settings::quality::studio::bitrate_value(mbps)),
                )
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    let step: i64 = if event.keystroke.modifiers.shift {
                        10
                    } else {
                        1
                    };
                    let delta = match event.keystroke.key.as_str() {
                        "left" | "down" => -step,
                        "right" | "up" => step,
                        _ => return,
                    };
                    if let StudioQualityChoice::Custom { mbps } =
                        this.settings.studio_quality_choice()
                    {
                        let next = (i64::from(mbps) + delta).clamp(
                            i64::from(store::MIN_STUDIO_VIDEO_BITRATE_MBPS),
                            i64::from(store::MAX_STUDIO_VIDEO_BITRATE_MBPS),
                        ) as u32;
                        this.set_custom_bitrate(next, cx);
                        this.save_custom_bitrate(cx);
                        cx.stop_propagation();
                    }
                }))
                .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_studio_quality_option(
        &self,
        id: &'static str,
        label: &'static str,
        description: &'static str,
        selected: bool,
        recommended: bool,
        choose: impl Fn(&Self) -> StudioQualityChoice + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let choose_on_key = choose.clone();
        div()
            .id(SharedString::from(format!("studio-quality-{id}")))
            .tab_index(0)
            .aria_label(label)
            .aria_description(description)
            .aria_selected(selected)
            .cursor_pointer()
            .flex()
            .items_start()
            .gap(px(10.))
            .p(px(12.))
            .group("studio-quality-option")
            .child(div().mt(px(1.)).child(self.radio_dot(selected)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().text_size(px(13.)).child(label))
                            .when(recommended, |this| {
                                this.child(
                                    self.quality_pill(tr::settings::quality::studio::recommended()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(theme.settings_muted())
                            .child(description),
                    ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let choice = choose(&*this);
                this.select_studio_quality(choice, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.modifiers == Default::default()
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                {
                    let choice = choose_on_key(&*this);
                    this.select_studio_quality(choice, cx);
                    cx.stop_propagation();
                }
            }))
            .into_any_element()
    }

    fn quality_pill(&self, text: &'static str) -> gpui::Div {
        div()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(4.))
            .bg(self.theme.settings_fill())
            .text_size(px(11.))
            .text_color(self.theme.settings_muted())
            .child(text)
    }

    fn radio_dot(&self, checked: bool) -> gpui::Div {
        let theme = self.theme;
        let accent: Hsla = rgb(Theme::SETTINGS_ACCENT).into();
        div()
            .size(px(16.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .when(checked, |this| {
                this.bg(accent)
                    .child(div().size(px(6.)).rounded_full().bg(gpui::white()))
            })
            .when(!checked, |this| {
                this.border_1()
                    .border_color(theme.settings_muted().opacity(0.55))
                    .group_hover("studio-quality-option", |style| {
                        style.border_color(theme.settings_muted())
                    })
                    .bg(if theme.is_dark() {
                        gpui::hsla(0., 0., 1., 0.1)
                    } else {
                        gpui::white()
                    })
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::hsla(0., 0., 0., 0.12),
                        offset: gpui::point(px(0.), px(0.5)),
                        blur_radius: px(1.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
            })
    }

    fn render_studio_resolution(&self) -> gpui::AnyElement {
        let theme = self.theme;
        let resolution = self.studio_resolution;
        let description = if self.settings.studio_recording_quality == StudioQuality::Compatibility
        {
            tr::settings::quality::studio::resolution_description_compatibility()
        } else if resolution.is_some_and(|resolution| resolution.several_displays) {
            tr::settings::quality::studio::resolution_description_several()
        } else {
            tr::settings::quality::studio::resolution_description()
        };
        let value = resolution.map(|resolution| {
            let pixels = format!("{} × {}", resolution.width, resolution.height);
            let (headline, detail) = match resolution_name(resolution.width, resolution.height) {
                Some(name) => (name.to_string(), Some(pixels)),
                None => (pixels, None),
            };
            let headline = if resolution.several_displays {
                tr::settings::quality::studio::resolution_up_to(&headline)
            } else {
                headline
            };
            div()
                .flex()
                .items_baseline()
                .gap(px(6.))
                .child(div().text_size(px(13.)).child(headline))
                .children(detail.map(|detail| {
                    div()
                        .text_size(px(12.))
                        .text_color(theme.settings_muted())
                        .child(detail)
                }))
        });
        self.setting_row(
            tr::settings::quality::studio::resolution(),
            Some(description),
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    self.quality_pill(tr::settings::quality::studio::automatic())
                        .flex_none(),
                )
                .children(value)
                .into_any_element(),
        )
    }

    fn render_studio_quality(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let choice = self.settings.studio_quality_choice();

        let mut rows: Vec<gpui::AnyElement> = STUDIO_QUALITY_TIERS
            .iter()
            .copied()
            .map(|(quality, label, description)| {
                self.render_studio_quality_option(
                    quality.as_json(),
                    label(),
                    description(),
                    choice == StudioQualityChoice::Tier(quality),
                    quality == StudioQuality::Balanced,
                    move |_| StudioQualityChoice::Tier(quality),
                    cx,
                )
            })
            .collect();
        rows.push(self.render_studio_quality_option(
            "custom",
            tr::settings::quality::studio::custom(),
            tr::settings::quality::studio::custom_description(),
            matches!(choice, StudioQualityChoice::Custom { .. }),
            false,
            Self::custom_bitrate_choice,
            cx,
        ));
        if let StudioQualityChoice::Custom { mbps } = choice {
            rows.push(self.render_studio_bitrate(mbps, cx));
        }
        rows.push(self.render_studio_frame_rate(cx));

        rows.insert(0, self.render_studio_resolution());

        if self.studio_quality_save_failed {
            rows.push(
                div()
                    .p(px(12.))
                    .text_size(px(12.))
                    .text_color(Hsla::from(theme.amber_11))
                    .child(tr::settings::quality::save_failed())
                    .into_any_element(),
            );
        }

        self.section(
            tr::settings::quality::studio::title(),
            Some(tr::settings::quality::studio::description()),
            None,
            vec![
                div()
                    .id("settings-studio-quality")
                    .anchor_scroll(Some(self.studio_quality_anchor.clone()))
                    .child(self.rows(rows))
                    .into_any_element(),
            ],
        )
    }

    fn render_recording(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let settings = &self.settings;

        let countdown_label = COUNTDOWN_OPTIONS
            .iter()
            .find(|(value, _)| *value == settings.recording_countdown.unwrap_or(0))
            .map(|(_, label)| label().to_string())
            .unwrap_or_else(|| settings.recording_countdown.unwrap_or(0).to_string());
        let zoom = settings.new_zoom_amount();
        let keep_drawings = crate::live_draw::SUPPORTED.then(|| {
            self.setting_row(
                tr::settings::general::recording::keep_drawings::label(),
                Some(tr::settings::general::recording::keep_drawings::description()),
                self.toggle(
                    "keep-drawings",
                    tr::settings::general::recording::keep_drawings::label(),
                    settings.keep_drawings,
                    cx,
                    |this, cx| {
                        this.settings.keep_drawings = !this.settings.keep_drawings;
                        let value = this.settings.keep_drawings;
                        this.write_bool(store::KEEP_DRAWINGS_KEY, value, cx);
                    },
                )
                .into_any_element(),
            )
        });

        self.section(
            tr::settings::general::recording::title(),
            Some(tr::settings::general::recording::description()),
            None,
            vec![
                self.rows({
                    let mut rows = vec![
                        self.setting_row(
                            tr::settings::general::recording::countdown::label(),
                            Some(tr::settings::general::recording::countdown::description()),
                            self.select("countdown", countdown_label, MenuKind::Countdown, cx)
                                .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::confirm_without_mic::label(),
                            Some(tr::settings::general::recording::confirm_without_mic::description()),
                            self.toggle(
                                "confirm-without-mic",
                                tr::settings::general::recording::confirm_without_mic::label(),
                                settings.confirm_without_microphone,
                                cx,
                                |this, cx| {
                                    // The one row on this page that is not a
                                    // `general_settings` key.
                                    this.settings.confirm_without_microphone =
                                        !this.settings.confirm_without_microphone;
                                    let value = this.settings.confirm_without_microphone;
                                    store::set_store_setting(
                                        RECORDING_START_SAFETY,
                                        "confirmBeforeRecordingWithoutMicrophone",
                                        Value::Bool(value),
                                    );
                                    cx.notify();
                                },
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::studio_sound::label(),
                            Some(tr::settings::general::recording::studio_sound::description()),
                            self.toggle(
                                "studio-sound-default",
                                tr::settings::general::recording::studio_sound::label(),
                                settings.studio_sound_by_default,
                                cx,
                                |this, cx| {
                                    let value = !this.settings.studio_sound_by_default;
                                    if store::set_studio_sound_by_default(value) {
                                        this.settings.studio_sound_by_default = value;
                                    }
                                    cx.notify();
                                },
                            )
                            .into_any_element(),
                        ),
                    ];
                    #[cfg(target_os = "macos")]
                    rows.push(self.setting_row(
                        tr::settings::general::recording::stereo_mic::label(),
                        Some(tr::settings::general::recording::stereo_mic::description()),
                        self.toggle(
                            "stereo-mic",
                            tr::settings::general::recording::stereo_mic::label(),
                            settings.stereo_microphone,
                            cx,
                            |this, cx| {
                                this.settings.stereo_microphone = !this.settings.stereo_microphone;
                                let value = this.settings.stereo_microphone;
                                this.write_bool(store::STEREO_MICROPHONE_KEY, value, cx);
                            },
                        )
                        .into_any_element(),
                    ));
                    #[cfg(target_os = "linux")]
                    if let Some(backend) = crate::app_windows::floating::configured() {
                        let enabled = backend.preference() != Some(false);
                        let label = tr::main::clean_capture::controls();
                        rows.push(self.setting_row(
                            label,
                            Some(tr::main::clean_capture::setting()),
                            self.toggle("floating-recording-controls", label, enabled, cx, move |_,cx| {
                                backend.remember(if enabled {Some(false)} else {None});
                                cx.notify();
                            }).into_any_element(),
                        ));
                    }
                    if shows_main_window_start_row() {
                        rows.push(self.setting_row(
                            tr::settings::general::recording::main_window_start::label(),
                            Some(tr::settings::general::recording::main_window_start::description()),
                            self.select(
                                "main-window-start",
                                settings.main_window_recording_start_behaviour.label(),
                                MenuKind::MainWindowStart,
                                cx,
                            )
                            .into_any_element(),
                        ));
                    }
                    if cfg!(any(target_os = "macos", windows)) {
                        let description = if cfg!(target_os = "windows") {
                            tr::settings::general::recording::hide_desktop_icons::description_windows()
                        } else {
                            tr::settings::general::recording::hide_desktop_icons::description()
                        };
                        rows.push(self.setting_row(
                            tr::settings::general::recording::hide_desktop_icons::label(),
                            Some(description),
                            self.toggle(
                                "hide-desktop-icons-in-recordings",
                                tr::settings::general::recording::hide_desktop_icons::label(),
                                settings.hide_desktop_icons,
                                cx,
                                |this, cx| {
                                    let enabled = !this.settings.hide_desktop_icons;
                                    this.settings.hide_desktop_icons = enabled;
                                    this.write_bool(store::HIDE_DESKTOP_ICONS_KEY, enabled, cx);
                                },
                            )
                            .into_any_element(),
                        ));
                    }
                    rows.extend([
                        self.setting_row(
                            tr::settings::general::recording::window_capture::label(),
                            Some(tr::settings::general::recording::window_capture::description()),
                            self.select(
                                "window-capture-style",
                                settings.window_capture_style.label(),
                                MenuKind::WindowCapture,
                                cx,
                            )
                            .into_any_element(),
                        ),
                        // "After a Studio recording" lives on the Shortcuts page,
                        // next to the shortcuts it shapes.
                        self.setting_row(
                            tr::settings::general::recording::post_deletion::label(),
                            Some(tr::settings::general::recording::post_deletion::description()),
                            self.select(
                                "post-deletion",
                                settings.post_deletion_behaviour.label(),
                                MenuKind::PostDeletion,
                                cx,
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::delete_after_upload::label(),
                            Some(tr::settings::general::recording::delete_after_upload::description()),
                            self.toggle(
                                "delete-after-upload",
                                tr::settings::general::recording::delete_after_upload::label(),
                                settings.delete_instant_recordings_after_upload,
                                cx,
                                |this, cx| {
                                    this.settings.delete_instant_recordings_after_upload =
                                        !this.settings.delete_instant_recordings_after_upload;
                                    let value = this.settings.delete_instant_recordings_after_upload;
                                    this.write_bool("deleteInstantRecordingsAfterUpload", value, cx);
                                },
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::crash_recovery::label(),
                            Some(tr::settings::general::recording::crash_recovery::description()),
                            self.toggle(
                                "crash-recovery",
                                tr::settings::general::recording::crash_recovery::label(),
                                settings.crash_recovery_recording,
                                cx,
                                |this, cx| {
                                    this.settings.crash_recovery_recording =
                                        !this.settings.crash_recovery_recording;
                                    let value = this.settings.crash_recovery_recording;
                                    this.write_bool("crashRecoveryRecording", value, cx);
                                },
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::custom_cursor::label(),
                            Some(tr::settings::general::recording::custom_cursor::description()),
                            self.toggle(
                                "custom-cursor",
                                tr::settings::general::recording::custom_cursor::label(),
                                settings.custom_cursor_capture,
                                cx,
                                |this, cx| {
                                    this.settings.custom_cursor_capture =
                                        !this.settings.custom_cursor_capture;
                                    let value = this.settings.custom_cursor_capture;
                                    this.write_bool("custom_cursor_capture2", value, cx);
                                },
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::auto_zoom::label(),
                            Some(tr::settings::general::recording::auto_zoom::description()),
                            self.toggle(
                                "auto-zoom",
                                tr::settings::general::recording::auto_zoom::label(),
                                settings.auto_zoom_on_clicks,
                                cx,
                                |this, cx| {
                                    this.settings.auto_zoom_on_clicks =
                                        !this.settings.auto_zoom_on_clicks;
                                    let value = this.settings.auto_zoom_on_clicks;
                                    this.write_bool("autoZoomOnClicks", value, cx);
                                },
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::default_zoom::label(),
                            Some(tr::settings::general::recording::default_zoom::description()),
                            div()
                                // `flex gap-2 items-center w-52`
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.))
                                .w(px(208.))
                                .child(self.render_zoom_slider(zoom, cx))
                                .child(
                                    // `w-9 text-xs text-right text-gray-11 tabular-nums`
                                    div()
                                        .w(px(36.))
                                        .text_size(px(12.))
                                        .text_color(theme.settings_muted())
                                        .child(format!("{zoom:.1}x")),
                                )
                                .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::capture_keyboard::label(),
                            Some(tr::settings::general::recording::capture_keyboard::description()),
                            self.toggle(
                                "capture-keyboard",
                                tr::settings::general::recording::capture_keyboard::label(),
                                settings.capture_keyboard_events,
                                cx,
                                |this, cx| {
                                    this.settings.capture_keyboard_events =
                                        !this.settings.capture_keyboard_events;
                                    let value = this.settings.capture_keyboard_events;
                                    this.write_bool("captureKeyboardEvents", value, cx);
                                },
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::marker_sound::label(),
                            Some(tr::settings::general::recording::marker_sound::description()),
                            self.toggle(
                                "marker-sound",
                                tr::settings::general::recording::marker_sound::label(),
                                settings.recording_marker_sound,
                                cx,
                                |this, cx| {
                                    this.settings.recording_marker_sound =
                                        !this.settings.recording_marker_sound;
                                    let value = this.settings.recording_marker_sound;
                                    this.write_bool(store::RECORDING_MARKER_SOUND_KEY, value, cx);
                                },
                            )
                            .into_any_element(),
                        ),
                        self.setting_row(
                            tr::settings::general::recording::notch_overlay::label(),
                            Some(tr::settings::general::recording::notch_overlay::description()),
                            self.toggle(
                                "notch-overlay",
                                tr::settings::general::recording::notch_overlay::label(),
                                settings.macbook_notch_overlay,
                                cx,
                                |this, cx| {
                                    this.settings.macbook_notch_overlay =
                                        !this.settings.macbook_notch_overlay;
                                    let value = this.settings.macbook_notch_overlay;
                                    this.write_bool("macbookNotchOverlay", value, cx);
                                },
                            )
                            .into_any_element(),
                        ),
                    ]);
                    rows
                })
                .when_some(keep_drawings, |card, row| {
                    card.child(ui::Card::settings_divider(&self.theme))
                        .child(row)
                })
                .into_any_element(),
            ],
        )
    }

    /// `StorageSection` -- `recordingsPath`.
    fn render_storage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let fixed = cap_cli_install::recordings_override();
        let is_custom = fixed.is_none() && self.settings.recordings_path.is_some();
        let path = fixed
            .as_ref()
            .map(|dir| dir.to_string_lossy().into_owned())
            .or_else(|| self.settings.recordings_path.clone());
        // `Default (Application Support)`
        let display =
            path.unwrap_or_else(|| tr::settings::general::storage::default_location().to_string());

        let mut actions = div().flex().flex_row().justify_end().gap(px(8.));
        if is_custom {
            actions = actions.child(self.button(
                "recordings-reset",
                (ui::ButtonVariant::Gray, None),
                tr::common::reset_to_default(),
                false,
                cx,
                |this, _window, cx| {
                    if store::set_recordings_path(None) {
                        this.settings = GeneralSettings::load();
                        cx.notify();
                    }
                },
            ));
        }
        actions = actions.child(self.button(
            "recordings-pick",
            (ui::ButtonVariant::Dark, None),
            tr::settings::general::storage::choose_folder(),
            fixed.is_some(),
            cx,
            |_, window, cx| {
                // `commands.pickRecordingsFolder()` opens an NSOpenPanel in
                // directory mode; gpui wraps the same panel.
                let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: None,
                });
                cx.spawn_in(window, async move |this, cx| {
                    let Ok(Ok(Some(paths))) = paths.await else {
                        return;
                    };
                    let Some(path) = paths.into_iter().next() else {
                        return;
                    };
                    this.update(cx, |this, cx| {
                        let path = path.to_string_lossy().to_string();
                        if store::set_recordings_path(Some(&path)) {
                            this.settings = GeneralSettings::load();
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            },
        ));

        self.section(
            tr::settings::general::storage::title(),
            Some(tr::settings::general::storage::description()),
            None,
            vec![
                self.card(true)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(
                                // `flex items-center gap-2 px-3 py-2 rounded-lg
                                //  bg-gray-3 border border-gray-4 min-w-0`
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.))
                                    .px(px(12.))
                                    .py(px(8.))
                                    .min_w_0()
                                    .rounded(px(8.))
                                    .bg(theme.settings_fill())
                                    .border_1()
                                    .border_color(theme.settings_border())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .child(display),
                                    ),
                            )
                            .child(actions),
                    )
                    .into_any_element(),
            ],
        )
    }

    /// `DefaultProjectNameCard` -- `defaultProjectNameTemplate`.
    fn render_project_name(&self, _window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let stored = self
            .settings
            .default_project_name_template
            .clone()
            .unwrap_or_else(|| DEFAULT_PROJECT_NAME_TEMPLATE.to_string());
        let draft = self.project_name.clone();
        let save_disabled = draft.is_empty() || draft == stored || draft.chars().count() <= 3;
        let reset_disabled = draft == DEFAULT_PROJECT_NAME_TEMPLATE
            && self.settings.default_project_name_template.is_none();

        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(self.button(
                "project-name-reset",
                (ui::ButtonVariant::Gray, None),
                tr::common::reset(),
                reset_disabled,
                cx,
                |this, _window, cx| {
                    this.settings.default_project_name_template = None;
                    this.project_name = DEFAULT_PROJECT_NAME_TEMPLATE.to_string();
                    let input = this.project_name_input.clone();
                    input.update(cx, |input, cx| {
                        input.set_text(DEFAULT_PROJECT_NAME_TEMPLATE, cx)
                    });
                    this.write("defaultProjectNameTemplate", Value::Null, cx);
                },
            ))
            .child(self.button(
                "project-name-save",
                (ui::ButtonVariant::Dark, None),
                tr::common::save(),
                save_disabled,
                cx,
                |this, _window, cx| {
                    let template = this.project_name.clone();
                    this.settings.default_project_name_template = Some(template.clone());
                    this.write("defaultProjectNameTemplate", Value::String(template), cx);
                },
            ))
            .into_any_element();

        let placeholder_rows: Vec<(&str, &str, &str)> = vec![
            (
                tr::settings::general::project_name::placeholders::recording_mode(),
                "{recording_mode}",
                tr::settings::general::project_name::placeholders::recording_mode_values(),
            ),
            (
                "",
                "{mode}",
                tr::settings::general::project_name::placeholders::mode_values(),
            ),
            (
                tr::settings::general::project_name::placeholders::target(),
                "{target_kind}",
                tr::settings::general::project_name::placeholders::target_kind_values(),
            ),
            (
                "",
                "{target_name}",
                tr::settings::general::project_name::placeholders::target_name_values(),
            ),
            (
                tr::settings::general::project_name::placeholders::date_time(),
                "{date}",
                tr::settings::general::project_name::placeholders::date_values(),
            ),
            (
                "",
                "{time}",
                tr::settings::general::project_name::placeholders::time_values(),
            ),
            (
                tr::settings::general::project_name::placeholders::random(),
                "{random}",
                tr::settings::general::project_name::placeholders::random_values(),
            ),
        ];

        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.text_field(Field::ProjectName, cx))
            .child(
                // The live preview box. The Tauri card renders
                // `commands.formatProjectName(...)`; ours formats the six
                // literal placeholders (see `format_project_name`).
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .border_dashed()
                    .border_1()
                    .border_color(theme.settings_border())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme.settings_muted())
                            .child(format_project_name(&draft)),
                    ),
            )
            .child(
                div()
                    .id("placeholders-trigger")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .text_color(theme.settings_muted())
                    .child(
                        svg()
                            .path("icons/chevron-down.svg")
                            .size(px(14.))
                            .text_color(theme.settings_muted()),
                    )
                    .child(tr::settings::general::project_name::available_placeholders())
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.toggle_placeholders(cx);
                    })),
            )
            // Mounted while open *and* while animating shut, so the reveal
            // has something to collapse; unmounted once settled closed, or
            // the parent's `gap-3` would leave a 12px hole under the
            // trigger.
            .when(
                self.placeholders.is_open() || self.placeholders.is_animating(),
                |this| {
                    let (height, _) = self.placeholders.height_for(std::time::Instant::now());
                    this.child(
                        ui::Collapsible::new(height, self.placeholders.measure_cell()).content(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .text_size(px(12.))
                                .children(placeholder_rows.into_iter().map(
                                    |(heading, code, meaning)| {
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.))
                                            .when(!heading.is_empty(), |this| {
                                                this.child(
                                                    div()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(heading.to_string()),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(6.))
                                                    .child(
                                                        div()
                                                            .px(px(6.))
                                                            .py(px(2.))
                                                            .rounded(px(6.))
                                                            .bg(theme.settings_fill())
                                                            .text_size(px(11.))
                                                            .child(code.to_string()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_color(theme.settings_muted())
                                                            .child(format!("-> {meaning}")),
                                                    ),
                                            )
                                    },
                                )),
                        ),
                    )
                },
            );

        self.section(
            tr::settings::general::project_name::title(),
            Some(tr::settings::general::project_name::description()),
            Some(right),
            vec![self.card(true).child(body).into_any_element()],
        )
    }

    /// `ExcludedWindowsCard` -- `excludedWindows`.
    fn render_excluded_windows(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let missing = self.missing_default_exclusions();

        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(self.button(
                "exclusions-reset",
                (ui::ButtonVariant::Gray, None),
                tr::common::reset(),
                false,
                cx,
                |this, _window, cx| {
                    this.write_excluded(store::default_excluded_windows(), cx);
                },
            ))
            .child(
                self.button(
                    "exclusions-add",
                    (ui::ButtonVariant::Dark, Some("icons/plus.svg")),
                    tr::common::add(),
                    self.windows.is_empty(),
                    cx,
                    |_, _, _| {},
                )
                .on_click(cx.listener(
                    |this, event: &gpui::ClickEvent, window, cx| {
                        if !this.windows.is_empty() {
                            this.open_menu(MenuKind::AddWindow, event.position(), window, cx);
                        }
                    },
                )),
            )
            .into_any_element();

        let chips = if self.settings.excluded_windows.is_empty() {
            div()
                .text_size(px(12.))
                .text_color(theme.settings_muted())
                .child(tr::settings::general::excluded_windows::empty())
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(8.))
                .children(self.settings.excluded_windows.iter().enumerate().map(
                    |(index, entry)| {
                        let secondary = entry.secondary_label().map(str::to_string);
                        div()
                            // `flex gap-2 items-center pr-1 pl-3 py-1.5
                            //  rounded-full border bg-gray-3 border-gray-4`
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .pl(px(12.))
                            .pr(px(4.))
                            .py(px(6.))
                            .rounded_full()
                            .bg(theme.settings_fill())
                            .border_1()
                            .border_color(theme.settings_border())
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .child(entry.primary_label().to_string()),
                                    )
                                    .children(secondary.map(|label| {
                                        div()
                                            .text_size(px(10.))
                                            .text_color(theme.settings_muted())
                                            .child(label)
                                    })),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("exclusion-{index}")))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(20.))
                                    .rounded_full()
                                    .child(
                                        svg()
                                            .path("icons/x.svg")
                                            .size(px(12.))
                                            .text_color(theme.settings_muted()),
                                    )
                                    .hover(|style| style.bg(theme.settings_selection()))
                                    .on_click(cx.listener(move |this, _, _window, cx| {
                                        let mut next = this.settings.excluded_windows.clone();
                                        if index < next.len() {
                                            next.remove(index);
                                        }
                                        this.write_excluded(next, cx);
                                    })),
                            )
                    },
                ))
                .into_any_element()
        };

        let mut card = self.card(true).flex().flex_col();
        if !missing.is_empty() {
            let names = missing
                .iter()
                .map(|entry| entry.primary_label().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let missing_title = tr::settings::general::excluded_windows::missing_title();
            let missing_body = tr::settings::general::excluded_windows::missing_body(names);
            card = card.child(
                // `mb-3 rounded-lg border border-amber-6 bg-amber-3/30 px-3 py-2.5`
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(8.))
                    .mb(px(12.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(Hsla::from(theme.amber_6))
                    .bg(Theme::with_alpha(theme.amber_3, 0.3))
                    .child(
                        svg()
                            .path("icons/triangle-alert.svg")
                            .size(px(16.))
                            .flex_shrink_0()
                            .mt(px(2.))
                            .text_color(Hsla::from(theme.amber_11)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .text_color(Hsla::from(theme.amber_11))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(missing_title),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .line_height(px(14.))
                                    .child(missing_body),
                            ),
                    )
                    .child(self.button(
                        "exclusions-restore",
                        (ui::ButtonVariant::Gray, None),
                        tr::settings::general::excluded_windows::restore(),
                        false,
                        cx,
                        |this, _window, cx| {
                            this.write_excluded(store::default_excluded_windows(), cx);
                        },
                    )),
            );
        }

        self.section(
            tr::settings::general::excluded_windows::title(),
            Some(tr::settings::general::excluded_windows::description()),
            Some(right),
            vec![card.child(chips).into_any_element()],
        )
    }

    /// `UpdatesSection` -- `updateChannel`.
    fn render_updates(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings.update_channel;
        let current_policy = self.settings.update_download_policy;
        let description = UPDATE_CHANNEL_DESCRIPTIONS
            .iter()
            .find(|(channel, _)| *channel == current)
            .map(|(_, description)| description())
            .unwrap_or_default();

        let policy = self.segmented_raw(
            "update-download-policy",
            vec![
                ui::SegmentOption::new(
                    tr::settings::general::updates::download_policy::auto(),
                    current_policy == UpdateDownloadPolicy::Auto,
                ),
                ui::SegmentOption::new(
                    tr::settings::general::updates::download_policy::manual(),
                    current_policy == UpdateDownloadPolicy::Manual,
                ),
                ui::SegmentOption::new(
                    tr::settings::general::updates::download_policy::never(),
                    current_policy == UpdateDownloadPolicy::Never,
                ),
            ],
            cx,
            |this, index, cx| {
                let value = match index {
                    0 => UpdateDownloadPolicy::Auto,
                    1 => UpdateDownloadPolicy::Manual,
                    _ => UpdateDownloadPolicy::Never,
                };
                if this.settings.update_download_policy == value {
                    return;
                }
                this.settings.update_download_policy = value;
                this.write_enum("updateDownloadPolicy", value, cx);
                crate::updates::update_download_policy_changed(value, cx);
            },
        );
        let channel =
            self.segmented::<UpdateChannel>("update-channel", current, cx, |this, value, cx| {
                if this.settings.update_channel == value {
                    return;
                }
                this.settings.update_channel = value;
                this.write_enum("updateChannel", value, cx);
                crate::updates::update_channel_changed(this.settings.update_channel, cx);
            });
        let body = div()
            .flex()
            .flex_col()
            .child(self.setting_row(
                tr::settings::general::updates::download_policy::label(),
                Some(tr::settings::general::updates::download_policy::description()),
                policy.into_any_element(),
            ))
            .child(ui::Card::settings_divider(&theme))
            .child(self.setting_row(
                tr::settings::general::updates::channel::label(),
                Some(tr::settings::general::updates::channel::description()),
                channel.into_any_element(),
            ))
            .child(
                div().px(px(12.)).pb(px(12.)).child(
                    self.note_box()
                        .child(div().text_size(px(12.)).child(description))
                        .when(current == UpdateChannel::Nightly, |this| {
                            this.child(
                                div()
                                    .text_size(px(11.))
                                    .line_height(px(15.))
                                    .text_color(theme.settings_muted())
                                    .child(tr::settings::general::updates::nightly_switch_back()),
                            )
                        }),
                ),
            );

        self.section(
            tr::settings::general::updates::title(),
            Some(tr::settings::general::updates::description()),
            None,
            vec![self.card(false).child(body).into_any_element()],
        )
    }

    /// `ServerURLSetting` -- `serverUrl`.
    fn render_self_host(&self, _window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stored = self.settings.server_url.clone();
        let draft = self.server_url.clone();

        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .child(tr::settings::general::self_host::server_url()),
                    )
                    .child(self.text_field(Field::ServerUrl, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.))
                    .child(self.button(
                        "server-url-reset",
                        (ui::ButtonVariant::Gray, None),
                        tr::common::reset_to_default(),
                        stored == DEFAULT_SERVER_URL && draft == DEFAULT_SERVER_URL,
                        cx,
                        |this, window, cx| {
                            if this.settings.server_url == DEFAULT_SERVER_URL {
                                this.server_url = DEFAULT_SERVER_URL.to_string();
                                let input = this.server_url_input.clone();
                                input
                                    .update(cx, |input, cx| input.set_text(DEFAULT_SERVER_URL, cx));
                                cx.notify();
                                return;
                            }
                            this.confirm_server_url(DEFAULT_SERVER_URL.to_string(), window, cx);
                        },
                    ))
                    .child(self.button(
                        "server-url-update",
                        (ui::ButtonVariant::Dark, None),
                        tr::settings::general::self_host::update(),
                        stored == draft,
                        cx,
                        |this, window, cx| {
                            let value = this.server_url.clone();
                            this.confirm_server_url(value, window, cx);
                        },
                    )),
            );

        self.section(
            tr::settings::general::self_host::title(),
            Some(tr::settings::general::self_host::description()),
            None,
            vec![self.card(true).child(body).into_any_element()],
        )
    }

    fn confirm_server_url(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(origin) = origin_of(&value) else {
            return;
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &tr::settings::general::self_host::confirm_change(&origin),
            None,
            &[
                gpui::PromptButton::ok(tr::common::ok()),
                gpui::PromptButton::cancel(tr::common::cancel()),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.ok() != Some(0) {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                if !this.clear_local_auth(window, cx) {
                    return;
                }
                SignIn::global(cx).update(cx, |sign_in, cx| sign_in.cancel(cx));
                this.settings.server_url = origin.clone();
                this.server_url = origin.clone();
                let input = this.server_url_input.clone();
                input.update(cx, |input, cx| input.set_text(origin.clone(), cx));
                this.write("serverUrl", Value::String(origin), cx);
            })
            .ok();
        })
        .detach();
    }

    /// How far back the capture history band looks.
    fn render_capture_history(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.section(
            tr::settings::capture_history::title(),
            None,
            None,
            vec![
                self.rows(vec![
                    self.setting_row(
                        tr::settings::capture_history::keep_label(),
                        Some(crate::capture_history::settings_help()),
                        self.select(
                            "capture-history-keep",
                            crate::capture_history::keep().label(),
                            MenuKind::CaptureHistoryKeep,
                            cx,
                        )
                        .into_any_element(),
                    ),
                ])
                .into_any_element(),
            ],
        )
    }

    /// "Other": the reset button turns the confirms that were set
    /// to "Don't ask for confirmation" back on.
    fn render_other(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let control = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(10.))
            .when(self.warnings_reset.is_some(), |row| {
                row.child(
                    div()
                        .id("reset-warning-dialogs-done")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(12.))
                        .text_color(theme.settings_muted())
                        .child(
                            svg()
                                .path("icons/check.svg")
                                .size(px(12.))
                                .text_color(theme.settings_muted()),
                        )
                        .child(tr::settings::capture_history::reset_warnings_done()),
                )
            })
            .child(self.button(
                "reset-warning-dialogs",
                (ui::ButtonVariant::Gray, None),
                tr::settings::capture_history::reset_warnings_button(),
                false,
                cx,
                |this, _, cx| {
                    if !crate::screenshot_wiring::reset_warning_dialogs() {
                        tracing::error!("resetting warning dialogs failed");
                        return;
                    }
                    this.warnings_reset = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_secs(2)).await;
                        this.update(cx, |this, cx| {
                            this.warnings_reset = None;
                            cx.notify();
                        })
                        .ok();
                    }));
                    cx.notify();
                },
            ));
        self.section(
            tr::settings::capture_history::other_title(),
            None,
            None,
            vec![
                self.rows(vec![self.setting_row(
                    tr::settings::capture_history::reset_warnings_label(),
                    Some(tr::settings::capture_history::reset_warnings_description()),
                    control.into_any_element(),
                )])
                .into_any_element(),
            ],
        )
    }

    /// `TelemetryCard` -- `enableTelemetry`, and streaming mode.
    fn render_privacy(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.section(
            tr::settings::general::privacy::title(),
            None,
            None,
            vec![
                self.rows(vec![
                    self.setting_row(
                        tr::settings::general::privacy::telemetry::label(),
                        Some(tr::settings::general::privacy::telemetry::description()),
                        self.toggle(
                            "telemetry",
                            tr::settings::general::privacy::telemetry::label(),
                            self.settings.enable_telemetry,
                            cx,
                            |this, cx| {
                                this.settings.enable_telemetry = !this.settings.enable_telemetry;
                                let value = this.settings.enable_telemetry;
                                this.write_bool("enableTelemetry", value, cx);
                            },
                        )
                        .into_any_element(),
                    ),
                    self.setting_row(
                        tr::settings::general::privacy::streaming_mode::label(),
                        Some(tr::settings::general::privacy::streaming_mode::description()),
                        self.toggle(
                            "streaming-mode",
                            tr::settings::general::privacy::streaming_mode::label(),
                            crate::streaming_mode::enabled(),
                            cx,
                            |this, cx| {
                                let on = !crate::streaming_mode::enabled();
                                this.settings.streaming_mode = on;
                                cx.defer(move |cx| crate::streaming_mode::set(on, cx));
                                cx.notify();
                            },
                        )
                        .into_any_element(),
                    ),
                ])
                .into_any_element(),
            ],
        )
    }

    // -- Primitives (Setting.tsx) -----------------------------------------

    /// `<Section>`: `space-y-2.5`, header `flex justify-between items-end
    /// gap-3 px-1`, title `text-sm font-semibold tracking-tight`, description
    /// `text-xs leading-relaxed text-gray-10`.
    pub(crate) fn section(
        &self,
        title: &'static str,
        description: Option<&'static str>,
        right: Option<gpui::AnyElement>,
        children: Vec<gpui::AnyElement>,
    ) -> ui::Section {
        ui::Section::settings(&self.theme, title, description, right, children)
    }

    /// `<SectionCard>` -- [`ui::Card::settings`].
    pub(crate) fn card(&self, padded: bool) -> gpui::Div {
        ui::Card::settings(&self.theme, padded)
    }

    /// `<SectionRows>`: the same card with `divide-y divide-gray-3`.
    pub(crate) fn rows(&self, children: Vec<gpui::AnyElement>) -> gpui::Div {
        ui::Card::settings_rows(&self.theme, children)
    }

    /// `<SettingItem>` -- [`ui::SettingRow`].
    pub(crate) fn setting_row(
        &self,
        label: &'static str,
        description: Option<&'static str>,
        control: gpui::AnyElement,
    ) -> gpui::AnyElement {
        ui::SettingRow::settings(&self.theme, label, description, control).into_any_element()
    }

    /// The grey explanation box under the two segmented controls:
    /// `flex flex-col gap-1.5 px-3 py-2.5 rounded-lg bg-gray-3`.
    pub(crate) fn note_box(&self) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(self.theme.settings_fill())
    }

    /// `<Toggle size="sm">` on the settings material -- [`ui::Toggle::settings`].
    pub(crate) fn toggle(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        checked: bool,
        cx: &mut Context<Self>,
        on_change: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> ui::Toggle {
        ui::Toggle::settings(&self.theme, id, checked)
            .label(label)
            .on_click(cx.listener(move |this, _, _window, cx| on_change(this, cx)))
    }

    /// `SelectSettingItem`'s button -- [`ui::Select::settings`], opening the
    /// in-window stand-in for `Menu.popup()`.
    pub(crate) fn select(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        kind: MenuKind,
        cx: &mut Context<Self>,
    ) -> ui::Select {
        ui::Select::settings(&self.theme, id, label).on_click(cx.listener(
            move |this, event: &gpui::ClickEvent, window, cx| {
                this.open_menu(kind, event.position(), window, cx);
            },
        ))
    }

    /// `SegmentedControl` over a [`SettingsEnum`].
    fn segmented<T: SettingsEnum>(
        &self,
        id: &'static str,
        current: T,
        cx: &mut Context<Self>,
        on_change: impl Fn(&mut Self, T, &mut Context<Self>) + Clone + 'static,
    ) -> ui::SegmentedControl {
        self.segmented_raw(
            id,
            T::ALL
                .iter()
                .map(|value| ui::SegmentOption::new(value.label(), *value == current))
                .collect(),
            cx,
            move |this, index, cx| {
                if let Some(value) = ui::option_at(T::ALL, index) {
                    on_change(this, value, cx);
                }
            },
        )
    }

    /// [`ui::SegmentedControl::settings`].
    fn segmented_raw(
        &self,
        id: &'static str,
        options: Vec<ui::SegmentOption>,
        cx: &mut Context<Self>,
        on_change: impl Fn(&mut Self, usize, &mut Context<Self>) + Clone + 'static,
    ) -> ui::SegmentedControl {
        ui::SegmentedControl::settings(&self.theme, id, options).on_select(
            cx.listener(move |this, index: &usize, _window, cx| on_change(this, *index, cx)),
        )
    }

    /// `<Button size="sm">` under the settings material -- [`ui::Button::settings`].
    pub(crate) fn button(
        &self,
        id: impl Into<gpui::ElementId>,
        style: (ui::ButtonVariant, Option<&'static str>),
        label: impl Into<SharedString>,
        disabled: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> ui::Button {
        let (variant, icon) = style;
        let mut button = ui::Button::settings(&self.theme, id, variant, ui::ButtonSize::Sm)
            .label(label)
            .disabled_settings(&self.theme, disabled);
        if let Some(icon) = icon {
            button = button.icon(icon);
        }
        button.on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
    }

    /// The General page's two inputs -- [`ui::TextInput::settings`], `<Input>`'s
    /// `h-8 rounded-lg bg-gray-2 px-2 text-xs` re-filled from the settings
    /// material.
    ///
    /// The drafts stay on this window because the *commit* is the Save /
    /// Update button, exactly as it is in the Tauri card -- neither `<input>`
    /// there binds `onKeyDown`, so Return does nothing in either app. What the
    /// window still owns is what Escape means, which is "revert to what is
    /// stored".
    fn text_field(&self, field: Field, cx: &mut Context<Self>) -> gpui::Div {
        let (id, input) = match field {
            Field::ProjectName => ("project-name-input", &self.project_name_input),
            Field::ServerUrl => ("server-url-input", &self.server_url_input),
            // Drawn by the Recordings page itself, as a search field.
            Field::RecordingsSearch => ("recordings-search", &self.recordings.search_input),
            Field::ScreenshotsSearch => ("screenshots-search", &self.screenshots.search_input),
        };
        let _ = cx;
        div().child(ui::TextInput::settings(&self.theme, id, input))
    }

    /// Both fields' events. The draft mirrors the field so the Save/Update
    /// buttons' enablement keeps reading a plain `String`.
    fn on_field_event(
        &mut self,
        field: Field,
        input: Entity<ui::TextInputState>,
        event: &ui::TextInputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            ui::TextInputEvent::Changed => {
                let value = input.read(cx).text().to_string();
                match field {
                    Field::ProjectName => self.project_name = value,
                    Field::ServerUrl => self.server_url = value,
                    Field::RecordingsSearch => {
                        self.recordings.search = value;
                        // `createEffect(() => { activeTab(); trimmedSearch();
                        //  setVisibleCount(PAGE_SIZE) })`.
                        self.recordings.visible_count = RECORDINGS_PAGE_SIZE;
                    }
                    Field::ScreenshotsSearch => {
                        self.screenshots.search = value;
                        self.screenshots.visible_count = RECORDINGS_PAGE_SIZE;
                    }
                }
                cx.notify();
            }
            // `onKeyDown`: Escape clears the field, and *only* when there is
            // something in it -- `if (event.key === "Escape" && search())`.
            // With the field empty the key is not even preventDefault'd.
            ui::TextInputEvent::Cancelled
                if field == Field::RecordingsSearch && !self.recordings.search.is_empty() =>
            {
                self.recordings.search.clear();
                self.recordings.visible_count = RECORDINGS_PAGE_SIZE;
                input.update(cx, |input, cx| input.set_text("", cx));
                cx.notify();
            }
            ui::TextInputEvent::Cancelled
                if field == Field::ScreenshotsSearch && !self.screenshots.search.is_empty() =>
            {
                self.screenshots.search.clear();
                self.screenshots.visible_count = RECORDINGS_PAGE_SIZE;
                input.update(cx, |input, cx| input.set_text("", cx));
                cx.notify();
            }
            ui::TextInputEvent::Cancelled => {
                // Revert to what is stored, the way leaving the field without
                // saving does.
                let stored = match field {
                    Field::ProjectName => self
                        .settings
                        .default_project_name_template
                        .clone()
                        .unwrap_or_else(|| DEFAULT_PROJECT_NAME_TEMPLATE.to_string()),
                    Field::ServerUrl => self.settings.server_url.clone(),
                    // Taken by the guarded arm above; nothing is "stored" for
                    // the search field.
                    Field::RecordingsSearch | Field::ScreenshotsSearch => return,
                };
                match field {
                    Field::ProjectName => self.project_name = stored.clone(),
                    Field::ServerUrl => self.server_url = stored.clone(),
                    Field::RecordingsSearch | Field::ScreenshotsSearch => return,
                }
                input.update(cx, |input, cx| input.set_text(stored, cx));
                cx.notify();
            }
            _ => {}
        }
    }

    /// `<Slider minValue={1} maxValue={4.5} step={0.1}>`: a `h-[0.3rem]`
    /// `bg-gray-4` track with a `bg-blue-9` fill and a `size-4` thumb.
    fn render_zoom_slider(&self, value: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let fraction = ((value - ZOOM_MIN) / (ZOOM_MAX - ZOOM_MIN)).clamp(0., 1.);

        ui::Slider::new("zoom-slider", fraction, self.slider_track.clone())
            .flex()
            .track(px(5.), theme.settings_fill())
            .fill(Hsla::from(theme.blue_9))
            .thumb(
                px(16.),
                if theme.is_dark() {
                    Hsla::from(theme.gray_12)
                } else {
                    Hsla::from(theme.gray_1)
                },
                Some(theme.settings_border()),
            )
            // Transcribed, not corrected: the thumb sits half a pixel high of
            // centre over the 5px track.
            .thumb_top(px(-6.))
            .on_drag_start(
                cx.listener(|this, event: &gpui::MouseDownEvent, _window, cx| {
                    this.slider_dragging = true;
                    this.set_zoom_from(event.position, cx);
                }),
            )
    }

    /// While the button is held the whole window takes the mouse, so a drag
    /// that leaves the 164px track keeps updating -- what `KSlider` gets from
    /// pointer capture.
    fn render_slider_drag_layer(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.slider_dragging {
            return None;
        }
        Some(
            ui::Slider::drag_layer(
                "zoom-slider-drag",
                cx.listener(|this, event: &gpui::MouseMoveEvent, _window, cx| {
                    this.set_zoom_from(event.position, cx);
                }),
                cx.listener(|this, _, _window, cx| {
                    this.slider_dragging = false;
                    // `onChangeEnd` -- the store write happens once, at the
                    // end of the drag.
                    let value = this.settings.new_zoom_amount();
                    this.write(
                        "defaultZoomAmount",
                        Value::from(f64::from(ui::snap_to_step(value, ZOOM_MIN, ZOOM_MAX, 0.1))),
                        cx,
                    );
                }),
            )
            .into_any_element(),
        )
    }

    fn set_zoom_from(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        // `step={0.1}`
        let Some(value) =
            ui::slider_value_at(&self.slider_track, position, ZOOM_MIN, ZOOM_MAX, 0.1)
        else {
            return;
        };
        if self.settings.default_zoom_amount != Some(value) {
            self.settings.default_zoom_amount = Some(value);
            cx.notify();
        }
    }

    // -- The stand-in for `Menu.popup()` -----------------------------------

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.menu.as_ref()?;
        let kind = menu.kind;
        let items = self.menu_items(kind);

        Some(
            ui::Menu::settings(&self.theme, "settings-menu", items, &menu.state)
                .on_select(cx.listener(move |this, index: &usize, window, cx| {
                    this.choose(kind, *index, window, cx);
                }))
                .on_dismiss(cx.listener(|this, _, _window, cx| {
                    this.menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

/// `minValue={1} maxValue={4.5}` on the zoom slider.
const ZOOM_MIN: f32 = 1.;
const ZOOM_MAX: f32 = 4.5;

/// `new URL(v).origin` -- the Tauri handler normalises the typed URL to its
/// origin before storing it, and throws (leaving the setting alone) when it
/// does not parse.
fn origin_of(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

/// The preview under the project-name template.
///
/// `commands.formatProjectName` is `recording::format_project_name`, which
/// also understands `{moment:<format>}` and custom `{date:...}` / `{time:...}`
/// formats through a moment-to-chrono translation. Only the six literal
/// placeholders the card documents are substituted here (README deviation);
/// anything else is left in the string, which is what an unknown placeholder
/// does there too.
fn format_project_name(template: &str) -> String {
    // The card previews a Safari window recorded in Instant mode, at 09:41 on
    // today's date -- `DefaultProjectNameCard`'s `datetime`.
    let now = chrono::Local::now();
    let date = now.format("%Y-%m-%d").to_string();
    template
        .replace("{recording_mode}", "Instant")
        .replace("{mode}", "instant")
        .replace("{target_kind}", "Window")
        .replace("{target_name}", "Safari")
        .replace("{date}", &date)
        .replace("{time}", "09:41 AM")
}

/// Only macOS has a Dock to show Cap in: elsewhere the activation policy
/// is a no-op, so the toggle would change nothing.
fn shows_dock_row() -> bool {
    cfg!(target_os = "macos")
}

/// Linux always hides the main window when a recording starts: its
/// clean-capture flow depends on it, so "Minimise" would change nothing.
fn shows_main_window_start_row() -> bool {
    cfg!(any(target_os = "macos", windows))
}

mod screenshot_output_page;
mod annotate_page;

/// Pairs each listed screenshot with the image its row already had, when that
/// image is of the same thumbnail file and version (an edit saved since makes
/// it another file, or the same file at another version). The images not kept
/// come back to be dropped.
fn reuse_screenshot_images<T>(
    previous: Vec<(ScreenshotItem, T)>,
    items: Vec<ScreenshotItem>,
) -> (Vec<(ScreenshotItem, Option<T>)>, Vec<T>) {
    let mut previous: std::collections::HashMap<PathBuf, (ScreenshotItem, T)> = previous
        .into_iter()
        .map(|(item, image)| (item.path.clone(), (item, image)))
        .collect();
    let mut unused = Vec::new();
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let image = match previous.remove(&item.path) {
            Some((before, image))
                if library::screenshot_thumbnail_is_current(&item, Some(&before), true, false) =>
            {
                Some(image)
            }
            Some((_, image)) => {
                unused.push(image);
                None
            }
            None => None,
        };
        rows.push((item, image));
    }
    unused.extend(previous.into_values().map(|(_, image)| image));
    (rows, unused)
}

#[cfg(test)]
mod server_change_tests;

mod capture_section;

const BITRATE_SLIDER_MIN: f32 = store::MIN_STUDIO_VIDEO_BITRATE_MBPS as f32;
const BITRATE_SLIDER_MAX: f32 = store::MAX_STUDIO_VIDEO_BITRATE_MBPS as f32;

fn bitrate_fraction(mbps: u32) -> f32 {
    ((mbps as f32 / BITRATE_SLIDER_MIN).ln() / (BITRATE_SLIDER_MAX / BITRATE_SLIDER_MIN).ln())
        .clamp(0., 1.)
}

fn bitrate_mbps_at(fraction: f32) -> u32 {
    let mbps = BITRATE_SLIDER_MIN * (BITRATE_SLIDER_MAX / BITRATE_SLIDER_MIN).powf(fraction);
    (mbps.round() as u32).clamp(
        store::MIN_STUDIO_VIDEO_BITRATE_MBPS,
        store::MAX_STUDIO_VIDEO_BITRATE_MBPS,
    )
}


/// Linux names the tray plainly when the desktop has none (GNOME without
/// the AppIndicator extension), so a missing icon is never a mystery.
fn linux_tray_description(cx: &gpui::App) -> &'static str {
    #[cfg(target_os = "linux")]
    if crate::tray::host_shown(cx) == Some(false) {
        return tr::settings::general::app::menu_bar_icon::description_linux_no_tray();
    }
    let _ = cx;
    tr::settings::general::app::menu_bar_icon::description_linux()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excluded_windows_shows_only_where_the_recorder_honours_it() {
        let mut rendered = false;
        let section = excluded_windows_section(|| rendered = true);
        assert_eq!(section.is_some(), !cfg!(target_os = "linux"));
        assert_eq!(
            rendered,
            !cfg!(target_os = "linux"),
            "Linux never builds the section"
        );
    }

    #[test]
    fn a_screenshot_row_keeps_its_image_only_for_the_same_thumbnail() {
        let shot = |thumbnail: &str, version: u128| ScreenshotItem {
            path: PathBuf::from("/s/a.cap/original.png"),
            hdr_original: None,
            bundle: PathBuf::from("/s/a.cap"),
            pretty_name: "a".into(),
            sort_time_millis: 0.,
            thumbnail: Some(PathBuf::from(thumbnail)),
            thumbnail_version: Some(version),
        };
        let original = shot("/s/a.cap/original.png", 1);
        let gone = ScreenshotItem {
            path: PathBuf::from("/s/b.cap/original.png"),
            bundle: PathBuf::from("/s/b.cap"),
            ..original.clone()
        };

        let (rows, unused) = reuse_screenshot_images(
            vec![(original.clone(), 1), (gone, 2)],
            vec![original.clone()],
        );
        assert_eq!(
            rows,
            vec![(original.clone(), Some(1))],
            "the same file keeps its image"
        );
        assert_eq!(
            unused,
            vec![2],
            "a capture no longer listed drops its image"
        );

        let edited = shot("/s/a.cap/edited.png", 3);
        let (rows, unused) =
            reuse_screenshot_images(vec![(original.clone(), 1)], vec![edited.clone()]);
        assert_eq!(
            rows,
            vec![(edited.clone(), None)],
            "Done's edit is decoded afresh"
        );
        assert_eq!(unused, vec![1]);

        let edited_again = shot("/s/a.cap/edited.png", 4);
        let (rows, unused) = reuse_screenshot_images(vec![(edited, 3)], vec![edited_again.clone()]);
        assert_eq!(
            rows,
            vec![(edited_again, None)],
            "a second Done is decoded afresh"
        );
        assert_eq!(unused, vec![3]);
    }

    #[test]
    fn the_dock_row_shows_only_where_it_does_something() {
        assert_eq!(shows_dock_row(), cfg!(target_os = "macos"));
        #[cfg(not(target_os = "macos"))]
        assert!(!crate::platform::set_activation_policy(true));
    }

    #[test]
    fn main_window_start_row_shows_only_where_minimise_works() {
        assert_eq!(shows_main_window_start_row(), !cfg!(target_os = "linux"));
    }

    fn offered(ceiling: FrameRateCeiling) -> Vec<StudioFrameRate> {
        frame_rate_options(ceiling).map(|(rate, _)| *rate).collect()
    }

    const MACOS: FrameRateCeiling = FrameRateCeiling {
        max_fps: 240,
        match_display: true,
    };
    const WINDOWS_AND_WAYLAND: FrameRateCeiling = FrameRateCeiling {
        max_fps: 120,
        match_display: true,
    };
    const X11: FrameRateCeiling = FrameRateCeiling {
        max_fps: 60,
        match_display: false,
    };

    #[test]
    fn each_platform_offers_only_the_rates_it_records() {
        use StudioFrameRate::{Fixed, MatchDisplay};
        assert_eq!(frame_rate_ceiling_for(240, false), MACOS);
        assert_eq!(frame_rate_ceiling_for(120, false), WINDOWS_AND_WAYLAND);
        assert_eq!(frame_rate_ceiling_for(120, true), X11);
        assert_eq!(
            offered(MACOS),
            vec![
                Fixed(24),
                Fixed(25),
                Fixed(30),
                Fixed(60),
                Fixed(120),
                Fixed(144),
                Fixed(165),
                Fixed(240),
                MatchDisplay,
            ]
        );
        assert_eq!(
            offered(WINDOWS_AND_WAYLAND),
            vec![
                Fixed(24),
                Fixed(25),
                Fixed(30),
                Fixed(60),
                Fixed(120),
                MatchDisplay
            ]
        );
        assert_eq!(
            offered(X11),
            vec![Fixed(24), Fixed(25), Fixed(30), Fixed(60)]
        );
        #[cfg(not(target_os = "linux"))]
        assert_eq!(
            frame_rate_ceiling(),
            if cfg!(target_os = "macos") {
                MACOS
            } else {
                WINDOWS_AND_WAYLAND
            }
        );
    }

    #[test]
    fn stored_rates_above_the_ceiling_show_as_the_ceiling() {
        use StudioFrameRate::{Fixed, MatchDisplay};
        for (stored, macos, windows_and_wayland, x11) in [
            (MatchDisplay, MatchDisplay, MatchDisplay, Fixed(60)),
            (Fixed(240), Fixed(240), Fixed(120), Fixed(60)),
            (Fixed(165), Fixed(165), Fixed(120), Fixed(60)),
            (Fixed(144), Fixed(144), Fixed(120), Fixed(60)),
            (Fixed(120), Fixed(120), Fixed(120), Fixed(60)),
            (Fixed(60), Fixed(60), Fixed(60), Fixed(60)),
            (Fixed(30), Fixed(30), Fixed(30), Fixed(30)),
        ] {
            for (ceiling, shown) in [
                (MACOS, macos),
                (WINDOWS_AND_WAYLAND, windows_and_wayland),
                (X11, x11),
            ] {
                assert_eq!(shown_frame_rate(stored, ceiling), shown, "{stored:?}");
                assert!(offered(ceiling).contains(&shown));
            }
        }
    }

    #[test]
    fn showing_a_stored_match_display_leaves_the_store_untouched() {
        let path = std::env::temp_dir().join(format!("cap-frame-rate-{}", store::new_uuid_v4()));
        let contents = r#"{"general_settings":{"maxFps":240,"maxFpsMatchDisplay":true}}"#;
        std::fs::write(&path, contents).unwrap();
        store::set_test_tauri_store_path(Some(path.clone()));
        let settings = GeneralSettings::load();
        assert_eq!(settings.studio_frame_rate(), StudioFrameRate::MatchDisplay);
        assert_eq!(
            shown_frame_rate(settings.studio_frame_rate(), X11),
            StudioFrameRate::Fixed(60)
        );
        assert_eq!(
            shown_frame_rate(settings.studio_frame_rate(), WINDOWS_AND_WAYLAND),
            StudioFrameRate::MatchDisplay
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
        store::set_test_tauri_store_path(None);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn bitrate_slider_reaches_every_whole_mbps_and_both_ends() {
        for mbps in store::MIN_STUDIO_VIDEO_BITRATE_MBPS..=store::MAX_STUDIO_VIDEO_BITRATE_MBPS {
            assert_eq!(bitrate_mbps_at(bitrate_fraction(mbps)), mbps);
        }
        assert_eq!(bitrate_mbps_at(0.), store::MIN_STUDIO_VIDEO_BITRATE_MBPS);
        assert_eq!(bitrate_mbps_at(1.), store::MAX_STUDIO_VIDEO_BITRATE_MBPS);
        assert_eq!(bitrate_fraction(0), 0.);
        assert_eq!(bitrate_fraction(9_999), 1.);
    }

    #[test]
    fn instant_resolution_labels_include_the_low_bandwidth_option() {
        for &(width, label, _) in INSTANT_RESOLUTION_TIERS {
            assert_eq!(instant_resolution_label(width), Some(label));
        }
        assert_eq!(instant_resolution_label(854), Some("480p"));
        assert_eq!(instant_resolution_label(0), None);
    }

    #[test]
    fn profile_request_identity_changes_when_same_user_signs_in_again() {
        let path =
            std::env::temp_dir().join(format!("cap-profile-session-{}", store::new_uuid_v4()));
        store::set_test_tauri_store_path(Some(path.clone()));
        assert!(store::set_auth(Some(serde_json::json!({
            "user_id": "user-1",
            "secret": { "api_key": "old-token" }
        }))));
        let old_request = signed_in_profile_session();
        assert!(store::set_auth(Some(serde_json::json!({
            "user_id": "user-1",
            "secret": { "api_key": "new-token" }
        }))));
        let new_request = signed_in_profile_session();
        assert_ne!(old_request, new_request);
        assert!(store::set_store_setting(
            GENERAL_SETTINGS,
            "serverUrl",
            Value::String("https://other.example.com".into()),
        ));
        assert_ne!(new_request, signed_in_profile_session());
        store::set_test_tauri_store_path(None);
        std::fs::remove_file(path).unwrap();
    }

    /// The sidebar list and its routes, which `showWindow({ Settings: { page } })`
    /// addresses by slug.
    #[test]
    fn every_page_round_trips_through_its_slug() {
        assert_eq!(Page::ALL.len(), 15);
        for page in Page::ALL {
            assert_eq!(Page::from_slug(page.slug()), Some(*page));
        }
        assert_eq!(Page::Shortcuts.slug(), "hotkeys");
        assert_eq!(Page::from_slug("nope"), None);
    }

    #[test]
    fn server_url_is_normalised_to_its_origin() {
        assert_eq!(
            origin_of("https://cap.example.com/dashboard?x=1"),
            Some("https://cap.example.com".to_string())
        );
        assert_eq!(
            origin_of("http://localhost:3000"),
            Some("http://localhost:3000".to_string())
        );
        // `new URL()` throws on these, and the handler never runs.
        assert_eq!(origin_of("cap.so"), None);
        assert_eq!(origin_of("ftp://cap.so"), None);
        assert_eq!(origin_of(""), None);
    }

    #[test]
    fn invalid_server_authorities_are_rejected_before_saving() {
        for value in [
            "https://cap.example.com:invalid",
            "https://cap.example.com:65536",
            "https://cap example.com",
            "http://[::1",
            "https://user@",
        ] {
            assert_eq!(origin_of(value), None, "{value}");
        }
    }

    #[test]
    fn server_origins_are_normalised_for_api_requests() {
        for (value, expected) in [
            ("https://cap.example.com/", "https://cap.example.com"),
            (
                "https://user:password@cap.example.com/dashboard?x=1#top",
                "https://cap.example.com",
            ),
            (" HTTPS://CAP.EXAMPLE.COM:443/ ", "https://cap.example.com"),
            ("http://localhost:3000/path", "http://localhost:3000"),
            ("http://[::1]:3000/path", "http://[::1]:3000"),
        ] {
            let origin = origin_of(value).expect(value);
            assert_eq!(origin, expected);
            assert!(reqwest::Url::parse(&format!("{origin}/api/desktop/feedback")).is_ok());
        }
    }

    #[test]
    fn account_name_matches_the_tauri_profile_fallbacks() {
        let mut profile = UserProfile {
            name: Some(" Taylor Example ".to_string()),
            email: Some("taylor@example.com".to_string()),
            image_url: None,
        };

        assert_eq!(account_name(false, Some(&profile)), "Click to sign in");
        assert_eq!(account_name(true, None), "Signed in");
        assert_eq!(account_name(true, Some(&profile)), "Taylor Example");

        profile.name = Some("  ".to_string());
        assert_eq!(account_name(true, Some(&profile)), "taylor@example.com");

        profile.email = None;
        assert_eq!(account_name(true, Some(&profile)), "Signed in");
    }

    #[test]
    fn cached_profile_must_belong_to_the_signed_in_user() {
        let cached = serde_json::json!({
            "userId": "user-1",
            "profile": {
                "name": "Taylor",
                "email": "taylor@example.com",
                "imageUrl": "https://example.com/profile.png"
            },
            "updatedAt": 1
        });
        let cached = cached.as_object().expect("cached profile object");

        assert_eq!(
            cached_user_profile(Some("user-1"), cached).and_then(|profile| profile.name),
            Some("Taylor".to_string())
        );
        assert!(cached_user_profile(Some("user-2"), cached).is_none());
        assert!(cached_user_profile(None, cached).is_none());
    }

    #[test]
    fn cached_profile_accepts_the_tauri_null_user_identity() {
        let cached = serde_json::json!({
            "userId": null,
            "profile": {
                "name": null,
                "email": "taylor@example.com",
                "imageUrl": null
            },
            "updatedAt": 1
        });
        let cached = cached.as_object().expect("cached profile object");

        assert_eq!(
            cached_user_profile(None, cached).and_then(|profile| profile.email),
            Some("taylor@example.com".to_string())
        );
        assert!(cached_user_profile(Some("user-1"), cached).is_none());
    }

    /// `coversDefaultExclusion`: the Reset button's "is this default already
    /// covered" test, which decides whether the amber warning shows.
    #[test]
    fn default_exclusions_are_covered_by_title() {
        let default = WindowExclusion {
            window_title: Some("Cap Camera".into()),
            ..Default::default()
        };
        assert!(covers_default_exclusion(&default, &default));
        assert!(covers_default_exclusion(
            &WindowExclusion {
                owner_name: Some("Cap".into()),
                window_title: Some("Cap Camera".into()),
                ..Default::default()
            },
            &default
        ));
        assert!(!covers_default_exclusion(
            &WindowExclusion {
                window_title: Some("Cap Settings".into()),
                ..Default::default()
            },
            &default
        ));
    }

    // -- The Recordings page ------------------------------------------------

    fn recording(name: &str, mode: RecordingMode) -> RecordingItem {
        RecordingItem {
            thumbnail_version: None,
            path: std::path::PathBuf::from(format!("/tmp/{name}.cap")),
            mode,
            status: crate::library::RecordingStatus::Complete,
            upload: None,
            clip_count: 1,
            pretty_name: name.to_string(),
            sharing: None,
            sort_time_millis: 0.,
            thumbnail: None,
            audio_only: false,
        }
    }

    /// `filteredRecordings()`: the tab first, then a case-insensitive substring
    /// of the *trimmed* query against `prettyName`.
    #[test]
    fn tabs_and_search_filter_the_list() {
        let items = [
            recording("Team standup", RecordingMode::Studio),
            recording("Bug repro", RecordingMode::Instant),
            recording("STANDUP notes", RecordingMode::Instant),
        ];
        let matching = |tab, query: &str| {
            items
                .iter()
                .filter(|item| matches_recording_filters(item, tab, &query.trim().to_lowercase()))
                .map(|item| item.pretty_name.as_str())
                .collect::<Vec<_>>()
        };

        assert_eq!(
            matching(RecordingsTab::All, ""),
            ["Team standup", "Bug repro", "STANDUP notes"]
        );
        assert_eq!(matching(RecordingsTab::Studio, ""), ["Team standup"]);
        assert_eq!(
            matching(RecordingsTab::Instant, ""),
            ["Bug repro", "STANDUP notes"]
        );
        // Case-insensitive, and whitespace-only is no filter at all.
        assert_eq!(
            matching(RecordingsTab::All, "standup"),
            ["Team standup", "STANDUP notes"]
        );
        assert_eq!(
            matching(RecordingsTab::All, "  "),
            ["Team standup", "Bug repro", "STANDUP notes"]
        );
        // The two filters compose.
        assert_eq!(
            matching(RecordingsTab::Instant, " STAND "),
            ["STANDUP notes"]
        );
        assert!(matching(RecordingsTab::Studio, "repro").is_empty());
    }

    /// `visibleRecordings()` / `hasMoreRecordings()` / the Load more step.
    #[test]
    fn pagination_pages_by_twenty_and_a_search_shows_everything() {
        assert_eq!(RECORDINGS_PAGE_SIZE, 20);

        // No search: capped at the visible count, with more to load.
        assert_eq!(visible_recordings_len(53, false, 20), 20);
        assert!(has_more_recordings(53, false, 20));
        assert_eq!(load_more_count(20, 53), 40);
        assert_eq!(visible_recordings_len(53, false, 40), 40);
        // The last page is short, and the button goes away with it.
        assert_eq!(load_more_count(40, 53), 53);
        assert_eq!(visible_recordings_len(53, false, 53), 53);
        assert!(!has_more_recordings(53, false, 53));
        // Fewer matches than a page.
        assert_eq!(visible_recordings_len(7, false, 20), 7);
        assert!(!has_more_recordings(7, false, 20));

        // An active search is never paginated.
        assert_eq!(visible_recordings_len(53, true, 20), 53);
        assert!(!has_more_recordings(53, true, 20));
    }

    #[test]
    fn visible_rows_follow_the_filter_and_the_page() {
        let all = visible_rows([true; 53], false, 20);
        assert_eq!(all.indices, (0..20).collect::<Vec<_>>());
        assert_eq!(all.matching, 53);

        let more = visible_rows([true; 53], false, load_more_count(20, 53));
        assert_eq!(more.indices, (0..40).collect::<Vec<_>>());
        let last = visible_rows([true; 53], false, load_more_count(40, 53));
        assert_eq!(last.indices, (0..53).collect::<Vec<_>>());

        // A tab or a search matches a subset, and the indices still address the
        // unfiltered rows.
        let every_third: Vec<bool> = (0..90).map(|index| index % 3 == 0).collect();
        let paged = visible_rows(every_third.iter().copied(), false, 20);
        assert_eq!(paged.indices, (0..60).step_by(3).collect::<Vec<_>>());
        assert_eq!(paged.matching, 30);
        let searched = visible_rows(every_third.iter().copied(), true, 20);
        assert_eq!(searched.indices, (0..90).step_by(3).collect::<Vec<_>>());
        assert_eq!(searched.matching, 30);

        let none = visible_rows([false; 5], true, 20);
        assert!(none.indices.is_empty());
        assert_eq!(none.matching, 0);
    }

    fn recording_row(index: usize, decoded: bool) -> RecordingRow {
        let mut item = recording(&format!("Recording {index}"), RecordingMode::Studio);
        item.thumbnail = Some(item.path.join("screenshots/display.jpg"));
        RecordingRow {
            size_bytes: None,
            item,
            thumbnail: None,
            thumbnail_stale: !decoded,
        }
    }

    #[test]
    fn only_visible_rows_are_queued_for_a_thumbnail_decode() {
        let rows: Vec<RecordingRow> = (0..500).map(|index| recording_row(index, false)).collect();
        let every_row: Vec<usize> = (0..rows.len()).collect();
        let before = pending_thumbnail_decodes(&rows, &every_row, RecordingRow::pending_thumbnail);
        let visible = visible_rows(rows.iter().map(|_| true), false, RECORDINGS_PAGE_SIZE);
        let after =
            pending_thumbnail_decodes(&rows, &visible.indices, RecordingRow::pending_thumbnail);
        println!(
            "decode jobs for a 500-row scan: every row {}, visible rows {}",
            before.len(),
            after.len()
        );
        assert_eq!(before.len(), 500);
        assert_eq!(
            after,
            (0..20)
                .map(|index| (index, rows[index].item.thumbnail.clone().unwrap()))
                .collect::<Vec<_>>()
        );

        let mut rows = rows;
        for row in &mut rows[..20] {
            row.thumbnail_stale = false;
        }
        let more = visible_rows(
            rows.iter().map(|_| true),
            false,
            load_more_count(RECORDINGS_PAGE_SIZE, 500),
        );
        let next: Vec<usize> =
            pending_thumbnail_decodes(&rows, &more.indices, RecordingRow::pending_thumbnail)
                .into_iter()
                .map(|(index, _)| index)
                .collect();
        assert_eq!(next, (20..40).collect::<Vec<_>>());

        // A search reaches past the first page in its own order.
        let query = "recording 49";
        let searched = visible_rows(
            rows.iter()
                .map(|row| matches_recording_filters(&row.item, RecordingsTab::All, query)),
            true,
            RECORDINGS_PAGE_SIZE,
        );
        let found: Vec<usize> =
            pending_thumbnail_decodes(&rows, &searched.indices, RecordingRow::pending_thumbnail)
                .into_iter()
                .map(|(index, _)| index)
                .collect();
        assert_eq!(found, [49].into_iter().chain(490..500).collect::<Vec<_>>());

        rows[30].item.thumbnail = None;
        assert!(
            pending_thumbnail_decodes(&rows, &[30], RecordingRow::pending_thumbnail).is_empty()
        );
    }

    #[test]
    fn only_unmeasured_visible_rows_are_queued_for_a_size() {
        let mut rows: Vec<RecordingRow> =
            (0..50).map(|index| recording_row(index, true)).collect();
        for row in &mut rows[..20] {
            row.size_bytes = Some(1024);
        }
        let visible = visible_rows(rows.iter().map(|_| true), false, RECORDINGS_PAGE_SIZE);
        let pending: Vec<PathBuf> =
            pending_thumbnail_decodes(&rows, &visible.indices, RecordingRow::pending_size)
                .into_iter()
                .map(|(_, path)| path)
                .collect();
        assert!(pending.is_empty());

        let more = visible_rows(
            rows.iter().map(|_| true),
            false,
            load_more_count(RECORDINGS_PAGE_SIZE, 50),
        );
        let pending: Vec<PathBuf> =
            pending_thumbnail_decodes(&rows, &more.indices, RecordingRow::pending_size)
                .into_iter()
                .map(|(_, path)| path)
                .collect();
        assert_eq!(
            pending,
            (20..40)
                .map(|index| rows[index].item.path.clone())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_changed_recording_drops_its_kept_size() {
        let mut previous = recording_row(0, true);
        previous.size_bytes = Some(1024);
        let unchanged = previous.item.clone();
        assert_eq!(kept_recording_size(Some(&previous), &unchanged), Some(1024));

        let mut edited = unchanged.clone();
        edited.thumbnail_version = Some(2);
        assert_eq!(kept_recording_size(Some(&previous), &edited), None);
        assert_eq!(kept_recording_size(None, &unchanged), None);

        // An in-progress recording keeps growing, so even an otherwise
        // unchanged row is measured again on every poll.
        let mut in_progress = unchanged.clone();
        in_progress.status = crate::library::RecordingStatus::InProgress;
        let mut previous_in_progress = recording_row(0, true);
        previous_in_progress.item = in_progress.clone();
        previous_in_progress.size_bytes = Some(1024);
        assert_eq!(
            kept_recording_size(Some(&previous_in_progress), &in_progress),
            None
        );

        let mut status_changed = unchanged.clone();
        status_changed.status = crate::library::RecordingStatus::NeedsRemux;
        assert_eq!(kept_recording_size(Some(&previous), &status_changed), None);

        let mut clip_added = unchanged.clone();
        clip_added.clip_count = 2;
        assert_eq!(kept_recording_size(Some(&previous), &clip_added), None);

        let mut audio_only = unchanged.clone();
        audio_only.audio_only = true;
        assert_eq!(kept_recording_size(Some(&previous), &audio_only), None);
    }

    #[test]
    fn standard_sizes_get_a_name_and_other_panels_do_not() {
        for ((width, height), name) in [
            ((1280, 720), Some("720p")),
            ((1920, 1080), Some("1080p")),
            ((2560, 1440), Some("1440p")),
            ((3840, 2160), Some("4K")),
            ((4096, 2160), Some("4K")),
            ((4096, 2304), Some("4K")),
            ((5120, 2880), Some("5K")),
            ((6016, 3384), Some("6K")),
            ((6144, 3456), Some("6K")),
            ((7680, 4320), Some("8K")),
            ((2160, 3840), Some("4K")),
            ((1080, 1920), Some("1080p")),
            ((3456, 2234), None),
            ((3024, 1964), None),
            ((2880, 1864), None),
            ((2560, 1664), None),
            ((1366, 768), None),
            ((1364, 766), None),
            ((1920, 1200), None),
            ((2560, 1600), None),
            ((3440, 1440), None),
            ((2560, 1080), None),
            ((5120, 1440), None),
            ((4096, 1152), None),
            ((3840, 1600), None),
            ((1600, 900), None),
            ((0, 0), None),
        ] {
            assert_eq!(resolution_name(width, height), name, "{width}x{height}");
        }
    }

    #[test]
    fn a_resolution_read_only_counts_as_a_change_when_the_value_differs() {
        let uhd = StudioResolution {
            width: 3840,
            height: 2160,
            several_displays: false,
        };
        let mut current = None;
        assert!(apply_studio_resolution(&mut current, Some(uhd)));
        assert_eq!(current, Some(uhd));
        assert!(!apply_studio_resolution(&mut current, Some(uhd)));
        assert_eq!(current, Some(uhd));
        let several = StudioResolution {
            several_displays: true,
            ..uhd
        };
        assert!(apply_studio_resolution(&mut current, Some(several)));
        assert_eq!(current, Some(several));
        assert!(apply_studio_resolution(&mut current, None));
        assert_eq!(current, None);
        assert!(!apply_studio_resolution(&mut current, None));
    }

    #[test]
    fn studio_resolution_shows_what_the_largest_display_records() {
        assert_eq!(studio_resolution(&[]), None);
        assert_eq!(studio_resolution(&[None]), None);
        assert_eq!(studio_resolution(&[Some((0, 0))]), None);
        assert_eq!(
            studio_resolution(&[Some((3456, 2234))]),
            Some(StudioResolution {
                width: 3456,
                height: 2234,
                several_displays: false,
            })
        );
        assert_eq!(
            studio_resolution(&[Some((5120, 2880))]),
            Some(StudioResolution {
                width: 4096,
                height: 2304,
                several_displays: false,
            })
        );
        assert_eq!(
            studio_resolution(&[Some((3024, 1964)), Some((3840, 2160)), None]),
            Some(StudioResolution {
                width: 3840,
                height: 2160,
                several_displays: true,
            })
        );
        assert_eq!(
            studio_resolution(&[None, Some((1920, 1080))]),
            Some(StudioResolution {
                width: 1920,
                height: 1080,
                several_displays: true,
            })
        );
        assert_eq!(
            studio_resolution(&[Some((3440, 1440)), Some((2560, 1440))]),
            Some(StudioResolution {
                width: 3440,
                height: 1440,
                several_displays: true,
            })
        );
    }

    /// `emptyMessage()`.
    #[test]
    fn the_empty_message_names_the_tab_and_the_search() {
        assert_eq!(
            recordings_empty_message(RecordingsTab::All, ""),
            "No recordings"
        );
        assert_eq!(
            recordings_empty_message(RecordingsTab::Studio, ""),
            "No studio recordings"
        );
        assert_eq!(
            recordings_empty_message(RecordingsTab::Instant, ""),
            "No instant recordings"
        );
        assert_eq!(
            recordings_empty_message(RecordingsTab::Instant, "demo"),
            "No matching instant recordings"
        );
        assert_eq!(
            recordings_empty_message(RecordingsTab::All, "demo"),
            "No matching recordings"
        );
    }

    /// The tab strip, and the ids `emptyMessage()` interpolates.
    #[test]
    fn the_three_tabs_are_all_instant_studio() {
        let ids: Vec<&str> = RecordingsTab::ALL.iter().map(|tab| tab.id()).collect();
        assert_eq!(ids, ["all", "instant", "studio"]);
        let labels: Vec<&str> = RecordingsTab::ALL.iter().map(|tab| tab.label()).collect();
        assert_eq!(labels, ["Show all", "Instant", "Studio"]);
        assert_eq!(RecordingsTab::All.icon(), None, "Show all has no glyph");
        assert_eq!(RecordingsTab::Studio.icon(), Some("icons/film-cut.svg"));
        assert_eq!(RecordingsTab::Instant.icon(), Some("icons/instant.svg"));
    }

    #[test]
    fn the_preview_substitutes_the_documented_placeholders() {
        let preview = format_project_name(DEFAULT_PROJECT_NAME_TEMPLATE);
        assert!(preview.starts_with("Safari (Window) "));
        assert!(preview.ends_with(" 09:41 AM"));
        // An unknown placeholder survives untouched.
        assert_eq!(format_project_name("{nope}"), "{nope}");
    }
}

fn tag_debug(selector: &'static str, element: gpui::AnyElement) -> gpui::AnyElement {
    div()
        .debug_selector(move || selector.into())
        .child(element)
        .into_any_element()
}

fn tag_first_debug(
    selector: &'static str,
    elements: impl IntoIterator<Item = gpui::AnyElement>,
) -> impl Iterator<Item = gpui::AnyElement> {
    elements
        .into_iter()
        .enumerate()
        .map(move |(index, element)| {
            if index == 0 {
                tag_debug(selector, element)
            } else {
                element
            }
        })
}

#[cfg(debug_assertions)]
fn schedule_settings_scroll_y(page: Page, page_scroll: &ScrollHandle, y: f32, window: &Window) {
    if page == Page::Meetings {
        return;
    }
    let scroll = page_scroll.clone();
    window.on_next_frame(move |_, _| {
        scroll.set_offset(gpui::point(gpui::px(0.), gpui::px(-y)));
    });
}

#[cfg(test)]
pub(crate) mod recording_action_tests;
#[cfg(test)]
mod screenshot_settings_tests;
