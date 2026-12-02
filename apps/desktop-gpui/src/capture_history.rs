//! Capture history: a band across the middle of the display with recent
//! screenshots and recordings, newest first.
//!
//! The library is the source of truth. History is a view of it: "Keep
//! history" only limits how far back the band looks, and removing an item or
//! clearing history hides it from the band. Neither touches the bundle on
//! disk, so nothing in the library is ever deleted from here.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gpui::{
    AnyElement, App, AppContext as _, Context, FocusHandle, FontWeight, Global, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, ParentElement as _, Pixels, Point, Render, RenderImage,
    SharedString, StatefulInteractiveElement as _, Styled, StyledImage as _, Window, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, div, img, prelude::FluentBuilder as _, px, rgba, svg,
};
use serde_json::{Map, Value};

use crate::{i18n::tr, library, platform, theme::LocaleFont as _};

/// The store section that holds everything history keeps.
pub const STORE_SECTION: &str = "captureHistory";
const KEEP_KEY: &str = "keep";
const CLEARED_AT_KEY: &str = "clearedAt";
const HIDDEN_KEY: &str = "hidden";

/// The band never lists more than this many items.
pub const MAX_ITEMS: usize = 200;

/// How far back the band looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Keep {
    Never,
    OneDay,
    #[default]
    ThreeDays,
    OneWeek,
    OneMonth,
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

impl Keep {
    pub const ALL: [Self; 5] = [
        Self::Never,
        Self::OneDay,
        Self::ThreeDays,
        Self::OneWeek,
        Self::OneMonth,
    ];

    pub fn as_json(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::OneDay => "1d",
            Self::ThreeDays => "3d",
            Self::OneWeek => "1w",
            Self::OneMonth => "1m",
        }
    }

    pub fn from_json(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|keep| keep.as_json() == value)
    }

    /// `None` when history is off.
    pub fn window(self) -> Option<Duration> {
        match self {
            Self::Never => None,
            Self::OneDay => Some(DAY),
            Self::ThreeDays => Some(DAY * 3),
            Self::OneWeek => Some(DAY * 7),
            Self::OneMonth => Some(DAY * 30),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Never => tr::settings::capture_history::keep_never(),
            Self::OneDay => tr::settings::capture_history::keep_one_day(),
            Self::ThreeDays => tr::settings::capture_history::keep_three_days(),
            Self::OneWeek => tr::settings::capture_history::keep_one_week(),
            Self::OneMonth => tr::settings::capture_history::keep_one_month(),
        }
    }
}

/// The pills along the top of the band.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Screenshots,
    Recordings,
}

impl Filter {
    pub const ALL: [Self; 3] = [Self::All, Self::Screenshots, Self::Recordings];

