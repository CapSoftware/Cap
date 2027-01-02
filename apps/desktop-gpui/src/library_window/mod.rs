//! The Library: everything Cap keeps on this computer in one window, with a
//! source-list sidebar, a home made of the latest things, and folders that
//! are either filled by hand or by rules.

mod actions;
#[doc(hidden)]
pub mod app_icons;
mod batch;
pub mod bench;
pub mod index;
pub mod items;
pub mod load;
pub mod people;
pub mod rules;
pub mod sidebar;
pub mod store;
pub mod style;
pub mod text;
pub mod thumbs;
pub mod visuals;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::Instant,
};

use chrono::{Local, NaiveDate, Utc};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, FocusHandle, FontWeight,
    Global, Hsla, InteractiveElement, IntoElement, ObjectFit, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, StyledImage as _, Subscription, Task, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, img,
    prelude::FluentBuilder, px, size, svg,
};

use self::items::{Item, ItemKey, ItemKind};
use self::load::Scan;
use self::rules::{
    Content, DateRange, EvalContext, IsOp, LengthOp, Matching, Rule, SmartFolder, TextOp,
};
use self::style::Palette;
use crate::{
    i18n::tr,
    meetings_ui::documents::{
        format,
        menu::{self, Entry},
    },
    platform,
    theme::{LocaleFont as _, Theme},
    ui::{
        KeptText, SharedTextCache, TextCache, TextInput, TextInputEvent, TextInputState, kept_text,
    },
};
use cap_meetings::apps::AppInfo;

pub const TITLE: &str = "Cap Library";
const WINDOWS_CAPTION_HEIGHT: f32 = 32.;

fn caption_height(window: &Window) -> f32 {
    if crate::ui::needs_client_caption_controls(window) {
        WINDOWS_CAPTION_HEIGHT
    } else {
        0.
    }
}

fn windows_caption(theme: crate::theme::Theme, window: &Window) -> gpui::Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(WINDOWS_CAPTION_HEIGHT))
        .flex()
        .justify_end()
        .when(cfg!(target_os = "windows"), |bar| {
            bar.window_control_area(gpui::WindowControlArea::Drag)
        })
        .when(cfg!(target_os = "linux"), |bar| {
            crate::ui::attach_client_titlebar_drag(bar, true)
        })
        .child(crate::ui::windows_caption_controls(
            theme,
            window.is_window_active(),
            window.is_maximized(),
            true,
            true,
        ))
}

#[derive(Default)]
struct LibraryWindowSlot(Option<AnyWindowHandle>);
impl Global for LibraryWindowSlot {}

#[derive(Default)]
struct LibraryMainRestore {
    hid_main: bool,
    hide_settled: bool,
}
impl Global for LibraryMainRestore {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MainRestoreState {
    library_hid_main: bool,
    main_hidden_by_app: bool,
    idle: bool,
    editors_open: bool,
    settings_open: bool,
    onboarding_open: bool,
    mode_select_open: bool,
    notes_open: bool,
    overlays_open: bool,
    picker_active: bool,
}

fn main_was_visible_before_library(
    has_app_windows: bool,
    main_hidden_by_app: bool,
    native_visible: bool,
) -> bool {
    has_app_windows && !main_hidden_by_app && native_visible
}

fn should_clear_library_hid_main(
    window_active: bool,
    main_hidden_by_app: bool,
    hide_settled: bool,
) -> bool {
    !window_active && !main_hidden_by_app && hide_settled
}

fn should_restore_main_after_library(state: MainRestoreState) -> bool {
    state.library_hid_main
        && state.main_hidden_by_app
        && state.idle
        && !state.editors_open
        && !state.settings_open
        && !state.onboarding_open
        && !state.mode_select_open
        && !state.notes_open
        && !state.overlays_open
        && !state.picker_active
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Edge-to-edge glass sidebar, a gallery home.
    Gallery,
    /// The page floats on the glass, a calm list home.
    Calm,
}

impl Direction {
    fn from_env() -> Self {
        match std::env::var("CAP_GPUI_LIBRARY_DIRECTION").as_deref() {
            Ok("b") | Ok("calm") => Self::Calm,
            _ => Self::Gallery,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KindView {
    Recordings,
    Screenshots,
    Notes,
}

impl KindView {
    fn holds(self, kind: ItemKind) -> bool {
        match self {
            Self::Recordings => kind == ItemKind::Recording,
            Self::Screenshots => kind == ItemKind::Screenshot,
            Self::Notes => kind.is_doc(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Recordings => tr::library::recordings(),
            Self::Screenshots => tr::library::screenshots(),
            Self::Notes => tr::library::notes(),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Recordings => "icons/video.svg",
            Self::Screenshots => "icons/screenshot.svg",
            Self::Notes => "icons/notebook.svg",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Home,
    Kind(KindView),
    Pinned,
    Folder(String),
    Smart(String),
    Trash,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RecordingModeFilter {
    #[default]
    All,
    Studio,
    Instant,
}

fn recording_mode_label(mode: crate::library::RecordingMode) -> &'static str {
    match mode {
        crate::library::RecordingMode::Studio => tr::main::mode::name::studio(),
        crate::library::RecordingMode::Instant => tr::main::mode::name::instant(),
    }
}

fn badge_mode_for_item(item: &Item) -> Option<crate::library::RecordingMode> {
    item.recording_mode
        .filter(|_| item.kind == ItemKind::Recording)
}

impl RecordingModeFilter {
    const ALL: [Self; 3] = [Self::All, Self::Studio, Self::Instant];

    fn all() -> &'static [Self] {
        &Self::ALL
    }

    fn matches(self, mode: Option<crate::library::RecordingMode>) -> bool {
        match self {
            Self::All => true,
            Self::Studio => mode == Some(crate::library::RecordingMode::Studio),
            Self::Instant => mode == Some(crate::library::RecordingMode::Instant),
        }
    }

    fn next(self) -> Self {
        match self {
            Self::All => Self::Studio,
            Self::Studio => Self::Instant,
            Self::Instant => Self::All,
        }
    }

    fn prev(self) -> Self {
        match self {
            Self::All => Self::Instant,
            Self::Studio => Self::All,
            Self::Instant => Self::Studio,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Studio => 1,
            Self::Instant => 2,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => tr::library::filter_all(),
            Self::Studio => recording_mode_label(crate::library::RecordingMode::Studio),
            Self::Instant => recording_mode_label(crate::library::RecordingMode::Instant),
        }
    }

    fn icon(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Studio => Some(crate::library::RecordingMode::Studio.icon()),
            Self::Instant => Some(crate::library::RecordingMode::Instant.icon()),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::All => "library-recording-filter-all",
            Self::Studio => "library-recording-filter-studio",
            Self::Instant => "library-recording-filter-instant",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Tile view: big pictures, a lead story, a balanced grid.
    Grid,
    /// Calm rows grouped by day.
    List,
}

const LAYOUT_SECTION: &str = "libraryWindow";
const LAYOUT_KEY: &str = "layout";

impl Layout {
    fn slug(self) -> &'static str {
        match self {
            Self::Grid => "magazine",
            Self::List => "list",
        }
    }

    fn from_saved(slug: Option<&str>) -> Self {
        match slug {
            Some("magazine") => Self::Grid,
            _ => Self::List,
        }
    }

    /// The person's saved choice; list until they pick, because a calm list
    /// is the least cluttered first view.
    fn saved() -> Self {
        let from_env = std::env::var("CAP_GPUI_LIBRARY_LAYOUT").ok();
        let saved = from_env.or_else(|| {
            crate::store::store_section(LAYOUT_SECTION)
                .get(LAYOUT_KEY)
                .and_then(|v| v.as_str().map(str::to_string))
        });
        Self::from_saved(saved.as_deref())
    }
}

/// Which trigger an open menu belongs to.
#[derive(Clone, Debug, PartialEq)]
enum MenuOwner {
    New,
    Item(ItemKey),
}

#[derive(Clone, Debug, PartialEq)]
enum Pick {
    Item(actions::Action),
    NewNote,
    ImportVideo,
    ImportImage,
}

struct UpNext {
    title: String,
    start: chrono::DateTime<Utc>,
    people: Vec<String>,
    /// The meeting service its join link points at.
    app: Option<&'static AppInfo>,
}

struct RuleRow {
    rule: Rule,
    value: Option<Entity<TextInputState>>,
}

struct RuleEditor {
    editing: Option<String>,
    name: Entity<TextInputState>,
    matching: Matching,
    rows: Vec<RuleRow>,
    count: usize,
    preview: Vec<u32>,
    /// Set while a save is being written; the sheet stays until it lands.
    saving: bool,
    /// Why the last save did not land, shown in the sheet.
    error: Option<SaveError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveError {
    ReadOnly,
    Failed,
}

impl SaveError {
    fn from_update(error: &store::UpdateError) -> Self {
        match error {
            store::UpdateError::ReadOnly => Self::ReadOnly,
            store::UpdateError::Io(_) => Self::Failed,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::ReadOnly => tr::library::save_read_only(),
            Self::Failed => tr::library::save_failed(),
        }
    }
}

/// The section to show once the folders changed: a smart folder that is no
/// longer in the file (deleted elsewhere, or a save that did not land), or a
/// notes folder the loaded notes library no longer has, falls back to Home
/// instead of an empty page with no name.
pub(crate) fn section_after(section: &Section, file: &store::LibraryFile, scan: &Scan) -> Section {
    match section {
        Section::Smart(id) if !file.smart_folders.iter().any(|f| &f.id == id) => Section::Home,
        Section::Folder(id) if scan.folders_loaded && !scan.folders.iter().any(|f| &f.id == id) => {
            Section::Home
        }
        other => other.clone(),
    }
}

pub struct LibraryWindow {
    focus: FocusHandle,
    recording_filter_focus: [FocusHandle; 3],
    theme: Theme,
    palette: Palette,
    direction: Direction,
    section: Section,
    recording_filter: RecordingModeFilter,
    layout: Layout,
    scan: Rc<Scan>,
    file: store::LibraryFile,
    outcome: store::LoadOutcome,
    smart_members: HashMap<String, Vec<u32>>,
    membership: index::Membership,
    sidebar: Entity<sidebar::SidebarView>,
    counts: HashMap<Section, usize>,
    visible: Rc<Vec<u32>>,
    search: Entity<TextInputState>,
    query: String,
    editor: Option<RuleEditor>,
    menu: Option<menu::OpenMenu<Pick>>,
    menu_target: Option<actions::Target>,
    menu_item: Option<ItemKey>,
    /// Bumped by every menu open or close, so a read that finishes after a
    /// newer one started is dropped.
    menu_request: u64,
    /// The item under the pointer: only it draws a More button, so scrolling
    /// thousands of items lays out none.
    hovered: Option<u32>,
    /// The menu a press outside it just closed. A press on that menu's own
    /// trigger closes it first, so the trigger's click must not reopen it.
    dismissed: Option<(MenuOwner, Instant)>,
    swallow_click: bool,
    batch_selection: Vec<PathBuf>,
    batch: Option<batch::Batch>,
    /// A screen reader is on: items offer their menu as an accessible action.
    a11y: bool,
    up_next: Option<UpNext>,
    opened_at: Instant,
    first_paint: bool,
    load_task: Option<Task<()>>,
    dir: PathBuf,
    /// One scroll position per layout and kind of page, so switching layouts
    /// is instant and comes back to where each one was.
    home_scroll: [gpui::ScrollHandle; 2],
    reload_again: bool,
    last_scan: Option<Instant>,
    /// [`load::fingerprint`] of the scan on screen, before visuals and
    /// speaker names were added to it.
    scan_print: Option<u64>,
    /// The day smart folders were last evaluated for.
    evaluated_on: Option<NaiveDate>,
    /// Main-thread time spent taking in scans and their visuals, for the
    /// `rescan` bench.
    bench_main_us: f64,
    people_task: Option<Task<()>>,
    thumbs: thumbs::Thumbs,
    app_icons: app_icons::AppIcons,
    texts: SharedTextCache,
    list_scroll: gpui::UniformListScrollHandle,
    grid_scroll: gpui::UniformListScrollHandle,
    /// Kept across scans so a rescan puts them straight back on the new
    /// items instead of flashing the bare tiles.
    visuals: HashMap<ItemKey, visuals::Visual>,
    visuals_task: Option<Task<()>>,
    wave_images: std::cell::RefCell<visuals::WaveImages>,
    /// Imports still running, by bundle path: their progress rides on the
    /// bundle's details line.
    imports: HashMap<PathBuf, (crate::import::ImportStage, String)>,
    _subscriptions: Vec<Subscription>,
}

/// Whether the Library buttons open this window. Always, except under
/// `CAP_GPUI_LIBRARY_PANEL=1`, which keeps the main window's older panel for
/// side-by-side measurements.
pub fn enabled() -> bool {
    std::env::var_os("CAP_GPUI_LIBRARY_PANEL").is_none()
}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<LibraryWindowSlot>()
        .and_then(|slot| slot.0)
        .is_some()
}

pub fn refresh(cx: &mut App) {
    let Some(handle) = cx.try_global::<LibraryWindowSlot>().and_then(|s| s.0) else {
        return;
    };
    handle
        .update(cx, |root, _, cx| {
            if let Ok(view) = root.downcast::<LibraryWindow>() {
                view.update(cx, |view, cx| view.reload(cx));
            }
        })
        .ok();
}

fn main_visible_before_open(cx: &mut App) -> bool {
    let Some((main_hidden_by_app, main)) = cx
        .try_global::<crate::app_windows::AppWindows>()
        .map(|windows| (windows.main_hidden_by_app, windows.main))
    else {
        return false;
    };
    let native_visible = cfg!(target_os = "linux")
        || main
            .update(cx, |_, window, _| platform::window_is_visible(window))
            .unwrap_or(false);
    main_was_visible_before_library(true, main_hidden_by_app, native_visible)
}

fn clear_hid_main_if_main_shown(cx: &mut App) {
    let main_hidden_by_app = cx
        .try_global::<crate::app_windows::AppWindows>()
        .map(|windows| windows.main_hidden_by_app);
    if let Some(false) = main_hidden_by_app
        && cx
            .try_global::<LibraryMainRestore>()
            .is_some_and(|restore| restore.hid_main && restore.hide_settled)
    {
        cx.global_mut::<LibraryMainRestore>().hid_main = false;
    }
}

fn record_library_hid_main(cx: &mut App) {
    cx.set_global(LibraryMainRestore {
        hid_main: true,
        hide_settled: false,
    });
    cx.defer(|cx| {
        if cx.has_global::<LibraryMainRestore>() {
            cx.global_mut::<LibraryMainRestore>().hide_settled = true;
        }
    });
}

fn restore_main_after_library_close(library_hid_main: bool, cx: &mut App) {
    let Some(windows) = cx.try_global::<crate::app_windows::AppWindows>() else {
        return;
    };
    let idle = crate::session::RecordingSession::try_global(cx)
        .is_none_or(|session| session.read(cx).phase == crate::session::Phase::Idle);
    let notes_open = cx
        .try_global::<crate::meetings_ui::MeetingWindows>()
        .is_some_and(|meetings| meetings.documents.is_some() || meetings.setup.is_some());
    let state = MainRestoreState {
        library_hid_main,
        main_hidden_by_app: windows.main_hidden_by_app,
        idle,
        editors_open: !windows.editors.is_empty() || !windows.screenshot_editors.is_empty(),
        settings_open: windows.settings.is_some(),
        onboarding_open: windows.onboarding.is_some(),
        mode_select_open: windows.mode_select.is_some(),
        notes_open,
        overlays_open: !windows.overlays.is_empty(),
        picker_active: windows.main_hidden_for_picker || windows.controls.is_some(),
    };
    if should_restore_main_after_library(state) {
        crate::app_windows::show_main_window(cx);
    } else {
        crate::menus::schedule_dock_sync(cx);
    }
}

pub fn open(cx: &mut App) {
    let will_hide_main = main_visible_before_open(cx);
    crate::app_windows::hide_main_for_meeting_window(cx);
    if let Some(handle) = cx.try_global::<LibraryWindowSlot>().and_then(|s| s.0) {
        let revealed = handle.update(cx, |_, window, _| {
            window.activate_window();
            platform::native_window(window)
        });
        if let Ok(native) = revealed {
            if will_hide_main {
                record_library_hid_main(cx);
            }
            if let Some(native) = native {
                cx.spawn(async move |_| platform::show_native(&native))
                    .detach();
            }
            cx.activate(true);
            crate::menus::schedule_dock_sync(cx);
            return;
        }
        cx.set_global(LibraryWindowSlot(None));
    }
    if open_new(cx) {
        if will_hide_main {
            record_library_hid_main(cx);
        } else {
            cx.set_global(LibraryMainRestore::default());
        }
        cx.activate(true);
        crate::menus::schedule_dock_sync(cx);
    }
}

/// `CAP_GPUI_AUTO_LIBRARY=home|recordings|screenshots|notes|smart|editor|new-menu|screenshots-menu`:
/// open the library on that page, for the screenshot harness.
pub fn auto_open_from_env(cx: &mut App) {
    let Ok(page) = std::env::var("CAP_GPUI_AUTO_LIBRARY") else {
        return;
    };
    if let Some(kind) = page.strip_prefix("panel-") {
        // The header library panel as it is today, for before/after shots.
        use crate::main_window::{LibraryKind, Panel};
        let kind = match kind {
            "screenshots" => LibraryKind::Screenshots,
            "notes" => LibraryKind::Notes,
            _ => LibraryKind::Recordings,
        };
        crate::app_windows::show_main_window(cx);
        let main = cx.global::<crate::app_windows::AppWindows>().main;
        main.update(cx, |view, window, cx| {
            view.open_panel(Panel::Library(kind), window, cx)
        })
        .ok();
        return;
    }
    open(cx);
    let Some(handle) = cx.try_global::<LibraryWindowSlot>().and_then(|s| s.0) else {
        return;
    };
    handle
        .update(cx, move |root, window, cx| {
            if let Ok(view) = root.downcast::<LibraryWindow>() {
                view.update(cx, |view, cx| view.auto_page(&page, window, cx));
            }
        })
        .ok();
}

fn placement(cx: &App) -> (gpui::Bounds<gpui::Pixels>, Option<gpui::DisplayId>) {
    let preferred = size(px(style::DEFAULT_WIDTH), px(style::DEFAULT_HEIGHT));
    #[cfg(target_os = "linux")]
    if crate::app_windows::uses_wayland() {
        return crate::app_windows::fitted_editor_placement(preferred, 0.5, cx);
    }
    let target = scap_targets::Display::get_containing_cursor();
    let display_id = crate::app_windows::gpui_display_id(target.as_ref(), cx);
    let bounds = match crate::app_windows::display_work_area(target.as_ref(), cx) {
        Some(available) => {
            let inset = px(16.);
            let width = preferred
                .width
                .min((available.size.width - inset * 2.).max(px(1.)));
            let height = preferred
                .height
                .min((available.size.height - inset * 2.).max(px(1.)));
            let fitted = size(
                width.max(px(style::MIN_WIDTH)).min(available.size.width),
                height.max(px(style::MIN_HEIGHT)).min(available.size.height),
            );
            gpui::Bounds::centered_at(available.center(), fitted)
        }
        None => gpui::Bounds::centered(display_id, preferred, cx),
    };
    (bounds, display_id)
}

fn open_new(cx: &mut App) -> bool {
    let opened_at = Instant::now();
    let (bounds, display_id) = placement(cx);
    let window_bounds = WindowBounds::Windowed(bounds);
    #[cfg(target_os = "linux")]
    let window_bounds = if crate::app_windows::uses_wayland()
        && (bounds.size.width < px(style::MIN_WIDTH) || bounds.size.height < px(style::MIN_HEIGHT))
    {
        WindowBounds::Maximized(bounds)
    } else {
        window_bounds
    };
    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(window_bounds),
            display_id,
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(TITLE.into()),
                appears_transparent: true,
                traffic_light_position: Some(crate::meetings_ui::documents::TRAFFIC_LIGHTS),
            }),
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            is_resizable: true,
            is_minimizable: true,
            window_min_size: Some(size(
                px(style::MIN_WIDTH).min(bounds.size.width),
                px(style::MIN_HEIGHT).min(bounds.size.height),
            )),
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| LibraryWindow::new(opened_at, window, cx)),
    );
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("library window failed to open: {error:#}");
            return false;
        }
    };
    cx.set_global(LibraryWindowSlot(Some(handle.into())));
    let main_handle = cx
        .try_global::<crate::app_windows::AppWindows>()
        .map(|windows| windows.main);
    if let Some(main_entity) =
        main_handle.and_then(|main| main.update(cx, |_, _, cx| cx.entity()).ok())
    {
        handle
            .update(cx, |root, _, cx| {
                root._subscriptions.push(cx.observe(&main_entity, |_, _, cx| {
                    clear_hid_main_if_main_shown(cx);
                }));
            })
            .ok();
    }
    let native = handle
        .update(cx, |_, window, _| {
            platform::kick_display_link(window);
            platform::native_window(window)
        })
        .ok()
        .flatten();
    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            let kind = platform::install_window_material(native, style::MATERIAL_RADIUS);
            cx.update(|cx| {
                if platform::active_material(cx).is_none() {
                    cx.set_global(platform::WindowMaterial(kind));
                }
            });
            platform::show_native(native);
        }
        handle
            .update(cx, |root, window, cx| {
                platform::kick_display_link(window);
                root.sync_theme(window, cx);
                cx.notify();
                window.refresh();
            })
            .ok();
    })
    .detach();
    true
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// What a rescan redoes besides taking the new items.
#[derive(Debug, PartialEq, Eq)]
struct Rescan {
    take_scan: bool,
    /// Date rules ("Today", "Last 7 days") move with the clock, not the disk.
    reevaluate: bool,
    /// A folder's members can vanish from places no scan lists, so they are
    /// checked every time; the check runs off the main thread.
    check_members: bool,
}

