//! The macOS status-bar item -- `apps/desktop/src-tauri/src/tray.rs`.
//!
//! The pinned gpui exposes no status-item API at all (nothing in
//! `crates/gpui/src` mentions `NSStatusBar`, `NSStatusItem` or a tray of any
//! kind), so this is built directly on AppKit, the way `platform.rs` builds
//! the colour panel and the open panel.
//!
//! **The threading rule is the whole design.** An NSMenu item's action fires
//! from inside AppKit's *menu-tracking* run loop, a nested loop that runs while
//! the menu is open. Nothing there may touch gpui state: the App RefCell is
//! whatever the interrupted turn left it as. So the ObjC target does exactly
//! one thing -- push the clicked item's tag into a channel -- and a gpui
//! foreground task drains that channel and dispatches with a clean borrow.
//! Same seam the editor's overlay panels use for AppKit callbacks.
//!
//! Labels mirror `build_tray_menu`, except on macOS where the mode group
//! names the current mode and its section header follows the palette's
//! highlight in italic; the grouping is [`build_menu`]'s own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use gpui::{App, Global};

use crate::{
    app_windows,
    hotkeys::{self, HotkeyAction},
    i18n::tr,
    library::{self, MediaKind},
    main_window::{LibraryKind, Mode, Panel, TargetType},
    menus,
    settings_window::Page,
};

/// `MAX_PREVIOUS_ITEMS`.
const MAX_PREVIOUS_ITEMS: usize = 6;
/// `THUMBNAIL_SIZE`.
const THUMBNAIL_SIZE: u32 = 32;

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IconState {
    Idle,
    Recording,
    Paused,
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(crate) fn icon_state(recording: bool, paused: bool, notes_recording: bool) -> IconState {
    match (recording, paused) {
        (true, true) => IconState::Paused,
        (true, false) => IconState::Recording,
        (false, _) if notes_recording => IconState::Recording,
        (false, _) => IconState::Idle,
    }
}

#[cfg(target_os = "macos")]
fn icon_png(state: IconState) -> &'static [u8] {
    match state {
        IconState::Idle => include_bytes!("../assets/tray/tray-icon.png"),
        IconState::Recording => include_bytes!("../assets/tray/tray-icon-recording.png"),
        IconState::Paused => include_bytes!("../assets/tray/tray-icon-paused.png"),
    }
}

#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
pub(crate) fn tooltip(mode: Mode, state: IconState, meeting: Option<&str>) -> String {
    match (state, meeting) {
        (IconState::Recording, _) => format!("Cap · {}", tr::tray::status_recording()),
        (IconState::Paused, _) => format!("Cap · {}", tr::tray::status_paused()),
        (IconState::Idle, Some(title)) => format!("Cap · {title}"),
        (IconState::Idle, None) => format!("Cap · {}", mode_name(mode)),
    }
}

pub(crate) fn recording_menu(entries: &mut Vec<Entry>) {
    let mut index = 0;
    while index < entries.len() {
        if is_mode_switch(&entries[index]) {
            entries.remove(index);
            if matches!(entries.get(index), Some(Entry::Separator)) {
                entries.remove(index);
            }
            continue;
        }
        index += 1;
    }
    disable_record_rows(entries);
    entries.splice(
        0..0,
        [
            Entry::item(tr::main::recording::stop(), TrayItem::StopRecording),
            Entry::Separator,
        ],
    );
}

fn is_mode_switch(entry: &Entry) -> bool {
    match entry {
        Entry::ModePicker { .. } => true,
        Entry::Submenu { items, .. } => items.iter().any(|item| {
            matches!(
                item,
                Entry::Item {
                    item: Some(
                        TrayItem::ModeStudio | TrayItem::ModeInstant | TrayItem::ModeScreenshot
                    ),
                    ..
                }
            )
        }),
        _ => false,
    }
}

fn disable_record_rows(entries: &mut [Entry]) {
    for entry in entries {
        match entry {
            Entry::Item {
                item: Some(TrayItem::RecordDisplay | TrayItem::RecordWindow | TrayItem::RecordArea),
                enabled,
                ..
            } => *enabled = false,
            Entry::Submenu { items, .. } => disable_record_rows(items),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// The menu model -- pure, so it can be built and asserted without AppKit
// ---------------------------------------------------------------------------

/// `TrayItem`, minus the four ids this app has no handler for (those items are
/// rendered disabled rather than given an id that would do nothing).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayItem {
    OpenCap,
    RecordDisplay,
    RecordWindow,
    RecordArea,
    TakeScreenshot,
    ScreenshotDisplay,
    ScreenshotWindow,
    ScreenshotArea,
    ImportMedia,
    ViewAllRecordings,
    ViewAllScreenshots,
    OpenSettings,
    UploadLogs,
    StreamingMode,
    RequestPermissions,
    Quit,
    PreviousItem(PathBuf),
    /// A Recent row: a capture history bundle.
    Recent(PathBuf),
    ModeStudio,
    ModeInstant,
    ModeScreenshot,
    MeetingToggle,
    MeetingOpenNotes,
    MeetingNewNote,
    MeetingEvent(String),
    Shot(crate::screenshot_entry::ShotAction),
    PinLastScreenshot,
    TogglePins,
    UnlockPins,
    CloseAllPins,
    StopRecording,
}

/// A global hotkey as the menu renders it: the NSMenuItem key equivalent on
/// macOS, a `muda` accelerator on Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accelerator {
    pub modifiers: Modifiers,
    pub code: Code,
}

impl From<HotKey> for Accelerator {
    fn from(hotkey: HotKey) -> Self {
        Self {
            modifiers: hotkey.mods,
            code: hotkey.key,
        }
    }
}

/// One row of the menu.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Separator,
    ModePicker {
        mode: Mode,
    },
    Item {
        title: String,
        item: Option<TrayItem>,
        enabled: bool,
        /// The row's image: a cover-cropped 32x32 photo thumbnail for
        /// Previous, a rasterised vector glyph anywhere else. `IconMenuItem`'s
        /// image -- Windows draws it; macOS draws `row_symbol`'s SF Symbol
        /// instead (photos aside).
        icon: Option<Vec<u8>>,
        /// The row's global shortcut, if one is registered for its action.
        accelerator: Option<Accelerator>,
    },
    Submenu {
        title: String,
        enabled: bool,
        items: Vec<Entry>,
        /// The header's glyph, rasterised at [`ROW_ICON_SIZE`] -- the raster
        /// Windows draws; macOS draws `PREVIOUS_SYMBOL` instead.
        icon: Option<Vec<u8>>,
    },
    /// A non-interactive group label: an `NSMenu` section header on macOS 14+.
    SectionHeader {
        title: String,
    },
}

/// The glyphs the action rows carry, keyed for [`menu_icon`] -- the same files
/// their in-app counterparts use. macOS prefers `row_symbol` over these;
/// Windows draws them.
const ROW_ICON_SOURCES: &[(&str, &[u8])] = &[
    (
        "display",
        include_bytes!("../assets/icons/screen.svg") as &[u8],
    ),
    (
        "window",
        include_bytes!("../assets/icons/window.svg") as &[u8],
    ),
    ("area", include_bytes!("../assets/icons/area.svg") as &[u8]),
    (
        "text",
        include_bytes!("../assets/icons/scan-text.svg") as &[u8],
    ),
    (
        "quick-capture",
        include_bytes!("../assets/icons/quick-capture.svg") as &[u8],
    ),
    (
        "library",
        include_bytes!("../assets/icons/header-library.svg") as &[u8],
    ),
    (
        "screenshot",
        include_bytes!("../assets/icons/screenshot.svg") as &[u8],
    ),
    (
        "import",
        include_bytes!("../assets/icons/import.svg") as &[u8],
    ),
    (
        "settings",
        include_bytes!("../assets/icons/settings.svg") as &[u8],
    ),
    (
        "previous",
        include_bytes!("../assets/icons/clock.svg") as &[u8],
    ),
    (
        "previous-area",
        include_bytes!("../assets/icons/previous-area.svg") as &[u8],
    ),
    (
        "mode-instant",
        include_bytes!("../assets/icons/instant.svg") as &[u8],
    ),
    (
        "mode-studio",
        include_bytes!("../assets/icons/film-cut.svg") as &[u8],
    ),
    (
        "mode-screenshot",
        include_bytes!("../assets/icons/screenshot.svg") as &[u8],
    ),
];

/// `Entry::Item`'s `icon` size, and the raster size of every row glyph.
const ROW_ICON_SIZE: u32 = 32;
/// The mode picker draws its icons at 17 points. Rasterise at exactly 2x so
/// the image maps 1:1 to device pixels on a Retina display.
const PICKER_ICON_SIZE: u32 = 34;

/// An SVG rendered to a `size`×`size` PNG, scaled to fit and centred -- the
/// conversion `cap_mode_icon_png` makes at 90 for the palette, shared with the
/// menu rows at [`ROW_ICON_SIZE`]. Only the alpha survives a template tint.
fn svg_icon_png(source: &[u8], size: u32) -> Option<Vec<u8>> {
    let tree = resvg::usvg::Tree::from_data(source, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    let bounds = tree.size();
    let scale = (size as f32 / bounds.width()).min(size as f32 / bounds.height());
    let transform = resvg::tiny_skia::Transform::from_translate(
        (size as f32 - bounds.width() * scale) / 2.0,
        (size as f32 - bounds.height() * scale) / 2.0,
    )
    .pre_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().ok()
}

/// A row glyph as a PNG, rasterised once: a menu rebuild is cheap, seven SVG
/// renders are not.
fn menu_icon(name: &str) -> Option<Vec<u8>> {
    static ICONS: LazyLock<HashMap<&'static str, Vec<u8>>> = LazyLock::new(|| {
        ROW_ICON_SOURCES
            .iter()
            .filter_map(|(name, svg)| Some((*name, svg_icon_png(svg, ROW_ICON_SIZE)?)))
            .collect()
    });
    ICONS.get(name).cloned()
}

fn mode_picker_icon(mode: Mode) -> Option<Vec<u8>> {
    let source = match mode {
        Mode::Instant => include_bytes!("../assets/icons/instant.svg") as &[u8],
        Mode::Studio => include_bytes!("../assets/icons/film-cut.svg") as &[u8],
        Mode::Screenshot => include_bytes!("../assets/icons/screenshot.svg") as &[u8],
    };
    svg_icon_png(source, PICKER_ICON_SIZE)
}

/// The SF Symbol the macOS menu draws for an action row, keyed by its action;
/// Windows renders [`Entry::Item`]'s raster instead. Rows outside this list
/// (the chrome rows, the mode rows of the pre-14 menu) stay bare on both.
#[cfg(target_os = "macos")]
fn row_symbol(item: &TrayItem) -> Option<&'static str> {
    let window_symbol = if objc2::available!(macos = 26.0) {
        NEW_WINDOW_SYMBOL
    } else {
        WINDOW_SYMBOL
    };
    match item {
        TrayItem::RecordDisplay | TrayItem::ScreenshotDisplay => Some("display"),
        TrayItem::RecordWindow | TrayItem::ScreenshotWindow => Some(window_symbol),
        TrayItem::RecordArea | TrayItem::ScreenshotArea => Some("rectangle.dashed"),
        TrayItem::TakeScreenshot => Some("camera.on.rectangle"),
        TrayItem::ImportMedia => Some("square.and.arrow.down"),
        TrayItem::ViewAllRecordings | TrayItem::ViewAllScreenshots => Some("folder"),
        TrayItem::OpenSettings => Some("gear"),
        TrayItem::Shot(action) => screenshots::symbol(*action, screenshots::desktop_icons_hidden()),
        TrayItem::PinLastScreenshot => Some("pin"),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
const WINDOW_SYMBOL: &str = "macwindow";

// macOS 26 does not know this name (checked on 26.7.2) although 27 does, so a
// row that asks for it falls back to `WINDOW_SYMBOL`.
#[cfg(target_os = "macos")]
const NEW_WINDOW_SYMBOL: &str = "interface.window";

#[cfg(target_os = "macos")]
fn fallback_symbol(symbol: &str) -> Option<&'static str> {
    (symbol == NEW_WINDOW_SYMBOL).then_some(WINDOW_SYMBOL)
}

/// The Previous submenu's header glyph, macOS side.
#[cfg(target_os = "macos")]
const PREVIOUS_SYMBOL: &str = "clock.arrow.circlepath";

impl Entry {
    fn item(title: impl Into<String>, item: TrayItem) -> Self {
        Self::Item {
            title: title.into(),
            item: Some(item),
            enabled: true,
            icon: None,
            accelerator: None,
        }
    }

    fn icon_item(title: impl Into<String>, item: TrayItem, icon: &str) -> Self {
        Self::Item {
            title: title.into(),
            item: Some(item),
            enabled: true,
            icon: menu_icon(icon),
            accelerator: None,
        }
    }

    /// An item with no handler: present, greyed out. `MenuItem::with_id(..,
    /// false, ..)` is how `build_tray_menu` spells the version row.
    fn disabled(title: impl Into<String>) -> Self {
        Self::Item {
            title: title.into(),
            item: None,
            enabled: false,
            icon: None,
            accelerator: None,
        }
    }
}

/// One entry of the Previous submenu.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviousItem {
    pub path: PathBuf,
    pub kind: MediaKind,
    pub pretty_name: String,
    /// The cover-cropped 32x32 thumbnail, PNG-encoded so the AppKit side is a
    /// single `NSImage initWithData:`.
    pub thumbnail: Option<Vec<u8>>,
}

/// `load_thumbnail_data`'s geometry: scale so the *smaller* side reaches
/// `size` (cover, not contain), then centre-crop to `size` x `size`.
///
/// Returned as `(scaled_w, scaled_h, x_offset, y_offset)` so the arithmetic can
/// be checked without decoding an image.
pub fn cover_crop_geometry(orig_w: u32, orig_h: u32, size: u32) -> (u32, u32, u32, u32) {
    let scale = (size as f32 / orig_w as f32).max(size as f32 / orig_h as f32);
    let scaled_w = (orig_w as f32 * scale).round() as u32;
    let scaled_h = (orig_h as f32 * scale).round() as u32;
    (
        scaled_w,
        scaled_h,
        scaled_w.saturating_sub(size) / 2,
        scaled_h.saturating_sub(size) / 2,
    )
}