    fn label(self) -> &'static str {
        match self {
            Self::All => tr::capture_history::all(),
            Self::Screenshots => tr::capture_history::screenshots(),
            Self::Recordings => tr::capture_history::recordings(),
        }
    }

    pub fn admits(self, kind: Kind) -> bool {
        match self {
            Self::All => true,
            Self::Screenshots => kind == Kind::Screenshot,
            Self::Recordings => kind != Kind::Screenshot,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Screenshot,
    Studio,
    Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HistoryItem {
    pub kind: Kind,
    /// The `.cap` bundle: what identifies the item and what remove hides.
    pub bundle: PathBuf,
    /// The screenshot's PNG, or the recording's bundle.
    pub path: PathBuf,
    pub created_millis: f64,
    pub thumbnail: Option<PathBuf>,
}

impl HistoryItem {
    /// The file a drag out of the band hands to another app, when the item
    /// has one: the PNG, or an Instant recording's MP4. A Studio recording is
    /// a project, not a file another app can open.
    pub fn drag_file(&self) -> Option<PathBuf> {
        match self.kind {
            Kind::Screenshot => Some(self.path.clone()),
            Kind::Instant => {
                Some(self.bundle.join("content/output.mp4")).filter(|path| path.is_file())
            }
            Kind::Studio => None,
        }
    }
}

/// What the store keeps for history.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs {
    pub keep: Keep,
    /// "Clear History..." hides everything created before this moment.
    pub cleared_at: Option<f64>,
    /// Bundles removed from history one at a time.
    pub hidden: Vec<PathBuf>,
}

impl Prefs {
    pub fn from_section(section: &Map<String, Value>) -> Self {
        Self {
            keep: section
                .get(KEEP_KEY)
                .and_then(Value::as_str)
                .and_then(Keep::from_json)
                .unwrap_or_default(),
            cleared_at: section.get(CLEARED_AT_KEY).and_then(Value::as_f64),
            hidden: section
                .get(HIDDEN_KEY)
                .and_then(Value::as_array)
                .map(|paths| {
                    paths
                        .iter()
                        .filter_map(Value::as_str)
                        .map(PathBuf::from)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    pub fn load() -> Self {
        Self::from_section(&crate::store::store_section(STORE_SECTION))
    }

    /// The oldest creation time the band shows, or `None` when history is
    /// off.
    pub fn since(&self, now_millis: f64) -> Option<f64> {
        let window = self.keep.window()?;
        let since = now_millis - window.as_secs_f64() * 1000.;
        Some(self.cleared_at.map_or(since, |cleared| since.max(cleared)))
    }
}

pub fn keep() -> Keep {
    Prefs::load().keep
}

pub fn set_keep(keep: Keep) -> bool {
    crate::store::set_store_setting(STORE_SECTION, KEEP_KEY, Value::from(keep.as_json()))
}

fn write_hidden(hidden: &[PathBuf]) -> bool {
    let paths = hidden
        .iter()
        .map(|path| Value::from(path.to_string_lossy().into_owned()))
        .collect();
    crate::store::set_store_setting(STORE_SECTION, HIDDEN_KEY, Value::Array(paths))
}

/// Clearing hides everything up to now, so the hidden list has nothing left
/// to do.
fn write_cleared(now_millis: f64) -> bool {
    crate::store::update_store_section(STORE_SECTION, |section| {
        section.insert(CLEARED_AT_KEY.to_string(), Value::from(now_millis));
        section.insert(HIDDEN_KEY.to_string(), Value::Array(Vec::new()));
        true
    })
}

/// Retention, Clear History and removed items applied, newest first.
pub fn visible(mut items: Vec<HistoryItem>, prefs: &Prefs, now_millis: f64) -> Vec<HistoryItem> {
    let Some(since) = prefs.since(now_millis) else {
        return Vec::new();
    };
    items.retain(|item| item.created_millis >= since && !prefs.hidden.contains(&item.bundle));
    items.sort_by(|a, b| b.created_millis.total_cmp(&a.created_millis));
    items.truncate(MAX_ITEMS);
    items
}

/// The positions in `items` the filter shows, in order.
pub fn filtered(items: &[HistoryItem], filter: Filter) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| filter.admits(item.kind))
        .map(|(index, _)| index)
        .collect()
}

/// The hidden list after hiding `bundle`, keeping only entries the band could
/// still show, so it never grows past what is in the window.
pub fn hide(hidden: &[PathBuf], bundle: &Path, in_window: &[HistoryItem]) -> Vec<PathBuf> {
    let mut next: Vec<PathBuf> = hidden
        .iter()
        .filter(|path| in_window.iter().any(|item| &item.bundle == *path))
        .cloned()
        .collect();
    if !next.iter().any(|path| path == bundle) {
        next.push(bundle.to_path_buf());
    }
    next
}

/// Arrow-key selection: one step, held at either end.
pub fn step(selected: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    selected.saturating_add_signed(delta).min(len - 1)
}

fn now_millis() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.
}

/// Everything in the library newer than the retention window allows, before
/// the hidden list is applied. Runs off the main thread.
fn scan(prefs: &Prefs, now: f64) -> Vec<HistoryItem> {
    let Some(since) = prefs.since(now) else {
        return Vec::new();
    };
    let screenshots = library::screenshots_since(since, MAX_ITEMS)
        .into_iter()
        .map(|item| HistoryItem {
            kind: Kind::Screenshot,
            created_millis: item.sort_time_millis,
            thumbnail: item.thumbnail,
            path: item.path,
            bundle: item.bundle,
        });
    let recordings = library::recordings_since(since, MAX_ITEMS)
        .into_iter()
        .filter(|item| item.status.is_complete())
        .map(|item| HistoryItem {
            kind: match item.mode {
                library::RecordingMode::Studio => Kind::Studio,
                library::RecordingMode::Instant => Kind::Instant,
            },
            created_millis: item.sort_time_millis,
            thumbnail: item.thumbnail,
            bundle: item.path.clone(),
            path: item.path,
        });
    let mut items: Vec<_> = screenshots.chain(recordings).collect();
    items.sort_by(|a, b| b.created_millis.total_cmp(&a.created_millis));
    items.truncate(MAX_ITEMS);
    items
}

// ---------------------------------------------------------------------------
// Restore
// ---------------------------------------------------------------------------

type RestoreHandler = Rc<dyn Fn(&HistoryItem, &mut App)>;

struct RestoreHook(RestoreHandler);

impl Global for RestoreHook {}

/// The post-capture card registers here so Restore hands it the item. Until
/// one does, a screenshot or Studio recording comes back on the floating card
/// Cap shows after a recording, and an Instant recording opens its link.
#[allow(dead_code)]
pub fn set_restore_handler(handler: impl Fn(&HistoryItem, &mut App) + 'static, cx: &mut App) {
    cx.set_global(RestoreHook(Rc::new(handler)));
}

pub fn restore(item: &HistoryItem, cx: &mut App) {
    tracing::info!(path = %item.bundle.display(), kind = ?item.kind, "capture history restore");
    if let Some(handler) = cx.try_global::<RestoreHook>().map(|hook| hook.0.clone()) {
        handler(item, cx);
        return;
    }
    match item.kind {
        Kind::Screenshot => crate::recordings_overlay::show_screenshot(item.path.clone(), cx),
        Kind::Studio => crate::recordings_overlay::show_studio_recording(item.bundle.clone(), cx),
        Kind::Instant => crate::tray::open_previous_item(item.bundle.clone(), cx),
    }
}

fn open_in_editor(item: &HistoryItem, cx: &mut App) {
    crate::tray::open_previous_item(item.bundle.clone(), cx);
}

// ---------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------

#[derive(Default)]
struct HistoryWindow(Option<WindowHandle<HistoryView>>);

impl Global for HistoryWindow {}

fn current(cx: &App) -> Option<WindowHandle<HistoryView>> {
    cx.try_global::<HistoryWindow>().and_then(|global| global.0)
}

pub fn is_open(cx: &App) -> bool {
    current(cx).is_some()
}

/// The tray item and the shortcut: open the band, or close it when it is
/// already up.
pub fn toggle(cx: &mut App) {
    if is_open(cx) {
        close(cx);
    } else {
        open(cx);
    }
}

pub fn close(cx: &mut App) {
    if !cx.has_global::<HistoryWindow>() {
        return;
    }
    let Some(handle) = cx.global_mut::<HistoryWindow>().0.take() else {
        return;
    };
    handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
}

pub fn open(cx: &mut App) {
    if let Some(handle) = current(cx) {
        handle
            .update(cx, |view, window, cx| {
                window.activate_window();
                window.focus(&view.focus, cx);
            })
            .ok();
        return;
    }
    let display = scap_targets::Display::get_containing_cursor()
        .unwrap_or_else(scap_targets::Display::primary);

    #[cfg(target_os = "macos")]
    let (bounds, frame) = {
        let Some(logical) = display.raw_handle().logical_bounds() else {
            tracing::warn!("capture history: display has no bounds");
            return;
        };
        let (x, y) = (logical.position().x(), logical.position().y());
        let (width, height) = (logical.size().width(), logical.size().height());
        (
            gpui::Bounds {
                origin: gpui::point(px(0.), px(0.)),
                size: gpui::size(px(width as f32), px(height as f32)),
            },
            (x, y, width, height),
        )
    };
    #[cfg(not(target_os = "macos"))]
    let bounds = {
        let Some(bounds) = crate::app_windows::display_work_area(Some(&display), cx) else {
            tracing::warn!("capture history: display has no work area");
            return;
        };
        bounds
    };

    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: crate::app_windows::gpui_display_id(Some(&display), cx),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: !cfg!(target_os = "macos"),
            // macOS shows it once it is on its display.
            show: !cfg!(target_os = "macos"),
            is_resizable: false,
            is_minimizable: false,
            #[cfg(target_os = "macos")]
            app_owns_titlebar_drag: true,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        {
            let display = display.id();
            move |window, cx| cx.new(|cx| HistoryView::new(display, window, cx))
        },
    );
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("capture history window failed to open: {error:#}");
            return;
        }
    };
    cx.set_global(HistoryWindow(Some(handle)));
    tracing::info!("capture history opened");

    let native = handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    #[cfg(not(target_os = "macos"))]
    crate::app_windows::remove_popup_window_chrome(native, cx);
    cx.spawn(async move |cx| {
        #[cfg(target_os = "macos")]
        if let Some(native) = &native {
            let (x, y, width, height) = frame;
            platform::place_overlay_panel(
                native,
                x,
                y,
                width,
                height,
                platform::target_overlay_level(),
            );
        }
        handle
            .update(cx, |view, window, cx| {
                platform::kick_display_link(window);
                window.activate_window();
                window.focus(&view.focus, cx);
                view.capture_backdrop(window, cx);
                window.refresh();
            })
            .ok();
    })
    .detach();
}