fn picture_image(image: std::sync::Arc<gpui::RenderImage>, radius: f32) -> gpui::Img {
    img(image)
        .absolute()
        .inset_0()
        .size_full()
        .rounded(px(radius))
        .object_fit(ObjectFit::Cover)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LibraryKeyAction {
    None,
    CloseMenu,
    CloseEditor,
    BlurSearch,
    SelectSection(Section),
    StepSidebar(isize),
    StepRecordingFilter(isize),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LibraryKeyContext {
    menu_open: bool,
    editor_open: bool,
    editor_saving: bool,
    search_focused: bool,
    recordings_section: bool,
    macos: bool,
}

fn library_key_action(keystroke: &gpui::Keystroke, ctx: LibraryKeyContext) -> LibraryKeyAction {
    let key = keystroke.key.as_str();
    if key == "escape" {
        if ctx.menu_open {
            return LibraryKeyAction::CloseMenu;
        }
        if ctx.editor_open {
            return if ctx.editor_saving {
                LibraryKeyAction::None
            } else {
                LibraryKeyAction::CloseEditor
            };
        }
        if ctx.search_focused {
            return LibraryKeyAction::BlurSearch;
        }
        return LibraryKeyAction::None;
    }
    if ctx.menu_open || ctx.editor_open {
        return LibraryKeyAction::None;
    }
    let primary_mod = if ctx.macos {
        keystroke.modifiers.platform && !keystroke.modifiers.control
    } else {
        keystroke.modifiers.control && !keystroke.modifiers.platform
    };
    if primary_mod && !keystroke.modifiers.alt && !keystroke.modifiers.shift {
        let section = match key {
            "1" => Some(Section::Home),
            "2" => Some(Section::Kind(KindView::Recordings)),
            "3" => Some(Section::Kind(KindView::Screenshots)),
            "4" => Some(Section::Kind(KindView::Notes)),
            _ => None,
        };
        if let Some(section) = section {
            return LibraryKeyAction::SelectSection(section);
        }
    }
    if !ctx.search_focused
        && !keystroke.modifiers.platform
        && !keystroke.modifiers.control
        && !keystroke.modifiers.alt
        && !keystroke.modifiers.shift
    {
        match key {
            "up" => return LibraryKeyAction::StepSidebar(-1),
            "down" => return LibraryKeyAction::StepSidebar(1),
            "left" if ctx.recordings_section => return LibraryKeyAction::StepRecordingFilter(-1),
            "right" if ctx.recordings_section => return LibraryKeyAction::StepRecordingFilter(1),
            _ => {}
        }
    }
    LibraryKeyAction::None
}

fn section_shortcut_for(section: &Section, macos: bool) -> Option<&'static str> {
    match section {
        Section::Home => Some(if macos { "⌘1" } else { "Ctrl+1" }),
        Section::Kind(KindView::Recordings) => Some(if macos { "⌘2" } else { "Ctrl+2" }),
        Section::Kind(KindView::Screenshots) => Some(if macos { "⌘3" } else { "Ctrl+3" }),
        Section::Kind(KindView::Notes) => Some(if macos { "⌘4" } else { "Ctrl+4" }),
        Section::Pinned | Section::Folder(_) | Section::Smart(_) | Section::Trash => None,
    }
}

fn section_shortcut(section: &Section) -> Option<&'static str> {
    section_shortcut_for(section, cfg!(target_os = "macos"))
}

fn grid_columns_for_width(width: f32) -> usize {
    (((width + style::GRID_GAP) / (style::GRID_MIN_TILE + style::GRID_GAP)).floor() as usize)
        .clamp(1, 6)
}

fn step_nav_section(sections: &[Section], current: &Section, delta: isize) -> Option<Section> {
    if sections.is_empty() || delta == 0 {
        return None;
    }
    let index = sections
        .iter()
        .position(|section| section == current)
        .unwrap_or(0);
    let next = index.saturating_add_signed(delta).min(sections.len() - 1);
    (next != index).then(|| sections[next].clone())
}

fn section_item_indexes(
    items: &[Item],
    section: &Section,
    recording_filter: RecordingModeFilter,
    membership: &index::Membership,
    smart_members: &HashMap<String, Vec<u32>>,
) -> Vec<u32> {
    let all = || (0..items.len() as u32).filter(|i| !items[*i as usize].trashed);
    match section {
        Section::Home => all().collect(),
        Section::Kind(kind) => all()
            .filter(|i| {
                let item = &items[*i as usize];
                kind.holds(item.kind)
                    && (*kind != KindView::Recordings
                        || recording_filter.matches(item.recording_mode))
            })
            .collect(),
        Section::Pinned => all().filter(|i| items[*i as usize].pinned).collect(),
        Section::Folder(id) => all()
            .filter(|i| membership.holds(id, &items[*i as usize]))
            .collect(),
        Section::Smart(id) => smart_members.get(id).cloned().unwrap_or_default(),
        Section::Trash => (0..items.len() as u32)
            .filter(|i| items[*i as usize].trashed)
            .collect(),
    }
}

fn filter_visible(items: &[Item], indexes: Vec<u32>, folded_query: &str) -> Vec<u32> {
    indexes
        .into_iter()
        .filter(|i| items[*i as usize].matches_query(folded_query))
        .collect()
}

fn empty_state(
    section: &Section,
    recording_filter: RecordingModeFilter,
    has_query: bool,
) -> (&'static str, &'static str) {
    if *section == Section::Kind(KindView::Recordings) {
        match (recording_filter, has_query) {
            (RecordingModeFilter::Studio, false) => (
                tr::settings::recordings::empty::studio(),
                tr::library::nothing_yet_body(),
            ),
            (RecordingModeFilter::Studio, true) => (
                tr::settings::recordings::empty::studio_matching(),
                tr::library::no_matches_body(),
            ),
            (RecordingModeFilter::Instant, false) => (
                tr::settings::recordings::empty::instant(),
                tr::library::nothing_yet_body(),
            ),
            (RecordingModeFilter::Instant, true) => (
                tr::settings::recordings::empty::instant_matching(),
                tr::library::no_matches_body(),
            ),
            (RecordingModeFilter::All, true) => (
                tr::library::no_matches(),
                tr::library::no_matches_body(),
            ),
            (RecordingModeFilter::All, false) => (
                tr::library::nothing_yet(),
                tr::library::nothing_yet_body(),
            ),
        }
    } else if has_query {
        (tr::library::no_matches(), tr::library::no_matches_body())
    } else {
        match section {
            Section::Smart(_) => (tr::library::smart_empty(), tr::library::smart_empty_body()),
            Section::Trash => (tr::library::trash_empty(), tr::library::trash_empty_body()),
            _ => (tr::library::nothing_yet(), tr::library::nothing_yet_body()),
        }
    }
}

fn rescan_plan(same_scan: bool, evaluated_on: Option<NaiveDate>, today: NaiveDate) -> Rescan {
    Rescan {
        take_scan: !same_scan,
        reevaluate: !same_scan || evaluated_on != Some(today),
        check_members: true,
    }
}