/// `load_thumbnail_data`, ending in a PNG rather than raw RGBA -- muda hands
/// its icon to AppKit as a PNG too (`PlatformIcon::to_nsimage`), so this is the
/// same conversion one step earlier. An opaque source (a recording's JPEG, a
/// display or area screenshot's RGB PNG) starts from the Recents card
/// thumbnail cache instead of the native-resolution original. That cache is
/// itself JPEG and drops alpha, so a source that can carry alpha (a window
/// screenshot's rounded-corner RGBA PNG) still decodes directly.
fn load_thumbnail_png(path: &Path) -> Option<Vec<u8>> {
    use image::{GenericImageView, ImageEncoder, RgbaImage, imageops::FilterType};

    let cached = (!source_may_have_alpha(path))
        .then(|| library::thumbnail_rgba(path))
        .flatten();
    let img = match cached {
        Some(rgba) => image::DynamicImage::ImageRgba8(rgba),
        None => image::load_from_memory(&std::fs::read(path).ok()?).ok()?,
    };
    let (orig_w, orig_h) = img.dimensions();
    if orig_w == 0 || orig_h == 0 {
        return None;
    }
    let size = THUMBNAIL_SIZE;
    let (scaled_w, scaled_h, x_offset, y_offset) = cover_crop_geometry(orig_w, orig_h, size);

    let scaled = img.resize_exact(scaled_w, scaled_h, FilterType::Triangle);
    let mut result = RgbaImage::new(size, size);
    for y in 0..size {
        for x in 0..size {
            let src_x = x + x_offset;
            let src_y = y + y_offset;
            if src_x < scaled_w && src_y < scaled_h {
                result.put_pixel(x, y, scaled.get_pixel(src_x, src_y));
            }
        }
    }

    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(result.as_raw(), size, size, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}

/// Reads only the signature and, for a PNG, the header chunks: the color type
/// says whether the pixels can carry alpha without decoding any of them.
fn source_may_have_alpha(path: &Path) -> bool {
    use image::{ImageDecoder, ImageFormat, ImageReader};

    let Ok(reader) = ImageReader::open(path).and_then(ImageReader::with_guessed_format) else {
        return true;
    };
    match reader.format() {
        Some(ImageFormat::Jpeg) => false,
        Some(ImageFormat::Png) => reader
            .into_decoder()
            .ok()
            .is_none_or(|decoder| decoder.color_type().has_alpha()),
        _ => true,
    }
}

/// `load_all_previous_items` + the background thumbnail pass, in one call.
///
/// Reads recordings with the same library scan the main window's Recents runs
/// on, so the two can never disagree about what is in the library (and
/// `CAP_GPUI_RECORDINGS_DIR` redirects both). Screenshots are left out before
/// the limit: they have Recent Captures in the Screenshot section.
pub fn scan_previous(load_thumbnails: bool) -> Vec<PreviousItem> {
    library::recent_recordings()
        .into_iter()
        .take(MAX_PREVIOUS_ITEMS)
        .map(|item| PreviousItem {
            kind: item.kind,
            pretty_name: item.pretty_name,
            thumbnail: item
                .thumbnail
                .as_deref()
                .filter(|_| load_thumbnails)
                .and_then(load_thumbnail_png),
            path: item.bundle,
        })
        .collect()
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Studio => tr::main::mode::name::studio(),
        Mode::Instant => tr::main::mode::name::instant(),
        Mode::Screenshot => tr::main::mode::name::screenshot(),
    }
}

fn mode_heading(mode: Mode) -> &'static str {
    match mode {
        Mode::Studio => tr::main::mode::header::studio(),
        Mode::Instant => tr::main::mode::header::instant(),
        Mode::Screenshot => tr::main::mode::header::screenshot(),
    }
}

/// `create_mode_submenu`: a `✓ ` prefix on the current mode and three spaces on
/// the others, so the labels stay aligned without a real check mark.
fn mode_submenu(mode: Mode) -> Entry {
    let label = |target: Mode, text: &str| {
        Entry::item(
            if mode == target {
                format!("\u{2713} {text}")
            } else {
                format!("   {text}")
            },
            match target {
                Mode::Studio => TrayItem::ModeStudio,
                Mode::Instant => TrayItem::ModeInstant,
                Mode::Screenshot => TrayItem::ModeScreenshot,
            },
        )
    };
    Entry::Submenu {
        title: tr::tray::select_mode().into(),
        enabled: true,
        icon: None,
        items: vec![
            label(Mode::Studio, tr::tray::mode::studio()),
            label(Mode::Instant, tr::tray::mode::instant()),
            label(Mode::Screenshot, tr::tray::mode::screenshot()),
        ],
    }
}

fn capture_title(target: TargetType, screenshot: bool) -> &'static str {
    match (target, screenshot) {
        (TargetType::Display, true) => tr::tray::screenshot_display(),
        (TargetType::Window, true) => tr::tray::screenshot_window(),
        (TargetType::Area, true) => tr::tray::screenshot_area(),
        (TargetType::Display, false) => tr::tray::record_display(),
        (TargetType::Window, false) => tr::tray::record_window(),
        (TargetType::Area, false) => tr::tray::record_area(),
        (TargetType::CameraOnly | TargetType::AudioOnly, _) => "",
    }
}

fn capture_icon(target: TargetType) -> &'static str {
    match target {
        TargetType::Display => "display",
        TargetType::Window => "window",
        TargetType::Area => "area",
        TargetType::CameraOnly | TargetType::AudioOnly => "display",
    }
}

fn capture_entry(target: TargetType, mode: Mode) -> Entry {
    let screenshot = mode == Mode::Screenshot;
    let (title, item) = match target {
        TargetType::Display => (
            if screenshot {
                tr::tray::screenshot_display()
            } else {
                tr::tray::record_display()
            },
            if screenshot {
                TrayItem::ScreenshotDisplay
            } else {
                TrayItem::RecordDisplay
            },
        ),
        TargetType::Window => (
            if screenshot {
                tr::tray::screenshot_window()
            } else {
                tr::tray::record_window()
            },
            if screenshot {
                TrayItem::ScreenshotWindow
            } else {
                TrayItem::RecordWindow
            },
        ),
        TargetType::Area => (
            if screenshot {
                tr::tray::screenshot_area()
            } else {
                tr::tray::record_area()
            },
            if screenshot {
                TrayItem::ScreenshotArea
            } else {
                TrayItem::RecordArea
            },
        ),
        TargetType::CameraOnly | TargetType::AudioOnly => {
            unreachable!("capture slots are display, window and area")
        }
    };
    Entry::icon_item(title, item, capture_icon(target))
}

/// `build_tray_menu`, minus the onboarding-minimal branch.
pub fn build_menu(mode: Mode, version: &str) -> Vec<Entry> {
    let mut entries = Vec::new();

    entries.push(Entry::item(tr::tray::open_main_window(), TrayItem::OpenCap));
    entries.push(Entry::Separator);
    if cfg!(target_os = "macos") {
        entries.push(Entry::ModePicker { mode });
        entries.push(Entry::Separator);
    } else {
        entries.push(mode_submenu(mode));
        entries.push(Entry::Separator);
    }

    for target in [TargetType::Display, TargetType::Window, TargetType::Area] {
        entries.push(capture_entry(target, mode));
    }
    if mode != Mode::Screenshot {
        entries.push(Entry::icon_item(
            tr::tray::take_screenshot(),
            TrayItem::TakeScreenshot,
            "screenshot",
        ));
    }
    // The screenshot block lands right above this row, which closes its
    // Recent section.
    entries.push(Entry::icon_item(
        tr::tray::library(),
        if mode == Mode::Screenshot {
            TrayItem::ViewAllScreenshots
        } else {
            TrayItem::ViewAllRecordings
        },
        "library",
    ));

    entries.push(Entry::Separator);
    entries.push(Entry::icon_item(
        tr::tray::import_media(),
        TrayItem::ImportMedia,
        "import",
    ));
    entries.push(Entry::item(tr::tray::settings(), TrayItem::OpenSettings));
    entries.push(Entry::item(
        tr::tray::streaming_mode(),
        TrayItem::StreamingMode,
    ));
    entries.push(Entry::item(tr::tray::upload_logs(), TrayItem::UploadLogs));
    entries.push(Entry::Separator);

    if cfg!(target_os = "macos") {
        entries.push(Entry::item(tr::tray::quit(), TrayItem::Quit));
        entries.push(Entry::SectionHeader {
            title: tr::tray::version(version),
        });
    } else {
        entries.push(Entry::disabled(tr::tray::version(version)));
        entries.push(Entry::item(tr::tray::quit(), TrayItem::Quit));
    }

    entries
}

pub fn build_onboarding_menu(version: &str) -> Vec<Entry> {
    vec![
        Entry::item(
            tr::tray::request_permissions(),
            TrayItem::RequestPermissions,
        ),
        Entry::Separator,
        Entry::disabled(tr::tray::version(version)),
        Entry::item(tr::tray::quit(), TrayItem::Quit),
    ]
}

/// The hotkey that performs a capture row's action.
fn hotkey_action(item: &TrayItem) -> Option<HotkeyAction> {
    match item {
        TrayItem::RecordDisplay => Some(HotkeyAction::OpenRecordingPickerDisplay),
        TrayItem::RecordWindow => Some(HotkeyAction::OpenRecordingPickerWindow),
        TrayItem::RecordArea => Some(HotkeyAction::OpenRecordingPickerArea),
        TrayItem::TakeScreenshot | TrayItem::ScreenshotDisplay => {
            Some(HotkeyAction::ScreenshotDisplay)
        }
        TrayItem::ScreenshotWindow => Some(HotkeyAction::ScreenshotWindow),
        TrayItem::ScreenshotArea => Some(HotkeyAction::ScreenshotArea),
        TrayItem::MeetingToggle => Some(HotkeyAction::ToggleMeetingNotes),
        TrayItem::MeetingOpenNotes => Some(HotkeyAction::OpenMeetingNotes),
        TrayItem::MeetingNewNote => Some(HotkeyAction::NewNote),
        TrayItem::Shot(action) => Some(HotkeyAction::for_shot(*action)),
        TrayItem::PinLastScreenshot => Some(HotkeyAction::PinLastScreenshot),
        TrayItem::TogglePins => Some(HotkeyAction::TogglePinsVisibility),
        TrayItem::CloseAllPins => Some(HotkeyAction::CloseAllPins),
        TrayItem::StopRecording => Some(HotkeyAction::StopRecording),
        _ => None,
    }
}

fn decorate_accelerators(entries: &mut [Entry], cx: &App) {
    for entry in entries {
        match entry {
            Entry::Item {
                item: Some(item),
                accelerator,
                ..
            } => {
                *accelerator = hotkey_action(item)
                    .and_then(|action| hotkeys::accelerator(action, cx))
                    .map(Into::into);
            }
            Entry::Submenu { items, .. } => decorate_accelerators(items, cx),
            _ => {}
        }
    }
}

fn current_menu_entries(cx: &App, mode: Mode) -> Vec<Entry> {
    if crate::app_windows::onboarding_is_open(cx) && !crate::permissions::necessary_granted() {
        return build_onboarding_menu(crate::menus::app_version());
    }
    let mut entries = build_menu(mode, crate::menus::app_version());
    if LOGS_UPLOADING.load(Ordering::Acquire) {
        mark_logs_uploading(&mut entries);
    }
    screenshots::insert(
        &mut entries,
        screenshots::entries(&screenshots::state(cx), &screenshots::recent(cx)),
    );
    let meeting = meetings::state(cx);
    meetings::remember_started(&meeting);
    meetings::insert(&mut entries, meetings::entries(&meeting));
    pins::insert(&mut entries, pins::entries(&pins::state(cx)));
    if capture_running(cx) {
        recording_menu(&mut entries);
    }
    decorate_accelerators(&mut entries, cx);
    entries
}

fn capture_running(cx: &App) -> bool {
    crate::session::RecordingSession::try_global(cx).is_some_and(|session| {
        matches!(
            session.read(cx).phase,
            crate::session::Phase::Recording { .. }
        )
    })
}



pub fn refresh_desktop_icons(cx: &mut App) {
    refresh_menu(cx);
}

static LOGS_UPLOADING: AtomicBool = AtomicBool::new(false);

fn mark_logs_uploading(entries: &mut [Entry]) {
    for entry in entries {
        if let Entry::Item { item, .. } = entry
            && *item == Some(TrayItem::UploadLogs)
        {
            *entry = Entry::disabled(tr::settings::feedback::uploading());
        }
    }
}