/// Run `action` after the band is gone, so whatever it opens lands on top.
fn close_then(action: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    close(cx);
    cx.defer(action);
}

// ---------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------

const BLUE: u32 = 0x0a84ffff;
/// The band without a desktop capture to blur.
const BAND_FILL: u32 = 0x161618e0;
/// Darkens the blurred desktop so the cards read over any wallpaper.
const BAND_TINT: u32 = 0x0c0c0e8c;
/// The desktop above and below the band.
const DIM: u32 = 0x00000059;
const PILL_HEIGHT: f32 = 36.;
const BAND_PAD: f32 = 30.;
const PILL_GAP: f32 = 28.;
const OUTLINE: f32 = 4.;
const CARD_RADIUS: f32 = 18.;
const RESTORE_GAP: f32 = 14.;
const SLIDE: Duration = Duration::from_millis(220);
/// Cards decoded on either side of the selected one.
const DECODE_AHEAD: usize = 6;
const DRAG_THRESHOLD: f32 = 5.;

struct Press {
    index: usize,
    position: Point<Pixels>,
    dragged: bool,
}

struct Slide {
    from: f32,
    started: Instant,
}

pub struct HistoryView {
    focus: FocusHandle,
    prefs: Prefs,
    /// Everything inside the retention window, before removed items.
    in_window: Vec<HistoryItem>,
    items: Vec<HistoryItem>,
    loaded: bool,
    filter: Filter,
    /// Position in the filtered list.
    selected: usize,
    slide: Option<Slide>,
    thumbs: HashMap<PathBuf, Arc<RenderImage>>,
    decoding: HashSet<PathBuf>,
    preview: bool,
    confirm_clear: bool,
    press: Option<Press>,
    display: scap_targets::DisplayId,
    /// The desktop under the band, which the band's glass blurs.
    backdrop: crate::ui::glass::Backdrop,
}