impl LibraryWindow {
    fn new(opened_at: Instant, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        let theme = Theme::for_window(window, cx, true);
        let palette = Palette::new(&theme);
        let search = cx.new(|cx| {
            let mut input = TextInputState::single_line(window, cx);
            input.set_placeholder(tr::library::search());
            input
        });
        let dir = crate::store::app_data_dir();
        let loaded = store::load(&dir);
        let sidebar = cx.new(|_| {
            sidebar::SidebarView::new(sidebar::Model {
                rows: Vec::new(),
                selected: Section::Home,
                palette,
                background: None,
            })
        });
        let subscriptions = vec![
            crate::ui::keyboard_nav::install(window, cx, |this: &Self, _| {
                this.menu.is_some() || this.editor.is_some()
            }),
            cx.on_focus_lost(window, |this, window, cx| {
                window.focus(&this.focus, cx);
            }),
            cx.subscribe_in(
                &search,
                window,
                |this, input, event: &TextInputEvent, window, cx| match event {
                    TextInputEvent::Changed => {
                        this.query = text::fold(input.read(cx).text());
                        this.refilter(cx);
                    }
                    TextInputEvent::Cancelled => {
                        window.focus(&this.focus, cx);
                    }
                    _ => {}
                },
            ),
            cx.on_release(|_, cx| {
                let hid_main = cx
                    .try_global::<LibraryMainRestore>()
                    .is_some_and(|restore| restore.hid_main);
                cx.set_global(LibraryWindowSlot(None));
                cx.set_global(LibraryMainRestore::default());
                cx.defer(move |cx| restore_main_after_library_close(hid_main, cx));
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                let main_hidden_by_app = cx
                    .try_global::<crate::app_windows::AppWindows>()
                    .map(|windows| windows.main_hidden_by_app);
                if let Some(main_hidden_by_app) = main_hidden_by_app
                    && cx.try_global::<LibraryMainRestore>().is_some_and(|restore| {
                        restore.hid_main
                            && should_clear_library_hid_main(
                                window.is_window_active(),
                                main_hidden_by_app,
                                restore.hide_settled,
                            )
                    })
                {
                    cx.global_mut::<LibraryMainRestore>().hid_main = false;
                }
                // Recordings and screenshots have no change events: look again
                // when the person comes back, unless we just did.
                if window.is_window_active()
                    && this
                        .last_scan
                        .is_some_and(|at| at.elapsed() > std::time::Duration::from_secs(2))
                {
                    this.reload(cx);
                }
            }),
        ];
        let mut subscriptions = subscriptions;
        subscriptions.push(cx.subscribe_in(
            &sidebar,
            window,
            |this, _, event: &sidebar::SidebarEvent, window, cx| match event {
                sidebar::SidebarEvent::Show(section) => this.show(section.clone(), cx),
                sidebar::SidebarEvent::NewSmartFolder => this.open_editor(None, window, cx),
            },
        ));
        subscriptions.push(cx.observe_global::<crate::import::ActiveImports>(
            |this: &mut Self, cx| this.imports_changed(cx),
        ));
        if let Some(meetings) = crate::meetings::Meetings::try_global(cx) {
            subscriptions.push(cx.subscribe(
                &meetings,
                |this, _, event: &crate::meetings::MeetingEvent, cx| {
                    if matches!(
                        event,
                        crate::meetings::MeetingEvent::LibraryChanged
                            | crate::meetings::MeetingEvent::SpeakerRenamed { .. }
                            | crate::meetings::MeetingEvent::MergeUndone { .. }
                    ) {
                        this.reload(cx);
                    }
                },
            ));
        }
        let focus = cx.focus_handle();
        let recording_filter_focus = std::array::from_fn(|_| cx.focus_handle().tab_stop(true));
        // Escape closes menus and the smart folder sheet from the start.
        window.focus(&focus, cx);
        let mut this = Self {
            focus,
            recording_filter_focus,
            theme,
            palette,
            direction: Direction::from_env(),
            section: Section::Home,
            recording_filter: RecordingModeFilter::All,
            layout: Layout::saved(),
            scan: Rc::new(Scan::default()),
            file: loaded.file,
            outcome: loaded.outcome,
            smart_members: HashMap::new(),
            membership: index::Membership::default(),
            sidebar: sidebar.clone(),
            counts: HashMap::new(),
            visible: Rc::new(Vec::new()),
            search,
            query: String::new(),
            editor: None,
            menu: None,
            menu_target: None,
            menu_item: None,
            menu_request: 0,
            hovered: None,
            dismissed: None,
            swallow_click: false,
            batch_selection: Vec::new(),
            batch: None,
            a11y: false,
            up_next: None,
            opened_at,
            first_paint: false,
            load_task: None,
            dir,
            home_scroll: [gpui::ScrollHandle::new(), gpui::ScrollHandle::new()],
            reload_again: false,
            last_scan: None,
            scan_print: None,
            evaluated_on: None,
            bench_main_us: 0.,
            people_task: None,
            thumbs: thumbs::Thumbs::default(),
            app_icons: app_icons::AppIcons::default(),
            texts: TextCache::shared(),
            list_scroll: gpui::UniformListScrollHandle::new(),
            grid_scroll: gpui::UniformListScrollHandle::new(),
            visuals: HashMap::new(),
            visuals_task: None,
            wave_images: Default::default(),
            imports: running_imports(&crate::import::imports_snapshot(cx)),
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this.ensure_demo_smart_folders(cx);
        this
    }

    fn sync_theme(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.theme.refresh(window, cx, true) {
            self.palette = Palette::new(&self.theme);
        }
    }

    /// An import started, moved on or ended. Its bundle is on disk from the
    /// conversion on and its status changes when it ends, so those two steps
    /// rescan; every step repaints the progress on its details line.
    fn imports_changed(&mut self, cx: &mut Context<Self>) {
        let imports = running_imports(&crate::import::imports_snapshot(cx));
        if imports == self.imports {
            return;
        }
        let rescan = imports_need_rescan(&self.imports, &imports);
        self.imports = imports;
        if rescan {
            self.reload(cx);
        }
        cx.notify();
    }

    /// Rescans everything off the main thread. Calls while a scan runs fold
    /// into one more scan after it, so a burst of changes costs two scans.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.load_task.is_some() {
            self.reload_again = true;
            return;
        }
        let library = crate::meetings_ui::documents::store::library(cx);
        self.load_up_next(cx);
        let first = self.last_scan.is_none();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            if !first {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
            }
            let started = Instant::now();
            let for_scan = library.clone();
            let (scan, print, versions) = cx
                .background_executor()
                .spawn(async move {
                    let mut scan = load::scan(for_scan);
                    let print = load::fingerprint(&scan);
                    let versions: HashMap<PathBuf, u128> = std::mem::take(&mut scan.thumb_versions)
                        .into_iter()
                        .collect();
                    (scan, print, versions)
                })
                .await;
            tracing::info!(
                items = scan.items.len(),
                ms = started.elapsed().as_secs_f64() * 1000.,
                "library scanned"
            );
            this.update(cx, |this, cx| {
                let applying = Instant::now();
                let mut scan = scan;
                let jobs = std::mem::take(&mut scan.visual_jobs);
                this.load_task = None;
                this.last_scan = Some(Instant::now());
                this.thumbs.forget_failures();
                let plan = rescan_plan(this.scan_print == Some(print), this.evaluated_on, today());
                // Nothing changed on disk (the window came back, or a meeting
                // event touched nothing listed here): keep what is on screen,
                // with its visuals and speaker names.
                if plan.take_scan {
                    this.hovered = None;
                    this.thumbs.set_versions(versions);
                    this.scan_print = Some(print);
                    this.visuals.extend(std::mem::take(&mut scan.seed_visuals));
                    visuals::apply(&mut scan.items, &this.visuals, &HashMap::new());
                    this.scan = Rc::new(scan);
                }
                this.load_visuals(jobs, cx);
                if plan.reevaluate {
                    this.reevaluate(cx);
                }
                if plan.check_members {
                    this.check_members(cx);
                }
                this.index_people(library, cx);
                this.bench_main_us += applying.elapsed().as_secs_f64() * 1e6;
                if std::mem::take(&mut this.reload_again) {
                    this.reload(cx);
                }
            })
            .ok();
        }));
    }

    /// After a scan, off the main thread and after the list is on screen:
    /// which folder members are confirmed gone on disk. A slow or missing
    /// volume delays only this, never the first paint.
    fn check_members(&mut self, cx: &mut Context<Self>) {
        let paths = store::member_paths(&self.file);
        if paths.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let count = paths.len();
            let gone = cx
                .background_spawn(async move { store::confirmed_gone_all(&paths) })
                .await;
            tracing::info!(
                members = count,
                gone = gone.len(),
                ms = started.elapsed().as_secs_f64() * 1000.,
                "library members checked"
            );
            if gone.is_empty() {
                return;
            }
            this.update(cx, |this, cx| {
                this.prune_members(&gone);
                this.reevaluate(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Second pass after a scan: speaker names from transcripts, cached.
    /// The list is already on screen; names arrive a moment later.
    fn index_people(
        &mut self,
        library: Option<cap_meetings::library::Library>,
        cx: &mut Context<Self>,
    ) {
        let Some(library) = library else {
            return;
        };
        let docs: Vec<(String, PathBuf)> = self
            .scan
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Meeting)
            .filter_map(|i| match &i.key {
                items::ItemKey::Doc(id) => {
                    library.transcript_path(id).ok().map(|p| (id.clone(), p))
                }
                _ => None,
            })
            .collect();
        if docs.is_empty() {
            return;
        }
        let cache = self.dir.join(people::CACHE_FILE);
        let scan = Rc::downgrade(&self.scan);
        self.people_task = Some(cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let names = cx
                .background_executor()
                .spawn(async move { people::index(&docs, &cache) })
                .await;
            tracing::info!(
                meetings = names.len(),
                ms = started.elapsed().as_secs_f64() * 1000.,
                "library people indexed"
            );
            this.update(cx, |this, cx| {
                let merging = Instant::now();
                this.merge_people(&scan, &names, cx);
                this.bench_main_us += merging.elapsed().as_secs_f64() * 1e6;
            })
            .ok();
        }));
    }

    fn merge_people(
        &mut self,
        scan: &std::rc::Weak<load::Scan>,
        names: &HashMap<String, Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        // A newer scan replaced the items: its own pass will follow.
        let Some(current) = scan.upgrade() else {
            return;
        };
        if !Rc::ptr_eq(&current, &self.scan) {
            return;
        }
        drop(current);
        let Some(items) = with_people(&self.scan.items, names) else {
            return;
        };
        let mut next = (*self.scan).clone();
        next.items = items;
        self.scan = Rc::new(next);
        self.reevaluate(cx);
    }

    fn load_up_next(&mut self, cx: &mut Context<Self>) {
        if std::env::var_os("CAP_GPUI_LIBRARY_SEED").is_some() {
            self.up_next = Some(UpNext {
                title: "Design review: library".into(),
                start: Utc::now() + chrono::Duration::minutes(18),
                people: vec!["Ana Pérez".into(), "Bo Chen".into(), "Mia Novak".into()],
                app: cap_meetings::apps::app_by_id("zoom"),
            });
            return;
        }
        let Some(meetings) = crate::meetings::Meetings::try_global(cx) else {
            return;
        };
        let m = meetings.read(cx);
        if !m.settings().enabled {
            return;
        }
        self.up_next = m
            .upcoming_events(Utc::now(), chrono::Duration::hours(12))
            .into_iter()
            .find(|e| !e.all_day && !e.is_cancelled() && !e.is_declined())
            .map(|e| UpNext {
                title: e.title.clone(),
                start: e.start,
                app: e.link.as_ref().and_then(|l| load::app_for_link(&l.url)),
                people: e
                    .attendees
                    .iter()
                    .filter(|p| !p.is_self)
                    .filter_map(|p| p.name.clone().or(p.email.clone()))
                    .collect(),
            });
    }

    /// Forgets folder entries that are known to be stale: files confirmed
    /// gone on disk, and folders the notes library no longer has (only when
    /// it loaded). Never when the file is read-only.
    fn prune_members(&mut self, gone: &std::collections::BTreeSet<PathBuf>) {
        if self.file.members.is_empty() || self.outcome == store::LoadOutcome::ReadOnly {
            return;
        }
        let folders: Option<std::collections::BTreeSet<String>> = self
            .scan
            .folders_loaded
            .then(|| self.scan.folders.iter().map(|f| f.id.clone()).collect());
        let mut probe = self.file.clone();
        if store::prune_members(&mut probe, folders.as_ref(), |p| gone.contains(p))
            && let Ok(file) = store::update(&self.dir, |file| {
                store::prune_members(file, folders.as_ref(), |p| gone.contains(p));
            })
        {
            self.file = file;
        }
    }

    /// Two workers only: audio decodes are long and the window must stay
    /// responsive while a first open works through a big library.
    /// Runs with no jobs too: the cache pass forgets what was deleted.
    fn load_visuals(&mut self, jobs: Vec<visuals::Job>, cx: &mut Context<Self>) {
        let keep: Vec<ItemKey> = jobs.iter().map(|j| j.key.clone()).collect();
        let dir = visuals::cache_dir();
        self.visuals_task = Some(cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let cache = dir.clone();
            let (known, todo) = cx
                .background_spawn(async move { visuals::cached(jobs, &cache) })
                .await;
            let hits = known.len();
            if this
                .update(cx, |this, cx| this.merge_visuals(known, cx))
                .is_err()
            {
                return;
            }
            let misses = todo.len();
            if !todo.is_empty() {
                let frames = dir.join("library-frames");
                let (_workers, results) = crate::library::spawn_decode_pool_limited(
                    cx.background_executor(),
                    todo,
                    2,
                    move |(job, stamp): (visuals::Job, String)| {
                        let visual = visuals::work(&job, &frames);
                        Some((job.key, stamp, visual))
                    },
                );
                let mut done = Vec::new();
                while let Ok(first) = results.recv_async().await {
                    let mut batch = vec![first];
                    batch.extend(results.try_iter());
                    let found: HashMap<ItemKey, visuals::Visual> = batch
                        .iter()
                        .map(|(k, _, v)| (k.clone(), v.clone()))
                        .collect();
                    done.extend(batch);
                    if this
                        .update(cx, |this, cx| this.merge_visuals(found, cx))
                        .is_err()
                    {
                        return;
                    }
                }
                cx.background_spawn(async move { visuals::remember(&dir, &done, &keep) })
                    .await;
            }
            tracing::info!(
                hits,
                misses,
                ms = started.elapsed().as_secs_f64() * 1000.,
                "library visuals ready"
            );
        }));
    }

    fn merge_visuals(&mut self, found: HashMap<ItemKey, visuals::Visual>, cx: &mut Context<Self>) {
        let merging = Instant::now();
        self.merge_visuals_timed(found, cx);
        self.bench_main_us += merging.elapsed().as_secs_f64() * 1e6;
    }

    fn merge_visuals_timed(
        &mut self,
        mut found: HashMap<ItemKey, visuals::Visual>,
        cx: &mut Context<Self>,
    ) {
        // Visuals already known were applied to the items when they were.
        found.retain(|key, visual| self.visuals.get(key) != Some(visual));
        if found.is_empty() {
            return;
        }
        let mut next = (*self.scan).clone();
        let changed = visuals::apply(&mut next.items, &found, &self.visuals);
        self.visuals.extend(found);
        if changed {
            self.scan = Rc::new(next);
            self.reevaluate(cx);
        }
        cx.notify();
    }

    /// Decodes the thumbnails the last render asked for, off the main thread,
    /// and draws again as they land (in batches, not one frame per picture).
    fn load_thumbs(&mut self, cx: &mut Context<Self>) {
        self.load_app_icons(cx);
        let jobs = self.thumbs.take_wanted();
        if jobs.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let (_workers, results) = crate::library::spawn_decode_pool(
                cx.background_executor(),
                jobs,
                |path: PathBuf| {
                    let image = crate::library::decode_thumbnail(&path);
                    Some((path, image))
                },
            );
            while let Ok(first) = results.recv_async().await {
                let mut batch = vec![first];
                batch.extend(results.try_iter());
                let alive = this
                    .update(cx, |this, cx| {
                        for (path, image) in batch {
                            match image {
                                Some(image) => this.thumbs.insert(path, image),
                                None => this.thumbs.fail(path),
                            }
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    return;
                }
            }
        })
        .detach();
    }

    /// Reads the meeting apps' icons the last render asked for, off the main
    /// thread, once per app.
    fn load_app_icons(&mut self, cx: &mut Context<Self>) {
        let apps = self.app_icons.take_wanted();
        if apps.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let found = cx
                .background_spawn(async move {
                    apps.into_iter()
                        .map(|app| {
                            let image = app_icons::lookup(app, app_icons::ICON_PX)
                                .map(crate::library::rgba_to_render_image);
                            (app, image)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            tracing::info!(
                apps = found.len(),
                found = found.iter().filter(|(_, i)| i.is_some()).count(),
                ms = started.elapsed().as_secs_f64() * 1000.,
                "library app icons read"
            );
            this.update(cx, |this, cx| {
                for (app, image) in found {
                    this.app_icons.insert(app, image);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn in_folder(&self, id: &str, item: &Item) -> bool {
        self.membership.holds(id, item)
    }

    /// Smart folder counts, then the visible list. Runs on the main thread:
    /// 10k items x 20 folders measures in single milliseconds (see the rules
    /// benchmark test), well under a frame.
    fn reevaluate(&mut self, cx: &mut Context<Self>) {
        self.evaluated_on = Some(today());
        self.membership = index::Membership::from_file(&self.file);
        let folders = self.file.smart_folders.clone();
        let members = {
            let holds = |id: &str, item: &Item| self.in_folder(id, item);
            let ctx = EvalContext {
                today: today(),
                local_day: &crate::meetings_ui::documents::store::local_day,
                in_folder: &holds,
            };
            rules::evaluate_all(&folders, &self.scan.items, &ctx)
        };
        self.smart_members = members;
        self.counts = index::counts(
            &self.scan.items,
            &self.scan.folders,
            &self.smart_members,
            &self.membership,
        );
        let section = section_after(&self.section, &self.file, &self.scan);
        if section != self.section {
            self.section = section;
            self.scroll_to_top();
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.count = 0;
        }
        self.refresh_editor_count(cx);
        self.refilter(cx);
    }

    fn section_indexes(&self) -> Vec<u32> {
        section_item_indexes(
            &self.scan.items,
            &self.section,
            self.recording_filter,
            &self.membership,
            &self.smart_members,
        )
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let visible = filter_visible(&self.scan.items, self.section_indexes(), &self.query);
        self.visible = Rc::new(visible);
        cx.notify();
    }

    fn set_recording_filter(&mut self, filter: RecordingModeFilter, cx: &mut Context<Self>) {
        if self.recording_filter == filter {
            return;
        }
        self.recording_filter = filter;
        self.list_scroll
            .scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.grid_scroll
            .scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.refilter(cx);
    }

    fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        if self.layout == layout {
            return;
        }
        self.layout = layout;
        // The store write syncs to disk: never on the frame that switches.
        cx.background_spawn(async move {
            crate::store::set_store_setting(
                LAYOUT_SECTION,
                LAYOUT_KEY,
                serde_json::json!(layout.slug()),
            );
        })
        .detach();
        cx.notify();
    }

    fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        if self.section != section {
            self.section = section;
            self.scroll_to_top();
            self.refilter(cx);
        }
    }

    fn scroll_to_top(&self) {
        for handle in &self.home_scroll {
            handle.set_offset(gpui::point(px(0.), px(0.)));
        }
        self.list_scroll
            .scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.grid_scroll
            .scroll_to_item(0, gpui::ScrollStrategy::Top);
    }

    /// Sidebar counts, computed once per change in `reevaluate`.
    fn count_for(&self, section: &Section) -> usize {
        match section {
            Section::Home => self.scan.items.len(),
            other => self.counts.get(other).copied().unwrap_or(0),
        }
    }

    fn open_item(&self, index: u32, cx: &mut Context<Self>) {
        let Some(item) = self.scan.items.get(index as usize) else {
            return;
        };
        match &item.key {
            items::ItemKey::Doc(id) => {
                // Made-up demo items have nothing behind them to open.
                if id.starts_with("seed-") {
                    return;
                }
                let id = id.clone();
                cx.defer(move |cx| crate::meetings_ui::documents::open(Some(id), cx));
            }
            // The editor cannot open a video that is still being written.
            items::ItemKey::Path(path) if self.imports.contains_key(path) => {}
            items::ItemKey::Path(path) => {
                let path = path.clone();
                let screenshot = item.kind == ItemKind::Screenshot;
                cx.spawn(async move |_, cx| {
                    let target = cx
                        .background_executor()
                        .spawn(async move { actions::Target::read(&path, screenshot) })
                        .await;
                    let Some(target) = target else {
                        return;
                    };
                    cx.update(|cx| {
                        let active = crate::session::RecordingSession::active_project_dir_in(cx);
                        if let Some(action) = actions::primary(&target, active.as_deref()) {
                            actions::run_plain(action, target, cx);
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn click_item(&mut self, index: u32, secondary: bool, cx: &mut Context<Self>) {
        if !secondary && self.batch_selection.is_empty() {
            self.open_item(index, cx);
            return;
        }
        if self.batch.is_some() {
            return;
        }
        let Some(path) = self
            .scan
            .items
            .get(index as usize)
            .and_then(batch::exportable)
        else {
            return;
        };
        if self.imports.contains_key(&path) {
            return;
        }
        batch::toggle(&mut self.batch_selection, path);
        cx.notify();
    }

    fn batch_exportable(&self, project: &Path) -> bool {
        !self.imports.contains_key(project)
            && self
                .scan
                .items
                .iter()
                .filter_map(batch::exportable)
                .any(|path| path == project)
    }

    fn batch_picked(&self, item: &Item) -> bool {
        !self.batch_selection.is_empty()
            && matches!(&item.key, ItemKey::Path(path) if self.batch_selection.contains(path))
    }

    fn batch_title(&self, project: &Path) -> String {
        self.scan
            .items
            .iter()
            .find(|item| matches!(&item.key, ItemKey::Path(path) if path == project))
            .map(|item| shown_title(item).to_string())
            .unwrap_or_else(|| {
                project
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
    }

    fn choose_batch_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr::library::batch_export::choose_folder().into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut folders))) = paths.await else {
                return;
            };
            let Some(folder) = folders.pop() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let projects = std::mem::take(&mut this.batch_selection)
                    .into_iter()
                    .filter(|project| this.batch_exportable(project))
                    .collect();
                this.batch = Some(batch::Batch::new(folder, projects));
                this.run_batch(window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn run_batch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let next = this
                    .update(cx, |this, cx| {
                        let batch = this.batch.as_mut()?;
                        let project = batch.start_next()?;
                        cx.notify();
                        Some((project, batch.folder.clone(), batch.cancel_flag()))
                    })
                    .ok()
                    .flatten();
                let Some((project, folder, cancel)) = next else {
                    break;
                };
                let window_gone = cancel.clone();
                let (progress_tx, progress_rx) = flume::unbounded::<f32>();
                let task = cx.update(|_, cx| {
                    gpui_tokio::Tokio::spawn(cx, async move {
                        let destination = cap_automation::ExportDestination::CustomPath {
                            dir: folder.to_string_lossy().into_owned(),
                        };
                        let mut sent = -1.0_f32;
                        crate::automation::render_with_progress(
                            &project,
                            &crate::automation::default_export_profile(),
                            &destination,
                            move |rendered, total| {
                                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                                    return false;
                                }
                                let fraction = rendered as f32 / total.max(1) as f32;
                                if fraction - sent >= 0.01 {
                                    sent = fraction;
                                    let _ = progress_tx.send(fraction);
                                }
                                true
                            },
                        )
                        .await
                    })
                });
                let Ok(task) = task else {
                    break;
                };
                let progress = async {
                    while let Ok(fraction) = progress_rx.recv_async().await {
                        let shown = this.update(cx, |this, cx| {
                            if let Some(batch) = this.batch.as_mut() {
                                batch.set_progress(fraction);
                                cx.notify();
                            }
                        });
                        if shown.is_err() {
                            window_gone.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                };
                let (result, ()) = futures_util::future::join(task, progress).await;
                let result = result.unwrap_or_else(|error| Err(error.to_string()));
                if let Err(error) = &result {
                    tracing::warn!(%error, "batch export: a recording failed");
                }
                if this
                    .update(cx, |this, cx| {
                        if let Some(batch) = this.batch.as_mut() {
                            batch.finish(result.is_ok());
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn render_batch_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette;
        let button = |id: &'static str, label: SharedString, primary: bool| {
            div()
                .id(id)
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .h(px(30.))
                .px(px(14.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .rounded_full()
                .cursor_pointer()
                .text_size(px(13.))
                .when(primary, |el| {
                    el.bg(p.accent)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::white())
                })
                .when(!primary, |el| el.bg(p.field).text_color(p.text))
                .child(label)
        };
        let status = |text: String| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .text_color(p.text)
                .child(text)
        };
        let bar = div()
            .id("batch-export-bar")
            .flex_shrink_0()
            .h(px(52.))
            .px(px(style::CONTENT_PAD))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_t_1()
            .border_color(p.hairline);
        let bar = match &self.batch {
            None if self.batch_selection.is_empty() => return None,
            None => bar
                .child(status(tr::library::batch_export::selected(
                    self.batch_selection.len(),
                )))
                .child(
                    button(
                        "batch-clear",
                        tr::library::batch_export::clear().into(),
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.batch_selection.clear();
                        cx.notify();
                    })),
                )
                .child(
                    button(
                        "batch-export",
                        tr::library::batch_export::export().into(),
                        true,
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.choose_batch_folder(window, cx)),
                    ),
                ),
            Some(batch) if !batch.finished() => {
                let total = batch.entries.len();
                let current = batch.current().map_or(total, |index| index + 1);
                let title = batch
                    .current()
                    .map(|index| self.batch_title(&batch.entries[index].project))
                    .unwrap_or_default();
                let progress = batch.progress();
                bar.child(status(tr::library::batch_export::exporting(
                    current, total, title,
                )))
                .child(
                    div()
                        .w(px(160.))
                        .h(px(4.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(p.track)
                        .child(
                            div()
                                .h_full()
                                .w(px(160. * progress))
                                .rounded_full()
                                .bg(p.accent),
                        ),
                )
                .child(
                    div()
                        .w(px(36.))
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(p.muted)
                        .child(format!("{}%", (progress * 100.).round() as u32)),
                )
                .child(
                    button("batch-cancel", tr::common::cancel().into(), false).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(batch) = this.batch.as_mut() {
                                batch.cancel();
                            }
                            cx.notify();
                        }),
                    ),
                )
            }
            Some(batch) => {
                let summary = batch.summary();
                let mut line = tr::library::batch_export::done(summary.exported);
                if summary.failed > 0 {
                    line = format!(
                        "{line}  ·  {}",
                        tr::library::batch_export::failed(summary.failed)
                    );
                }
                if summary.skipped > 0 {
                    line = format!(
                        "{line}  ·  {}",
                        tr::library::batch_export::skipped(summary.skipped)
                    );
                }
                let folder = batch.folder.clone();
                bar.child(status(line))
                    .when(summary.exported > 0, |el| {
                        el.child(
                            button(
                                "batch-show",
                                tr::library::batch_export::show_folder().into(),
                                false,
                            )
                            .on_click(move |_, _, cx| crate::library::reveal_path(&folder, cx)),
                        )
                    })
                    .child(
                        button(
                            "batch-done",
                            tr::library::batch_export::finish().into(),
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.batch = None;
                            cx.notify();
                        })),
                    )
            }
        };
        Some(bar.into_any_element())
    }

    /// Notes get no menu here: the notes window owns their actions.
    fn open_item_menu(
        &mut self,
        index: u32,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.scan.items.get(index as usize) else {
            return;
        };
        let items::ItemKey::Path(path) = &item.key else {
            return;
        };
        let path = path.clone();
        let key = item.key.clone();
        let screenshot = item.kind == ItemKind::Screenshot;
        self.menu_request += 1;
        let request = self.menu_request;
        cx.spawn_in(window, async move |this, cx| {
            let target = cx
                .background_executor()
                .spawn(async move { actions::Target::read(&path, screenshot) })
                .await;
            let Some(target) = target else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.menu_request != request {
                    return;
                }
                let active = crate::session::RecordingSession::active_project_dir_in(cx);
                let importing =
                    matches!(&key, items::ItemKey::Path(path) if this.imports.contains_key(path));
                let entries = actions::entries(&target, active.as_deref())
                    .into_iter()
                    .filter(|entry| !(importing && entry.action == Some(actions::Action::Edit)))
                    .map(|entry| Entry {
                        label: entry.label,
                        action: entry.action.map(Pick::Item),
                        danger: entry.danger,
                        checked: entry.checked,
                        separator: entry.separator,
                    })
                    .collect();
                this.menu = Some(menu::OpenMenu {
                    id: "library-item-menu",
                    position,
                    entries,
                });
                this.menu_target = Some(target);
                this.menu_item = Some(key);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn new_menu_at(&self, window: &Window) -> gpui::Point<gpui::Pixels> {
        let inset = if self.direction == Direction::Calm {
            style::PAGE_INSET
        } else {
            0.
        };
        let right = f32::from(window.viewport_size().width) - inset - (style::CONTENT_PAD - 6.);
        gpui::point(
            px(right - 200.),
            px(caption_height(window) + inset + style::TOOLBAR_HEIGHT - 6.),
        )
    }

    fn open_new_menu(&mut self, position: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        self.menu_request += 1;
        self.menu = Some(menu::OpenMenu {
            id: "library-new-menu",
            position,
            entries: vec![
                Entry::new(tr::library::new_note(), Pick::NewNote),
                Entry::separator(),
                Entry::new(tr::library::import_video(), Pick::ImportVideo),
                Entry::new(tr::library::import_image(), Pick::ImportImage),
            ],
        });
        self.menu_target = None;
        self.menu_item = None;
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_request += 1;
        self.menu = None;
        self.menu_target = None;
        self.menu_item = None;
        cx.notify();
    }

    fn pick(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.menu_target.take();
        self.close_menu(cx);
        match pick {
            Pick::Item(action) => {
                if let Some(target) = target {
                    self.run_action(action, target, window, cx);
                }
            }
            Pick::NewNote => cx.defer(crate::meetings_ui::documents::new_note),
            Pick::ImportVideo => cx.defer(crate::import::pick_and_import_video),
            Pick::ImportImage => cx.defer(crate::import::pick_and_import_image),
        }
    }

    /// A recording's upload state rides on its details line, as on the old
    /// library cards, except once it has uploaded.
    fn meta(&self, item: &Item) -> String {
        let meta = meta_line(item);
        if let ItemKey::Path(path) = &item.key
            && let Some((_, progress)) = self.imports.get(path)
        {
            return format!("{meta}  ·  {progress}");
        }
        if self.scan.uploads.is_empty() || item.kind != ItemKind::Recording {
            return meta;
        }
        match &item.key {
            ItemKey::Path(path) => match self.scan.uploads.get(path) {
                Some(note) => format!("{meta}  ·  {note}"),
                None => meta,
            },
            ItemKey::Doc(_) => meta,
        }
    }

    fn shows_more(&self, index: u32, key: &ItemKey) -> bool {
        self.hovered == Some(index) || self.menu_item.as_ref() == Some(key)
    }

    fn menu_owner(&self) -> Option<MenuOwner> {
        match &self.menu {
            Some(menu) if menu.id == "library-new-menu" => Some(MenuOwner::New),
            Some(_) => self.menu_item.clone().map(MenuOwner::Item),
            None => None,
        }
    }

    /// True when the press that just closed `owner`'s menu is this press.
    fn take_dismissed(&mut self, owner: &MenuOwner) -> bool {
        self.dismissed
            .take()
            .is_some_and(|(closed, at)| &closed == owner && at.elapsed().as_millis() < 400)
    }

    /// A screen reader's "show menu" on an item: the menu opens where the
    /// pointer is, since there is no click position.
    fn a11y_menu(
        &self,
        index: u32,
        cx: &mut Context<Self>,
    ) -> impl FnMut(Option<&gpui::accesskit::ActionData>, &mut Window, &mut App) + 'static {
        let this = cx.entity().downgrade();
        move |_, window, cx| {
            let at = window.mouse_position();
            this.update(cx, |this, cx| this.open_item_menu(index, at, window, cx))
                .ok();
        }
    }

    fn track_hover(
        &self,
        index: u32,
        cx: &mut Context<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered && this.hovered != Some(index) {
                this.hovered = Some(index);
                cx.notify();
            } else if !*hovered && this.hovered == Some(index) {
                this.hovered = None;
                cx.notify();
            }
        })
    }

    fn more_button(
        &self,
        index: u32,
        key: &ItemKey,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let p = self.palette;
        let open = self.menu_item.as_ref() == Some(key);
        let owner = MenuOwner::Item(key.clone());
        div()
            .id(SharedString::from(format!("more-{index}")))
            .role(gpui::Role::Button)
            .aria_label(tr::meeting::prompt::more())
            .aria_expanded(open)
            .size(px(28.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .when(open, |el| el.bg(p.hover))
            .when(!open, |el| el.hover(move |s| s.bg(p.hover)))
            .child(
                svg()
                    .path("icons/more-horizontal.svg")
                    .size(px(15.))
                    .text_color(p.muted),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.swallow_click = this.take_dismissed(&owner);
                    cx.stop_propagation();
                }),
            )
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if std::mem::take(&mut this.swallow_click) {
                        return;
                    }
                    let at = event.position();
                    this.open_item_menu(
                        index,
                        gpui::point(at.x - px(14.), at.y + px(16.)),
                        window,
                        cx,
                    );
                }),
            )
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.menu.as_ref()?;
        let entity = cx.entity();
        let dismiss = entity.clone();
        Some(menu::float(
            open.position,
            menu::panel(
                &self.palette,
                open.id,
                &open.entries,
                200.,
                Rc::new(move |pick: &Pick, window, cx| {
                    let pick = pick.clone();
                    entity.update(cx, |this, cx| this.pick(pick, window, cx));
                }),
                Rc::new(move |_, cx| {
                    dismiss.update(cx, |this, cx| {
                        this.dismissed = this.menu_owner().map(|owner| (owner, Instant::now()));
                        this.close_menu(cx);
                    })
                }),
            ),
        ))
    }

    // ---- smart folder editor ------------------------------------------

    fn text_input(
        text: &str,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInputState> {
        let input = cx.new(|cx| {
            let mut input = TextInputState::single_line(window, cx);
            input.set_placeholder(placeholder.to_string());
            input.set_text(text.to_string(), cx);
            input
        });
        cx.subscribe(&input, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Changed) {
                this.sync_editor_values(cx);
            }
        })
        .detach();
        input
    }

    fn row_for(rule: Rule, window: &mut Window, cx: &mut Context<Self>) -> RuleRow {
        let value = match &rule {
            Rule::Title { value, .. } | Rule::Person { value, .. } | Rule::App { value, .. } => {
                Some(Self::text_input(
                    value,
                    tr::library::value_placeholder(),
                    window,
                    cx,
                ))
            }
            _ => None,
        };
        RuleRow { rule, value }
    }

    fn open_editor(
        &mut self,
        folder: Option<SmartFolder>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = folder.unwrap_or_else(|| SmartFolder {
            id: String::new(),
            name: String::new(),
            matching: Matching::All,
            rules: vec![Rule::Title {
                op: TextOp::Contains,
                value: String::new(),
            }],
            extra: Default::default(),
        });
        let name = Self::text_input(&folder.name, tr::library::name_placeholder(), window, cx);
        let rows = folder
            .rules
            .iter()
            .cloned()
            .map(|rule| Self::row_for(rule, window, cx))
            .collect();
        self.editor = Some(RuleEditor {
            editing: (!folder.id.is_empty()).then(|| folder.id.clone()),
            name,
            matching: folder.matching,
            rows,
            count: 0,
            preview: Vec::new(),
            saving: false,
            error: None,
        });
        self.refresh_editor_count(cx);
        cx.notify();
    }

    fn sync_editor_values(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        for row in &mut editor.rows {
            if let Some(input) = &row.value {
                let text = input.read(cx).text().to_string();
                if let Rule::Title { value, .. }
                | Rule::Person { value, .. }
                | Rule::App { value, .. } = &mut row.rule
                {
                    *value = text;
                }
            }
        }
        self.refresh_editor_count(cx);
    }

    fn editor_folder(&self, cx: &App) -> Option<SmartFolder> {
        let editor = self.editor.as_ref()?;
        Some(SmartFolder {
            id: editor.editing.clone().unwrap_or_default(),
            name: editor.name.read(cx).text().trim().to_string(),
            matching: editor.matching,
            rules: editor.rows.iter().map(|r| r.rule.clone()).collect(),
            extra: Default::default(),
        })
    }

    fn refresh_editor_count(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.editor_folder(cx) else {
            return;
        };
        let compiled = folder.compile(today());
        let holds = |id: &str, item: &Item| self.in_folder(id, item);
        let ctx = EvalContext {
            today: today(),
            local_day: &crate::meetings_ui::documents::store::local_day,
            in_folder: &holds,
        };
        let mut count = 0;
        let mut preview = Vec::new();
        for (i, item) in self.scan.items.iter().enumerate() {
            if compiled.matches(item, &ctx) {
                count += 1;
                if preview.len() < 4 {
                    preview.push(i as u32);
                }
            }
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.count = count;
            editor.preview = preview;
        }
        cx.notify();
    }

    fn save_editor(&mut self, cx: &mut Context<Self>) {
        let Some(mut folder) = self.editor_folder(cx) else {
            return;
        };
        if folder.name.is_empty() {
            folder.name = tr::library::smart_folder().into();
        }
        if folder.id.is_empty() {
            folder.id = format!(
                "s-{}",
                cap_meetings::library::new_id(
                    Utc::now(),
                    crate::meetings_ui::documents::store::crate_entropy()
                )
            );
        }
        self.commit_smart_folder(folder, true, cx);
    }

    /// Writes a smart folder in the background (the write syncs to disk) and
    /// shows it only once it is saved: on success the written file, which
    /// merges anything another window saved meanwhile, replaces ours and the
    /// sheet closes; on failure the sheet stays open with the typed rule and
    /// says why. Nothing is shown that is not on disk.
    fn commit_smart_folder(
        &mut self,
        folder: SmartFolder,
        close_sheet: bool,
        cx: &mut Context<Self>,
    ) {
        if self.outcome == store::LoadOutcome::ReadOnly {
            if let Some(editor) = self.editor.as_mut() {
                editor.error = Some(SaveError::ReadOnly);
            }
            cx.notify();
            return;
        }
        if let Some(editor) = self.editor.as_mut() {
            if editor.saving {
                return;
            }
            editor.saving = true;
            editor.error = None;
        }
        let dir = self.dir.clone();
        let id = folder.id.clone();
        cx.spawn(async move |this, cx| {
            let written = cx
                .background_spawn(async move {
                    store::update(&dir, |file| {
                        match file.smart_folders.iter_mut().find(|f| f.id == folder.id) {
                            Some(existing) => {
                                existing.name = folder.name.clone();
                                existing.matching = folder.matching;
                                existing.rules = folder.rules.clone();
                            }
                            None => file.smart_folders.push(folder.clone()),
                        }
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                match written {
                    Ok(file) => {
                        this.file = file;
                        this.section = Section::Smart(id);
                        if close_sheet {
                            this.editor = None;
                        }
                    }
                    Err(error) => {
                        tracing::warn!("smart folder not saved: {error:?}");
                        if let Some(editor) = this.editor.as_mut() {
                            editor.saving = false;
                            editor.error = Some(SaveError::from_update(&error));
                        }
                        if error == store::UpdateError::ReadOnly {
                            this.outcome = store::LoadOutcome::ReadOnly;
                        }
                    }
                }
                this.reevaluate(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The perf bench's "save a rule": the same path the sheet's Create
    /// button takes, without the sheet.
    fn bench_save_rule(&mut self, name: &str, cx: &mut Context<Self>) {
        let id = format!("s-bench-{}", name.replace(' ', "-"));
        let folder = SmartFolder {
            id: id.clone(),
            name: name.to_string(),
            matching: Matching::All,
            rules: vec![
                Rule::Title {
                    op: TextOp::Contains,
                    value: "settings".into(),
                },
                Rule::Kind {
                    op: IsOp::Is,
                    value: ItemKind::Screenshot,
                },
            ],
            extra: Default::default(),
        };
        let _ = id;
        self.commit_smart_folder(folder, false, cx);
    }

    fn auto_page(&mut self, page: &str, window: &mut Window, cx: &mut Context<Self>) {
        match page {
            "recordings" => self.section = Section::Kind(KindView::Recordings),
            "screenshots" => self.section = Section::Kind(KindView::Screenshots),
            "notes" => self.section = Section::Kind(KindView::Notes),
            "trash" => self.section = Section::Trash,
            "list" => self.section = Section::Kind(KindView::Notes),
            "new-menu" => {
                let at = self.new_menu_at(window);
                self.open_new_menu(at, cx);
            }
            // The first screenshot on disk with its menu open, once scanned.
            "screenshots-menu" => {
                self.section = Section::Kind(KindView::Screenshots);
                cx.spawn_in(window, async move |this, cx| {
                    for _ in 0..300 {
                        let found = this
                            .update(cx, |this, _| {
                                this.visible.iter().copied().find(|&i| {
                                    matches!(
                                        &this.scan.items[i as usize].key,
                                        ItemKey::Path(path) if path.exists()
                                    )
                                })
                            })
                            .ok()
                            .flatten();
                        if let Some(index) = found {
                            this.update_in(cx, |this, window, cx| {
                                let width = f32::from(window.viewport_size().width);
                                let at = gpui::point(
                                    px(width - 250.),
                                    px(caption_height(window) + style::TOOLBAR_HEIGHT + 44.),
                                );
                                this.open_item_menu(index, at, window, cx);
                            })
                            .ok();
                            return;
                        }
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(50))
                            .await;
                    }
                })
                .detach();
            }
            "editor" => self.open_editor(
                Some(SmartFolder {
                    id: String::new(),
                    name: "Calls with Ana".into(),
                    matching: Matching::All,
                    rules: vec![
                        Rule::Person {
                            op: TextOp::Is,
                            value: "Ana Pérez".into(),
                        },
                        Rule::Kind {
                            op: IsOp::Is,
                            value: ItemKind::Meeting,
                        },
                        Rule::Date {
                            range: DateRange::LastDays { days: 30 },
                        },
                        Rule::Length {
                            op: LengthOp::LongerThan,
                            minutes: 15,
                        },
                    ],
                    extra: Default::default(),
                }),
                window,
                cx,
            ),
            "editor-empty" => self.open_editor(
                Some(SmartFolder {
                    id: String::new(),
                    name: "Quarterly reviews".into(),
                    matching: Matching::All,
                    rules: vec![Rule::Title {
                        op: TextOp::Contains,
                        value: "quarterly".into(),
                    }],
                    extra: Default::default(),
                }),
                window,
                cx,
            ),
            _ => {}
        }
        if let Ok(query) = std::env::var("CAP_GPUI_LIBRARY_QUERY") {
            self.search
                .update(cx, |input, cx| input.set_text(query.clone(), cx));
            self.query = text::fold(&query);
        }
        self.ensure_demo_smart_folders(cx);
        self.refilter(cx);
    }

    /// Seeded screenshots show a sidebar with smart folders in it; the real
    /// library starts with none.
    fn ensure_demo_smart_folders(&mut self, cx: &mut Context<Self>) {
        if std::env::var_os("CAP_GPUI_LIBRARY_SEED").is_none()
            || !self.file.smart_folders.is_empty()
        {
            return;
        }
        let demo = |id: &str, name: &str, rules: Vec<Rule>| SmartFolder {
            id: id.into(),
            name: name.into(),
            matching: Matching::All,
            rules,
            extra: Default::default(),
        };
        self.file.smart_folders = vec![
            demo(
                "s-demo-standups",
                "Standups",
                vec![Rule::Title {
                    op: TextOp::Contains,
                    value: "standup".into(),
                }],
            ),
            demo(
                "s-demo-ana",
                "With Ana",
                vec![Rule::Person {
                    op: TextOp::Is,
                    value: "Ana Pérez".into(),
                }],
            ),
            demo(
                "s-demo-long",
                "Long calls",
                vec![
                    Rule::Kind {
                        op: IsOp::Is,
                        value: ItemKind::Meeting,
                    },
                    Rule::Length {
                        op: LengthOp::LongerThan,
                        minutes: 45,
                    },
                ],
            ),
        ];
        self.reevaluate(cx);
    }
}

// ---- rendering ----------------------------------------------------------

fn kind_glyph(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Recording => "icons/video.svg",
        ItemKind::Screenshot => "icons/screenshot.svg",
        ItemKind::Meeting => "icons/users.svg",
        ItemKind::Note => "icons/notebook.svg",
    }
}

fn kind_word(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Recording => tr::library::kind_recording(),
        ItemKind::Screenshot => tr::library::kind_screenshot(),
        ItemKind::Meeting => tr::library::kind_meeting(),
        ItemKind::Note => tr::library::kind_note(),
    }
}

/// Where a list row says when.
#[derive(Clone, Copy, PartialEq, Eq)]
enum When {
    /// Its own column, with the date: rows with no day heading over them.
    Full,
    /// Its own column, time only: the day heading above already says which day.
    Time,
    /// Folded into the meta line, so a narrow row's title gets the width.
    Inline,
}

fn when_line(item: &Item, today: NaiveDate) -> String {
    let local = format::local(item.at);
    if local.date() == today {
        format::clock(local)
    } else {
        format!(
            "{}, {}",
            format::short_date(local.date(), today),
            format::clock(local)
        )
    }
}

fn shown_title(item: &Item) -> String {
    let kind = match item.kind {
        ItemKind::Recording => crate::streaming_mode::TitleKind::Recording,
        ItemKind::Screenshot => crate::streaming_mode::TitleKind::Screenshot,
        ItemKind::Meeting => crate::streaming_mode::TitleKind::Meeting,
        ItemKind::Note => crate::streaming_mode::TitleKind::Note,
    };
    crate::streaming_mode::title(kind, &item.title).into_owned()
}

fn shown_excerpt(item: &Item) -> Option<&String> {
    item.excerpt
        .as_ref()
        .filter(|_| !crate::streaming_mode::enabled())
}

fn first_name(name: &str) -> String {
    if crate::streaming_mode::enabled() {
        crate::streaming_mode::contact(name).into_owned()
    } else {
        name.split(' ').next().unwrap_or(name).to_string()
    }
}

fn running_imports(
    imports: &[crate::import::ImportProgress],
) -> HashMap<PathBuf, (crate::import::ImportStage, String)> {
    imports
        .iter()
        .map(|entry| {
            (
                entry.project_path.clone(),
                (entry.stage, entry.message.clone()),
            )
        })
        .collect()
}

/// A bundle is written before its conversion starts, so an import that
/// leaves probing has something new to list, and one that ends has a new
/// status. Progress within a stage changes nothing on disk.
fn imports_need_rescan(
    before: &HashMap<PathBuf, (crate::import::ImportStage, String)>,
    after: &HashMap<PathBuf, (crate::import::ImportStage, String)>,
) -> bool {
    use crate::import::ImportStage;
    let written = |stage: ImportStage| stage != ImportStage::Probing;
    after.iter().any(|(path, (stage, _))| {
        written(*stage) && !before.get(path).is_some_and(|(stage, _)| written(*stage))
    }) || before.keys().any(|path| !after.contains_key(path))
}

fn meta_line(item: &Item) -> String {
    // A meeting rebuilt from its folder has no details worth listing; say so
    // once instead of a bare "Meeting".
    if item.damaged {
        return tr::library::damaged().to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(ms) = item.duration_ms {
        parts.push(format::duration(ms));
    }
    if !item.people.is_empty() {
        let mut names = item
            .people
            .iter()
            .take(2)
            .map(|p| first_name(p))
            .collect::<Vec<_>>()
            .join(", ");
        if item.people.len() > 2 {
            names.push_str(&format!(" +{}", item.people.len() - 2));
        }
        parts.push(names);
    } else if let Some(app) = &item.app {
        parts.push(app.clone());
    }
    if parts.is_empty() {
        kind_word(item.kind).to_string()
    } else {
        parts.join("  ·  ")
    }
}

fn section_title(section: &Section, file: &store::LibraryFile, scan: &Scan) -> String {
    match section {
        Section::Home => tr::library::title().into(),
        Section::Kind(kind) => kind.label().into(),
        Section::Pinned => tr::library::pinned().into(),
        Section::Folder(id) => scan
            .folders
            .iter()
            .find(|f| &f.id == id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| tr::library::folder().into()),
        Section::Smart(id) => file
            .smart_folders
            .iter()
            .find(|f| &f.id == id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| tr::library::smart_folder().into()),
        Section::Trash => tr::library::trash().into(),
    }
}

impl LibraryWindow {
    fn text(&self, text: impl Into<SharedString>) -> KeptText {
        kept_text(&self.texts, text)
    }

    fn glass(&self) -> bool {
        self.theme.material.is_some()
    }

    /// What the sidebar shows: built every render (a few small rows, counts
    /// already computed) and handed to the cached sidebar view, which redraws
    /// only when it differs.
    fn sidebar_model(&self) -> sidebar::Model {
        use sidebar::Row;
        let p = self.palette;
        let dark = p.dark;
        let nav = |id: SharedString,
                   icon: &'static str,
                   label: SharedString,
                   count: Option<usize>,
                   section: Section| {
            let shortcut = section_shortcut(&section);
            Row::Nav {
                id,
                icon,
                label,
                count,
                shortcut,
                section,
            }
        };
        let mut rows = vec![nav(
            "nav-home".into(),
            "icons/layers.svg",
            tr::library::title().into(),
            None,
            Section::Home,
        )];
        for kind in [KindView::Recordings, KindView::Screenshots, KindView::Notes] {
            let section = Section::Kind(kind);
            rows.push(nav(
                SharedString::from(format!("nav-{}", kind.label())),
                kind.icon(),
                kind.label().into(),
                Some(self.count_for(&section)),
                section,
            ));
        }
        let pinned = self.count_for(&Section::Pinned);
        if pinned > 0 {
            rows.push(nav(
                "nav-pinned".into(),
                "icons/pin.svg",
                tr::library::pinned().into(),
                Some(pinned),
                Section::Pinned,
            ));
        }
        rows.push(Row::FoldersLabel);
        for folder in &self.scan.folders {
            let section = Section::Folder(folder.id.clone());
            rows.push(nav(
                SharedString::from(format!("nav-folder-{}", folder.id)),
                "icons/folder.svg",
                folder.name.clone().into(),
                Some(self.count_for(&section)),
                section,
            ));
        }
        for folder in &self.file.smart_folders {
            let section = Section::Smart(folder.id.clone());
            rows.push(nav(
                SharedString::from(format!("nav-smart-{}", folder.id)),
                "icons/sliders-horizontal.svg",
                folder.name.clone().into(),
                Some(self.count_for(&section)),
                section,
            ));
        }
        rows.push(Row::Spacer);
        match &self.outcome {
            store::LoadOutcome::MovedAside(_) => {
                rows.push(Row::Notice(tr::library::file_unreadable()))
            }
            store::LoadOutcome::ReadOnly => rows.push(Row::Notice(tr::library::file_read_only())),
            _ => {}
        }
        rows.push(nav(
            "nav-trash".into(),
            "icons/trash.svg",
            tr::library::trash().into(),
            Some(self.count_for(&Section::Trash)),
            Section::Trash,
        ));
        let background = if !self.glass() || self.direction == Direction::Gallery {
            Some(if self.glass() {
                style::sidebar_wash(dark)
            } else {
                p.sidebar
            })
        } else {
            None
        };
        sidebar::Model {
            rows,
            selected: self.section.clone(),
            palette: p,
            background,
        }
    }

    fn render_toolbar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let dark = p.dark;
        let title = section_title(&self.section, &self.file, &self.scan);
        let width = f32::from(window.viewport_size().width) - style::SIDEBAR_WIDTH;
        let search_w = (width * 0.34).clamp(style::SEARCH_MIN_WIDTH, style::SEARCH_WIDTH);
        let show_layout = true;
        let theme = self.theme;
        let new_open = self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.id == "library-new-menu");
        let new_menu_at = self.new_menu_at(window);
        let seg = |id: &'static str,
                   icon: &'static str,
                   on: bool,
                   layout: Layout,
                   cx: &mut Context<Self>| {
            let label = if layout == Layout::Grid {
                tr::library::layout_magazine()
            } else {
                tr::library::layout_list()
            };
            div()
                .id(id)
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(label)
                .aria_selected(on)
                .tooltip(move |_, cx| crate::ui::Tooltip::new(&theme, label).view(cx))
                .when(on, |el| {
                    el.bg(if dark {
                        gpui::hsla(0., 0., 1., 0.16)
                    } else {
                        gpui::white()
                    })
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::hsla(0., 0., 0., if dark { 0.3 } else { 0.10 }),
                        offset: gpui::point(px(0.), px(1.)),
                        blur_radius: px(2.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                })
                .when(!on, |el| el.hover(move |s| s.bg(p.hover)))
                .child(
                    svg()
                        .path(icon)
                        .size(px(14.))
                        .text_color(if on { p.text } else { p.muted }),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.set_layout(layout, cx)))
        };
        div()
            .h(px(style::TOOLBAR_HEIGHT))
            .flex_shrink_0()
            .w_full()
            .px(px(style::CONTENT_PAD - 6.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(self.text(title)),
            )
            .when(show_layout, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .gap(px(2.))
                        .p(px(2.))
                        .rounded_full()
                        .bg(p.field)
                        .id("layout-switch")
                        .role(gpui::Role::Group)
                        .aria_label(tr::library::layout())
                        .child(seg(
                            "layout-list",
                            "icons/align-left.svg",
                            self.layout == Layout::List,
                            Layout::List,
                            cx,
                        ))
                        .child(seg(
                            "layout-grid",
                            "icons/layout.svg",
                            self.layout == Layout::Grid,
                            Layout::Grid,
                            cx,
                        )),
                )
            })
            .child(
                div().flex_shrink_0().w(px(search_w)).child(
                    TextInput::search(&self.theme, "library-search", &self.search)
                        .text_color(p.text)
                        .placeholder_color(p.faint),
                ),
            )
            .child(
                div()
                    .id("library-new")
                    .flex_shrink_0()
                    .h(px(32.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded_full()
                    .bg(style::capsule_fill(dark))
                    .border_1()
                    .border_color(style::capsule_border(dark))
                    .shadow(style::capsule_shadow(dark))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text)
                    .role(gpui::Role::Button)
                    .aria_label(tr::library::new())
                    .aria_expanded(new_open)
                    .child(
                        svg()
                            .path("icons/plus.svg")
                            .size(px(13.))
                            .text_color(p.text),
                    )
                    .child(self.text(tr::library::new()))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.swallow_click = this.take_dismissed(&MenuOwner::New);
                            cx.stop_propagation();
                        }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !std::mem::take(&mut this.swallow_click) {
                            this.open_new_menu(new_menu_at, cx);
                        }
                    })),
            )
            .into_any_element()
    }

    fn render_recording_filter(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let dark = p.dark;
        let track = div()
            .id("library-recording-filter")
            .role(gpui::Role::Group)
            .aria_label(tr::library::mode_filter())
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(8.))
            .bg(p.field)
            .children(RecordingModeFilter::all().iter().copied().map(|filter| {
                let selected = self.recording_filter == filter;
                let label = filter.label();
                let ink = if selected { p.text } else { p.muted };
                let focus_handle = &self.recording_filter_focus[filter.index()];
                div()
                    .id(filter.id())
                    .when(p.keyboard, |el| {
                        crate::ui::keyboard_nav::stop(el.track_focus(focus_handle))
                    })
                    .h(px(24.))
                    .px(px(10.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .aria_selected(selected)
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink)
                    .when(selected, |el| {
                        el.bg(if dark {
                            gpui::hsla(0., 0., 1., 0.16)
                        } else {
                            gpui::white()
                        })
                        .when(!dark, |el| el.shadow(crate::theme::raised_pill_shadow()))
                    })
                    .when(!selected, |el| el.hover(move |s| s.bg(p.hover)))
                    .children(filter.icon().map(|icon| {
                        svg()
                            .path(icon)
                            .size(px(11.))
                            .flex_shrink_0()
                            .text_color(ink)
                    }))
                    .child(self.text(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_recording_filter(filter, cx);
                    }))
            }));
        div()
            .flex_shrink_0()
            .w_full()
            .px(px(style::CONTENT_PAD))
            .pb(px(10.))
            .flex()
            .items_center()
            .child(track)
            .into_any_element()
    }

    /// An installed app's icon at `size` points, nothing for the moment it
    /// is looked up or when the app is not on this computer.
    fn app_icon(&self, app: &'static AppInfo, size: f32) -> Option<AnyElement> {
        match self.app_icons.get(app) {
            app_icons::Icon::Image(image) => {
                Some(img(image).size(px(size)).flex_shrink_0().into_any_element())
            }
            app_icons::Icon::Pending => {
                Some(div().size(px(size)).flex_shrink_0().into_any_element())
            }
            app_icons::Icon::Missing => None,
        }
    }

    fn kind_mark(&self, kind: ItemKind, size: f32) -> AnyElement {
        let p = self.palette;
        svg()
            .path(kind_glyph(kind))
            .size(px(size))
            .flex_shrink_0()
            .text_color(p.muted)
            .into_any_element()
    }

    /// A calendar leaf: the month on a red band over the day, with the
    /// meeting app's icon tucked in its corner when this computer has it.
    fn date_leaf(
        &self,
        start: chrono::DateTime<Utc>,
        w: f32,
        app: Option<&'static AppInfo>,
    ) -> AnyElement {
        use chrono::Datelike as _;
        let p = self.palette;
        let dark = p.dark;
        let local = format::local(start);
        let h = (w * 1.12).round();
        let band = (w * 0.3).round();
        let radius = (w * 0.22).round();
        // Big enough to read the app at list size (20 pt on a 32 pt leaf).
        let badge = (w * 0.62).round();
        let icon = app.and_then(|app| match self.app_icons.get(app) {
            app_icons::Icon::Image(image) => Some(image),
            _ => None,
        });
        div()
            .relative()
            .flex_shrink_0()
            .w(px(w))
            .h(px(h))
            .flex()
            .flex_col()
            .rounded(px(radius))
            .bg(style::leaf_face(dark))
            .border_1()
            .border_color(style::capsule_border(dark))
            .child(
                div()
                    .h(px(band))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_t(px(radius - 1.))
                    .bg(style::calendar_red(dark))
                    .text_size(px((band * 0.66).max(8.)))
                    .line_height(px(band))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(gpui::white())
                    .child(self.text(format::month_short(local.month()))),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px((w * 0.44).round()))
                    .line_height(px((w * 0.5).round()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(self.text(local.day().to_string())),
            )
            .children(icon.map(|image| {
                img(image)
                    .absolute()
                    .right(px(-badge * 0.55))
                    .bottom(px(-badge * 0.4))
                    .size(px(badge))
            }))
            .into_any_element()
    }

    /// No extra elements and no fade: a fade repainted the window for every
    /// batch of pictures that landed. `None` when the file is missing or
    /// unreadable, so the caller draws something else.
    fn picture(&self, path: &Path, height: f32, radius: f32) -> Option<gpui::Div> {
        let dark = self.palette.dark;
        let image = match self.thumbs.picture(path) {
            thumbs::Picture::Failed => return None,
            thumbs::Picture::Loading => None,
            thumbs::Picture::Ready(image) => Some(image),
        };
        let loaded = image.is_some();
        Some(
            div()
                .relative()
                .w_full()
                .h(px(height))
                .rounded(px(radius))
                .overflow_hidden()
                .bg(if image.is_none() {
                    style::well(dark)
                } else {
                    style::thumb_well(dark)
                })
                .children(image.map(|image| picture_image(image, radius)))
                .children(
                    loaded
                        .then(|| crate::streaming_mode::veil(radius, style::thumb_well(dark)))
                        .flatten(),
                ),
        )
    }

    fn wave(&self, item: &Item) -> Option<visuals::Wave> {
        self.visuals.get(&item.key)?.wave.clone()
    }

    /// One element painting quads: a div per bar cost a layout node each.
    fn wave_bars(&self, wave: visuals::Wave, height: f32, bar: f32) -> gpui::Canvas<()> {
        let color = style::wave_ink(&self.palette);
        gpui::canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let gap = bar;
                let n = (((w + gap) / (bar + gap)).floor() as usize).clamp(1, visuals::BARS);
                let total = n as f32 * (bar + gap) - gap;
                let x0 = f32::from(bounds.origin.x) + ((w - total) / 2.).max(0.);
                let mid = f32::from(bounds.origin.y) + f32::from(bounds.size.height) / 2.;
                for i in 0..n {
                    let from = i * visuals::BARS / n;
                    let to = ((i + 1) * visuals::BARS / n).max(from + 1);
                    let v = wave[from..to].iter().copied().max().unwrap_or(0);
                    let bh = (h * (0.08 + 0.92 * f32::from(v) / 255.)).max(bar);
                    window.paint_quad(
                        gpui::fill(
                            gpui::Bounds::new(
                                gpui::point(px(x0 + i as f32 * (bar + gap)), px(mid - bh / 2.)),
                                gpui::size(px(bar), px(bh)),
                            ),
                            color,
                        )
                        .corner_radii(gpui::Corners::all(px(bar / 2.))),
                    );
                }
            },
        )
        .w_full()
        .h(px(height))
        .flex_shrink_0()
    }

    fn thumb(&self, item: &Item, height: f32, radius: f32) -> AnyElement {
        if let Some(well) = item
            .thumbnail
            .as_deref()
            .and_then(|path| self.picture(path, height, radius))
        {
            return well
                .when_some(
                    item.duration_ms
                        .filter(|_| item.kind == ItemKind::Recording),
                    |el, ms| el.child(self.length_badge(ms, true)),
                )
                .into_any_element();
        }
        self.media(item, height, radius)
    }

    fn length_badge(&self, ms: u64, on_picture: bool) -> AnyElement {
        let p = self.palette;
        div()
            .absolute()
            .right(px(8.))
            .bottom(px(8.))
            .px(px(5.))
            .py(px(1.))
            .rounded(px(5.))
            .when(on_picture, |el| el.bg(gpui::hsla(0., 0., 0., 0.5)))
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if on_picture { gpui::white() } else { p.muted })
            .child(self.text(format::duration(ms)))
            .into_any_element()
    }

    fn mode_badge(&self, mode: crate::library::RecordingMode) -> impl IntoElement {
        let p = self.palette;
        div()
            .flex_shrink_0()
            .h(px(18.))
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded_full()
            .bg(p.field)
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.muted)
            .child(
                svg()
                    .path(mode.icon())
                    .size(px(10.))
                    .flex_shrink_0()
                    .text_color(p.muted),
            )
            .child(self.text(recording_mode_label(mode)))
    }

    fn media(&self, item: &Item, height: f32, radius: f32) -> AnyElement {
        let p = self.palette;
        let dark = p.dark;
        let big = height > 220.;
        let pad = if big { 20. } else { 14. };
        let wave = self.wave(item);
        let surface = div()
            .relative()
            .w_full()
            .h(px(height))
            .rounded(px(radius))
            .overflow_hidden()
            .bg(style::well(dark))
            .border_1()
            .border_color(p.hairline)
            .p(px(pad))
            .flex()
            .flex_col();
        let title_first = |surface: gpui::Div| {
            surface
                .child(
                    div()
                        .text_size(px(if big { 22. } else { 16. }))
                        .line_height(px(if big { 28. } else { 21. }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .line_clamp(3)
                        .text_ellipsis()
                        .child(self.text(shown_title(item))),
                )
                .into_any_element()
        };
        match item.kind {
            ItemKind::Note => match shown_excerpt(item) {
                Some(text) => {
                    let line_h = if big { 26. } else { 20. };
                    let lines = (((height - pad * 2.) / line_h).floor() as usize).clamp(1, 8);
                    surface
                        .child(
                            div()
                                .w_full()
                                .text_size(px(if big { 17. } else { 13.5 }))
                                .line_height(px(line_h))
                                .text_color(p.text)
                                .line_clamp(lines)
                                .text_ellipsis()
                                .child(self.text(text.clone())),
                        )
                        .into_any_element()
                }
                None => title_first(surface),
            },
            ItemKind::Meeting => {
                let app = item
                    .meeting_app
                    .and_then(|app| self.app_icon(app, if big { 20. } else { 16. }));
                let who = if item.people.is_empty() {
                    item.meeting_app.map(|app| app.name.to_string())
                } else if item.people.len() == 1 {
                    Some(crate::streaming_mode::contact(&item.people[0]).into_owned())
                } else {
                    let names: Vec<String> =
                        item.people.iter().take(3).map(|n| first_name(n)).collect();
                    let extra = item.people.len().saturating_sub(names.len());
                    Some(if extra > 0 {
                        format!("{} +{extra}", names.join(", "))
                    } else {
                        names.join(", ")
                    })
                };
                let who = who.map(|who| {
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.muted)
                        .child(self.text(who))
                });
                let header: Option<AnyElement> = match (app, who) {
                    (Some(app), Some(who)) => Some(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .h(px(20.))
                            .flex_shrink_0()
                            .child(app)
                            .child(who.flex_1().min_w_0())
                            .into_any_element(),
                    ),
                    (Some(app), None) => Some(app),
                    (None, Some(who)) => Some(who.flex_shrink_0().into_any_element()),
                    (None, None) => None,
                };
                let wave_h = if big { 40. } else { 26. };
                let has_header = header.is_some();
                let mut surface = surface.children(header);
                match (shown_excerpt(item), wave) {
                    (Some(text), wave) => {
                        let line_h = if big { 24. } else { 19. };
                        let room = height
                            - pad * 2.
                            - if has_header { 28. } else { 0. }
                            - if wave.is_some() { wave_h + 10. } else { 0. };
                        let lines = ((room / line_h).floor() as usize).clamp(1, 5);
                        surface = surface.child(
                            div()
                                .w_full()
                                .when(has_header, |el| el.mt(px(8.)))
                                .text_size(px(if big { 16. } else { 13. }))
                                .line_height(px(line_h))
                                .text_color(p.text)
                                .line_clamp(lines)
                                .text_ellipsis()
                                .child(self.text(text.clone())),
                        );
                        if let Some(wave) = wave {
                            surface = surface.child(
                                self.wave_bars(wave, wave_h, if big { 3. } else { 2. })
                                    .mt_auto(),
                            );
                        }
                        surface.into_any_element()
                    }
                    (None, Some(wave)) => surface
                        .child(
                            self.wave_bars(
                                wave,
                                (height * 0.42).round(),
                                if big { 4. } else { 3. },
                            )
                            .my_auto(),
                        )
                        .when_some(item.duration_ms, |el, ms| {
                            el.child(self.length_badge(ms, false))
                        })
                        .into_any_element(),
                    (None, None) => title_first(surface),
                }
            }
            ItemKind::Recording | ItemKind::Screenshot => match wave {
                Some(wave) => surface
                    .items_center()
                    .justify_center()
                    .child(self.wave_bars(wave, (height * 0.42).round(), if big { 4. } else { 3. }))
                    .when_some(item.duration_ms, |el, ms| {
                        el.child(self.length_badge(ms, false))
                    })
                    .into_any_element(),
                None => title_first(surface),
            },
        }
    }

    /// One size for every row so titles line up.
    fn lead(&self, item: &Item) -> AnyElement {
        let p = self.palette;
        let (w, h, radius) = (style::LEAD_WIDTH, style::LEAD_HEIGHT, style::LEAD_RADIUS);
        if let Some(well) = item
            .thumbnail
            .as_deref()
            .and_then(|path| self.picture(path, h, radius))
        {
            return well.w(px(w)).flex_shrink_0().into_any_element();
        }
        let well = div()
            .w(px(w))
            .h(px(h))
            .flex_shrink_0()
            .rounded(px(radius))
            .overflow_hidden()
            .bg(style::well(p.dark))
            .border_1()
            .border_color(p.hairline);
        if let Some(wave) = self.wave(item) {
            let (iw, ih) = (w - 12., (h * 0.7).round());
            let image =
                self.wave_images
                    .borrow_mut()
                    .get(&wave, p.dark, (iw, ih), style::wave_ink(&p));
            return well
                .flex()
                .items_center()
                .justify_center()
                .child(img(image).w(px(iw)).h(px(ih)))
                .into_any_element();
        }
        let (text, weight) = match (shown_excerpt(item), item.kind) {
            (Some(text), ItemKind::Note) => (text.clone(), FontWeight::NORMAL),
            _ => (shown_title(item), FontWeight::SEMIBOLD),
        };
        well.px(px(6.))
            .py(px(5.))
            .text_size(px(7.))
            .line_height(px(9.))
            .font_weight(weight)
            .text_color(Hsla { a: 0.72, ..p.text })
            .line_clamp(3)
            .text_ellipsis()
            .child(self.text(text))
            .into_any_element()
    }

    /// Flat on purpose: half of a magazine page's first frame is Taffy
    /// layout, so each card is its media, its title and its meta line.
    fn card(&self, index: u32, width: f32, thumb_h: f32, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let item = &self.scan.items[index as usize];
        let today = today();
        let title = div()
            .truncate()
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.text)
            .child(self.text(shown_title(item)));
        let title = if item.pinned {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(title.flex_1().min_w_0())
                .child(
                    svg()
                        .path("icons/pin.svg")
                        .size(px(11.))
                        .text_color(p.faint),
                )
        } else {
            title
        };
        let has_menu = matches!(item.key, ItemKey::Path(_));
        let menu_open = self.menu_item.as_ref() == Some(&item.key);
        let picked = self.batch_picked(item);
        div()
            .id(SharedString::from(format!("card-{index}")))
            .relative()
            .w(px(width))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .p(px(6.))
            .rounded(px(style::CARD_RADIUS + 4.))
            .cursor_pointer()
            .when(menu_open, |el| el.bg(p.hover))
            .when(picked, |el| el.bg(p.accent_soft))
            .role(gpui::Role::Button)
            .aria_label(SharedString::from(shown_title(item)))
            .aria_selected(picked)
            .when(!picked, |el| el.hover(move |s| s.bg(p.hover)))
            .child(self.thumb(item, thumb_h, style::MEDIA_RADIUS))
            .child(title.mt(px(8.)).px(px(4.)))
            .child(match badge_mode_for_item(item) {
                Some(mode) => div()
                    .mt(px(2.))
                    .px(px(4.))
                    .h(px(18.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(self.mode_badge(mode))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child(self.text(format!(
                                "{}  ·  {}",
                                when_line(item, today),
                                self.meta(item)
                            ))),
                    )
                    .into_any_element(),
                None => div()
                    .mt(px(2.))
                    .px(px(4.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(p.muted)
                    .child(self.text(format!(
                        "{}  ·  {}",
                        when_line(item, today),
                        self.meta(item)
                    )))
                    .into_any_element(),
            })
            .when(has_menu, |el| {
                el.when(self.shows_more(index, &item.key), |el| {
                    el.child(
                        div().absolute().top(px(12.)).right(px(12.)).child(
                            self.more_button(index, &item.key, cx)
                                .bg(p.popover)
                                .border_1()
                                .border_color(p.popover_border),
                        ),
                    )
                })
                .on_hover(self.track_hover(index, cx))
                .when(self.a11y, |el| {
                    el.on_a11y_action(
                        gpui::AccessibleAction::ShowContextMenu,
                        self.a11y_menu(index, cx),
                    )
                })
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        this.open_item_menu(index, event.position, window, cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                this.click_item(index, event.modifiers().secondary(), cx)
            }))
            .into_any_element()
    }

    fn list_row(&self, index: u32, when: When, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let item = &self.scan.items[index as usize];
        let today = today();
        let leading = self.lead(item);
        let has_menu = matches!(item.key, ItemKey::Path(_));
        let menu_open = self.menu_item.as_ref() == Some(&item.key);
        let picked = self.batch_picked(item);
        div()
            .id(SharedString::from(format!("row-{index}")))
            .relative()
            .w_full()
            .h(px(style::LIST_ROW_HEIGHT))
            .pl(px(10.))
            .pr(px(style::ROW_ACTION_INSET))
            .flex()
            .items_center()
            .gap(px(14.))
            .rounded(px(10.))
            .cursor_pointer()
            .when(menu_open, |el| el.bg(p.hover))
            .when(picked, |el| el.bg(p.accent_soft))
            .role(gpui::Role::Button)
            .aria_label(SharedString::from(shown_title(item)))
            .aria_selected(picked)
            .when(!picked, |el| el.hover(move |s| s.bg(p.hover)))
            .child(leading)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(self.text(shown_title(item))),
                    )
                    .child(match badge_mode_for_item(item) {
                        Some(mode) => div()
                            .h(px(18.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .min_w_0()
                            .child(self.mode_badge(mode))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(p.muted)
                                    .child(self.text(match when {
                                        When::Inline => {
                                            let local = format::local(item.at);
                                            let day = if local.date() == today {
                                                format::clock(local)
                                            } else {
                                                format::short_date(local.date(), today)
                                            };
                                            format!("{day}  ·  {}", self.meta(item))
                                        }
                                        When::Full | When::Time => self.meta(item),
                                    })),
                            )
                            .into_any_element(),
                        None => div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child(self.text(match when {
                                When::Inline => {
                                    let local = format::local(item.at);
                                    let day = if local.date() == today {
                                        format::clock(local)
                                    } else {
                                        format::short_date(local.date(), today)
                                    };
                                    format!("{day}  ·  {}", self.meta(item))
                                }
                                When::Full | When::Time => self.meta(item),
                            }))
                            .into_any_element(),
                    }),
            )
            .when(item.pinned, |el| {
                el.child(
                    svg()
                        .path("icons/pin.svg")
                        .size(px(12.))
                        .text_color(p.faint),
                )
            })
            .when(when != When::Inline, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .text_color(p.faint)
                        .child(self.text(if when == When::Time {
                            format::clock(format::local(item.at))
                        } else {
                            when_line(item, today)
                        })),
                )
            })
            .when(has_menu, |el| {
                el.when(self.shows_more(index, &item.key), |el| {
                    el.child(
                        div()
                            .absolute()
                            .right(px(6.))
                            .top(px((style::LIST_ROW_HEIGHT - 28.) / 2.))
                            .child(self.more_button(index, &item.key, cx)),
                    )
                })
                .on_hover(self.track_hover(index, cx))
                .when(self.a11y, |el| {
                    el.on_a11y_action(
                        gpui::AccessibleAction::ShowContextMenu,
                        self.a11y_menu(index, cx),
                    )
                })
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        this.open_item_menu(index, event.position, window, cx);
                        cx.stop_propagation();
                    }),
                )
            })
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                this.click_item(index, event.modifiers().secondary(), cx)
            }))
            .into_any_element()
    }

    fn heading(&self, text: impl Into<SharedString>) -> gpui::Div {
        div()
            .mt(px(24.))
            .mb(px(8.))
            .px(px(4.))
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.palette.muted)
            .child(self.text(text))
    }

    fn render_up_next(&self) -> Option<AnyElement> {
        let p = self.palette;
        let dark = p.dark;
        let next = self.up_next.as_ref()?;
        let minutes = (next.start - Utc::now()).num_minutes().max(0);
        let when = if minutes < 60 {
            tr::library::up_next_in(minutes).to_string()
        } else {
            format::clock(format::local(next.start))
        };
        let tint = p.accent;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(14.))
                .px(px(16.))
                .py(px(12.))
                .rounded(px(style::CARD_RADIUS + 2.))
                .bg(style::capsule_fill(dark))
                .border_1()
                .border_color(style::capsule_border(dark))
                .shadow(style::capsule_shadow(dark))
                .child(self.date_leaf(next.start, 34., next.app))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tint)
                                .child(self.text(when)),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.text)
                                .child(
                                    self.text(
                                        crate::streaming_mode::title(
                                            crate::streaming_mode::TitleKind::Meeting,
                                            &next.title,
                                        )
                                        .into_owned(),
                                    ),
                                ),
                        )
                        .when(!next.people.is_empty(), |el| {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(p.muted)
                                    .child(
                                        self.text(
                                            next.people
                                                .iter()
                                                .map(|person| {
                                                    crate::streaming_mode::contact(person)
                                                        .into_owned()
                                                })
                                                .collect::<Vec<_>>()
                                                .join(", "),
                                        ),
                                    ),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .h(px(30.))
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .rounded_full()
                        .bg(tint)
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(gpui::white())
                        .child(self.text(tr::library::take_notes())),
                )
                .into_any_element(),
        )
    }

    fn content_width(&self, window: &Window) -> f32 {
        let inset = if self.direction == Direction::Calm {
            style::PAGE_INSET * 2.
        } else {
            0.
        };
        (f32::from(window.viewport_size().width)
            - style::SIDEBAR_WIDTH
            - inset
            - style::CONTENT_PAD * 2.)
            .max(320.)
    }

    fn render_home_gallery(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let width = self.content_width(window);
        let visible = self.visible.clone();
        let mut page = div().flex().flex_col();
        if let Some(up) = self.render_up_next() {
            page = page.child(up);
        }
        let mut rest: Vec<u32> = visible.iter().copied().collect();
        if !rest.is_empty() {
            // The big card wants a picture: the newest recording or
            // screenshot from the last few items, else the newest item.
            let hero_at = rest
                .iter()
                .take(8)
                .position(|i| self.scan.items[*i as usize].thumbnail.is_some())
                .unwrap_or(0);
            let hero = rest.remove(hero_at);
            let has_picture = self.scan.items[hero as usize].thumbnail.is_some();
            let side: Vec<u32> = rest.iter().copied().take(5).collect();
            rest.drain(..side.len());
            let stacked = width < 720.;
            let hero_w = if stacked {
                width
            } else {
                (width * 0.58).floor()
            };
            let hero_h = if has_picture { hero_w * 0.5625 } else { 200. };
            page = page.child(self.heading(tr::library::latest())).child(
                div()
                    .flex()
                    .when(stacked, |el| el.flex_col())
                    .gap(px(style::GRID_GAP))
                    .child(self.card(hero, hero_w, hero_h, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pt(px(2.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(side.into_iter().map(|i| self.list_row(i, When::Inline, cx))),
                    ),
            );
        }
        let pinned: Vec<u32> = rest
            .iter()
            .copied()
            .filter(|i| self.scan.items[*i as usize].pinned)
            .take(4)
            .collect();
        if !pinned.is_empty() {
            rest.retain(|i| !pinned.contains(i));
            page = page
                .child(self.heading(tr::library::pinned()))
                .child(self.grid_rows(&pinned, width, cx));
        }
        let earlier: Vec<u32> = rest.into_iter().take(12).collect();
        if !earlier.is_empty() {
            page = page
                .child(self.heading(tr::library::earlier()))
                .child(self.grid_rows(&earlier, width, cx));
        }
        if visible.is_empty() {
            page = page.child(self.render_empty());
        }
        div()
            .id("home-magazine")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.home_scroll[0])
            .px(px(style::CONTENT_PAD))
            .pb(px(28.))
            .child(page.text_color(p.text))
            .into_any_element()
    }

    fn render_home_calm(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let today = today();
        let mut page = div().flex().flex_col();
        if let Some(up) = self.render_up_next() {
            page = page.child(up);
        }
        let pinned: Vec<u32> = self
            .visible
            .iter()
            .copied()
            .filter(|i| self.scan.items[*i as usize].pinned)
            .take(6)
            .collect();
        if !pinned.is_empty() {
            page = page.child(self.heading(tr::library::pinned())).child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(pinned.iter().map(|&i| {
                        let item = &self.scan.items[i as usize];
                        div()
                            .id(SharedString::from(format!("pin-{i}")))
                            .role(gpui::Role::Button)
                            .aria_label(SharedString::from(shown_title(item)))
                            .h(px(32.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .rounded_full()
                            .bg(style::capsule_fill(p.dark))
                            .border_1()
                            .border_color(style::capsule_border(p.dark))
                            .shadow(style::capsule_shadow(p.dark))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .child(
                                item.meeting_app
                                    .and_then(|app| self.app_icon(app, 16.))
                                    .unwrap_or_else(|| self.kind_mark(item.kind, 13.)),
                            )
                            .child(self.text(shown_title(item)))
                            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                                this.click_item(i, event.modifiers().secondary(), cx)
                            }))
                    })),
            );
        }
        let mut current: Option<NaiveDate> = None;
        for &i in self.visible.iter().filter(|i| !pinned.contains(i)).take(24) {
            let date = format::local(self.scan.items[i as usize].at).date();
            if current != Some(date) {
                current = Some(date);
                page = page.child(self.heading(format::day_label(date, today)));
            }
            page = page.child(self.list_row(i, When::Time, cx));
        }
        if self.visible.is_empty() {
            page = page.child(self.render_empty());
        }
        div()
            .id("home-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.home_scroll[1])
            .px(px(style::CONTENT_PAD))
            .pb(px(28.))
            .child(page)
            .into_any_element()
    }

    fn columns(&self, width: f32) -> usize {
        grid_columns_for_width(width)
    }

    fn grid_rows(&self, indexes: &[u32], width: f32, cx: &mut Context<Self>) -> AnyElement {
        let cols = self.columns(width);
        div()
            .flex()
            .flex_col()
            .gap(px(style::GRID_GAP))
            .children(
                indexes
                    .chunks(cols)
                    .map(|row| self.grid_row(row, width, cx)),
            )
            .into_any_element()
    }

    fn grid_row(&self, row: &[u32], width: f32, cx: &mut Context<Self>) -> gpui::Div {
        let cols = self.columns(width);
        let tile = (width - style::GRID_GAP * (cols as f32 - 1.)) / cols as f32;
        div()
            .flex()
            .gap(px(style::GRID_GAP))
            .children(row.iter().map(|&i| self.card(i, tile, tile * 0.6, cx)))
    }

    fn render_collection(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let width = self.content_width(window);
        match self.layout {
            Layout::List => {
                let visible = self.visible.clone();
                gpui::uniform_list(
                    "library-list",
                    visible.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        let rows = range
                            .map(|r| this.list_row(visible[r], When::Full, cx))
                            .collect();
                        // Rows render during layout, after render(): start
                        // their pictures here.
                        this.load_thumbs(cx);
                        rows
                    }),
                )
                .track_scroll(&self.list_scroll)
                .flex_1()
                .min_h_0()
                .px(px(style::CONTENT_PAD - 10.))
                .into_any_element()
            }
            Layout::Grid => {
                let cols = self.columns(width);
                let visible = self.visible.clone();
                let rows = visible.len().div_ceil(cols);
                gpui::uniform_list(
                    "library-grid",
                    rows,
                    cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                        let width = this.content_width(window);
                        let rows = range
                            .map(|r| {
                                let start = r * cols;
                                let end = (start + cols).min(visible.len());
                                this.grid_row(&visible[start..end], width, cx)
                                    .pb(px(style::GRID_GAP))
                                    .into_any_element()
                            })
                            .collect::<Vec<_>>();
                        this.load_thumbs(cx);
                        rows
                    }),
                )
                .track_scroll(&self.grid_scroll)
                .flex_1()
                .min_h_0()
                .px(px(style::CONTENT_PAD))
                .into_any_element()
            }
        }
    }

    fn render_empty(&self) -> AnyElement {
        let p = self.palette;
        let (title, body) =
            empty_state(&self.section, self.recording_filter, !self.query.is_empty());
        let icon = if !self.query.is_empty() {
            "icons/search.svg"
        } else {
            match &self.section {
                Section::Home => "icons/layers.svg",
                Section::Kind(kind) => kind.icon(),
                Section::Pinned => "icons/pin.svg",
                Section::Folder(_) => "icons/folder.svg",
                Section::Smart(_) => "icons/sliders-horizontal.svg",
                Section::Trash => "icons/trash.svg",
            }
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .text_center()
            .px(px(24.))
            .py(px(48.))
            .gap(px(6.))
            .child(
                svg()
                    .path(icon)
                    .size(px(36.))
                    .mb(px(10.))
                    .text_color(p.muted),
            )
            .child(
                div()
                    .text_size(px(17.))
                    .line_height(px(23.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text)
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(420.))
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .text_color(p.muted)
                    .child(body),
            )
            .into_any_element()
    }

    fn pill(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
        on: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let label: SharedString = label.into();
        self.pill_shell(id, label.clone())
            .role(gpui::Role::Button)
            .aria_label(label)
            .on_click(cx.listener(move |this, _, window, cx| on(this, window, cx)))
            .into_any_element()
    }

    /// A pill with nothing to change: drawn the same, but not a button.
    fn pill_shell(
        &self,
        id: impl Into<SharedString>,
        label: SharedString,
    ) -> gpui::Stateful<gpui::Div> {
        let p = self.palette;
        let dark = p.dark;
        div()
            .id(id.into())
            .h(px(30.))
            .px(px(10.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .rounded(px(8.))
            .bg(style::capsule_fill(dark))
            .border_1()
            .border_color(style::capsule_border(dark))
            .shadow(style::capsule_shadow(dark))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(p.text)
            .child(label)
            .child(
                svg()
                    .path("icons/chevrons-up-down.svg")
                    .size(px(11.))
                    .text_color(p.muted),
            )
    }

    fn render_rule_row(&self, index: usize, row: &RuleRow, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let (field, op, value): (&str, String, AnyElement) = match &row.rule {
            Rule::Title { op, .. } | Rule::Person { op, .. } | Rule::App { op, .. } => {
                let field = match row.rule {
                    Rule::Title { .. } => tr::library::field_title(),
                    Rule::Person { .. } => tr::library::field_person(),
                    _ => tr::library::field_app(),
                };
                let op = match op {
                    TextOp::Contains => tr::library::op_contains(),
                    TextOp::DoesNotContain => tr::library::op_not_contains(),
                    TextOp::Is => tr::library::op_is(),
                    TextOp::StartsWith => tr::library::op_starts_with(),
                };
                let value = match &row.value {
                    Some(input) => div()
                        .flex_1()
                        .min_w(px(140.))
                        .child(
                            TextInput::search(
                                &self.theme,
                                SharedString::from(format!("rule-value-{index}")),
                                input,
                            )
                            .without_icon()
                            .height(px(30.))
                            .text_color(p.text)
                            .placeholder_color(p.faint),
                        )
                        .into_any_element(),
                    None => div().into_any_element(),
                };
                (field, op.to_string(), value)
            }
            Rule::Kind { op, value } => (
                tr::library::field_kind(),
                if *op == IsOp::Is {
                    tr::library::op_is()
                } else {
                    tr::library::op_is_not()
                }
                .to_string(),
                self.pill(
                    format!("rule-kind-{index}"),
                    kind_word(*value),
                    cx,
                    move |this, _window, cx| {
                        if let Some(row) = this.editor.as_mut().and_then(|e| e.rows.get_mut(index))
                            && let Rule::Kind { value, .. } = &mut row.rule
                        {
                            let at = ItemKind::ALL.iter().position(|k| k == value).unwrap_or(0);
                            *value = ItemKind::ALL[(at + 1) % ItemKind::ALL.len()];
                        }
                        this.refresh_editor_count(cx);
                    },
                ),
            ),
            Rule::Date { range } => (
                tr::library::field_date(),
                tr::library::op_is().into(),
                self.pill(
                    format!("rule-date-{index}"),
                    match range {
                        DateRange::Today => tr::library::date_today().to_string(),
                        DateRange::LastDays { days } => {
                            tr::library::date_last_days(*days as usize).to_string()
                        }
                        DateRange::After { date } => tr::library::date_after(date).to_string(),
                        DateRange::Before { date } => tr::library::date_before(date).to_string(),
                        DateRange::Between { from, to } => {
                            tr::library::date_between(from, to).to_string()
                        }
                    },
                    cx,
                    move |this, _window, cx| {
                        if let Some(row) = this.editor.as_mut().and_then(|e| e.rows.get_mut(index))
                            && let Rule::Date { range } = &mut row.rule
                        {
                            *range = match range {
                                DateRange::Today => DateRange::LastDays { days: 7 },
                                DateRange::LastDays { days: 7 } => DateRange::LastDays { days: 30 },
                                DateRange::LastDays { days: 30 } => {
                                    DateRange::LastDays { days: 90 }
                                }
                                _ => DateRange::Today,
                            };
                        }
                        this.refresh_editor_count(cx);
                    },
                ),
            ),
            Rule::Length { op, minutes } => (
                tr::library::field_length(),
                if *op == LengthOp::LongerThan {
                    tr::library::op_longer()
                } else {
                    tr::library::op_shorter()
                }
                .to_string(),
                self.pill(
                    format!("rule-len-{index}"),
                    tr::library::minutes(minutes).to_string(),
                    cx,
                    move |this, _window, cx| {
                        if let Some(row) = this.editor.as_mut().and_then(|e| e.rows.get_mut(index))
                            && let Rule::Length { minutes, .. } = &mut row.rule
                        {
                            *minutes = match *minutes {
                                0..=4 => 5,
                                5..=14 => 15,
                                15..=29 => 30,
                                30..=59 => 60,
                                _ => 5,
                            };
                        }
                        this.refresh_editor_count(cx);
                    },
                ),
            ),
            Rule::Has { what, value } => (
                match what {
                    Content::Transcript => tr::library::field_transcript(),
                    Content::Summary => tr::library::field_summary(),
                    Content::Notes => tr::library::field_notes(),
                },
                if *value {
                    tr::library::op_exists()
                } else {
                    tr::library::op_missing()
                }
                .to_string(),
                div().into_any_element(),
            ),
            Rule::Folder { op, id } => (
                tr::library::folder(),
                if *op == IsOp::Is {
                    tr::library::op_is()
                } else {
                    tr::library::op_is_not()
                }
                .to_string(),
                div()
                    .text_size(px(13.))
                    .child(
                        self.scan
                            .folders
                            .iter()
                            .find(|f| &f.id == id)
                            .map(|f| f.name.clone())
                            .unwrap_or_else(|| tr::library::deleted_folder().into()),
                    )
                    .into_any_element(),
            ),
            Rule::Pinned { value } => (
                tr::library::field_pinned(),
                if *value {
                    tr::library::yes()
                } else {
                    tr::library::no()
                }
                .to_string(),
                div().into_any_element(),
            ),
            Rule::Unknown(_) => (
                tr::library::field_unknown(),
                String::new(),
                div().into_any_element(),
            ),
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(self.pill(
                format!("rule-field-{index}"),
                field,
                cx,
                move |this, window, cx| this.cycle_field(index, window, cx),
            ))
            .when(!op.is_empty(), |el| {
                el.child(if matches!(row.rule, Rule::Date { .. }) {
                    self.pill_shell(format!("rule-op-{index}"), op.into())
                        .into_any_element()
                } else {
                    self.pill(
                        format!("rule-op-{index}"),
                        op,
                        cx,
                        move |this, _window, cx| this.cycle_op(index, cx),
                    )
                })
            })
            .child(div().flex_1().min_w_0().flex().child(value))
            .child(
                div()
                    .id(SharedString::from(format!("rule-remove-{index}")))
                    .size(px(26.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(tr::library::remove_rule())
                    .hover(move |s| s.bg(p.hover))
                    .child(
                        svg()
                            .path("icons/minus.svg")
                            .size(px(13.))
                            .text_color(p.muted),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = this.editor.as_mut()
                            && index < editor.rows.len()
                        {
                            editor.rows.remove(index);
                        }
                        this.refresh_editor_count(cx);
                    })),
            )
            .into_any_element()
    }

    /// The field pill: next field, and a text box whenever the new field
    /// takes text (one is made if the row had none, as after Length or Has).
    fn cycle_field(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.editor.as_ref().and_then(|e| e.rows.get(index)) else {
            return;
        };
        let text = row
            .value
            .as_ref()
            .map(|v| v.read(cx).text().to_string())
            .unwrap_or_default();
        let next = row.rule.next_field(text);
        let needs_input = next.takes_text() && row.value.is_none();
        let input =
            needs_input.then(|| Self::text_input("", tr::library::value_placeholder(), window, cx));
        if let Some(row) = self.editor.as_mut().and_then(|e| e.rows.get_mut(index)) {
            if !next.takes_text() {
                row.value = None;
            }
            if let Some(input) = input {
                row.value = Some(input);
            }
            row.rule = next;
        }
        self.refresh_editor_count(cx);
    }

    fn cycle_op(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.editor.as_mut().and_then(|e| e.rows.get_mut(index)) {
            match &mut row.rule {
                Rule::Title { op, .. } | Rule::Person { op, .. } | Rule::App { op, .. } => {
                    *op = match op {
                        TextOp::Contains => TextOp::Is,
                        TextOp::Is => TextOp::StartsWith,
                        TextOp::StartsWith => TextOp::DoesNotContain,
                        TextOp::DoesNotContain => TextOp::Contains,
                    }
                }
                Rule::Kind { op, .. } | Rule::Folder { op, .. } => {
                    *op = if *op == IsOp::Is {
                        IsOp::IsNot
                    } else {
                        IsOp::Is
                    }
                }
                Rule::Length { op, .. } => {
                    *op = if *op == LengthOp::LongerThan {
                        LengthOp::ShorterThan
                    } else {
                        LengthOp::LongerThan
                    }
                }
                Rule::Has { value, .. } | Rule::Pinned { value } => *value = !*value,
                _ => {}
            }
        }
        self.refresh_editor_count(cx);
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.editor.as_ref()?;
        let p = self.palette;
        let dark = p.dark;
        let today = today();
        let rows: Vec<AnyElement> = editor
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| self.render_rule_row(i, row, cx))
            .collect();
        let count = editor.count;
        let preview: Vec<AnyElement> = editor
            .preview
            .iter()
            .map(|&i| {
                let item = &self.scan.items[i as usize];
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(26.))
                    .text_size(px(12.5))
                    .child(self.kind_mark(item.kind, 13.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(p.text)
                            .child(shown_title(item)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(p.faint)
                            .child(when_line(item, today)),
                    )
                    .into_any_element()
            })
            .collect();
        let matching = editor.matching;
        let title = if editor.editing.is_some() {
            tr::library::edit_smart_folder()
        } else {
            tr::library::new_smart_folder()
        };
        let sheet = div()
            .id("smart-editor")
            .role(gpui::Role::Dialog)
            .aria_label(title)
            .w(px(600.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(22.))
            .rounded(px(18.))
            .bg(p.popover)
            .border_1()
            .border_color(p.popover_border)
            .shadow(p.shadow())
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                TextInput::search(&self.theme, "smart-name", &editor.name)
                    .without_icon()
                    .text_color(p.text)
                    .placeholder_color(p.faint),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .text_color(p.muted)
                    .child(tr::library::match_prefix())
                    .child(self.pill(
                        "smart-matching",
                        if matching == Matching::All {
                            tr::library::match_all()
                        } else {
                            tr::library::match_any()
                        },
                        cx,
                        |this, _window, cx| {
                            if let Some(editor) = this.editor.as_mut() {
                                editor.matching = if editor.matching == Matching::All {
                                    Matching::Any
                                } else {
                                    Matching::All
                                };
                            }
                            this.refresh_editor_count(cx);
                        },
                    ))
                    .child(tr::library::match_suffix()),
            )
            .child(div().flex().flex_col().gap(px(8.)).children(rows))
            .child(
                div()
                    .id("rule-add")
                    .role(gpui::Role::Button)
                    .aria_label(tr::library::add_rule())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(28.))
                    .w_auto()
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(p.accent)
                    .child(
                        svg()
                            .path("icons/plus.svg")
                            .size(px(12.))
                            .text_color(p.accent),
                    )
                    .child(tr::library::add_rule())
                    .on_click(cx.listener(|this, _, window, cx| {
                        let row = Self::row_for(
                            Rule::Title {
                                op: TextOp::Contains,
                                value: String::new(),
                            },
                            window,
                            cx,
                        );
                        if let Some(editor) = this.editor.as_mut() {
                            editor.rows.push(row);
                        }
                        cx.notify();
                    })),
            )
            .child(div().h(px(1.)).bg(p.hairline))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.text)
                            .child(match count {
                                0 => tr::library::match_none().to_string(),
                                n => tr::library::match_count(n).to_string(),
                            }),
                    )
                    .children(preview),
            )
            .children(editor.error.map(|error| {
                div()
                    .text_size(px(12.5))
                    .text_color(p.danger)
                    .child(error.message())
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("smart-cancel")
                            .role(gpui::Role::Button)
                            .aria_label(tr::common::cancel())
                            .h(px(32.))
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(p.field)
                            .cursor_pointer()
                            .text_size(px(13.))
                            .child(tr::common::cancel())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.editor = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("smart-save")
                            .role(gpui::Role::Button)
                            .aria_label(if editor.editing.is_some() {
                                tr::common::save()
                            } else {
                                tr::library::create()
                            })
                            .h(px(32.))
                            .px(px(16.))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(p.accent)
                            .cursor_pointer()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(gpui::white())
                            .child(if editor.editing.is_some() {
                                tr::common::save()
                            } else {
                                tr::library::create()
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.save_editor(cx))),
                    ),
            );
        Some(
            div()
                .id("smart-editor-scrim")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::hsla(0., 0., 0., if dark { 0.45 } else { 0.18 }))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(sheet)
                .into_any_element(),
        )
    }
}