/// `TrayItem::UploadLogs` (`src-tauri/src/tray.rs:988-1004`), through the
/// upload Settings > Feedback uses, with the result in an alert.
fn upload_logs(cx: &mut App) {
    if LOGS_UPLOADING.swap(true, Ordering::AcqRel) {
        return;
    }
    refresh_menu(cx);
    let server = crate::store::GeneralSettings::load().server_url;
    let token = crate::store::auth_snapshot().token;
    cx.spawn(async move |cx| {
        let (log, diagnostics_json) = cx
            .background_executor()
            .spawn(async { crate::diagnostics::log_upload_payload() })
            .await;
        let task = cx.update(|cx| {
            gpui_tokio::Tokio::spawn(
                cx,
                crate::diagnostics::upload_report(server, token, log, None, diagnostics_json),
            )
        });
        let result = task
            .await
            .unwrap_or_else(|_| Err(tr::settings::feedback::upload_interrupted().to_string()));
        if let Err(error) = &result {
            tracing::error!("Failed to upload logs: {error}");
        }
        LOGS_UPLOADING.store(false, Ordering::Release);
        cx.update(refresh_menu);
        crate::platform::activate_app();
        match result {
            Ok(()) => crate::platform::alert_dialog(
                tr::tray::upload_logs(),
                tr::settings::feedback::upload_sent(),
            ),
            Err(error) => crate::platform::alert_dialog(
                tr::tray::upload_logs(),
                &tr::diagnostics::error::upload_logs(error),
            ),
        }
    })
    .detach();
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// Act on a tray item, with a clean gpui borrow. Public so the harness hook can
/// reach exactly the path a click reaches.
pub fn handle_item(item: TrayItem, cx: &mut App) {
    tracing::info!(?item, "tray item activated");
    match item {
        TrayItem::OpenCap => {
            app_windows::show_main_window(cx);
            // The status item is clickable while the app is inactive; an
            // Accessory app that just went Regular still needs activating for
            // the window (and the menu bar) to come forward.
            cx.activate(true);
        }
        TrayItem::RecordDisplay => app_windows::arm_record_picker(TargetType::Display, cx),
        TrayItem::RecordWindow => app_windows::arm_record_picker(TargetType::Window, cx),
        TrayItem::RecordArea => app_windows::arm_record_picker(TargetType::Area, cx),
        // `TrayItem::TakeScreenshot` captures the display under the cursor,
        // primary as the fallback (`tray.rs:816` over there).
        TrayItem::TakeScreenshot | TrayItem::ScreenshotDisplay => take_display_screenshot(cx),
        TrayItem::ScreenshotWindow => app_windows::arm_screenshot_picker(TargetType::Window, cx),
        TrayItem::ScreenshotArea => app_windows::arm_screenshot_picker(TargetType::Area, cx),
        // `TrayItem::ImportVideo` (`src-tauri/src/tray.rs:839-911`): one
        // picker over both media filters, routed by extension.
        TrayItem::ImportMedia => crate::import::pick_and_import_media(cx),
        TrayItem::ViewAllRecordings => open_library(LibraryKind::Recordings, cx),
        TrayItem::ViewAllScreenshots => open_library(LibraryKind::Screenshots, cx),
        TrayItem::OpenSettings => {
            app_windows::open_settings(Page::General, cx);
            cx.activate(true);
        }
        TrayItem::UploadLogs => upload_logs(cx),
        TrayItem::StreamingMode => crate::streaming_mode::toggle(cx),
        TrayItem::RequestPermissions => {
            app_windows::open_onboarding(cx);
            cx.activate(true);
        }
        TrayItem::Quit => menus::quit(menus::QuitSource::Tray, cx),
        TrayItem::PreviousItem(path) => open_previous_item(path, cx),
        TrayItem::Recent(bundle) => screenshots::open_recent(&bundle, cx),
        TrayItem::ModeStudio => set_mode(Mode::Studio, cx),
        TrayItem::ModeInstant => set_mode(Mode::Instant, cx),
        TrayItem::ModeScreenshot => set_mode(Mode::Screenshot, cx),
        TrayItem::MeetingToggle => {
            if !crate::meetings_ui::live::recording(cx) {
                crate::meetings_ui::documents::remember_start(
                    cap_meetings::settings::StartChoice::Record,
                    cx,
                );
            }
            crate::meetings_ui::live::toggle(cx)
        }
        TrayItem::MeetingOpenNotes => {
            crate::meetings_ui::live::open_document(None, cx);
            cx.activate(true);
        }
        TrayItem::MeetingNewNote => {
            crate::meetings_ui::documents::remember_start(
                cap_meetings::settings::StartChoice::Blank,
                cx,
            );
            crate::meetings_ui::documents::new_note(cx);
            cx.activate(true);
        }
        TrayItem::MeetingEvent(id) => {
            crate::meetings_ui::live::start_or_set_up(crate::meetings::StartSource::Event(id), cx)
        }
        // The menu row, not the shortcut: the click's held keys count.
        TrayItem::Shot(crate::screenshot_entry::ShotAction::Fullscreen) => {
            take_display_screenshot(cx)
        }
        TrayItem::Shot(action) => crate::screenshot_entry::run(action, cx),
        TrayItem::PinLastScreenshot => crate::pinned_screenshots::pin_last_screenshot(cx),
        TrayItem::TogglePins => crate::pinned_screenshots::toggle_visibility(cx),
        TrayItem::UnlockPins => crate::pinned_screenshots::unlock_all(cx),
        TrayItem::CloseAllPins => crate::pinned_screenshots::close_all(cx),
        TrayItem::StopRecording => stop_recording(cx),
    }
}

fn open_library(kind: LibraryKind, cx: &mut App) {
    if crate::library_window::enabled() {
        crate::library_window::open(cx);
        return;
    }
    app_windows::show_main_window(cx);
    let main = cx.global::<app_windows::AppWindows>().main;
    main.update(cx, |view, window, cx| {
        view.open_panel(Panel::Library(kind), window, cx)
    })
    .ok();
    cx.activate(true);
}

/// A menu row's fullscreen capture, with the keys held with the click.
fn take_display_screenshot(cx: &mut App) {
    let display = scap_targets::Display::get_containing_cursor()
        .unwrap_or_else(scap_targets::Display::primary);
    crate::screenshot::take_screenshot_with(
        cap_recording::sources::screen_capture::ScreenCaptureTarget::Display { id: display.id() },
        crate::screenshot_wiring::held_capture_options(),
        cx,
    );
}

/// `handle_mode_selection`: persist, swap the icon, rebuild the menu. All three
/// live in `MainWindow::set_mode` here, which every mode affordance funnels
/// through, so this is `app_windows::set_recording_mode` and nothing else.
fn set_mode(mode: Mode, cx: &mut App) {
    app_windows::set_recording_mode(mode, cx);
    // `MainWindow::set_mode` short-circuits when the mode is unchanged, so
    // refresh here too: the tray must end up consistent whichever way it got
    // there.
    mode_changed(mode, cx);
}

enum PreviousTarget {
    Screenshot,
    Studio,
    Link(String),
    Local(PathBuf),
}

fn previous_target(path: &Path) -> Option<PreviousTarget> {
    use cap_project::{RecordingMeta, RecordingMetaInner};

    if (path.extension().and_then(|ext| ext.to_str()) == Some("cap")
        && path
            .parent()
            .is_some_and(|parent| parent == library::screenshots_dir()))
        || library::is_screenshot_bundle(path)
    {
        return Some(PreviousTarget::Screenshot);
    }
    let meta = match RecordingMeta::load_for_project(path) {
        Ok(meta) => meta,
        Err(error) => {
            tracing::error!("Failed to load recording meta for previous item: {error}");
            return None;
        }
    };
    match &meta.inner {
        RecordingMetaInner::Studio(_) => Some(PreviousTarget::Studio),
        RecordingMetaInner::Instant(_) => {
            if let Some(sharing) = &meta.sharing
                && crate::upload::require_recording_uploadable(path, &meta).is_ok()
            {
                return Some(PreviousTarget::Link(sharing.link.clone()));
            }
            cap_recording::instant_video::ensure_finished(&path.join("content")).ok()?;
            let mp4 = path.join("content/output.mp4");
            mp4.is_file().then_some(PreviousTarget::Local(mp4))
        }
    }
}

pub(crate) fn open_previous_item(path: PathBuf, cx: &mut App) {
    cx.spawn(async move |cx| {
        let bundle = path.clone();
        let target = cx
            .background_executor()
            .spawn(async move { previous_target(&bundle) })
            .await;
        cx.update(|cx| match target {
            Some(PreviousTarget::Screenshot) => {
                app_windows::open_screenshot_editor(path, cx);
                cx.activate(true);
            }
            Some(PreviousTarget::Studio) => {
                app_windows::open_editor(path, cx);
                cx.activate(true);
            }
            Some(PreviousTarget::Link(link)) => cx.open_url(&link),
            Some(PreviousTarget::Local(mp4)) => library::open_with_system(&mp4, cx),
            None => {}
        });
    })
    .detach();
}

fn stop_recording(cx: &mut App) {
    if !capture_running(cx) {
        return;
    }
    let session = crate::session::RecordingSession::global(cx);
    session.update(cx, |session, cx| session.stop(cx));
}

// ---------------------------------------------------------------------------
// Verification hooks
// ---------------------------------------------------------------------------

/// A flat, greppable rendering of the menu -- what the verification run diffs
/// against `build_tray_menu`. Submenu rows are indented two spaces; a disabled
/// row is suffixed with ` [disabled]`; a row with an image with ` [icon]`;
/// a section header with ` [section]`.
pub fn describe_menu(entries: &[Entry]) -> String {
    fn walk(entries: &[Entry], depth: usize, out: &mut String) {
        for entry in entries {
            let pad = "  ".repeat(depth);
            match entry {
                Entry::Separator => out.push_str(&format!("{pad}---\n")),
                Entry::ModePicker { mode } => {
                    out.push_str(&format!("{pad}{}\n", mode_name(*mode)));
                    for name in ["Studio", "Instant", "Screenshot"] {
                        out.push_str(&format!("{}{name}\n", "  ".repeat(depth + 1)));
                    }
                }
                Entry::SectionHeader { title } => {
                    out.push_str(&format!("{pad}{title} [section]\n"));
                }
                Entry::Item {
                    title,
                    enabled,
                    icon,
                    ..
                } => out.push_str(&format!(
                    "{pad}{title}{}{}\n",
                    if *enabled { "" } else { " [disabled]" },
                    if icon.is_some() { " [icon]" } else { "" }
                )),
                Entry::Submenu {
                    title,
                    enabled,
                    items,
                    icon,
                } => {
                    out.push_str(&format!(
                        "{pad}{title}{}{}\n",
                        if *enabled { "" } else { " [disabled]" },
                        if icon.is_some() { " [icon]" } else { "" }
                    ));
                    walk(items, depth + 1, out);
                }
            }
        }
    }
    let mut out = String::new();
    walk(entries, 0, &mut out);
    out
}

/// `CAP_GPUI_AUTO_TRAY=<spec>` picks a menu row and activates it through
/// [`handle_item`] -- the exact function the ObjC action's channel drain calls,
/// so the harness path and the click path are one path. It exists for the same
/// reason as every other `CAP_GPUI_AUTO_*` hook: unprivileged synthetic clicks
/// are dropped, and a status-item menu is a nested tracking run loop on top of
/// that.
///
/// `CAP_GPUI_TRAY_DUMP=<path>` writes [`describe_menu`] of the live menu.
/// The demo hook's way to show the menu; see `mac::demo_open_menu`.
#[cfg(debug_assertions)]
pub fn demo_open_menu(hold: f64, cx: &App) {
    #[cfg(target_os = "macos")]
    mac::demo_open_menu(hold, cx);
    #[cfg(not(target_os = "macos"))]
    let _ = (hold, cx);
}

pub fn drive_from_env(cx: &mut App) {
    #[cfg(all(debug_assertions, target_os = "macos"))]
    timeline_from_env(cx);
    let spec = std::env::var("CAP_GPUI_AUTO_TRAY")
        .ok()
        .filter(|s| !s.is_empty());
    let dump = std::env::var("CAP_GPUI_TRAY_DUMP")
        .ok()
        .filter(|s| !s.is_empty());
    let delay_ms = std::env::var("CAP_GPUI_AUTO_TRAY_DELAY")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(3000);
    if spec.is_none() && dump.is_none() {
        return;
    }

    cx.spawn(async move |cx| {
        // The Previous submenu is filled by a background scan; wait for it or
        // the dump would show an empty one and `previous:N` would find nothing.
        cx.background_executor()
            .timer(std::time::Duration::from_millis(delay_ms))
            .await;
        cx.update(|cx| {
            if let Some(path) = dump {
                let text = describe_menu(&menu_snapshot(cx));
                tracing::info!(path, "writing the tray menu dump");
                if let Err(error) = std::fs::write(&path, text) {
                    tracing::error!("tray menu dump failed: {error}");
                }
            }
            let Some(spec) = spec else { return };
            for spec in spec.split(';').filter(|spec| !spec.is_empty()) {
                #[cfg(all(debug_assertions, target_os = "macos"))]
                if let Some(hold) = spec
                    .strip_prefix("open_menu:")
                    .and_then(|hold| hold.parse::<f64>().ok())
                {
                    mac::demo_open_menu(hold, cx);
                    continue;
                }
                match harness_item(spec, cx) {
                    Some(item) => handle_item(item, cx),
                    None if spec == "stop" => stop_recording(cx),
                    None => tracing::error!(spec, "CAP_GPUI_AUTO_TRAY: unknown item"),
                }
            }
        });
    })
    .detach();
}

/// `CAP_GPUI_TRAY_TIMELINE=<path>`: once a second, append what the menu bar
/// really shows (menu attached or stop button, button title, the notes rows
/// of the attached menu) next to the capture phase and the notes session, so
/// overlap between a video recording and notes can be checked in the real
/// app.
#[cfg(all(debug_assertions, target_os = "macos"))]
fn timeline_from_env(cx: &mut App) {
    let Some(path) = std::env::var("CAP_GPUI_TRAY_TIMELINE")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let started = std::time::Instant::now();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let line = cx.update(|cx| {
                let phase = crate::session::RecordingSession::global(cx).read(cx).phase;
                let notes = crate::meetings_ui::live::active(cx)
                    .map(|a| format!("{:?} {}", a.state, a.doc_id))
                    .unwrap_or_else(|| "none".into());
                let rows: Vec<String> = menu_snapshot(cx)
                    .iter()
                    .filter_map(|entry| match entry {
                        Entry::Item {
                            title,
                            item:
                                Some(
                                    TrayItem::MeetingToggle
                                    | TrayItem::MeetingOpenNotes
                                    | TrayItem::MeetingNewNote
                                    | TrayItem::MeetingEvent(_),
                                ),
                            ..
                        } => Some(title.clone()),
                        _ => None,
                    })
                    .collect();
                format!(
                    "t={} phase={:?} notes={} bar={} snapshot={:?}\n",
                    started.elapsed().as_secs(),
                    phase,
                    notes,
                    mac::debug_status(cx),
                    rows
                )
            });
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                let _ = file.write_all(line.as_bytes());
            }
        }
    })
    .detach();
}