impl HistoryView {
    fn new(display: scap_targets::DisplayId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && this.press.as_ref().is_none_or(|p| !p.dragged) {
                cx.defer(close);
            }
        })
        .detach();
        let prefs = Prefs::load();
        let scan_prefs = prefs.clone();
        cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move { scan(&scan_prefs, now_millis()) })
                .await;
            this.update(cx, |view, cx| {
                view.loaded = true;
                view.in_window = items;
                view.apply_prefs(cx);
            })
            .ok();
        })
        .detach();
        Self {
            focus,
            prefs,
            in_window: Vec::new(),
            items: Vec::new(),
            loaded: false,
            filter: Filter::All,
            selected: 0,
            slide: None,
            thumbs: HashMap::new(),
            decoding: HashSet::new(),
            preview: false,
            confirm_clear: false,
            press: None,
            display,
            backdrop: crate::ui::glass::Backdrop::new(rgba(BAND_FILL).into()),
        }
    }

    /// One capture of the desktop under the band, taken with the band left
    /// out of it, for the glass to blur. Without one (Linux, or a refused
    /// capture) the band keeps its plain fill.
    fn capture_backdrop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::overlay_backdrop::enabled() {
            return;
        }
        let native = crate::overlay_backdrop::native(window);
        let display = self.display.clone();
        let size = window.viewport_size();
        cx.spawn(async move |this, cx| {
            let image = crate::overlay_backdrop::capture(
                native,
                Vec::new(),
                display,
                |_: &mut gpui::AsyncApp| false,
                cx,
            )
            .await;
            this.update(cx, |view, cx| {
                let image = image.filter(|image| {
                    let pixels = image.size(0);
                    crate::overlay_backdrop::fits(
                        (pixels.width.0 as u32, pixels.height.0 as u32),
                        (f32::from(size.width), f32::from(size.height)),
                    )
                });
                view.backdrop.set_image(
                    image,
                    gpui::Bounds::new(gpui::point(px(0.), px(0.)), size),
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn apply_prefs(&mut self, cx: &mut Context<Self>) {
        self.items = visible(self.in_window.clone(), &self.prefs, now_millis());
        let len = self.shown().len();
        self.selected = self.selected.min(len.saturating_sub(1));
        cx.notify();
    }

    fn shown(&self) -> Vec<usize> {
        filtered(&self.items, self.filter)
    }

    fn selected_item(&self) -> Option<HistoryItem> {
        let shown = self.shown();
        shown
            .get(self.selected)
            .and_then(|index| self.items.get(*index))
            .cloned()
    }

    fn position(&self) -> f32 {
        let target = self.selected as f32;
        match &self.slide {
            Some(slide) => {
                let t = (slide.started.elapsed().as_secs_f32() / SLIDE.as_secs_f32()).min(1.);
                let eased = 1. - (1. - t).powi(3);
                slide.from + (target - slide.from) * eased
            }
            None => target,
        }
    }

    fn select(&mut self, selected: usize, cx: &mut Context<Self>) {
        if selected == self.selected {
            return;
        }
        let from = self.position();
        self.selected = selected;
        self.slide = (!crate::meetings_ui::documents::style::reduce_motion()).then(|| Slide {
            from,
            started: Instant::now(),
        });
        cx.notify();
    }

    fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if filter == self.filter {
            return;
        }
        self.filter = filter;
        self.selected = 0;
        self.slide = None;
        self.preview = false;
        cx.notify();
    }

    fn restore_selected(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        cx.defer(move |cx| close_then(move |cx| restore(&item, cx), cx));
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        cx.defer(move |cx| close_then(move |cx| open_in_editor(&item, cx), cx));
    }

    fn remove(&mut self, bundle: PathBuf, cx: &mut Context<Self>) {
        self.prefs.hidden = hide(&self.prefs.hidden, &bundle, &self.in_window);
        let hidden = self.prefs.hidden.clone();
        cx.background_executor()
            .spawn(async move {
                if !write_hidden(&hidden) {
                    tracing::error!("capture history: saving a removed item failed");
                }
            })
            .detach();
        self.preview = false;
        self.apply_prefs(cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        let now = now_millis();
        self.prefs.cleared_at = Some(now);
        self.prefs.hidden.clear();
        self.confirm_clear = false;
        self.preview = false;
        cx.background_executor()
            .spawn(async move {
                if !write_cleared(now) {
                    tracing::error!("capture history: saving Clear History failed");
                }
            })
            .detach();
        self.apply_prefs(cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if self.press_key(key, event.keystroke.modifiers.shift, cx) {
            cx.stop_propagation();
        }
    }

    /// Returns whether the band used the key.
    fn press_key(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) -> bool {
        let len = self.shown().len();
        if self.preview {
            if matches!(key, "space" | "escape") {
                self.preview = false;
                cx.notify();
            }
            return true;
        }
        match key {
            "left" => self.select(step(self.selected, len, -1), cx),
            "right" => self.select(step(self.selected, len, 1), cx),
            "space" if len > 0 => {
                self.preview = true;
                cx.notify();
            }
            "enter" => self.restore_selected(cx),
            "escape" if self.confirm_clear => {
                self.confirm_clear = false;
                cx.notify();
            }
            "escape" => cx.defer(close),
            "backspace" | "delete" => {
                if let Some(item) = self.selected_item() {
                    self.remove(item.bundle, cx);
                }
            }
            "tab" => {
                let index = Filter::ALL
                    .iter()
                    .position(|filter| *filter == self.filter)
                    .unwrap_or(0);
                let next = if shift {
                    index + Filter::ALL.len() - 1
                } else {
                    index + 1
                } % Filter::ALL.len();
                self.set_filter(Filter::ALL[next], cx);
            }
            _ => return false,
        }
        true
    }

    fn decode_around(&mut self, shown: &[usize], cx: &mut Context<Self>) {
        let start = self.selected.saturating_sub(DECODE_AHEAD);
        let end = (self.selected + DECODE_AHEAD + 1).min(shown.len());
        for index in &shown[start..end] {
            let Some(path) = self.items[*index].thumbnail.clone() else {
                continue;
            };
            if self.thumbs.contains_key(&path) || !self.decoding.insert(path.clone()) {
                continue;
            }
            cx.spawn(async move |this, cx| {
                let source = path.clone();
                let image = cx
                    .background_executor()
                    .spawn(async move { decode_thumbnail(&source) })
                    .await;
                this.update(cx, |view, cx| {
                    if let Some(image) = image {
                        view.thumbs.insert(path, image);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(press) = self.press.as_mut() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.press = None;
            return;
        }
        if press.dragged {
            return;
        }
        let delta = event.position - press.position;
        if f32::from(delta.x).hypot(f32::from(delta.y)) < DRAG_THRESHOLD {
            return;
        }
        press.dragged = true;
        let index = press.index;
        let Some(file) = self
            .shown()
            .get(index)
            .and_then(|index| self.items.get(*index))
            .and_then(HistoryItem::drag_file)
        else {
            return;
        };
        if !platform::begin_file_drag(window, &file) {
            return;
        }
        tracing::info!(path = %file.display(), "capture history drag out");
        // The band covers the display, so it steps aside for the drag to
        // reach the app beneath, and closes once the button is released.
        if let Some(native) = platform::native_window(window) {
            platform::set_window_alpha(&native, 0.);
            platform::set_window_click_through(&native, true);
        }
        cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                if !mouse_button_held() {
                    break;
                }
            }
            cx.update(close);
        })
        .detach();
    }

    fn render_pills(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .justify_center()
            .gap(px(14.))
            .children(Filter::ALL.into_iter().map(|filter| {
                let selected = filter == self.filter;
                div()
                    .id(SharedString::from(format!("history-filter-{filter:?}")))
                    .h(px(PILL_HEIGHT))
                    .px(px(20.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .when(selected, |pill| pill.bg(rgba(BLUE)).text_color(rgba(0xffffffff)))
                    .when(!selected, |pill| {
                        pill.bg(rgba(0xffffff1f))
                            .text_color(rgba(0xffffffe6))
                            .hover(|pill| pill.bg(rgba(0xffffff2e)))
                    })
                    .child(filter.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_filter(filter, cx)))
            }))
    }

    fn render_clear(&self, cx: &mut Context<Self>) -> AnyElement {
        let quiet = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(px(28.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded_full()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(0xffffffb3))
                .cursor_pointer()
                .hover(|button| button.bg(rgba(0xffffff1a)).text_color(rgba(0xffffffff)))
                .child(label)
        };
        if self.confirm_clear {
            return div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgba(0xffffffcc))
                        .mr(px(4.))
                        .child(tr::capture_history::clear_confirm()),
                )
                .child(
                    quiet("history-clear-cancel", tr::common::cancel())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_clear = false;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("history-clear-confirm")
                        .h(px(28.))
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .rounded_full()
                        .bg(rgba(0xff453aff))
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(0xffffffff))
                        .cursor_pointer()
                        .child(tr::capture_history::clear())
                        .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                )
                .into_any_element();
        }
        if self.items.is_empty() {
            return div().into_any_element();
        }
        quiet("history-clear", tr::capture_history::clear_history())
            .on_click(cx.listener(|this, _, _, cx| {
                this.confirm_clear = true;
                cx.notify();
            }))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card(
        &self,
        position: usize,
        item: &HistoryItem,
        selected: bool,
        x: f32,
        card_w: f32,
        card_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let image = item
            .thumbnail
            .as_ref()
            .and_then(|path| self.thumbs.get(path))
            .cloned();
        let surface = Hsla::from(rgba(0x2c2c2eff));
        let body = match image {
            Some(image) => img(image)
                .size_full()
                .rounded(px(CARD_RADIUS))
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size_full()
                .rounded(px(CARD_RADIUS))
                .bg(surface)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(if item.kind == Kind::Screenshot {
                            "icons/image.svg"
                        } else {
                            "icons/video.svg"
                        })
                        .size(px(36.))
                        .text_color(rgba(0xffffff66)),
                )
                .into_any_element(),
        };
        let group: SharedString = format!("history-card-{position}").into();
        let bundle = item.bundle.clone();
        div()
            .id(SharedString::from(format!("history-card-{position}")))
            .group(group.clone())
            .absolute()
            .left(px(x - OUTLINE))
            .top_0()
            .w(px(card_w + OUTLINE * 2.))
            .h(px(card_h + OUTLINE * 2.))
            .p(px(OUTLINE))
            .rounded(px(CARD_RADIUS + OUTLINE))
            .when(selected, |card| card.bg(rgba(BLUE)))
            .child(
                div()
                    .relative()
                    .size_full()
                    .rounded(px(CARD_RADIUS))
                    .bg(surface)
                    .child(body)
                    .children(crate::streaming_mode::veil(CARD_RADIUS, surface))
                    .when(item.kind != Kind::Screenshot, |card| {
                        card.child(
                            div()
                                .absolute()
                                .left(px(12.))
                                .bottom(px(12.))
                                .size(px(30.))
                                .rounded_full()
                                .bg(rgba(0x000000a6))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path("icons/play.svg")
                                        .size(px(14.))
                                        .text_color(rgba(0xffffffff)),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id(SharedString::from(format!("history-remove-{position}")))
                            .absolute()
                            .top(px(10.))
                            .right(px(10.))
                            .size(px(28.))
                            .rounded_full()
                            .bg(rgba(0x000000b3))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .opacity(0.)
                            .group_hover(group, |button| button.opacity(1.))
                            .hover(|button| button.bg(rgba(0x000000e6)))
                            .child(
                                svg()
                                    .path("icons/x.svg")
                                    .size(px(14.))
                                    .text_color(rgba(0xffffffff)),
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove(bundle.clone(), cx)
                            })),
                    ),
            )
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.confirm_clear = false;
                    this.select(position, cx);
                    if event.click_count >= 2 {
                        this.press = None;
                        this.open_selected(cx);
                        return;
                    }
                    this.press = Some(Press {
                        index: position,
                        position: event.position,
                        dragged: false,
                    });
                }),
            )
            .into_any_element()
    }

    fn render_preview(&self, width: f32, height: f32) -> Option<AnyElement> {
        if !self.preview {
            return None;
        }
        let item = self.selected_item()?;
        let image = item
            .thumbnail
            .as_ref()
            .and_then(|path| self.thumbs.get(path))
            .cloned()?;
        Some(
            div()
                .absolute()
                .inset_0()
                .bg(rgba(0x000000b3))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(image)
                        .w(px(width * 0.82))
                        .h(px(height * 0.82))
                        .rounded(px(12.))
                        .object_fit(ObjectFit::Contain),
                )
                .children(crate::streaming_mode::veil(12., rgba(0x000000ff).into()))
                .into_any_element(),
        )
    }

    fn render_empty(&self) -> AnyElement {
        let (title, hint) = if self.prefs.keep == Keep::Never {
            (tr::capture_history::off(), tr::capture_history::off_hint())
        } else {
            (tr::capture_history::empty(), tr::capture_history::empty_hint())
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .when(self.loaded, |empty| {
                empty
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba(0xffffffe6))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgba(0xffffff99))
                            .child(hint),
                    )
            })
            .into_any_element()
    }
}