impl Render for LibraryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_theme(window, cx);
        self.palette.keyboard = crate::ui::keyboard_nav::active(window, cx);
        self.a11y = window.is_a11y_active();
        self.texts.borrow_mut().next_frame();
        if !self.first_paint {
            self.first_paint = true;
            let opened_at = self.opened_at;
            window.on_next_frame(move |_, _| {
                tracing::info!(
                    ms = opened_at.elapsed().as_secs_f64() * 1000.,
                    "library window first paint"
                );
            });
        }
        let model = self.sidebar_model();
        if self
            .sidebar
            .update(cx, |sidebar, cx| sidebar.set_model(model, cx))
        {
            // A change found while drawing (new counts after a rescan) is
            // only drawn on the next frame; ask for one.
            window.request_animation_frame();
        }
        let p = self.palette;
        let glass = self.glass();
        let radius = if glass {
            style::MATERIAL_RADIUS as f32
        } else {
            style::PLAIN_WINDOW_RADIUS
        };
        let body = match (&self.section, self.layout) {
            _ if self.visible.is_empty()
                && (self.section != Section::Home
                    || !self.query.is_empty()
                    || self.up_next.is_none()) =>
            {
                self.render_empty()
            }
            (Section::Home, Layout::Grid) if self.query.is_empty() => {
                self.render_home_gallery(window, cx)
            }
            (Section::Home, Layout::List) if self.query.is_empty() => self.render_home_calm(cx),
            _ => self.render_collection(window, cx),
        };
        let main = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(window, cx))
            .when(self.section == Section::Kind(KindView::Recordings), |el| {
                el.child(self.render_recording_filter(cx))
            })
            .child(body)
            .children(self.render_batch_bar(cx));
        let main = match self.direction {
            Direction::Gallery => main.bg(p.content).into_any_element(),
            Direction::Calm => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .py(px(style::PAGE_INSET))
                .pr(px(style::PAGE_INSET))
                .child(
                    main.rounded(px(style::PAGE_RADIUS))
                        .overflow_hidden()
                        .bg(p.content)
                        .shadow(style::card_shadow(p.dark)),
                )
                .into_any_element(),
        };
        let editor = self.render_editor(cx);
        let menu = self.render_menu(cx);
        // Pictures this frame asked for start decoding now; pictures that
        // left the cache leave the GPU atlas too.
        self.load_thumbs(cx);
        let waves = self.wave_images.get_mut().take_evicted();
        for image in self.thumbs.take_evicted().into_iter().chain(waves) {
            window.drop_image(image).ok();
        }
        let client_caption = crate::ui::needs_client_caption_controls(window);
        div()
            .id("library-window")
            .pt(px(caption_height(window)))
            .when(client_caption, |el| {
                el.child(windows_caption(self.theme, window))
            })
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .overflow_hidden()
            .rounded(px(radius))
            .when(!glass, |el| el.bg(p.sidebar))
            .when(glass && self.direction == Direction::Calm, |el| {
                el.bg(style::sidebar_wash(p.dark))
            })
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .text_color(p.text)
            .child(crate::ui::keyboard_nav::pointer_watcher())
            .child(
                self.sidebar.clone().cached(
                    gpui::StyleRefinement::default()
                        .w(px(style::SIDEBAR_WIDTH))
                        .h_full()
                        .flex_shrink_0(),
                ),
            )
            .when(self.direction == Direction::Gallery, |el| {
                el.child(div().w(px(1.)).h_full().bg(p.hairline))
            })
            .child(main)
            .children(editor)
            .children(menu)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let ctx = LibraryKeyContext {
                    menu_open: this.menu.is_some(),
                    editor_open: this.editor.is_some(),
                    editor_saving: this.editor.as_ref().is_some_and(|editor| editor.saving),
                    search_focused: this.search.read(cx).is_focused(window),
                    recordings_section: this.section == Section::Kind(KindView::Recordings),
                    macos: cfg!(target_os = "macos"),
                };
                match library_key_action(&event.keystroke, ctx) {
                    LibraryKeyAction::None => {}
                    LibraryKeyAction::CloseMenu => {
                        this.close_menu(cx);
                        cx.stop_propagation();
                    }
                    LibraryKeyAction::CloseEditor => {
                        this.editor = None;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    LibraryKeyAction::BlurSearch => {
                        window.focus(&this.focus, cx);
                        cx.stop_propagation();
                    }
                    LibraryKeyAction::SelectSection(section) => {
                        this.show(section, cx);
                        cx.stop_propagation();
                    }
                    LibraryKeyAction::StepSidebar(delta) => {
                        let sections = this.sidebar.read(cx).nav_sections();
                        if let Some(next) = step_nav_section(&sections, &this.section, delta) {
                            this.show(next, cx);
                        }
                        cx.stop_propagation();
                    }
                    LibraryKeyAction::StepRecordingFilter(delta) => {
                        let filter_focused = this
                            .recording_filter_focus
                            .iter()
                            .any(|handle| handle.is_focused(window));
                        let next = if delta < 0 {
                            this.recording_filter.prev()
                        } else {
                            this.recording_filter.next()
                        };
                        this.set_recording_filter(next, cx);
                        if filter_focused {
                            window.focus(&this.recording_filter_focus[next.index()], cx);
                        }
                        cx.stop_propagation();
                    }
                }
            }))
    }
}