fn harness_item(spec: &str, cx: &App) -> Option<TrayItem> {
    if spec == "meeting_next" {
        return meetings::state(cx)
            .next
            .and_then(|next| next.event_id)
            .map(TrayItem::MeetingEvent);
    }
    if let Some(key) = spec.strip_prefix("shot:") {
        return crate::screenshot_entry::ShotAction::from_store_key(key).map(TrayItem::Shot);
    }
    if let Some(index) = spec.strip_prefix("previous:") {
        let index: usize = index.parse().ok()?;
        let item = previous_items(cx).into_iter().nth(index)?;
        return Some(TrayItem::PreviousItem(item.path));
    }
    Some(match spec {
        "open_main" => TrayItem::OpenCap,
        "record_display" => TrayItem::RecordDisplay,
        "record_window" => TrayItem::RecordWindow,
        "record_area" => TrayItem::RecordArea,
        "screenshot_previous_area" => TrayItem::Shot(crate::screenshot_entry::ShotAction::PreviousArea),
        "screenshot_self_timer" => TrayItem::Shot(crate::screenshot_entry::ShotAction::SelfTimer),
        "capture_text" => TrayItem::Shot(crate::screenshot_entry::ShotAction::Text),
        "all_in_one" => TrayItem::Shot(crate::screenshot_entry::ShotAction::AllInOne),
        "import_media" => TrayItem::ImportMedia,
        "recordings" => TrayItem::ViewAllRecordings,
        "screenshots" => TrayItem::ViewAllScreenshots,
        "restore_last_capture" => TrayItem::Shot(crate::screenshot_entry::ShotAction::RestoreLastCapture),
        "capture_history" => TrayItem::Shot(crate::screenshot_entry::ShotAction::CaptureHistory),
        "settings" => TrayItem::OpenSettings,
        "upload_logs" => TrayItem::UploadLogs,
        "streaming_mode" => TrayItem::StreamingMode,
        "desktop_icons" => TrayItem::Shot(crate::screenshot_entry::ShotAction::ToggleDesktopIcons),
        "quit" => TrayItem::Quit,
        "mode_studio" => TrayItem::ModeStudio,
        "mode_instant" => TrayItem::ModeInstant,
        "mode_screenshot" => TrayItem::ModeScreenshot,
        "meeting_toggle" => TrayItem::MeetingToggle,
        "meeting_open" => TrayItem::MeetingOpenNotes,
        "meeting_new_note" => TrayItem::MeetingNewNote,
        "pin_image" => TrayItem::Shot(crate::screenshot_entry::ShotAction::PinImage),
        "pin_last" => TrayItem::PinLastScreenshot,
        "toggle_pins" => TrayItem::TogglePins,
        "unlock_pins" => TrayItem::UnlockPins,
        "close_pins" => TrayItem::CloseAllPins,
        "stop_recording" => TrayItem::StopRecording,
        "scrolling_capture" => TrayItem::Shot(crate::screenshot_entry::ShotAction::Scrolling),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// The AppKit status item
// ---------------------------------------------------------------------------

pub mod meetings;
pub mod screenshots;
mod pins;

#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(target_os = "macos")]
mod mac_mode_picker;

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::{Cell, RefCell};

    use std::ptr::NonNull;

    use gpui::{App, Global};
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject, Sel};
    use objc2::{AnyThread, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSColor, NSEvent, NSEventModifierFlags,
        NSEventTrackingRunLoopMode, NSFont, NSFontWeightSemibold, NSImage, NSMenu, NSMenuDelegate,
        NSMenuItem, NSStatusBar, NSStatusItem, NSTextField, NSView,
    };
    use objc2_foundation::{
        MainThreadMarker, NSData, NSPoint, NSRect, NSRunLoop, NSSize, NSString, NSTimer,
    };

    use super::mac_mode_picker::{
        append_mode_picker, clear_hover, clear_hover_unless, fit_to_menu_width, hover_from_pointer,
        install_key_hook, stop_flash,
    };
    use super::{
        Accelerator, Entry, PREVIOUS_SYMBOL, PreviousItem, TrayItem, current_menu_entries,
        fallback_symbol, handle_item, icon_png, icon_state, mode_name, mode_submenu, row_symbol,
        scan_previous, tooltip,
    };
    use crate::main_window::{Mode, TargetType};

    /// `NSVariableStatusItemLength`.
    const NS_VARIABLE_STATUS_ITEM_LENGTH: f64 = -1.0;
    /// The point height tray-icon and muda both scale a status-item image and a
    /// menu-item icon to.
    const ICON_HEIGHT: f64 = 18.0;
    /// A menu row glyph drawn from Cap's own art, the size of an SF Symbol row.
    const ROW_IMAGE_HEIGHT: f64 = 16.0;
    const REBUILD_TAG: isize = -2;
    const MODE_LABEL_DURATION: std::time::Duration = std::time::Duration::from_millis(2000);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Intent {
        Record,
        Screenshot,
    }

    /// One capture row, with both actions registered up front. A mode or
    /// Option change only retargets the tag; the menu is never rebuilt while
    /// it is open.
    struct ActionRow {
        item: Retained<NSMenuItem>,
        target: TargetType,
        record_item: TrayItem,
        screenshot_item: TrayItem,
        record_tag: isize,
        screenshot_tag: isize,
        record_accelerator: Option<Accelerator>,
        screenshot_accelerator: Option<Accelerator>,
    }

    thread_local! {
        static TRAY_TX: RefCell<Option<flume::Sender<isize>>> = const { RefCell::new(None) };
        static MENU_OPEN: Cell<bool> = const { Cell::new(false) };
        static REBUILD_PENDING: Cell<bool> = const { Cell::new(false) };
        static OPTION_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
        static OPTION_HELD: Cell<bool> = const { Cell::new(false) };
        static CURRENT_MODE: Cell<Option<Mode>> = const { Cell::new(None) };
        static ROWS: RefCell<Vec<ActionRow>> = const { RefCell::new(Vec::new()) };
        /// Only the switch that set the label may clear it.
        static MODE_LABEL: Cell<Option<u64>> = const { Cell::new(None) };
        static MODE_LABEL_SERIAL: Cell<u64> = const { Cell::new(0) };
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; this class has no ivars or Drop.
        #[unsafe(super(objc2::runtime::NSObject))]
        #[name = "CapGpuiTrayTarget"]
        #[thread_kind = MainThreadOnly]
        struct TrayTarget;

        impl TrayTarget {
            /// Fires inside AppKit's menu-tracking run loop. Touching gpui here
            /// is what "RefCell already borrowed" looks like, so it only posts
            /// the tag.
            #[unsafe(method(capTrayItem:))]
            fn tray_item(&self, sender: &NSMenuItem) {
                crate::screenshot_wiring::note_click_keys();
                post(sender.tag());
            }

            #[unsafe(method(capTrayMode:))]
            fn tray_mode(&self, sender: &NSMenuItem) {
                post(sender.tag());
            }
        }

        unsafe impl NSObjectProtocol for TrayTarget {}

        unsafe impl NSMenuDelegate for TrayTarget {
            #[unsafe(method(menu:willHighlightItem:))]
            fn menu_will_highlight_item(&self, _menu: &NSMenu, item: Option<&NSMenuItem>) {
                clear_hover_unless(item);
            }

            #[unsafe(method(menuWillOpen:))]
            fn menu_will_open(&self, menu: &NSMenu) {
                MENU_OPEN.with(|o| o.set(true));
                refresh_meeting_row(menu);
                fit_to_menu_width(menu.size().width);
                clear_hover();
                hover_from_pointer();
                start_option_tracking();
            }

            #[unsafe(method(menuDidClose:))]
            fn menu_did_close(&self, _menu: &NSMenu) {
                MENU_OPEN.with(|o| o.set(false));
                clear_hover();
                stop_option_tracking();
                stop_flash();
                if REBUILD_PENDING.with(|p| p.replace(false)) {
                    post(REBUILD_TAG);
                }
            }
        }
    );

    thread_local! {
        static MEETING_TAG: Cell<Option<isize>> = const { Cell::new(None) };
    }

    fn refresh_meeting_row(menu: &NSMenu) {
        let (Some(tag), Some(title)) = (
            MEETING_TAG.with(Cell::get),
            super::meetings::live_stop_title(),
        ) else {
            return;
        };
        if let Some(item) = menu.itemWithTag(tag) {
            item.setTitle(&NSString::from_str(&title));
        }
    }

    pub(super) fn set_meeting_title(title: Option<&str>, cx: &App) {
        if !cx.has_global::<Tray>() {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let tray = cx.global::<Tray>();
        if MODE_LABEL.with(Cell::get).is_some() {
            return;
        }
        let title = title.filter(|_| !tray.recording).unwrap_or("");
        set_button_title(tray, title, mtm);
    }

    fn set_button_title(tray: &Tray, title: &str, mtm: MainThreadMarker) {
        let Some(button) = tray.status_item.button(mtm) else {
            return;
        };
        unsafe {
            let _: () = msg_send![&*button, setTitle: &*NSString::from_str(title)];
            let _: () = msg_send![&*button, setImagePosition: if title.is_empty() { 1usize } else { 2usize }];
        }
    }

    pub(super) fn post(tag: isize) {
        TRAY_TX.with(|tx| {
            if let Some(sender) = tx.borrow().as_ref() {
                let _ = sender.send(tag);
            }
        });
    }

    struct Tray {
        status_item: Retained<NSStatusItem>,
        target: Retained<TrayTarget>,
        menu: Option<Retained<NSMenu>>,
        /// Tag -> item, rebuilt with the menu. The index *is* the tag.
        actions: Vec<TrayItem>,
        mode: Mode,
        previous: Vec<PreviousItem>,
        previous_generation: u64,
        recording: bool,
        restored_controls: bool,
        paused: bool,
        /// A Notes meeting is recording: the icon shows it, as for Studio.
        notes_recording: bool,
    }

    impl Global for Tray {}

    /// Install the status item. Called once from `main`, after the window
    /// registry exists -- every handler reaches into it.
    pub fn init(cx: &mut App) {
        let Some(tray) = create_status_item() else {
            tracing::error!("no NSStatusItem; the tray is not available");
            return;
        };
        cx.set_global(tray);
        set_visible(
            !crate::store::GeneralSettings::load().hide_menu_bar_icon,
            cx,
        );
        install_key_hook();

        let (tx, rx) = flume::unbounded::<isize>();
        TRAY_TX.with(|slot| *slot.borrow_mut() = Some(tx));

        // The drain. One task for the life of the process: every tray click
        // arrives here, on the foreground executor, with nothing borrowed.
        cx.spawn(async move |cx| {
            while let Ok(tag) = rx.recv_async().await {
                cx.update(|cx| {
                    if tag == REBUILD_TAG {
                        rebuild(cx);
                        return;
                    }
                    let item = cx.global::<Tray>().actions.get(tag as usize).cloned();
                    match item {
                        Some(item) => handle_item(item, cx),
                        None => tracing::warn!(tag, "tray click with no item behind it"),
                    }
                });
            }
        })
        .detach();

        rebuild(cx);

        // `create_tray`'s background thumbnail pass: the menu is up immediately
        // with no Previous items, and the library scan (plus six image decodes)
        // replaces it when it lands.
        cx.spawn(async move |cx| {
            let (previous, recent) = cx
                .background_executor()
                .spawn(async { (scan_previous(true), super::screenshots::scan_recent()) })
                .await;
            cx.update(|cx| {
                cx.global_mut::<Tray>().previous = previous;
                super::screenshots::set_recent(recent, cx);
                rebuild(cx);
            });
        })
        .detach();
    }

    fn create_status_item() -> Option<Tray> {
        let mtm = MainThreadMarker::new()?;
        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NS_VARIABLE_STATUS_ITEM_LENGTH);
        let target: Retained<TrayTarget> = unsafe { msg_send![TrayTarget::alloc(mtm), init] };

        let mode = Mode::from_store();
        let tray = Tray {
            status_item,
            target,
            menu: None,
            actions: Vec::new(),
            mode,
            previous: Vec::new(),
            previous_generation: 0,
            recording: false,
            restored_controls: false,
            paused: false,
            notes_recording: false,
        };
        apply_status(&tray);
        let button = tray.status_item.button(mtm);
        let frame = button.as_ref().map_or_else(
            || {
                objc2_foundation::NSRect::new(
                    objc2_foundation::NSPoint::new(0.0, 0.0),
                    objc2_foundation::NSSize::new(0.0, 0.0),
                )
            },
            |button| button.frame(),
        );

        tracing::info!(
            has_button = button.is_some(),
            visible = tray.status_item.isVisible(),
            width = frame.size.width,
            height = frame.size.height,
            ?mode,
            "status item created"
        );
        Some(tray)
    }

    fn apply_status(tray: &Tray) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(button) = tray.status_item.button(mtm) else {
            return;
        };
        let state = icon_state(tray.recording, tray.paused, tray.notes_recording);
        if let Some(image) = ns_image(icon_png(state), ICON_HEIGHT) {
            image.setTemplate(true);
            button.setImage(Some(&image));
        }
        let text = tooltip(tray.mode, state, None);
        unsafe {
            let _: () = msg_send![&*button, setToolTip: &*NSString::from_str(&text)];
        }
        tracing::info!(?state, tooltip = %text, "status item icon set");
    }

    fn show_mode_label(mode: Mode, cx: &mut App) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let serial = MODE_LABEL_SERIAL.with(|serial| {
            serial.set(serial.get() + 1);
            serial.get()
        });
        MODE_LABEL.with(|label| label.set(Some(serial)));
        set_button_title(cx.global::<Tray>(), mode_name(mode), mtm);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(MODE_LABEL_DURATION).await;
            cx.update(|cx| {
                if MODE_LABEL.with(Cell::get) != Some(serial) {
                    return;
                }
                MODE_LABEL.with(|label| label.set(None));
                set_meeting_title(super::meetings::current_title(cx).as_deref(), cx);
            });
        })
        .detach();
    }

    fn clear_mode_label() {
        MODE_LABEL.with(|label| label.set(None));
    }

    /// An `NSImage` from PNG bytes, scaled to `height` points with its aspect
    /// preserved -- the conversion muda and tray-icon both do.
    fn ns_image(bytes: &[u8], height: f64) -> Option<Retained<NSImage>> {
        let data = NSData::with_bytes(bytes);
        let image = NSImage::initWithData(NSImage::alloc(), &data)?;
        let size = image.size();
        if size.height > 0.0 {
            image.setSize(objc2_foundation::NSSize::new(
                size.width / (size.height / height),
                height,
            ));
        }
        Some(image)
    }

    /// An SF Symbol at the size the system serves it (15-20pt, the range menu
    /// icons live in) -- already a template image. The API only exists on
    /// macOS 11+, and an unknown name comes back nil; both cases leave the
    /// row bare rather than falling back to the raster, which Windows owns.
    pub(super) fn symbol_image(name: &str) -> Option<Retained<NSImage>> {
        if !objc2::available!(macos = 11.0) {
            return None;
        }
        NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
    }

    pub(super) fn row_image(symbol: &str) -> Option<Retained<NSImage>> {
        symbol_image(symbol).or_else(|| symbol_image(fallback_symbol(symbol)?))
    }

    pub(crate) fn menu_open() -> bool {
        MENU_OPEN.with(Cell::get)
    }

    /// Rebuild the menu from the current mode and Previous cache, and attach it
    /// (unless a recording is running, in which case the *button* owns the
    /// click -- see [`set_recording`]). While the menu is open the rows are
    /// retargeted in place instead; the menu is only rebuilt once it closes.
    pub fn rebuild(cx: &mut App) {
        if menu_open() {
            REBUILD_PENDING.with(|p| p.set(true));
            return;
        }
        if !cx.has_global::<Tray>() {
            return;
        }
        let (mode, target) = {
            let tray = cx.global::<Tray>();
            (tray.mode, tray.target.clone())
        };
        let entries = current_menu_entries(cx, mode);
        let mut actions = Vec::new();
        let menu = build_ns_menu(&entries, &target, &mut actions, cx);
        menu.setDelegate(Some(ProtocolObject::from_ref(&*target)));

        cx.global::<Tray>().status_item.setMenu(Some(&menu));

        MEETING_TAG.with(|slot| {
            slot.set(
                actions
                    .iter()
                    .position(|item| *item == TrayItem::MeetingToggle)
                    .map(|index| index as isize),
            )
        });
        let tray = cx.global_mut::<Tray>();
        tray.actions = actions;
        tray.menu = Some(menu);
        apply(mode, current_option());
    }

    fn build_ns_menu(
        entries: &[Entry],
        target: &TrayTarget,
        actions: &mut Vec<TrayItem>,
        cx: &App,
    ) -> Retained<NSMenu> {
        let mtm =
            MainThreadMarker::new().expect("tray menu construction must run on the main thread");
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        fill_ns_menu(&menu, entries, target, actions, cx);
        menu
    }

    fn fill_ns_menu(
        menu: &NSMenu,
        entries: &[Entry],
        target: &TrayTarget,
        actions: &mut Vec<TrayItem>,
        cx: &App,
    ) {
        let mtm =
            MainThreadMarker::new().expect("tray menu construction must run on the main thread");
        menu.removeAllItems();
        ROWS.with(|rows| rows.borrow_mut().clear());
        // With the screenshot block in the menu the capture rows always
        // record, and holding Option shows no alternates, as in the reference.
        let swaps = !entries.iter().any(|entry| {
            matches!(
                entry,
                Entry::Item {
                    item: Some(TrayItem::Shot(_)),
                    ..
                }
            )
        });

        for (index, entry) in entries.iter().enumerate() {
            // A header with rows under it; one that ends the menu (the
            // version below Quit) keeps the system's quiet header.
            if let Entry::SectionHeader { title } = entry
                && index + 1 < entries.len()
            {
                menu.addItem(&section_heading(title, mtm));
                continue;
            }
            if let Entry::ModePicker { mode } = entry {
                if objc2::available!(macos = 14.0) {
                    append_mode_picker(menu, *mode, actions, mtm);
                } else {
                    let submenu = mode_submenu(*mode);
                    menu.addItem(&build_ns_item(&submenu, target, actions, mtm));
                }
                continue;
            }

            if let Entry::Item {
                title,
                item: Some(tray_item),
                enabled,
                ..
            } = entry
                && swaps
                && let Some((target_type, record_item, screenshot_item)) = capture_pair(tray_item)
            {
                let menu_item = new_menu_item(title, Some(sel!(capTrayItem:)), mtm);
                unsafe { menu_item.setTarget(Some(target)) };
                menu_item.setEnabled(*enabled);
                let record_tag = actions.len() as isize;
                actions.push(record_item.clone());
                let screenshot_tag = actions.len() as isize;
                actions.push(screenshot_item.clone());
                let record_accelerator = accelerator_for(&record_item, cx);
                let screenshot_accelerator = accelerator_for(&screenshot_item, cx);
                ROWS.with(|rows| {
                    rows.borrow_mut().push(ActionRow {
                        item: menu_item.clone(),
                        target: target_type,
                        record_item,
                        screenshot_item,
                        record_tag,
                        screenshot_tag,
                        record_accelerator,
                        screenshot_accelerator,
                    });
                });
                menu.addItem(&menu_item);
                continue;
            }

            let menu_item = build_ns_item(entry, target, actions, mtm);
            menu.addItem(&menu_item);
        }
    }

    /// The system's section header text is too faint to read as a heading, and
    /// AppKit draws a header's or disabled row's title in its own colour, so
    /// the heading is a label view: the header's size, inset and row height,
    /// in the label colour at 70%, which stays below the rows. The 70% is the
    /// view's alpha, not `colorWithAlphaComponent`: that copy is resolved for
    /// the appearance at build time, so a dark-to-light switch while Cap runs
    /// left the headings white on a light menu.
    fn section_heading(title: &str, mtm: MainThreadMarker) -> Retained<NSMenuItem> {
        const INSET: f64 = 14.0;
        const HEIGHT: f64 = 22.0;
        let label = NSTextField::labelWithString(&NSString::from_str(title), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize_weight(
            NSFont::smallSystemFontSize(),
            unsafe { NSFontWeightSemibold },
        )));
        label.setTextColor(Some(&NSColor::labelColor()));
        label.setAlphaValue(0.7);
        label.sizeToFit();
        let size = label.frame().size;
        let view = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(size.width + INSET * 2.0, HEIGHT),
            ),
        );
        label.setFrameOrigin(NSPoint::new(
            INSET,
            ((HEIGHT - size.height) / 2.0 - 1.0).round(),
        ));
        view.addSubview(&label);
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        let item = NSMenuItem::new(mtm);
        item.setTitle(&NSString::from_str(title));
        item.setEnabled(false);
        item.setView(Some(&view));
        item
    }

    fn capture_pair(item: &TrayItem) -> Option<(TargetType, TrayItem, TrayItem)> {
        match item {
            TrayItem::RecordDisplay | TrayItem::ScreenshotDisplay => Some((
                TargetType::Display,
                TrayItem::RecordDisplay,
                TrayItem::ScreenshotDisplay,
            )),
            TrayItem::RecordWindow | TrayItem::ScreenshotWindow => Some((
                TargetType::Window,
                TrayItem::RecordWindow,
                TrayItem::ScreenshotWindow,
            )),
            TrayItem::RecordArea | TrayItem::ScreenshotArea => Some((
                TargetType::Area,
                TrayItem::RecordArea,
                TrayItem::ScreenshotArea,
            )),
            _ => None,
        }
    }

    fn accelerator_for(item: &TrayItem, cx: &App) -> Option<Accelerator> {
        super::hotkey_action(item)
            .and_then(|action| crate::hotkeys::accelerator(action, cx))
            .map(Into::into)
    }

    fn intent_for(mode: Mode, option: bool) -> Intent {
        match (mode == Mode::Screenshot, option) {
            (false, false) | (true, true) => Intent::Record,
            (false, true) | (true, false) => Intent::Screenshot,
        }
    }

    pub(super) fn current_option() -> bool {
        NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Option)
    }

    /// Retarget the four capture rows for `mode` and the Option key. Both
    /// actions are already in `Tray::actions`, so swapping is only a tag
    /// change. Native AppKit alternate items pair on a shared key equivalent
    /// and different modifier masks; these rows need a different accelerator
    /// per intent, so they cannot be a native pair.
    pub(super) fn apply(mode: Mode, option: bool) {
        CURRENT_MODE.set(Some(mode));
        let intent = intent_for(mode, option);
        ROWS.with(|rows| {
            let rows = rows.borrow();
            for row in rows.iter() {
                let (title, item, tag, accelerator) = match intent {
                    Intent::Record => (
                        super::capture_title(row.target, false),
                        &row.record_item,
                        row.record_tag,
                        row.record_accelerator,
                    ),
                    Intent::Screenshot => (
                        super::capture_title(row.target, true),
                        &row.screenshot_item,
                        row.screenshot_tag,
                        row.screenshot_accelerator,
                    ),
                };
                row.item.setTitle(&NSString::from_str(title));
                row.item.setTag(tag);
                set_key_equivalent(&row.item, accelerator);
                set_row_image(&row.item, item);
            }
        });
    }

    fn set_key_equivalent(item: &NSMenuItem, accelerator: Option<Accelerator>) {
        item.setKeyEquivalent(&NSString::from_str(""));
        item.setKeyEquivalentModifierMask(NSEventModifierFlags::empty());
        if let Some(accelerator) = accelerator
            && let Some(key) = key_equivalent(accelerator.code)
        {
            item.setKeyEquivalent(&NSString::from_str(&key));
            item.setKeyEquivalentModifierMask(modifier_flags(accelerator.modifiers));
        }
    }

    fn set_row_image(item: &NSMenuItem, tray_item: &TrayItem) {
        let Some(symbol) = row_symbol(tray_item) else {
            return;
        };
        let Some(image) = row_image(symbol) else {
            tracing::warn!(symbol, "SF Symbol not resolved");
            return;
        };
        image.setTemplate(true);
        item.setImage(Some(&image));
        crate::platform::set_nsmenu_item_prefers_visible_image(item);
    }

    /// `CAP_GPUI_AUTO_TRAY=open_menu:<seconds>`: open the menu as a click on the
    /// status item would, and close it after `hold` seconds, for recording
    /// the menu on a machine where synthetic clicks are dropped.
    #[cfg(debug_assertions)]
    pub(super) fn demo_open_menu(hold: f64, cx: &App) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(tray) = cx.try_global::<Tray>() else {
            return;
        };
        let Some(button) = tray.status_item.button(mtm) else {
            return;
        };
        if let Some(menu) = tray.menu.clone() {
            let block = block2::RcBlock::new(move |_timer: NonNull<NSTimer>| {
                menu.cancelTracking();
            });
            let timer =
                unsafe { NSTimer::timerWithTimeInterval_repeats_block(hold, false, &block) };
            unsafe {
                NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSEventTrackingRunLoopMode);
            }
        }
        // After this update returns: the click runs the menu's own tracking
        // loop, which must not run under a gpui borrow.
        unsafe {
            let _: () = msg_send![
                &*button,
                performSelector: sel!(performClick:),
                withObject: None::<&objc2::runtime::AnyObject>,
                afterDelay: 0.0f64
            ];
        }
    }

    pub(super) fn start_option_tracking() {
        // Sync to the real modifier state first; the rows may have been stamped
        // by a rebuild that ran while Option was still held.
        let held = current_option();
        OPTION_HELD.set(held);
        if let Some(mode) = CURRENT_MODE.get() {
            apply(mode, held);
        }

        OPTION_TIMER.with(|slot| {
            if slot.borrow().is_some() {
                return;
            }
            let block = block2::RcBlock::new(|_timer: NonNull<NSTimer>| {
                let held = current_option();
                if OPTION_HELD.replace(held) != held
                    && let Some(mode) = CURRENT_MODE.get()
                {
                    apply(mode, held);
                    refit_picker_to_menu();
                }
            });
            let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(0.05, true, &block) };
            let run_loop = NSRunLoop::currentRunLoop();
            unsafe {
                run_loop.addTimer_forMode(&timer, NSEventTrackingRunLoopMode);
            }
            *slot.borrow_mut() = Some(timer);
        });
    }

    pub(super) fn refit_picker_to_menu() {
        ROWS.with(|rows| {
            let rows = rows.borrow();
            let Some(row) = rows.first() else {
                return;
            };
            let Some(menu) = (unsafe { row.item.menu() }) else {
                return;
            };
            menu.update();
            super::mac_mode_picker::fit_to_menu_width(menu.size().width);
        });
    }

    pub(super) fn stop_option_tracking() {
        OPTION_TIMER.with(|slot| {
            if let Some(timer) = slot.borrow_mut().take() {
                timer.invalidate();
            }
        });
        OPTION_HELD.set(false);
    }

    fn build_ns_item(
        entry: &Entry,
        target: &TrayTarget,
        actions: &mut Vec<TrayItem>,
        mtm: MainThreadMarker,
    ) -> Retained<NSMenuItem> {
        match entry {
            Entry::Separator => NSMenuItem::separatorItem(mtm),
            Entry::ModePicker { mode } => {
                let submenu = mode_submenu(*mode);
                build_ns_item(&submenu, target, actions, mtm)
            }
            Entry::Item {
                title,
                item,
                enabled,
                icon,
                accelerator,
                ..
            } => {
                let menu_item = new_menu_item(title, Some(sel!(capTrayItem:)), mtm);
                unsafe { menu_item.setTarget(Some(target)) };
                menu_item.setEnabled(*enabled && item.is_some());
                if let Some(item) = item {
                    menu_item.setTag(actions.len() as isize);
                    actions.push(item.clone());
                }
                if let Some(accelerator) = accelerator
                    && let Some(key) = key_equivalent(accelerator.code)
                {
                    menu_item.setKeyEquivalent(&NSString::from_str(&key));
                    menu_item.setKeyEquivalentModifierMask(modifier_flags(accelerator.modifiers));
                }
                if *item == Some(TrayItem::StreamingMode) {
                    menu_item.setState(if crate::streaming_mode::enabled() {
                        objc2_app_kit::NSControlStateValueOn
                    } else {
                        objc2_app_kit::NSControlStateValueOff
                    });
                }
                if *item == Some(TrayItem::OpenSettings) {
                    menu_item.setKeyEquivalent(&NSString::from_str(","));
                    menu_item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
                }
                if *item == Some(TrayItem::Quit) {
                    // Lowercase: an uppercase equivalent implies Shift, which
                    // rendered this as ⇧⌘Q.
                    menu_item.setKeyEquivalent(&NSString::from_str("q"));
                    menu_item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
                }
                if *item == Some(TrayItem::Quit) {
                    menu_item.setKeyEquivalent(&NSString::from_str("q"));
                    menu_item.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
                }
                // Previous's rows are photo thumbnails; every other iconed row
                // is an SF Symbol, template-tinted by the menu. Windows draws
                // `icon`'s raster instead.
                let photo = matches!(item, Some(TrayItem::PreviousItem(_) | TrayItem::Recent(_)));
                let image = if photo {
                    let image = icon
                        .as_deref()
                        .and_then(|bytes| ns_image(bytes, ICON_HEIGHT));
                    if image.is_none() && !crate::streaming_mode::enabled() {
                        tracing::warn!(%title, "no thumbnail for a previous row");
                    }
                    image
                } else if let Some(symbol) = item.as_ref().and_then(row_symbol) {
                    let image = row_image(symbol);
                    if image.is_none() {
                        tracing::warn!(%title, symbol, "SF Symbol not resolved");
                    }
                    image
                } else if let Some(bytes) = icon
                    .as_deref()
                    .filter(|_| matches!(item, Some(TrayItem::Shot(_))))
                {
                    // Cap's own glyph where no SF Symbol fits (Capture
                    // Previous Area's dashed arrow).
                    ns_image(bytes, ROW_IMAGE_HEIGHT)
                } else {
                    None
                };

                if let Some(image) = image {
                    image.setTemplate(!photo);
                    menu_item.setImage(Some(&image));
                    crate::platform::set_nsmenu_item_prefers_visible_image(&menu_item);
                }
                menu_item
            }
            Entry::SectionHeader { title } => {
                if objc2::available!(macos = 14.0) {
                    NSMenuItem::sectionHeaderWithTitle(&NSString::from_str(title), mtm)
                } else {
                    let menu_item = NSMenuItem::new(mtm);
                    menu_item.setTitle(&NSString::from_str(title));
                    menu_item.setEnabled(false);
                    menu_item
                }
            }
            Entry::Submenu {
                title,
                enabled,
                items,
                icon,
            } => {
                let menu_item = new_menu_item(title, Some(sel!(capTrayItem:)), mtm);
                unsafe { menu_item.setTarget(Some(target)) };
                let submenu = NSMenu::new(mtm);
                submenu.setAutoenablesItems(false);
                for item in items {
                    submenu.addItem(&build_ns_item(item, target, actions, mtm));
                }
                menu_item.setSubmenu(Some(&submenu));
                // Only Previous carries a header glyph; its own rows keep
                // their photos, its header gets the symbol Windows draws the
                // raster for.
                if icon.is_some()
                    && let Some(image) = symbol_image(PREVIOUS_SYMBOL)
                {
                    image.setTemplate(true);
                    menu_item.setImage(Some(&image));
                }
                menu_item.setEnabled(*enabled);
                menu_item
            }
        }
    }

    pub(super) fn modifier_flags(modifiers: super::Modifiers) -> NSEventModifierFlags {
        let mut flags = NSEventModifierFlags::empty();
        if modifiers.contains(super::Modifiers::SUPER) {
            flags |= NSEventModifierFlags::Command;
        }
        if modifiers.contains(super::Modifiers::CONTROL) {
            flags |= NSEventModifierFlags::Control;
        }
        if modifiers.contains(super::Modifiers::ALT) {
            flags |= NSEventModifierFlags::Option;
        }
        if modifiers.contains(super::Modifiers::SHIFT) {
            flags |= NSEventModifierFlags::Shift;
        }
        flags
    }

    /// The character AppKit wants for a menu key equivalent. Function keys use
    /// the `NSF1FunctionKey`..`NSF35FunctionKey` private-use range.
    pub(super) fn key_equivalent(code: super::Code) -> Option<String> {
        use super::Code;

        let character = match code {
            Code::KeyA => "a",
            Code::KeyB => "b",
            Code::KeyC => "c",
            Code::KeyD => "d",
            Code::KeyE => "e",
            Code::KeyF => "f",
            Code::KeyG => "g",
            Code::KeyH => "h",
            Code::KeyI => "i",
            Code::KeyJ => "j",
            Code::KeyK => "k",
            Code::KeyL => "l",
            Code::KeyM => "m",
            Code::KeyN => "n",
            Code::KeyO => "o",
            Code::KeyP => "p",
            Code::KeyQ => "q",
            Code::KeyR => "r",
            Code::KeyS => "s",
            Code::KeyT => "t",
            Code::KeyU => "u",
            Code::KeyV => "v",
            Code::KeyW => "w",
            Code::KeyX => "x",
            Code::KeyY => "y",
            Code::KeyZ => "z",
            Code::Digit0 => "0",
            Code::Digit1 => "1",
            Code::Digit2 => "2",
            Code::Digit3 => "3",
            Code::Digit4 => "4",
            Code::Digit5 => "5",
            Code::Digit6 => "6",
            Code::Digit7 => "7",
            Code::Digit8 => "8",
            Code::Digit9 => "9",
            Code::Backquote => "`",
            Code::Backslash => "\\",
            Code::BracketLeft => "[",
            Code::BracketRight => "]",
            Code::Comma => ",",
            Code::Equal => "=",
            Code::Minus => "-",
            Code::Period => ".",
            Code::Quote => "'",
            Code::Semicolon => ";",
            Code::Slash => "/",
            Code::Space => " ",
            Code::Enter => "\r",
            Code::Tab => "\t",
            Code::Escape => "\u{1b}",
            Code::Backspace => "\u{8}",
            Code::Delete => "\u{7f}",
            Code::ArrowUp => "\u{f700}",
            Code::ArrowDown => "\u{f701}",
            Code::ArrowLeft => "\u{f702}",
            Code::ArrowRight => "\u{f703}",
            Code::Home => "\u{f729}",
            Code::End => "\u{f72b}",
            Code::PageUp => "\u{f72c}",
            Code::PageDown => "\u{f72d}",
            Code::F1 => "\u{f704}",
            Code::F2 => "\u{f705}",
            Code::F3 => "\u{f706}",
            Code::F4 => "\u{f707}",
            Code::F5 => "\u{f708}",
            Code::F6 => "\u{f709}",
            Code::F7 => "\u{f70a}",
            Code::F8 => "\u{f70b}",
            Code::F9 => "\u{f70c}",
            Code::F10 => "\u{f70d}",
            Code::F11 => "\u{f70e}",
            Code::F12 => "\u{f70f}",
            Code::F13 => "\u{f710}",
            Code::F14 => "\u{f711}",
            Code::F15 => "\u{f712}",
            Code::F16 => "\u{f713}",
            Code::F17 => "\u{f714}",
            Code::F18 => "\u{f715}",
            Code::F19 => "\u{f716}",
            Code::F20 => "\u{f717}",
            _ => return None,
        };
        Some(character.to_string())
    }

    fn new_menu_item(
        title: &str,
        action: Option<Sel>,
        mtm: MainThreadMarker,
    ) -> Retained<NSMenuItem> {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&NSString::from_str(title));
        unsafe { item.setAction(action) };
        item.setKeyEquivalent(&NSString::from_str(""));
        item
    }

    pub fn restore_recording_controls(paused: bool, cx: &mut App) -> bool {
        if !cx.has_global::<Tray>() {
            return false;
        }
        cx.global_mut::<Tray>().restored_controls = true;
        set_visible(true, cx);
        set_recording(true, cx);
        set_paused(paused, cx);
        let item = &cx.global::<Tray>().status_item;
        item.isVisible() && MainThreadMarker::new().is_some_and(|mtm| item.button(mtm).is_some())
    }

    pub fn set_recording(recording: bool, cx: &mut App) {
        if !cx.has_global::<Tray>() {
            return;
        }
        {
            let tray = cx.global_mut::<Tray>();
            tray.recording = recording;
            if !recording {
                tray.paused = false;
            }
        }
        if !recording && std::mem::take(&mut cx.global_mut::<Tray>().restored_controls) {
            set_visible(
                !crate::store::GeneralSettings::load().hide_menu_bar_icon,
                cx,
            );
        }
        clear_mode_label();
        apply_status(cx.global::<Tray>());
        let title = if recording {
            None
        } else {
            super::meetings::current_title(cx)
        };
        set_meeting_title(title.as_deref(), cx);
        rebuild(cx);
        tracing::info!(recording, "tray recording state");
    }

    pub fn set_visible(visible: bool, cx: &mut App) {
        if !cx.has_global::<Tray>() {
            return;
        }
        cx.global::<Tray>().status_item.setVisible(visible);
        tracing::info!(visible, "status item visibility");
    }

    pub fn set_paused(paused: bool, cx: &mut App) {
        if !cx.has_global::<Tray>() || cx.global::<Tray>().paused == paused {
            return;
        }
        cx.global_mut::<Tray>().paused = paused;
        apply_status(cx.global::<Tray>());
    }

    /// Shows a Notes recording on the icon (the menu stays as it is).
    pub fn set_notes_recording(on: bool, cx: &mut App) {
        if !cx.has_global::<Tray>() || cx.global::<Tray>().notes_recording == on {
            return;
        }
        cx.global_mut::<Tray>().notes_recording = on;
        apply_status(cx.global::<Tray>());
    }

    /// Takes the mode rather than re-reading the store, because the caller has
    /// only just written it and a re-read is a race the tray loses.
    pub fn mode_changed(mode: Mode, cx: &mut App) {
        if !cx.has_global::<Tray>() {
            return;
        }
        if cx.global::<Tray>().mode == mode {
            return;
        }
        cx.global_mut::<Tray>().mode = mode;
        apply_status(cx.global::<Tray>());
        if !cx.global::<Tray>().recording {
            show_mode_label(mode, cx);
        }
        rebuild(cx);
    }

    /// `NewStudioRecordingAdded` -> `add_new_item_to_cache` + `refresh_tray_menu`.
    pub fn refresh_previous(cx: &mut App) {
        if !cx.has_global::<Tray>() {
            return;
        }
        let tray = cx.global_mut::<Tray>();
        tray.previous_generation = tray.previous_generation.wrapping_add(1);
        let generation = tray.previous_generation;
        cx.spawn(async move |cx| {
            let (previous, recent) = cx
                .background_executor()
                .spawn(async { (scan_previous(true), super::screenshots::scan_recent()) })
                .await;
            cx.update(|cx| {
                if !cx.has_global::<Tray>() || cx.global::<Tray>().previous_generation != generation
                {
                    return;
                }
                cx.global_mut::<Tray>().previous = previous;
                super::screenshots::set_recent(recent, cx);
                rebuild(cx);
            });
        })
        .detach();
    }

    /// The Previous items currently in the menu -- the harness reads this to
    /// pick one to activate, and the recording-lifecycle check asserts the new
    /// recording landed in it.
    pub fn previous_items(cx: &App) -> Vec<PreviousItem> {
        if !cx.has_global::<Tray>() {
            return Vec::new();
        }
        cx.global::<Tray>().previous.clone()
    }

    /// The menu as it currently stands, for the harness dump.
    pub fn menu_snapshot(cx: &App) -> Vec<Entry> {
        if !cx.has_global::<Tray>() {
            return Vec::new();
        }
        let tray = cx.global::<Tray>();
        current_menu_entries(cx, tray.mode)
    }

    /// What the status item itself shows right now: whether a menu is
    /// attached (or the button is a stop button), the button's title, and
    /// the notes rows of the attached menu.
    #[cfg(debug_assertions)]
    pub fn debug_status(cx: &App) -> String {
        if !cx.has_global::<Tray>() {
            return "no-tray".into();
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return "off-main".into();
        };
        let tray = cx.global::<Tray>();
        let title = tray
            .status_item
            .button(mtm)
            .map(|button| button.title().to_string())
            .unwrap_or_default();
        let attached = tray.status_item.menu(mtm);
        let rows = attached
            .as_ref()
            .map(|menu| {
                let tag = MEETING_TAG.with(Cell::get);
                let count = menu.numberOfItems();
                let meeting = tag
                    .and_then(|tag| menu.itemWithTag(tag))
                    .map(|item| item.title().to_string());
                format!("items={count} notes_row={meeting:?}")
            })
            .unwrap_or_else(|| "none".into());
        let state = icon_state(tray.recording, tray.paused, tray.notes_recording);
        format!(
            "{{recording={} paused={} icon={:?} tooltip={:?} menu={} title={:?}}}",
            tray.recording,
            tray.paused,
            state,
            tooltip(tray.mode, state, None),
            rows,
            title
        )
    }

    pub fn refresh_menu(cx: &mut App) {
        rebuild(cx);
    }
}