impl Render for HistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        let band_h = (height * 0.5).clamp(300., 480.);
        let band_top = (height - band_h) / 2.;
        let pills_top = BAND_PAD;
        let cards_top = pills_top + PILL_HEIGHT + PILL_GAP;
        let card_h = (band_h - cards_top - OUTLINE * 2. - RESTORE_GAP - PILL_HEIGHT - BAND_PAD)
            .max(120.);
        let card_w = (card_h * 1.6).min(width * 0.6);
        let gap = card_w * 0.12;

        let shown = self.shown();
        self.decode_around(&shown, cx);
        let position = self.position();
        if self.slide.as_ref().is_some_and(|slide| slide.started.elapsed() < SLIDE) {
            window.request_animation_frame();
        } else {
            self.slide = None;
        }

        let center = width / 2. - card_w / 2.;
        let cards: Vec<AnyElement> = shown
            .iter()
            .enumerate()
            .filter_map(|(slot, index)| {
                let x = center + (slot as f32 - position) * (card_w + gap);
                (x > -card_w - gap && x < width + gap).then(|| {
                    let item = self.items[*index].clone();
                    self.render_card(slot, &item, slot == self.selected, x, card_w, card_h, cx)
                })
            })
            .collect();
        let has_items = !shown.is_empty();

        let band = if self.backdrop.has_image() {
            crate::ui::glass::pane_over(crate::ui::glass::GlassKind::Regular, true, 0., &self.backdrop)
                .child(div().absolute().inset_0().bg(rgba(BAND_TINT)))
        } else {
            div().bg(rgba(BAND_FILL))
        };
        let band = band
            .id("history-band")
            .absolute()
            .left_0()
            .top(px(band_top))
            .w(px(width))
            .h(px(band_h))
            .border_t_1()
            .border_b_1()
            .border_color(rgba(0xffffff29))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(pills_top))
                    .w(px(width))
                    .child(self.render_pills(cx)),
            )
            .child(
                div()
                    .absolute()
                    .right(px(24.))
                    .top(px(pills_top + 4.))
                    .child(self.render_clear(cx)),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(cards_top))
                    .w(px(width))
                    .h(px(card_h + OUTLINE * 2.))
                    .when(has_items, |row| row.children(cards))
                    .when(!has_items, |row| row.child(self.render_empty())),
            )
            .when(has_items, |band| {
                band.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(cards_top + card_h + OUTLINE * 2. + RESTORE_GAP))
                        .w(px(width))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("history-restore")
                                .h(px(PILL_HEIGHT))
                                .px(px(18.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .rounded_full()
                                .bg(rgba(BLUE))
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgba(0xffffffff))
                                .cursor_pointer()
                                .hover(|button| button.bg(rgba(0x3d9bffff)))
                                .child(
                                    svg()
                                        .path("icons/corner-down-left.svg")
                                        .size(px(16.))
                                        .text_color(rgba(0xffffffff)),
                                )
                                .child(tr::capture_history::restore())
                                .on_click(cx.listener(|this, _, _, cx| this.restore_selected(cx))),
                        ),
                )
            });

        div()
            .id("capture-history")
            .track_focus(&self.focus)
            .key_context("CaptureHistory")
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .relative()
            .size_full()
            .text_color(rgba(0xffffffff))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.on_key(event, cx)))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.press = None;
                }),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.defer(close))
            // Clipped to the band: a capture drawn in this window and dimmed
            // here blends lighter than the live desktop the system dims, so
            // outside the band it would show as a seam.
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(band_top))
                    .w(px(width))
                    .h(px(band_h))
                    .overflow_hidden()
                    .child(self.backdrop.layer()),
            )
            .child(div().absolute().inset_0().bg(rgba(DIM)))
            .child(band)
            .children(self.render_preview(width, height))
    }
}