/// The items with the speaker names their transcripts give now: names an
/// earlier read gave are replaced, so a renamed speaker leaves search and
/// smart folders under the old name, and names from a meeting's saved guests
/// and attendees stay. `None` when nothing changes: after a rescan that
/// found nothing new, nothing is copied.
fn with_people(items: &[Item], names: &HashMap<String, Vec<String>>) -> Option<Vec<Item>> {
    let heard = |item: &Item| match &item.key {
        items::ItemKey::Doc(id) => names.get(id),
        _ => None,
    };
    if !items
        .iter()
        .any(|item| heard(item).is_some_and(|found| item.heard_differs(found)))
    {
        return None;
    }
    let mut next = items.to_vec();
    for item in &mut next {
        if let Some(found) = heard(item) {
            item.set_heard(found);
        }
    }
    Some(next)
}

#[cfg(test)]
mod save_tests {
    use super::*;

    #[gpui::test]
    fn windows_caption_fits_above_the_library_at_minimum_width(cx: &mut gpui::TestAppContext) {
        struct Caption(crate::theme::Theme);
        impl Render for Caption {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .relative()
                    .pt(px(WINDOWS_CAPTION_HEIGHT))
                    .child(windows_caption(self.0, window))
            }
        }
        for theme in [crate::theme::Theme::light(), crate::theme::Theme::dark()] {
            let handle = cx
                .open_window(size(px(style::MIN_WIDTH), px(style::MIN_HEIGHT)), |_, _| {
                    Caption(theme)
                });
            cx.run_until_parked();
            let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
            let mut right = px(style::MIN_WIDTH);
            for name in ["caption-close", "caption-maximize", "caption-minimize"] {
                let bounds = visual.debug_bounds(name).unwrap();
                assert_eq!(bounds.right(), right);
                assert_eq!(bounds.top(), px(0.));
                assert_eq!(bounds.bottom(), px(WINDOWS_CAPTION_HEIGHT));
                assert!(bounds.size.width > px(0.));
                right = bounds.left();
            }
            assert!(right > px(style::SIDEBAR_WIDTH));
        }
    }

    fn folder(id: &str) -> SmartFolder {
        SmartFolder {
            id: id.into(),
            name: id.into(),
            matching: Matching::All,
            rules: vec![],
            extra: Default::default(),
        }
    }

    #[test]
    fn an_unchanged_rescan_after_midnight_moves_today_items_out() {
        let monday = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        let tuesday = monday.succ_opt().unwrap();
        // Nothing on disk changed and the folders were evaluated today: only
        // the members are checked.
        assert_eq!(
            rescan_plan(true, Some(monday), monday),
            Rescan {
                take_scan: false,
                reevaluate: false,
                check_members: true
            }
        );
        // The day turned: evaluated again, with nothing on disk changed.
        assert!(rescan_plan(true, Some(monday), tuesday).reevaluate);
        assert!(rescan_plan(true, None, monday).reevaluate);
        assert!(rescan_plan(false, Some(monday), monday).take_scan);

        let mut today_folder = folder("today");
        today_folder.rules = vec![Rule::Date {
            range: DateRange::Today,
        }];
        let item = Item::new(
            items::ItemKey::Doc("standup".into()),
            ItemKind::Meeting,
            "Standup",
            chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 11, 23, 9, 0, 0).unwrap(),
            items::ItemFacts::default(),
        );
        let utc_day = |at: chrono::DateTime<Utc>| at.date_naive();
        let none = |_: &str, _: &Item| false;
        let members = |today| {
            rules::evaluate_all(
                std::slice::from_ref(&today_folder),
                std::slice::from_ref(&item),
                &EvalContext {
                    today,
                    local_day: &utc_day,
                    in_folder: &none,
                },
            )
            .remove("today")
            .unwrap_or_default()
        };
        assert_eq!(members(monday), vec![0]);
        assert!(members(tuesday).is_empty());
    }

    /// Renaming a speaker who is not a guest ("Alex" to "Sam") changes only
    /// the transcript. The next rescan replaces the name the transcript gave
    /// before: the old name leaves search and speaker smart folders, the
    /// meeting's saved guest stays, and an unchanged rescan copies nothing.
    #[test]
    fn a_renamed_speaker_leaves_search_and_smart_folders() {
        use cap_meetings::transcript::{LogLine, Source, Utterance, append_jsonl};
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("transcript.jsonl");
        let cache = dir.path().join(people::CACHE_FILE);
        let named = |name: &str| {
            let mut names = cap_diarize::SpeakerNames::new(None);
            names.observe(&[cap_diarize::SpeakerInfo {
                id: cap_diarize::SpeakerId(2),
                track: cap_diarize::Track::System,
                first_ms: 0,
                speech_ms: 1_000,
                is_user: false,
            }]);
            names.rename(cap_diarize::SpeakerId(2), name);
            LogLine::SpeakerNames { names }
        };
        append_jsonl(
            &transcript,
            &[
                named("Alex"),
                LogLine::Upsert {
                    utterance: Utterance {
                        id: "s1".into(),
                        source: Source::System,
                        speaker_id: Some(2),
                        end_ms: 1_000,
                        text: "Shipping Friday.".into(),
                        is_final: true,
                        ..Utterance::default()
                    },
                },
            ],
        )
        .unwrap();
        let docs = vec![("sync".to_string(), transcript.clone())];
        let item = Item::new(
            items::ItemKey::Doc("sync".into()),
            ItemKind::Meeting,
            "Sync",
            Utc::now(),
            items::ItemFacts {
                people: vec!["Ana Ruiz".into()],
                ..Default::default()
            },
        );
        let first = with_people(&[item], &people::index(&docs, &cache)).unwrap();
        assert_eq!(first[0].people, ["Ana Ruiz", "Alex"]);

        append_jsonl(&transcript, &[named("Sam")]).unwrap();
        let names = people::index(&docs, &cache);
        let renamed = with_people(&first, &names).unwrap();
        assert_eq!(renamed[0].people, ["Ana Ruiz", "Sam"]);
        assert!(!renamed[0].matches_query("alex"));
        assert!(renamed[0].matches_query("sam") && renamed[0].matches_query("ana"));
        let speaker = |value: &str| {
            let mut folder = folder("speaker");
            folder.rules = vec![Rule::Person {
                op: rules::TextOp::Contains,
                value: value.into(),
            }];
            let utc_day = |at: chrono::DateTime<Utc>| at.date_naive();
            let none = |_: &str, _: &Item| false;
            rules::evaluate_all(
                std::slice::from_ref(&folder),
                &renamed,
                &EvalContext {
                    today: Utc::now().date_naive(),
                    local_day: &utc_day,
                    in_folder: &none,
                },
            )
            .remove("speaker")
            .unwrap_or_default()
        };
        assert!(speaker("alex").is_empty());
        assert_eq!(speaker("sam"), vec![0]);
        assert_eq!(speaker("ana"), vec![0]);
        assert!(with_people(&renamed, &names).is_none(), "nothing changed");
    }

    #[test]
    fn a_smart_folder_that_is_gone_sends_the_view_home() {
        let mut file = store::LibraryFile::default();
        file.smart_folders.push(folder("kept"));
        let scan = Scan::default();
        assert_eq!(
            section_after(&Section::Smart("kept".into()), &file, &scan),
            Section::Smart("kept".into())
        );
        assert_eq!(
            section_after(&Section::Smart("gone".into()), &file, &scan),
            Section::Home
        );
        assert_eq!(section_after(&Section::Trash, &file, &scan), Section::Trash);
    }

    #[test]
    fn a_notes_folder_deleted_elsewhere_sends_the_view_home() {
        let file = store::LibraryFile::default();
        let mut scan = Scan {
            folders: vec![cap_meetings::library::Folder {
                id: "kept".into(),
                name: "Clients".into(),
                ..Default::default()
            }],
            folders_loaded: true,
            ..Scan::default()
        };
        assert_eq!(
            section_after(&Section::Folder("kept".into()), &file, &scan),
            Section::Folder("kept".into())
        );
        assert_eq!(
            section_after(&Section::Folder("gone".into()), &file, &scan),
            Section::Home
        );
        scan.folders_loaded = false;
        assert_eq!(
            section_after(&Section::Folder("gone".into()), &file, &scan),
            Section::Folder("gone".into()),
            "a notes library that did not load keeps the folder open"
        );
    }

    #[test]
    fn read_only_and_failed_saves_say_different_things() {
        assert_eq!(
            SaveError::from_update(&store::UpdateError::ReadOnly),
            SaveError::ReadOnly
        );
        assert_eq!(
            SaveError::from_update(&store::UpdateError::Io("disk full".into())),
            SaveError::Failed
        );
        assert_ne!(SaveError::ReadOnly.message(), SaveError::Failed.message());
    }

    fn restorable_state() -> MainRestoreState {
        MainRestoreState {
            library_hid_main: true,
            main_hidden_by_app: true,
            idle: true,
            editors_open: false,
            settings_open: false,
            onboarding_open: false,
            mode_select_open: false,
            notes_open: false,
            overlays_open: false,
            picker_active: false,
        }
    }

    #[test]
    fn restores_main_when_library_hid_it_and_app_is_idle() {
        assert!(should_restore_main_after_library(restorable_state()));
    }

    #[test]
    fn skips_restore_when_library_did_not_hide_main() {
        assert!(!should_restore_main_after_library(MainRestoreState {
            library_hid_main: false,
            ..restorable_state()
        }));
        assert!(!main_was_visible_before_library(true, true, false));
        assert!(!main_was_visible_before_library(true, true, true));
        assert!(!main_was_visible_before_library(true, false, false));
        assert!(!main_was_visible_before_library(false, false, true));
        assert!(main_was_visible_before_library(true, false, true));
    }

    #[test]
    fn skips_restore_when_recording_or_editor_or_overlay_is_active() {
        assert!(!should_restore_main_after_library(MainRestoreState {
            idle: false,
            ..restorable_state()
        }));
        assert!(!should_restore_main_after_library(MainRestoreState {
            editors_open: true,
            ..restorable_state()
        }));
        assert!(!should_restore_main_after_library(MainRestoreState {
            settings_open: true,
            ..restorable_state()
        }));
        assert!(!should_restore_main_after_library(MainRestoreState {
            onboarding_open: true,
            ..restorable_state()
        }));
        assert!(!should_restore_main_after_library(MainRestoreState {
            mode_select_open: true,
            ..restorable_state()
        }));
        assert!(!should_restore_main_after_library(MainRestoreState {
            notes_open: true,
            ..restorable_state()
        }));
        assert!(!should_restore_main_after_library(MainRestoreState {
            overlays_open: true,
            ..restorable_state()
        }));
        assert!(!should_restore_main_after_library(MainRestoreState {
            picker_active: true,
            ..restorable_state()
        }));
    }

    #[test]
    fn skips_restore_after_user_reopens_and_closes_main() {
        assert!(!should_restore_main_after_library(MainRestoreState {
            main_hidden_by_app: false,
            ..restorable_state()
        }));
        assert!(!should_clear_library_hid_main(false, false, false));
        assert!(!should_clear_library_hid_main(true, false, true));
        assert!(!should_clear_library_hid_main(false, true, true));
        assert!(should_clear_library_hid_main(false, false, true));
    }

    fn key(spec: &str) -> gpui::Keystroke {
        gpui::Keystroke::parse(spec).unwrap()
    }

    #[test]
    fn cmd_or_ctrl_digits_jump_to_primary_sections() {
        let mac = LibraryKeyContext {
            macos: true,
            ..Default::default()
        };
        let other = LibraryKeyContext {
            macos: false,
            ..Default::default()
        };
        let expected = [
            ("1", Section::Home),
            ("2", Section::Kind(KindView::Recordings)),
            ("3", Section::Kind(KindView::Screenshots)),
            ("4", Section::Kind(KindView::Notes)),
        ];
        for (digit, section) in expected {
            assert_eq!(
                library_key_action(&key(&format!("cmd-{digit}")), mac),
                LibraryKeyAction::SelectSection(section.clone())
            );
            assert_eq!(
                library_key_action(&key(&format!("ctrl-{digit}")), mac),
                LibraryKeyAction::None
            );
            assert_eq!(
                library_key_action(&key(&format!("ctrl-{digit}")), other),
                LibraryKeyAction::SelectSection(section.clone())
            );
            assert_eq!(
                library_key_action(&key(&format!("cmd-{digit}")), other),
                LibraryKeyAction::None
            );
            assert_eq!(
                library_key_action(&key(&format!("cmd-shift-{digit}")), mac),
                LibraryKeyAction::None
            );
            assert_eq!(
                library_key_action(
                    &key(&format!("cmd-{digit}")),
                    LibraryKeyContext {
                        search_focused: true,
                        ..mac
                    }
                ),
                LibraryKeyAction::SelectSection(section)
            );
        }
        assert_eq!(library_key_action(&key("cmd-5"), mac), LibraryKeyAction::None);
        assert_eq!(
            library_key_action(
                &key("cmd-1"),
                LibraryKeyContext {
                    menu_open: true,
                    ..mac
                }
            ),
            LibraryKeyAction::None
        );
        assert_eq!(
            library_key_action(
                &key("cmd-1"),
                LibraryKeyContext {
                    editor_open: true,
                    ..mac
                }
            ),
            LibraryKeyAction::None
        );
    }

    #[test]
    fn bare_digit_keys_never_switch_sections() {
        for macos in [true, false] {
            let ctx = LibraryKeyContext {
                macos,
                ..Default::default()
            };
            for digit in ["1", "2", "3", "4"] {
                assert_eq!(
                    library_key_action(&key(digit), ctx),
                    LibraryKeyAction::None
                );
            }
        }
    }

    #[test]
    fn up_and_down_step_sidebar_only_when_idle_and_unfocused() {
        let idle = LibraryKeyContext {
            macos: true,
            ..Default::default()
        };
        assert_eq!(
            library_key_action(&key("down"), idle),
            LibraryKeyAction::StepSidebar(1)
        );
        assert_eq!(
            library_key_action(&key("up"), idle),
            LibraryKeyAction::StepSidebar(-1)
        );
        assert_eq!(
            library_key_action(
                &key("down"),
                LibraryKeyContext {
                    search_focused: true,
                    ..idle
                }
            ),
            LibraryKeyAction::None
        );
        assert_eq!(
            library_key_action(
                &key("up"),
                LibraryKeyContext {
                    menu_open: true,
                    ..idle
                }
            ),
            LibraryKeyAction::None
        );
        assert_eq!(
            library_key_action(
                &key("down"),
                LibraryKeyContext {
                    editor_open: true,
                    ..idle
                }
            ),
            LibraryKeyAction::None
        );
        assert_eq!(
            library_key_action(&key("shift-down"), idle),
            LibraryKeyAction::None
        );

        let sections = vec![
            Section::Home,
            Section::Kind(KindView::Recordings),
            Section::Kind(KindView::Screenshots),
            Section::Trash,
        ];
        assert_eq!(step_nav_section(&sections, &Section::Home, -1), None);
        assert_eq!(
            step_nav_section(&sections, &Section::Home, 1),
            Some(Section::Kind(KindView::Recordings))
        );
        assert_eq!(
            step_nav_section(&sections, &Section::Kind(KindView::Screenshots), -1),
            Some(Section::Kind(KindView::Recordings))
        );
        assert_eq!(step_nav_section(&sections, &Section::Trash, 1), None);
    }

    #[test]
    fn escape_blurs_search_and_respects_menu_and_editor_priority() {
        let base = LibraryKeyContext {
            macos: true,
            ..Default::default()
        };
        assert_eq!(
            library_key_action(
                &key("escape"),
                LibraryKeyContext {
                    search_focused: true,
                    ..base
                }
            ),
            LibraryKeyAction::BlurSearch
        );
        assert_eq!(
            library_key_action(
                &key("escape"),
                LibraryKeyContext {
                    menu_open: true,
                    search_focused: true,
                    ..base
                }
            ),
            LibraryKeyAction::CloseMenu
        );
        assert_eq!(
            library_key_action(
                &key("escape"),
                LibraryKeyContext {
                    editor_open: true,
                    editor_saving: false,
                    ..base
                }
            ),
            LibraryKeyAction::CloseEditor
        );
        assert_eq!(
            library_key_action(
                &key("escape"),
                LibraryKeyContext {
                    editor_open: true,
                    editor_saving: true,
                    ..base
                }
            ),
            LibraryKeyAction::None
        );
        assert_eq!(library_key_action(&key("escape"), base), LibraryKeyAction::None);
    }

    #[test]
    fn saved_magazine_slug_loads_tile_view_layout() {
        assert_eq!(Layout::Grid.slug(), "magazine");
        assert_eq!(Layout::from_saved(Some("magazine")), Layout::Grid);
        assert_eq!(Layout::from_saved(Some("list")), Layout::List);
        assert_eq!(Layout::from_saved(None), Layout::List);
        assert_eq!(Layout::from_saved(Some("unknown")), Layout::List);
    }

    #[test]
    fn picture_image_matches_frame_corner_radius() {
        let image = crate::library::rgba_to_render_image(image::RgbaImage::new(2, 2));
        for radius in [style::MEDIA_RADIUS, style::LEAD_RADIUS] {
            let mut frame = div().rounded(px(radius));
            let mut thumb = picture_image(image.clone(), radius);
            assert_eq!(thumb.style().corner_radii, frame.style().corner_radii);
        }
    }

    #[test]
    fn primary_nav_sections_have_platform_aware_shortcut_hints() {
        let expected_mac = [
            (Section::Home, Some("⌘1")),
            (Section::Kind(KindView::Recordings), Some("⌘2")),
            (Section::Kind(KindView::Screenshots), Some("⌘3")),
            (Section::Kind(KindView::Notes), Some("⌘4")),
        ];
        let expected_other = [
            (Section::Home, Some("Ctrl+1")),
            (Section::Kind(KindView::Recordings), Some("Ctrl+2")),
            (Section::Kind(KindView::Screenshots), Some("Ctrl+3")),
            (Section::Kind(KindView::Notes), Some("Ctrl+4")),
        ];
        for (section, hint) in expected_mac {
            assert_eq!(section_shortcut_for(&section, true), hint);
        }
        for (section, hint) in expected_other {
            assert_eq!(section_shortcut_for(&section, false), hint);
        }
        let without_hints = [
            Section::Pinned,
            Section::Folder("folder-1".into()),
            Section::Smart("smart-1".into()),
            Section::Trash,
        ];
        for section in without_hints {
            assert_eq!(section_shortcut_for(&section, true), None);
            assert_eq!(section_shortcut_for(&section, false), None);
        }
        assert_eq!(
            section_shortcut(&Section::Home),
            section_shortcut_for(&Section::Home, cfg!(target_os = "macos"))
        );
    }

    #[test]
    fn min_width_keeps_two_grid_columns_for_both_sidebar_widths() {
        for sidebar_width in [236., 244.] {
            let content_width =
                (style::MIN_WIDTH - sidebar_width - style::CONTENT_PAD * 2.).max(320.);
            assert_eq!(grid_columns_for_width(content_width), 2);
        }
    }

    fn recording_item(
        path: &str,
        title: &str,
        mode: Option<crate::library::RecordingMode>,
        trashed: bool,
    ) -> Item {
        Item::new(
            ItemKey::Path(PathBuf::from(path)),
            ItemKind::Recording,
            title,
            Utc::now(),
            items::ItemFacts {
                recording_mode: mode,
                trashed,
                ..Default::default()
            },
        )
    }

    #[test]
    fn recording_mode_filter_partitions_studio_instant_and_untyped_recordings() {
        use crate::library::RecordingMode::{Instant, Studio};

        let items = vec![
            recording_item("/r/studio.cap", "Studio demo", Some(Studio), false),
            recording_item("/r/instant.cap", "Instant demo", Some(Instant), false),
            recording_item("/r/untyped.cap", "Legacy demo", None, false),
            recording_item("/r/trashed.cap", "Deleted studio", Some(Studio), true),
            Item::new(
                ItemKey::Path(PathBuf::from("/s/shot.cap")),
                ItemKind::Screenshot,
                "Shot",
                Utc::now(),
                items::ItemFacts::default(),
            ),
            Item::new(
                ItemKey::Doc("note-1".into()),
                ItemKind::Note,
                "Note",
                Utc::now(),
                items::ItemFacts::default(),
            ),
        ];
        let membership = index::Membership::default();
        let smart = HashMap::new();
        let recordings = Section::Kind(KindView::Recordings);

        assert_eq!(
            section_item_indexes(
                &items,
                &recordings,
                RecordingModeFilter::All,
                &membership,
                &smart,
            ),
            vec![0, 1, 2]
        );
        assert_eq!(
            section_item_indexes(
                &items,
                &recordings,
                RecordingModeFilter::Studio,
                &membership,
                &smart,
            ),
            vec![0]
        );
        assert_eq!(
            section_item_indexes(
                &items,
                &recordings,
                RecordingModeFilter::Instant,
                &membership,
                &smart,
            ),
            vec![1]
        );
        assert_eq!(
            section_item_indexes(
                &items,
                &Section::Home,
                RecordingModeFilter::Studio,
                &membership,
                &smart,
            ),
            vec![0, 1, 2, 4, 5]
        );
        assert_eq!(
            section_item_indexes(
                &items,
                &Section::Kind(KindView::Screenshots),
                RecordingModeFilter::Instant,
                &membership,
                &smart,
            ),
            vec![4]
        );
    }

    #[test]
    fn untyped_recordings_show_no_mode_badge_and_only_match_all() {
        use crate::library::RecordingMode::{Instant, Studio};

        let studio = recording_item("/r/a.cap", "A", Some(Studio), false);
        let instant = recording_item("/r/b.cap", "B", Some(Instant), false);
        let untyped = recording_item("/r/c.cap", "C", None, false);
        let screenshot = Item::new(
            ItemKey::Path(PathBuf::from("/s/d.cap")),
            ItemKind::Screenshot,
            "D",
            Utc::now(),
            items::ItemFacts {
                recording_mode: Some(Studio),
                ..Default::default()
            },
        );

        assert_eq!(badge_mode_for_item(&studio), Some(Studio));
        assert_eq!(badge_mode_for_item(&instant), Some(Instant));
        assert_eq!(badge_mode_for_item(&untyped), None);
        assert_eq!(badge_mode_for_item(&screenshot), None);

        assert!(RecordingModeFilter::All.matches(None));
        assert!(!RecordingModeFilter::Studio.matches(None));
        assert!(!RecordingModeFilter::Instant.matches(None));
        assert_eq!(recording_mode_label(Studio), "Studio");
        assert_eq!(recording_mode_label(Instant), "Instant");
    }

    #[test]
    fn recording_mode_filter_composes_with_search_query() {
        use crate::library::RecordingMode::{Instant, Studio};

        let items = vec![
            recording_item("/r/0.cap", "Release Walkthrough", Some(Studio), false),
            recording_item("/r/1.cap", "Release Quick Clip", Some(Instant), false),
            recording_item("/r/2.cap", "Release Legacy", None, false),
            recording_item("/r/3.cap", "Standup", Some(Studio), false),
        ];
        let membership = index::Membership::default();
        let smart = HashMap::new();
        let recordings = Section::Kind(KindView::Recordings);

        let visible = |filter: RecordingModeFilter, query: &str| {
            let indexes = section_item_indexes(&items, &recordings, filter, &membership, &smart);
            filter_visible(&items, indexes, &text::fold(query))
        };

        assert_eq!(visible(RecordingModeFilter::All, "release"), vec![0, 1, 2]);
        assert_eq!(visible(RecordingModeFilter::Studio, "release"), vec![0]);
        assert_eq!(visible(RecordingModeFilter::Instant, "release"), vec![1]);
        assert_eq!(visible(RecordingModeFilter::All, "legacy"), vec![2]);
        assert!(visible(RecordingModeFilter::Studio, "legacy").is_empty());
        assert!(visible(RecordingModeFilter::Instant, "legacy").is_empty());
        assert_eq!(visible(RecordingModeFilter::Studio, "standup"), vec![3]);
    }

    #[test]
    fn recording_mode_filter_cycles_and_keys_respect_section_and_focus() {
        use RecordingModeFilter::{All, Instant, Studio};

        assert_eq!(RecordingModeFilter::all(), &[All, Studio, Instant]);
        assert_eq!(All.next(), Studio);
        assert_eq!(Studio.next(), Instant);
        assert_eq!(Instant.next(), All);
        assert_eq!(All.prev(), Instant);
        assert_eq!(Instant.prev(), Studio);
        assert_eq!(Studio.prev(), All);

        let in_recordings = LibraryKeyContext {
            recordings_section: true,
            macos: true,
            ..Default::default()
        };
        assert_eq!(
            library_key_action(&key("left"), in_recordings),
            LibraryKeyAction::StepRecordingFilter(-1)
        );
        assert_eq!(
            library_key_action(&key("right"), in_recordings),
            LibraryKeyAction::StepRecordingFilter(1)
        );
        assert_eq!(
            library_key_action(&key("up"), in_recordings),
            LibraryKeyAction::StepSidebar(-1)
        );
        assert_eq!(
            library_key_action(&key("down"), in_recordings),
            LibraryKeyAction::StepSidebar(1)
        );
        assert_eq!(
            library_key_action(
                &key("right"),
                LibraryKeyContext {
                    recordings_section: false,
                    ..in_recordings
                }
            ),
            LibraryKeyAction::None
        );
        assert_eq!(
            library_key_action(
                &key("right"),
                LibraryKeyContext {
                    search_focused: true,
                    ..in_recordings
                }
            ),
            LibraryKeyAction::None
        );
        assert_eq!(
            library_key_action(
                &key("left"),
                LibraryKeyContext {
                    menu_open: true,
                    ..in_recordings
                }
            ),
            LibraryKeyAction::None
        );
        assert_eq!(
            library_key_action(
                &key("left"),
                LibraryKeyContext {
                    editor_open: true,
                    ..in_recordings
                }
            ),
            LibraryKeyAction::None
        );
        assert_eq!(
            library_key_action(&key("shift-right"), in_recordings),
            LibraryKeyAction::None
        );
    }

    #[test]
    fn recording_mode_filter_empty_states_use_localized_copy() {
        let recordings = Section::Kind(KindView::Recordings);
        assert_eq!(
            empty_state(&recordings, RecordingModeFilter::Studio, false),
            (
                tr::settings::recordings::empty::studio(),
                tr::library::nothing_yet_body(),
            )
        );
        assert_eq!(
            empty_state(&recordings, RecordingModeFilter::Studio, true),
            (
                tr::settings::recordings::empty::studio_matching(),
                tr::library::no_matches_body(),
            )
        );
        assert_eq!(
            empty_state(&recordings, RecordingModeFilter::Instant, false),
            (
                tr::settings::recordings::empty::instant(),
                tr::library::nothing_yet_body(),
            )
        );
        assert_eq!(
            empty_state(&recordings, RecordingModeFilter::Instant, true),
            (
                tr::settings::recordings::empty::instant_matching(),
                tr::library::no_matches_body(),
            )
        );
        assert_eq!(
            empty_state(&recordings, RecordingModeFilter::All, false),
            (tr::library::nothing_yet(), tr::library::nothing_yet_body())
        );
        assert_eq!(
            empty_state(&recordings, RecordingModeFilter::All, true),
            (tr::library::no_matches(), tr::library::no_matches_body())
        );
    }
}