#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
pub use windows::*;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod stub {
    use gpui::App;

    use super::{Entry, PreviousItem, current_menu_entries, scan_previous};

    pub fn init(_cx: &mut App) {}
    pub fn set_recording(_recording: bool, _cx: &mut App) {}
    pub fn set_paused(_paused: bool, _cx: &mut App) {}
    pub fn set_visible(_visible: bool, _cx: &mut App) {}
    pub fn set_notes_recording(_on: bool, _cx: &mut App) {}
    pub fn mode_changed(_mode: crate::main_window::Mode, _cx: &mut App) {}
    pub fn refresh_previous(_cx: &mut App) {}
    pub fn refresh_menu(_cx: &mut App) {}
    pub fn previous_items(_cx: &App) -> Vec<PreviousItem> {
        scan_previous(false)
    }
    pub fn menu_snapshot(cx: &App) -> Vec<Entry> {
        current_menu_entries(cx, crate::main_window::Mode::from_store())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub use stub::*;

/// Keeps the `Global` import honest on non-mac builds.
#[allow(dead_code)]
fn _global_bound<T: Global>() {}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn incomplete_previous_recording_opens_only_its_local_movie() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("Previous.cap");
        let content = project.join("content");
        std::fs::create_dir_all(&content).unwrap();
        let output = content.join("output.mp4");
        std::fs::write(&output, b"local copy").unwrap();
        std::fs::write(
            project.join("recording-meta.json"),
            r#"{"pretty_name":"Previous","fps":30,"sharing":{"id":"prior","link":"https://example.invalid/prior"}}"#,
        ).unwrap();
        assert!(matches!(
            previous_target(&project),
            Some(PreviousTarget::Link(link)) if link == "https://example.invalid/prior"
        ));
        assert_eq!(
            crate::recordings_overlay::saved_recording_link(&project)
                .unwrap()
                .as_deref(),
            Some("https://example.invalid/prior"),
        );
        for name in [".instant-video-incomplete", ".instant-audio-incomplete"] {
            std::fs::write(content.join(name), []).unwrap();
            assert!(matches!(
                previous_target(&project),
                Some(PreviousTarget::Local(path)) if path == output
            ));
            assert!(crate::recordings_overlay::saved_recording_link(&project).is_err());
        }
        std::fs::remove_file(output).unwrap();
        assert!(previous_target(&project).is_none());
    }

    /// `load_thumbnail_data`'s cover-crop: the scale is the *max* of the two
    /// ratios, so the short side reaches 32 and the long side overhangs, and
    /// the overhang is split evenly.
    #[test]
    fn thumbnails_cover_crop_from_the_centre() {
        // Wide: 1920x1080 -> scale 32/1080, so 57x32 with 12px cropped each side.
        assert_eq!(cover_crop_geometry(1920, 1080, 32), (57, 32, 12, 0));
        // Tall: 1080x1920 -> the transpose.
        assert_eq!(cover_crop_geometry(1080, 1920, 32), (32, 57, 0, 12));
        // Square: no crop at all.
        assert_eq!(cover_crop_geometry(424, 424, 32), (32, 32, 0, 0));
        // Smaller than the target still upscales to cover.
        assert_eq!(cover_crop_geometry(16, 8, 32), (64, 32, 16, 0));
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("cap-tray-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        root
    }

    fn bundle_display_jpg(bundle: &Path, width: u32, height: u32) -> PathBuf {
        let screenshots = bundle.join("screenshots");
        std::fs::create_dir_all(&screenshots).unwrap();
        let display = screenshots.join("display.jpg");
        image::RgbImage::from_fn(width, height, |x, y| {
            let noise = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)) % 48;
            image::Rgb([
                (x * 255 / width) as u8 ^ noise as u8,
                (y * 255 / height) as u8,
                ((x + y) % 256) as u8,
            ])
        })
        .save_with_format(&display, image::ImageFormat::Jpeg)
        .unwrap();
        display
    }

    fn cached_thumbnails(display: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(display.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("thumbnail-"))
            })
            .collect()
    }

    #[test]
    fn previous_thumbnails_reuse_the_recents_cache() {
        let root = temp_root("cache");
        let display = bundle_display_jpg(&root.join("bundle.cap"), 1512, 982);

        let cold = load_thumbnail_png(&display).expect("a thumbnail from the original");
        let cold = image::load_from_memory(&cold).unwrap();
        assert_eq!(
            (cold.width(), cold.height()),
            (THUMBNAIL_SIZE, THUMBNAIL_SIZE)
        );
        let cached = cached_thumbnails(&display);
        assert_eq!(cached.len(), 1, "the first scan fills the Recents cache");
        assert_eq!(image::image_dimensions(&cached[0]).unwrap(), (392, 255));

        let marker = image::Rgb([200, 30, 90]);
        image::RgbImage::from_pixel(392, 255, marker)
            .save_with_format(&cached[0], image::ImageFormat::Jpeg)
            .unwrap();
        let marker_bytes = std::fs::read(&cached[0]).unwrap();

        let warm = load_thumbnail_png(&display).expect("a thumbnail from the cache");
        assert_eq!(cached_thumbnails(&display), cached);
        assert_eq!(
            std::fs::read(&cached[0]).unwrap(),
            marker_bytes,
            "a hit rewrites nothing"
        );
        let warm = image::load_from_memory(&warm).unwrap().into_rgb8();
        assert!(
            warm.pixels().all(|pixel| pixel
                .0
                .iter()
                .zip(marker.0)
                .all(|(a, b)| a.abs_diff(b) <= 3)),
            "the warm icon is built from the cached thumbnail, not the original"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn previous_thumbnails_keep_png_transparency_cold_and_warm() {
        let root = temp_root("alpha");
        std::fs::create_dir_all(&root).unwrap();
        let png = root.join("screenshot.png");
        image::RgbaImage::from_fn(800, 600, |x, _| {
            if x < 400 {
                image::Rgba([0, 0, 0, 0])
            } else {
                image::Rgba([220, 40, 40, 255])
            }
        })
        .save_with_format(&png, image::ImageFormat::Png)
        .unwrap();

        for scan in ["cold", "warm"] {
            let icon = image::load_from_memory(&load_thumbnail_png(&png).unwrap())
                .unwrap()
                .into_rgba8();
            assert_eq!(icon.dimensions(), (THUMBNAIL_SIZE, THUMBNAIL_SIZE));
            assert!(icon.get_pixel(0, 0)[3] < 8, "{scan} scan lost the corner");
            assert!(
                icon.get_pixel(2, 16)[3] < 8,
                "{scan} scan lost the transparent half"
            );
            assert!(
                icon.get_pixel(29, 16)[3] > 247,
                "{scan} scan lost the opaque half"
            );
        }
        let cache = library::thumbnail_cache_file(&png).unwrap();
        assert!(
            !cache.exists(),
            "a transparent PNG never goes through the alpha-dropping cache"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn previous_thumbnails_reuse_the_cache_for_an_opaque_png() {
        let root = temp_root("opaque-png");
        std::fs::create_dir_all(&root).unwrap();
        let png = root.join("screenshot.png");
        image::RgbImage::from_pixel(1280, 720, image::Rgb([20, 120, 220]))
            .save_with_format(&png, image::ImageFormat::Png)
            .unwrap();
        let cache = library::thumbnail_cache_file(&png).unwrap();
        std::fs::remove_file(&cache).ok();

        let cold = image::load_from_memory(&load_thumbnail_png(&png).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(cold.dimensions(), (THUMBNAIL_SIZE, THUMBNAIL_SIZE));
        assert_eq!(cold.get_pixel(0, 0)[3], 255);
        assert!(cache.exists(), "the first scan fills the shared cache");

        let marker = image::Rgb([200, 30, 90]);
        image::RgbImage::from_pixel(398, 224, marker)
            .save_with_format(&cache, image::ImageFormat::Jpeg)
            .unwrap();
        let warm = image::load_from_memory(&load_thumbnail_png(&png).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(warm.dimensions(), (THUMBNAIL_SIZE, THUMBNAIL_SIZE));
        assert!(
            warm.pixels().all(|pixel| pixel.0[..3]
                .iter()
                .zip(marker.0)
                .all(|(a, b)| a.abs_diff(b) <= 3)
                && pixel.0[3] == 255),
            "the warm icon is built from the cached thumbnail, not the original"
        );

        std::fs::remove_file(&cache).ok();
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    #[ignore]
    fn benchmark_previous_thumbnails() {
        use std::time::Instant;

        let root = temp_root("bench");
        let displays: Vec<_> = (0..MAX_PREVIOUS_ITEMS)
            .map(|index| bundle_display_jpg(&root.join(format!("{index}.cap")), 3024, 1964))
            .collect();
        let scan = || {
            let start = Instant::now();
            for display in &displays {
                let png = load_thumbnail_png(display).unwrap();
                assert_eq!(
                    image::load_from_memory(&png).unwrap().width(),
                    THUMBNAIL_SIZE
                );
            }
            start.elapsed().as_secs_f64() * 1000.0
        };
        let mut cold = Vec::new();
        let mut warm = Vec::new();
        for _ in 0..5 {
            for display in &displays {
                for path in cached_thumbnails(display) {
                    std::fs::remove_file(path).unwrap();
                }
            }
            cold.push(scan());
            warm.push(scan());
        }
        cold.sort_by(f64::total_cmp);
        warm.sort_by(f64::total_cmp);
        println!(
            "{{\"items\":{MAX_PREVIOUS_ITEMS},\"source\":\"3024x1964 jpeg\",\"cold_scan_median_ms\":{:.1},\"warm_scan_median_ms\":{:.1}}}",
            cold[2], warm[2]
        );
        std::fs::remove_dir_all(&root).ok();
    }

    fn titles(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                Entry::Separator => "-".to_string(),
                Entry::ModePicker { mode } => mode_name(*mode).to_string(),
                Entry::SectionHeader { title } => title.clone(),
                Entry::Item { title, .. } => title.clone(),
                Entry::Submenu { title, .. } => title.clone(),
            })
            .collect()
    }

    #[test]
    fn onboarding_menu_is_permissions_only() {
        let menu = build_onboarding_menu("0.1.0");
        assert_eq!(
            titles(&menu),
            vec!["Request permissions", "-", "Cap v0.1.0", "Quit Cap",]
        );
    }

    #[test]
    fn menu_matches_build_tray_menu() {
        let menu = build_menu(Mode::Studio, "0.1.0");
        // macOS renders the group as a section header naming the current
        // mode; the `mode_submenu` other platforms get keeps its group label.
        let mode_label = if cfg!(target_os = "macos") {
            "Studio"
        } else {
            "Select mode"
        };
        let mut expected = vec!["Open main window", "-", mode_label, "-"];
        expected.extend([
            "Record display",
            "Record window",
            "Record area",
            "Take a screenshot",
            "Library\u{2026}",
            "-",
            "Import media\u{2026}",
            "Settings\u{2026}",
            "Streaming mode",
            "Upload logs",
            "-",
        ]);
        // The version row is a section header below Quit on macOS and a
        // disabled row above it everywhere else.
        if cfg!(target_os = "macos") {
            expected.extend(["Quit Cap", "Cap v0.1.0"]);
        } else {
            expected.extend(["Cap v0.1.0", "Quit Cap"]);
        }
        assert_eq!(titles(&menu), expected);
    }

    /// Screenshot mode relabels the three target rows and drops "Take a
    /// Screenshot" entirely.
    #[test]
    fn screenshot_mode_relabels_the_capture_rows() {
        let menu = build_menu(Mode::Screenshot, "0.1.0");
        let titles = titles(&menu);
        let mode_label = if cfg!(target_os = "macos") {
            "Screenshot"
        } else {
            "Select mode"
        };
        assert_eq!(
            &titles[..6],
            &[
                "Open main window",
                "-",
                mode_label,
                "-",
                "Screenshot display",
                "Screenshot window",
            ]
        );
        assert!(!titles.iter().any(|title| title == "Take a screenshot"));
    }

    #[test]
    fn library_opens_on_what_the_mode_makes() {
        for (mode, item) in [
            (Mode::Studio, TrayItem::ViewAllRecordings),
            (Mode::Instant, TrayItem::ViewAllRecordings),
            (Mode::Screenshot, TrayItem::ViewAllScreenshots),
        ] {
            let menu = build_menu(mode, "0.1.0");
            let library: Vec<_> = menu
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Item {
                        title,
                        item: Some(item),
                        ..
                    } if title == "Library\u{2026}" => Some(item.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(library, [item], "{mode:?}");
        }
    }

    #[test]
    fn the_current_mode_is_ticked() {
        for (mode, expected) in [
            (
                Mode::Studio,
                ["\u{2713} Studio", "   Instant", "   Screenshot"],
            ),
            (
                Mode::Instant,
                ["   Studio", "\u{2713} Instant", "   Screenshot"],
            ),
            (
                Mode::Screenshot,
                ["   Studio", "   Instant", "\u{2713} Screenshot"],
            ),
        ] {
            let Entry::Submenu { items, .. } = mode_submenu(mode) else {
                panic!("the mode picker is a submenu");
            };
            assert_eq!(titles(&items), expected.to_vec());
        }
    }

    /// Only the rows with a real handler are enabled; the deviations are
    /// present and greyed, in place, so the menu keeps its shape.
    #[test]
    fn unimplemented_rows_are_present_but_disabled() {
        let menu = build_menu(Mode::Instant, "0.1.0");
        let disabled: Vec<_> = menu
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item {
                    title,
                    enabled: false,
                    ..
                } => Some(title.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            disabled,
            if cfg!(target_os = "macos") {
                Vec::<String>::new()
            } else {
                vec!["Cap v0.1.0".to_string()]
            }
        );
        assert!(menu.iter().any(|entry| matches!(
            entry,
            Entry::Item {
                title,
                item: Some(TrayItem::UploadLogs),
                enabled: true,
                ..
            } if title == "Upload logs"
        )));
    }

    #[test]
    fn upload_logs_reads_uploading_and_does_nothing_while_one_runs() {
        let mut menu = build_menu(Mode::Studio, "0.1.0");
        let before = menu.len();
        mark_logs_uploading(&mut menu);
        assert_eq!(menu.len(), before);
        assert!(!menu.iter().any(|entry| matches!(
            entry,
            Entry::Item {
                item: Some(TrayItem::UploadLogs),
                ..
            }
        )));
        assert!(menu.iter().any(|entry| matches!(
            entry,
            Entry::Item {
                title,
                item: None,
                enabled: false,
                ..
            } if title == "Uploading..."
        )));
    }
    #[test]
    fn capture_rows_have_one_entry_per_action() {
        let rows: Vec<_> = build_menu(Mode::Studio, "0.1.0")
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Item {
                    title,
                    item: Some(item),
                    ..
                } if matches!(
                    item,
                    TrayItem::RecordDisplay
                        | TrayItem::RecordWindow
                        | TrayItem::RecordArea
                        | TrayItem::ScreenshotDisplay
                        | TrayItem::ScreenshotWindow
                        | TrayItem::ScreenshotArea
                ) =>
                {
                    Some((title, item))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("Record display".to_string(), TrayItem::RecordDisplay),
                ("Record window".to_string(), TrayItem::RecordWindow),
                ("Record area".to_string(), TrayItem::RecordArea),
            ]
        );

        let rows: Vec<_> = build_menu(Mode::Screenshot, "0.1.0")
            .into_iter()
            .filter_map(|entry| match entry {
                Entry::Item {
                    title,
                    item: Some(item),
                    ..
                } if matches!(
                    item,
                    TrayItem::RecordDisplay
                        | TrayItem::RecordWindow
                        | TrayItem::RecordArea
                        | TrayItem::ScreenshotDisplay
                        | TrayItem::ScreenshotWindow
                        | TrayItem::ScreenshotArea
                ) =>
                {
                    Some((title, item))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                (
                    "Screenshot display".to_string(),
                    TrayItem::ScreenshotDisplay
                ),
                ("Screenshot window".to_string(), TrayItem::ScreenshotWindow),
                ("Screenshot area".to_string(), TrayItem::ScreenshotArea),
            ]
        );
    }


    #[test]
    fn screenshot_mode_drops_take_a_screenshot_and_recording_mode_keeps_it() {
        let has = |mode| {
            build_menu(mode, "0.1.0").iter().any(|entry| {
                matches!(
                    entry,
                    Entry::Item {
                        item: Some(TrayItem::TakeScreenshot),
                        ..
                    }
                )
            })
        };
        assert!(has(Mode::Studio));
        assert!(has(Mode::Instant));
        assert!(!has(Mode::Screenshot));
    }

    #[test]
    fn capture_rows_look_up_their_own_hotkey() {
        assert_eq!(
            hotkey_action(&TrayItem::RecordDisplay),
            Some(HotkeyAction::OpenRecordingPickerDisplay)
        );
        assert_eq!(
            hotkey_action(&TrayItem::ScreenshotDisplay),
            Some(HotkeyAction::ScreenshotDisplay)
        );
        assert_eq!(
            hotkey_action(&TrayItem::TakeScreenshot),
            Some(HotkeyAction::ScreenshotDisplay)
        );
        assert_eq!(
            hotkey_action(&TrayItem::ScreenshotWindow),
            Some(HotkeyAction::ScreenshotWindow)
        );
        assert_eq!(
            hotkey_action(&TrayItem::RecordWindow),
            Some(HotkeyAction::OpenRecordingPickerWindow)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn accelerators_render_as_appkit_key_equivalents() {
        let flags = mac::modifier_flags(Modifiers::SUPER | Modifiers::SHIFT);
        assert!(flags.contains(objc2_app_kit::NSEventModifierFlags::Command));
        assert!(flags.contains(objc2_app_kit::NSEventModifierFlags::Shift));
        assert_eq!(mac::key_equivalent(Code::Digit4).as_deref(), Some("4"));
        assert_eq!(mac::key_equivalent(Code::KeyS).as_deref(), Some("s"));
        assert_eq!(mac::key_equivalent(Code::F1).as_deref(), Some("\u{f704}"));
        assert_eq!(mac::key_equivalent(Code::MetaLeft), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn every_action_row_has_an_image_on_this_macos() {
        for item in [
            TrayItem::RecordDisplay,
            TrayItem::RecordWindow,
            TrayItem::RecordArea,
            TrayItem::ScreenshotDisplay,
            TrayItem::ScreenshotWindow,
            TrayItem::ScreenshotArea,
            TrayItem::TakeScreenshot,
            TrayItem::ImportMedia,
            TrayItem::ViewAllRecordings,
            TrayItem::ViewAllScreenshots,
        ] {
            let symbol = row_symbol(&item).unwrap();
            assert!(mac::row_image(symbol).is_some(), "{symbol} has no image");
        }
        assert!(mac::symbol_image(PREVIOUS_SYMBOL).is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_row_symbol_this_macos_lacks_draws_its_fallback() {
        assert!(mac::symbol_image("cap.no.such.symbol").is_none());
        assert!(mac::row_image("cap.no.such.symbol").is_none());
        assert_eq!(fallback_symbol(NEW_WINDOW_SYMBOL), Some(WINDOW_SYMBOL));
        assert_eq!(fallback_symbol(WINDOW_SYMBOL), None);
        assert!(mac::symbol_image(WINDOW_SYMBOL).is_some());
    }

    #[test]
    fn meeting_rows_sit_between_the_library_and_import() {
        let mut menu = build_menu(Mode::Studio, "0.1.0");
        let before = titles(&menu);
        meetings::insert(
            &mut menu,
            meetings::entries(&meetings::MeetingMenu {
                enabled: true,
                recording_secs: None,
                next: Some(meetings::NextRow {
                    label: "2:00 PM Design review".into(),
                    event_id: None,
                }),
                blank_first: false,
            }),
        );
        let after = titles(&menu);
        let import = after
            .iter()
            .position(|title| title == "Import media\u{2026}")
            .unwrap();
        assert_eq!(
            &after[import - 6..import],
            &[
                "-".to_string(),
                "Start note".to_string(),
                "New note".to_string(),
                "Open Notes".to_string(),
                "2:00 PM Design review".to_string(),
                "-".to_string(),
            ]
        );
        assert_eq!(after.len(), before.len() + 5);
        let row = menu
            .iter()
            .find(|entry| matches!(entry, Entry::Item { title, .. } if title == "2:00 PM Design review"))
            .unwrap();
        assert!(matches!(
            row,
            Entry::Item {
                enabled: false,
                item: None,
                ..
            }
        ));
    }

    #[test]
    fn meeting_rows_follow_recording_and_imminence() {
        let entries = meetings::entries(&meetings::MeetingMenu {
            enabled: true,
            recording_secs: Some(754),
            next: Some(meetings::NextRow {
                label: "2:00 PM Design review".into(),
                event_id: Some("e1".into()),
            }),
            blank_first: false,
        });
        assert!(matches!(
            &entries[0],
            Entry::Item { title, item: Some(TrayItem::MeetingToggle), .. } if title == "Stop recording · 12:34"
        ));
        assert!(matches!(
            &entries[1],
            Entry::Item {
                item: Some(TrayItem::MeetingNewNote),
                ..
            }
        ));
        let idle = meetings::entries(&meetings::MeetingMenu {
            enabled: true,
            ..Default::default()
        });
        assert!(
            matches!(&idle[0], Entry::Item { title, item: Some(TrayItem::MeetingToggle), .. } if title == "Start note"),
            "starting is the first thing in the menu"
        );
        assert!(matches!(
            &entries[3],
            Entry::Item { item: Some(TrayItem::MeetingEvent(id)), enabled: true, .. } if id == "e1"
        ));
        assert!(meetings::entries(&meetings::MeetingMenu::default()).is_empty());
        let blank = meetings::entries(&meetings::MeetingMenu {
            enabled: true,
            blank_first: true,
            ..Default::default()
        });
        assert!(
            matches!(
                &blank[0],
                Entry::Item {
                    item: Some(TrayItem::MeetingNewNote),
                    ..
                }
            ),
            "the remembered start choice comes first"
        );
        assert!(matches!(
            &blank[1],
            Entry::Item {
                item: Some(TrayItem::MeetingToggle),
                ..
            }
        ));
        let blank_recording = meetings::entries(&meetings::MeetingMenu {
            enabled: true,
            blank_first: true,
            recording_secs: Some(5),
            ..Default::default()
        });
        assert!(
            matches!(
                &blank_recording[0],
                Entry::Item {
                    item: Some(TrayItem::MeetingToggle),
                    ..
                }
            ),
            "Stop always leads while recording"
        );
        let mut menu = build_menu(Mode::Studio, "0.1.0");
        let before = titles(&menu);
        meetings::insert(&mut menu, Vec::new());
        assert_eq!(titles(&menu), before);
    }

    #[test]
    fn meeting_rows_carry_their_shortcuts() {
        assert_eq!(
            hotkey_action(&TrayItem::MeetingToggle),
            Some(HotkeyAction::ToggleMeetingNotes)
        );
        assert_eq!(
            hotkey_action(&TrayItem::MeetingOpenNotes),
            Some(HotkeyAction::OpenMeetingNotes)
        );
        assert_eq!(
            hotkey_action(&TrayItem::MeetingNewNote),
            Some(HotkeyAction::NewNote)
        );
        assert_eq!(hotkey_action(&TrayItem::MeetingEvent("e".into())), None);
    }

    #[test]
    fn menu_bar_title_only_shows_close_to_the_event() {
        let now = chrono::Utc::now();
        let event = |minutes: i64| crate::meetings_ui::live::model::EventSummary {
            id: "e".into(),
            title: "Design review with the whole team".into(),
            start: now + chrono::Duration::minutes(minutes),
            end: now + chrono::Duration::minutes(minutes + 30),
            provider: None,
            url: None,
        };
        assert_eq!(
            meetings::menu_bar_title(&event(4), now).as_deref(),
            Some("Design revi… in 4m")
        );
        assert_eq!(
            meetings::menu_bar_title(&event(-3), now).as_deref(),
            Some("Design revi… now")
        );
        assert_eq!(meetings::menu_bar_title(&event(20), now), None);
    }

    const MODES: [Mode; 3] = [Mode::Instant, Mode::Studio, Mode::Screenshot];

    #[test]
    fn the_icon_is_the_same_in_every_mode() {
        for mode in MODES {
            assert_eq!(icon_state(false, false, false), IconState::Idle, "{mode:?}");
            #[cfg(target_os = "macos")]
            assert_eq!(
                icon_png(icon_state(false, false, false)),
                icon_png(IconState::Idle)
            );
        }
    }

    #[test]
    fn only_a_capture_badges_the_icon() {
        assert_eq!(icon_state(true, false, false), IconState::Recording);
        assert_eq!(icon_state(true, true, false), IconState::Paused);
        assert_eq!(icon_state(true, false, true), IconState::Recording);
        assert_eq!(icon_state(true, true, true), IconState::Paused);
        assert_eq!(icon_state(false, false, true), IconState::Recording);
        assert_eq!(icon_state(false, true, false), IconState::Idle);
    }

    #[test]
    fn the_hover_text_names_the_mode_or_the_capture() {
        for mode in MODES {
            assert_eq!(
                tooltip(mode, IconState::Idle, None),
                format!("Cap · {}", mode_name(mode))
            );
            assert_eq!(
                tooltip(mode, IconState::Recording, Some("Standup in 5 min")),
                format!("Cap · {}", tr::tray::status_recording())
            );
            assert_eq!(
                tooltip(mode, IconState::Paused, None),
                format!("Cap · {}", tr::tray::status_paused())
            );
            assert_eq!(
                tooltip(mode, IconState::Idle, Some("Standup in 5 min")),
                "Cap · Standup in 5 min"
            );
        }
    }

    fn find<'a>(entries: &'a [Entry], wanted: &TrayItem) -> Option<&'a Entry> {
        entries.iter().find_map(|entry| match entry {
            Entry::Item {
                item: Some(item), ..
            } if item == wanted => Some(entry),
            Entry::Submenu { items, .. } => find(items, wanted),
            _ => None,
        })
    }

    #[test]
    fn the_recording_menu_leads_with_stop_and_keeps_the_rest() {
        for mode in MODES {
            let idle = build_menu(mode, "1.0.0");
            let mut recording = idle.clone();
            recording_menu(&mut recording);

            assert!(matches!(
                &recording[0],
                Entry::Item {
                    item: Some(TrayItem::StopRecording),
                    enabled: true,
                    ..
                }
            ));
            assert!(matches!(recording[1], Entry::Separator));
            assert!(!recording.iter().any(is_mode_switch), "{mode:?}");
            for row in [
                TrayItem::RecordDisplay,
                TrayItem::RecordWindow,
                TrayItem::RecordArea,
            ] {
                if let Some(Entry::Item { enabled, .. }) = find(&recording, &row) {
                    assert!(!enabled, "{row:?} stays startable in {mode:?}");
                }
            }
            for row in [
                TrayItem::OpenCap,
                TrayItem::ViewAllRecordings,
                TrayItem::ViewAllScreenshots,
                TrayItem::OpenSettings,
                TrayItem::Quit,
            ] {
                assert_eq!(find(&recording, &row), find(&idle, &row), "{row:?}");
            }
            assert_eq!(recording.len(), idle.len());
        }
    }

    #[test]
    fn the_idle_menu_has_no_stop_row() {
        for mode in MODES {
            assert!(find(&build_menu(mode, "1.0.0"), &TrayItem::StopRecording).is_none());
        }
    }

    #[test]
    fn the_stop_row_shows_the_stop_shortcut() {
        assert_eq!(
            hotkey_action(&TrayItem::StopRecording),
            Some(HotkeyAction::StopRecording)
        );
    }

    #[test]
    fn the_menu_bar_marks_are_template_images() {
        let marks: [&[u8]; 3] = [
            include_bytes!("../assets/tray/tray-icon.png"),
            include_bytes!("../assets/tray/tray-icon-recording.png"),
            include_bytes!("../assets/tray/tray-icon-paused.png"),
        ];
        let mut size = None;
        for bytes in marks {
            let image = image::load_from_memory(bytes).unwrap().into_rgba8();
            assert_eq!(*size.get_or_insert(image.dimensions()), image.dimensions());
            assert!(image.pixels().all(|pixel| pixel.0[..3] == [0, 0, 0]));
            assert!(image.pixels().any(|pixel| pixel[3] == 255));
        }
    }

    #[test]
    fn the_windows_badges_sit_on_the_idle_tile() {
        let tile = image::load_from_memory(include_bytes!("../assets/tray/tray-default-icon.png"))
            .unwrap()
            .into_rgba8();
        for bytes in [
            include_bytes!("../assets/tray/tray-icon-windows-recording.png") as &[u8],
            include_bytes!("../assets/tray/tray-icon-windows-paused.png"),
        ] {
            let badged = image::load_from_memory(bytes).unwrap().into_rgba8();
            assert_eq!(badged.dimensions(), tile.dimensions());
            let (w, h) = tile.dimensions();
            for y in 0..h / 2 {
                for x in 0..w / 2 {
                    let (a, b) = (tile.get_pixel(x, y), badged.get_pixel(x, y));
                    assert!(
                        a.0.iter().zip(b.0).all(|(a, b)| a.abs_diff(b) <= 2),
                        "({x}, {y})"
                    );
                }
            }
        }
    }
}