/// `CAP_GPUI_AUTO_HISTORY=open,right,space,space,filter:screenshots,enter`:
/// drive the band from the real-app harness, one step every
/// `CAP_GPUI_AUTO_HISTORY_STEP_MS` (default 1200), since synthetic clicks do
/// not reach unprivileged sessions. Keys are the names the band handles;
/// `filter:<all|screenshots|recordings>`, `clear` and `wait` are extra.
#[cfg(debug_assertions)]
pub fn drive_from_env(cx: &mut App) {
    let Some(spec) = std::env::var("CAP_GPUI_AUTO_HISTORY")
        .ok()
        .filter(|spec| !spec.is_empty())
    else {
        return;
    };
    let step = std::env::var("CAP_GPUI_AUTO_HISTORY_STEP_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1200);
    let steps: Vec<String> = spec.split(',').map(|step| step.trim().to_string()).collect();
    cx.spawn(async move |cx| {
        for step_name in steps {
            cx.background_executor()
                .timer(Duration::from_millis(step))
                .await;
            tracing::info!(step = %step_name, "capture history auto step");
            cx.update(|cx| {
                match step_name.as_str() {
                    "open" => return open(cx),
                    "close" => return close(cx),
                    "wait" => return,
                    _ => {}
                }
                let Some(handle) = current(cx) else {
                    tracing::warn!(step = %step_name, "capture history is not open");
                    return;
                };
                handle
                    .update(cx, |view, _, cx| match step_name.as_str() {
                        "clear" => view.clear(cx),
                        name => match name.strip_prefix("filter:") {
                            Some("all") => view.set_filter(Filter::All, cx),
                            Some("screenshots") => view.set_filter(Filter::Screenshots, cx),
                            Some("recordings") => view.set_filter(Filter::Recordings, cx),
                            _ => {
                                view.press_key(name, false, cx);
                            }
                        },
                    })
                    .ok();
            });
        }
    })
    .detach();
}

/// A thumbnail sharp enough for the band's large cards and the preview.
fn decode_thumbnail(path: &Path) -> Option<Arc<RenderImage>> {
    let image = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let image = if image.width() > 1600 || image.height() > 1000 {
        image.thumbnail(1600, 1000)
    } else {
        image
    };
    Some(library::rgba_to_render_image(image.to_rgba8()))
}

#[cfg(target_os = "macos")]
fn mouse_button_held() -> bool {
    use objc2::{class, msg_send};
    let buttons: usize = unsafe { msg_send![class!(NSEvent), pressedMouseButtons] };
    buttons & 1 != 0
}

#[cfg(not(target_os = "macos"))]
fn mouse_button_held() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: f64 = 60. * 60. * 1000.;
    const NOW: f64 = 1_800_000_000_000.;

    fn item(kind: Kind, name: &str, hours_ago: f64) -> HistoryItem {
        let bundle = PathBuf::from(format!("/lib/{name}.cap"));
        HistoryItem {
            kind,
            path: if kind == Kind::Screenshot {
                bundle.join("original.png")
            } else {
                bundle.clone()
            },
            bundle,
            created_millis: NOW - hours_ago * HOUR,
            thumbnail: None,
        }
    }

    fn names(items: &[HistoryItem]) -> Vec<String> {
        items
            .iter()
            .map(|item| item.bundle.file_stem().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    fn sample() -> Vec<HistoryItem> {
        vec![
            item(Kind::Studio, "studio-30h", 30.),
            item(Kind::Screenshot, "shot-1h", 1.),
            item(Kind::Screenshot, "shot-100h", 100.),
            item(Kind::Instant, "instant-5h", 5.),
            item(Kind::Screenshot, "shot-500h", 500.),
            item(Kind::Screenshot, "shot-1000h", 1000.),
        ]
    }

    #[test]
    fn default_keeps_three_days_newest_first() {
        let prefs = Prefs::default();
        assert_eq!(prefs.keep, Keep::ThreeDays);
        assert_eq!(
            names(&visible(sample(), &prefs, NOW)),
            ["shot-1h", "instant-5h", "studio-30h"]
        );
    }

    #[test]
    fn each_retention_window_admits_only_its_span() {
        let cases = [
            (Keep::Never, vec![]),
            (Keep::OneDay, vec!["shot-1h", "instant-5h"]),
            (Keep::ThreeDays, vec!["shot-1h", "instant-5h", "studio-30h"]),
            (
                Keep::OneWeek,
                vec!["shot-1h", "instant-5h", "studio-30h", "shot-100h"],
            ),
            (
                Keep::OneMonth,
                vec!["shot-1h", "instant-5h", "studio-30h", "shot-100h", "shot-500h"],
            ),
        ];
        for (keep, expected) in cases {
            let prefs = Prefs {
                keep,
                ..Prefs::default()
            };
            assert_eq!(names(&visible(sample(), &prefs, NOW)), expected, "{keep:?}");
        }
    }

    #[test]
    fn the_window_edge_is_inclusive() {
        let prefs = Prefs {
            keep: Keep::OneDay,
            ..Prefs::default()
        };
        let edge = vec![item(Kind::Screenshot, "edge", 24.), item(Kind::Screenshot, "past", 24.001)];
        assert_eq!(names(&visible(edge, &prefs, NOW)), ["edge"]);
    }

    #[test]
    fn clear_hides_everything_before_it_and_keeps_later_captures() {
        let prefs = Prefs {
            keep: Keep::OneMonth,
            cleared_at: Some(NOW - 3. * HOUR),
            hidden: Vec::new(),
        };
        assert_eq!(names(&visible(sample(), &prefs, NOW)), ["shot-1h"]);
    }

    #[test]
    fn a_clear_older_than_the_window_changes_nothing() {
        let prefs = Prefs {
            keep: Keep::OneDay,
            cleared_at: Some(NOW - 1000. * HOUR),
            hidden: Vec::new(),
        };
        assert_eq!(names(&visible(sample(), &prefs, NOW)), ["shot-1h", "instant-5h"]);
    }

    #[test]
    fn removed_items_stay_hidden_and_the_list_stays_small() {
        let all = sample();
        let prefs = Prefs::default();
        let in_window = visible(all.clone(), &prefs, NOW);
        let stale = PathBuf::from("/lib/long-gone.cap");
        let hidden = hide(&[stale], Path::new("/lib/instant-5h.cap"), &in_window);
        assert_eq!(hidden, [PathBuf::from("/lib/instant-5h.cap")]);
        let prefs = Prefs { hidden, ..prefs };
        assert_eq!(names(&visible(all, &prefs, NOW)), ["shot-1h", "studio-30h"]);
    }

    #[test]
    fn filters_split_screenshots_from_recordings_in_order() {
        let items = visible(
            sample(),
            &Prefs {
                keep: Keep::OneMonth,
                ..Prefs::default()
            },
            NOW,
        );
        let pick = |filter| {
            filtered(&items, filter)
                .into_iter()
                .map(|index| names(&items)[index].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pick(Filter::All),
            ["shot-1h", "instant-5h", "studio-30h", "shot-100h", "shot-500h"]
        );
        assert_eq!(pick(Filter::Screenshots), ["shot-1h", "shot-100h", "shot-500h"]);
        assert_eq!(pick(Filter::Recordings), ["instant-5h", "studio-30h"]);
    }

    #[test]
    fn the_band_caps_its_length() {
        let many: Vec<_> = (0..MAX_ITEMS + 25)
            .map(|index| item(Kind::Screenshot, &format!("s{index}"), index as f64 * 0.01))
            .collect();
        let shown = visible(many, &Prefs::default(), NOW);
        assert_eq!(shown.len(), MAX_ITEMS);
        assert_eq!(names(&shown[..1]), ["s0"]);
    }

    #[test]
    fn arrows_step_and_hold_at_the_ends() {
        assert_eq!(step(0, 3, -1), 0);
        assert_eq!(step(0, 3, 1), 1);
        assert_eq!(step(2, 3, 1), 2);
        assert_eq!(step(1, 3, -1), 0);
        assert_eq!(step(0, 0, 1), 0);
    }

    #[test]
    fn prefs_round_trip_and_unknown_values_fall_back() {
        for keep in Keep::ALL {
            assert_eq!(Keep::from_json(keep.as_json()), Some(keep));
        }
        let section = serde_json::json!({
            "keep": "1w",
            "clearedAt": 12.5,
            "hidden": ["/a.cap", 3, "/b.cap"],
        });
        let prefs = Prefs::from_section(section.as_object().unwrap());
        assert_eq!(prefs.keep, Keep::OneWeek);
        assert_eq!(prefs.cleared_at, Some(12.5));
        assert_eq!(prefs.hidden, [PathBuf::from("/a.cap"), PathBuf::from("/b.cap")]);

        let future = serde_json::json!({ "keep": "forever" });
        assert_eq!(
            Prefs::from_section(future.as_object().unwrap()).keep,
            Keep::ThreeDays
        );
        assert_eq!(Prefs::from_section(&Map::new()), Prefs::default());
    }

    #[test]
    fn only_files_another_app_can_open_drag_out() {
        let shot = item(Kind::Screenshot, "shot", 1.);
        assert_eq!(shot.drag_file(), Some(shot.path.clone()));
        assert_eq!(item(Kind::Studio, "studio", 1.).drag_file(), None);
        assert_eq!(item(Kind::Instant, "missing", 1.).drag_file(), None);
    }

    #[test]
    fn english_strings_read_as_written() {
        let pairs: &[(&str, &str)] = &[
            (tr::capture_history::all(), "All"),
            (tr::capture_history::clear(), "Clear"),
            (
                tr::capture_history::clear_confirm(),
                "Hide everything from history? Your library keeps it.",
            ),
            (tr::capture_history::clear_history(), "Clear History..."),
            (tr::capture_history::empty(), "Nothing here yet"),
            (
                tr::capture_history::empty_hint(),
                "Screenshots and recordings you take show up here.",
            ),
            (tr::capture_history::off(), "Capture history is off"),
            (
                tr::capture_history::off_hint(),
                "Turn it on in Settings, under Capture history.",
            ),
            (tr::capture_history::recordings(), "Recordings"),
            (tr::capture_history::restore(), "Restore"),
            (tr::capture_history::screenshots(), "Screenshots"),
            (tr::capture_history::shortcut_label(), "Open capture history"),
            (
                tr::capture_history::shortcut_effect(),
                "open your recent screenshots and recordings",
            ),
            (
                tr::capture_history::shortcut_sentence(),
                "Open your recent screenshots and recordings.",
            ),
            (tr::capture_history::tray_item(), "Capture History..."),
            (tr::settings::capture_history::title(), "Capture history"),
            (
                tr::settings::capture_history::description(),
                "Recent screenshots and recordings you can bring back from the menu bar.",
            ),
            (tr::settings::capture_history::keep_label(), "Keep history"),
            (
                tr::settings::capture_history::keep_description(),
                "How far back history looks. Your library is never deleted.",
            ),
        ];
        for (translated, literal) in pairs {
            assert_eq!(translated, literal);
        }
        let labels: Vec<_> = Keep::ALL.iter().map(|keep| keep.label()).collect();
        assert_eq!(labels, ["Never", "1 day", "3 days", "1 week", "1 month"]);
    }
}