#[cfg(test)]
mod import_progress_tests {
    use super::*;
    use crate::import::{ImportKind, ImportProgress, ImportStage};

    fn progress(path: &str, stage: ImportStage, message: &str) -> ImportProgress {
        ImportProgress {
            kind: ImportKind::Video,
            project_path: PathBuf::from(path),
            pretty_name: path.to_string(),
            stage,
            progress: 0.0,
            message: message.to_string(),
        }
    }

    fn running(entries: &[(&str, ImportStage, &str)]) -> HashMap<PathBuf, (ImportStage, String)> {
        let entries: Vec<_> = entries
            .iter()
            .map(|(path, stage, message)| progress(path, *stage, message))
            .collect();
        running_imports(&entries)
    }

    #[test]
    fn running_imports_keep_each_bundles_stage_and_message() {
        let imports = running(&[
            ("/r/a.cap", ImportStage::Converting, "Converting 42%"),
            ("/r/b.cap", ImportStage::Probing, "Analyzing video file..."),
        ]);
        assert_eq!(imports.len(), 2);
        assert_eq!(
            imports[&PathBuf::from("/r/a.cap")],
            (ImportStage::Converting, "Converting 42%".to_string())
        );
    }

    #[test]
    fn a_probing_import_has_nothing_on_disk_to_list() {
        let before = running(&[]);
        let after = running(&[("/r/a.cap", ImportStage::Probing, "Analyzing")]);
        assert!(!imports_need_rescan(&before, &after));
    }

    #[test]
    fn an_import_that_starts_converting_rescans_once() {
        let probing = running(&[("/r/a.cap", ImportStage::Probing, "Analyzing")]);
        let started = running(&[("/r/a.cap", ImportStage::Converting, "Starting")]);
        let later = running(&[("/r/a.cap", ImportStage::Converting, "Converting 42%")]);
        let finalizing = running(&[("/r/a.cap", ImportStage::Finalizing, "Metadata")]);
        assert!(imports_need_rescan(&probing, &started));
        assert!(!imports_need_rescan(&started, &later));
        assert!(!imports_need_rescan(&later, &finalizing));
    }

    #[test]
    fn an_import_first_seen_converting_rescans() {
        let before = running(&[]);
        let after = running(&[("/r/a.cap", ImportStage::Converting, "Converting 10%")]);
        assert!(imports_need_rescan(&before, &after));
    }

    #[test]
    fn an_import_that_fails_while_probing_or_finalizing_rescans() {
        let probing = running(&[("/r/a.cap", ImportStage::Probing, "Analyzing")]);
        let finalizing = running(&[("/r/a.cap", ImportStage::Finalizing, "Metadata")]);
        assert!(imports_need_rescan(&probing, &running(&[])));
        assert!(imports_need_rescan(&finalizing, &running(&[])));
    }

    #[test]
    fn an_import_that_ends_rescans() {
        let converting = running(&[
            ("/r/a.cap", ImportStage::Converting, "Converting 99%"),
            ("/r/b.cap", ImportStage::Converting, "Converting 5%"),
        ]);
        let one_left = running(&[("/r/b.cap", ImportStage::Converting, "Converting 6%")]);
        assert!(imports_need_rescan(&converting, &one_left));
        assert!(imports_need_rescan(&one_left, &running(&[])));
    }
}
