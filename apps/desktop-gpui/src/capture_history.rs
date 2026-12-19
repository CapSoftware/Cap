//! Capture history: a band along the top of the display with recent
//! screenshots and recordings, newest first.
//!
//! The library is the source of truth. History is a view of it: "Keep
//! History" only limits how far back the band looks, and removing an item or
//! clearing history hides it from the band. Neither touches the bundle on
//! disk, so nothing in the library is ever deleted from here.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui::{
    AnyElement, App, AppContext as _, Context, FocusHandle, FontWeight, Global, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, ParentElement as _, Pixels, Point, Render, RenderImage, ScrollDelta,
    ScrollWheelEvent, SharedString, StatefulInteractiveElement as _, Styled, StyledImage as _,
    TouchPhase, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, img,
    prelude::FluentBuilder as _, px, rgba, svg,
};
use serde_json::{Map, Value};

use crate::{i18n::tr, library, platform, theme::LocaleFont as _};

pub const STORE_SECTION: &str = "captureHistory";
const KEEP_KEY: &str = "keep";
const CLEARED_AT_KEY: &str = "clearedAt";
const HIDDEN_KEY: &str = "hidden";
const SKIP_REMOVE_CONFIRM_KEY: &str = "skipRemoveConfirm";

pub const MAX_ITEMS: usize = 200;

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
        Self::ALL.into_iter().find(|keep| keep.as_json() == value)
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

/// The help under Keep history, naming where the tray item lives.
pub fn settings_help() -> &'static str {
    if cfg!(target_os = "macos") {
        tr::settings::capture_history::keep_description()
    } else {
        tr::settings::capture_history::keep_description_tray()
    }
}

/// The settings reset for every "Don't ask again": the remove confirm asks again.
pub fn reset_warning_dialogs() -> bool {
    set_skip_remove_confirm(false)
}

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
    /// What identifies the item, and what remove hides.
    pub bundle: PathBuf,
    /// The screenshot's PNG, or the recording's bundle.
    pub path: PathBuf,
    pub created_millis: f64,
    pub thumbnail: Option<PathBuf>,
    pub name: String,
}

impl HistoryItem {
    /// The name the remove confirm quotes, hidden in streaming mode.
    fn shown_name(&self) -> String {
        let kind = if self.kind == Kind::Screenshot {
            crate::streaming_mode::TitleKind::Screenshot
        } else {
            crate::streaming_mode::TitleKind::Recording
        };
        crate::streaming_mode::title(kind, &self.name).into_owned()
    }

    /// The file Copy and a drag out of the band hand to another app, when the
    /// item has one: the screenshot as last edited (so blurred or pixelated
    /// parts stay hidden), else its PNG, or an Instant recording's MP4. A
    /// Studio recording is a project, not a file another app can open.
    pub fn file(&self) -> Option<PathBuf> {
        match self.kind {
            // An edit drawn before redactions followed the text: nothing
            // until it is drawn again.
            Kind::Screenshot if crate::screenshot_canvas::stale_edit::is_stale(&self.bundle) => {
                crate::screenshot_canvas::stale_edit::request(&self.bundle);
                None
            }
            Kind::Screenshot => Some(
                crate::screenshot_canvas::output::edited_image(&self.bundle)
                    .unwrap_or_else(|| self.path.clone()),
            ),
            Kind::Instant => {
                Some(self.bundle.join("content/output.mp4")).filter(|path| path.is_file())
            }
            Kind::Studio => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs {
    pub keep: Keep,
    /// Clear History hides everything created before this moment.
    pub cleared_at: Option<f64>,
    pub hidden: Vec<PathBuf>,
    /// "Don't ask for confirmation" on removing one item.
    pub skip_remove_confirm: bool,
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
            skip_remove_confirm: section
                .get(SKIP_REMOVE_CONFIRM_KEY)
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    pub fn load() -> Self {
        Self::from_section(&crate::store::store_section(STORE_SECTION))
    }

    /// The oldest creation time the band shows, or `None` when history is off.
    pub fn since(&self, now_millis: f64) -> Option<f64> {
        let window = self.keep.window()?;
        let since = now_millis - window.as_secs_f64() * 1000.;
        Some(self.cleared_at.map_or(since, |cleared| since.max(cleared)))
    }
}

pub fn keep() -> Keep {
    Prefs::load().keep
}

fn set_skip_remove_confirm(skip: bool) -> bool {
    crate::store::set_store_setting(STORE_SECTION, SKIP_REMOVE_CONFIRM_KEY, Value::Bool(skip))
}

pub fn set_keep(keep: Keep, cx: &mut App) -> bool {
    if !save_keep(keep) {
        return false;
    }
    if let Some(band) = band_window(cx)
        && band
            .update(cx, |view, _, cx| view.change_keep(keep, cx))
            .is_ok()
    {
        return true;
    }
    retain_cached_tiles(|_| false);
    true
}

fn save_keep(keep: Keep) -> bool {
    crate::store::set_store_setting(STORE_SECTION, KEEP_KEY, Value::from(keep.as_json()))
}

/// Merges into what is saved rather than writing the view's list, so two
/// removals saved out of order both stick.
fn save_hidden(bundle: &Path, in_window: &[HistoryItem]) -> bool {
    crate::store::update_store_section(STORE_SECTION, |section| {
        let saved = Prefs::from_section(section).hidden;
        let paths = hide(&saved, bundle, in_window)
            .iter()
            .map(|path| Value::from(path.to_string_lossy().into_owned()))
            .collect();
        section.insert(HIDDEN_KEY.to_string(), Value::Array(paths));
        true
    })
}

/// Clearing hides everything up to now, so the hidden list has nothing left
/// to do.
fn save_cleared(now_millis: f64) -> bool {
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

/// What Restore Last finds in history.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub enum Restorable {
    /// Keep History is Never; say [`disabled_message`].
    Disabled,
    /// Nothing in the window, or all of it removed or cleared.
    Empty,
    Item(HistoryItem),
}

/// The newest item the band would show.
#[allow(dead_code)]
pub fn latest(items: Vec<HistoryItem>, prefs: &Prefs, now_millis: f64) -> Restorable {
    if prefs.since(now_millis).is_none() {
        return Restorable::Disabled;
    }
    visible(items, prefs, now_millis)
        .into_iter()
        .next()
        .map_or(Restorable::Empty, Restorable::Item)
}

/// The newest capture Restore Last can bring back, read from the library and
/// the saved history settings, so it survives a relaunch. Retention, Clear
/// History and removed items apply as in the band. Blocking: call it off the
/// main thread, then hand an item to [`restore`].
#[allow(dead_code)]
pub fn latest_restorable() -> Restorable {
    let prefs = Prefs::load();
    let now = now_millis();
    // The newest visible item is at most one past the removed ones.
    let items = scan(&prefs, now, prefs.hidden.len() + 1);
    latest(items, &prefs, now)
}

/// The newest `count` items the band would show, for the menu bar menu's
/// Recent rows. Blocking: call it off the main thread.
pub fn recent(count: usize) -> Vec<HistoryItem> {
    let prefs = Prefs::load();
    let now = now_millis();
    let mut items = visible(scan(&prefs, now, prefs.hidden.len() + count), &prefs, now);
    items.truncate(count);
    items
}

/// Whether `item` is still in history as saved now: not removed, cleared or
/// past Keep History. The menu's Recent rows check before restoring.
pub fn still_listed(item: &HistoryItem) -> bool {
    !visible(vec![item.clone()], &Prefs::load(), now_millis()).is_empty()
}

/// What Restore Last says when history is off.
#[allow(dead_code)]
pub fn disabled_message() -> &'static str {
    tr::capture_history::disabled()
}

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

pub fn step(selected: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    selected.saturating_add_signed(delta).min(len - 1)
}

/// The row's scroll offset after moving to `selected`: unchanged while the
/// card is fully in view, otherwise just far enough to bring it in. `row` is
/// the width the cards scroll within.
pub fn scroll_to_show(scroll: f32, selected: usize, row: f32) -> f32 {
    let left = selected as f32 * CARD_STEP;
    let right = left + CARD_W;
    if left < scroll {
        left
    } else if right > scroll + row {
        right - row
    } else {
        scroll
    }
}

/// The furthest the row scrolls: the last card's right edge at the row's end.
pub fn max_scroll(count: usize, row: f32) -> f32 {
    if count == 0 {
        return 0.;
    }
    ((count - 1) as f32 * CARD_STEP + CARD_W - row).max(0.)
}

/// How far the row gives when a trackpad pushes `raw` points past either end
/// of `row`: stiff, the way the reference's row resists. Keeps the sign.
pub fn rubber_band(raw: f32, row: f32) -> f32 {
    let row = row.max(1.);
    let give = (1. - 1. / (raw.abs() * RUBBER_STIFFNESS / row + 1.)) * row;
    give.copysign(raw)
}

/// How far `raw` must push for `rubber_band` to give `shown`.
pub fn rubber_band_raw(shown: f32, row: f32) -> f32 {
    let row = row.max(1.);
    let fraction = (shown.abs() / row).min(0.999);
    ((1. / (1. - fraction) - 1.) * row / RUBBER_STIFFNESS).copysign(shown)
}

/// The spring back after an overscroll, fitted to the reference.
pub const SPRING_BACK: Motion = Motion {
    duration_ms: 466.,
    distance: 0.,
    curve: (0.33, 1.09, 0.77, 0.92),
};
const RUBBER_STIFFNESS: f32 = 0.065;
/// The coast after a gesture slows by this much each frame (reference:
/// 0.87 to 0.89, about 0.5 s).
pub const COAST_DECAY: f32 = 0.88;
const COAST_STOP: f32 = 0.05;

/// How far a coast that starts at `velocity` points per frame travels.
pub fn coast_distance(velocity: f32) -> f32 {
    velocity * COAST_DECAY / (1. - COAST_DECAY) + velocity
}

/// Offset above the rest position and opacity of the band, `elapsed_ms` into
/// a show or hide. Both follow one progress curve, fitted to the reference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub duration_ms: f64,
    pub distance: f64,
    pub curve: (f64, f64, f64, f64),
}

pub const SHOW: Motion = Motion {
    duration_ms: 228.,
    distance: 195.,
    curve: (0.55, 1.095, 0.793, 0.95),
};

pub const HIDE: Motion = Motion {
    duration_ms: 175.,
    distance: 233.,
    curve: (0.584, 0.806, 1.0, 0.754),
};

/// The hide starts this far into its curve. Its first step reaches the
/// screen a display frame after Esc is handled, so starting one frame in
/// keeps the band where the reference's is, measured from the key.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const HIDE_LEAD_MS: f64 = 1000. / 60.;

pub fn cubic_bezier((x1, y1, x2, y2): (f64, f64, f64, f64), u: f64) -> f64 {
    let u = u.clamp(0., 1.);
    let sample = |a: f64, b: f64, t: f64| {
        let m = 1. - t;
        3. * m * m * t * a + 3. * m * t * t * b + t * t * t
    };
    let (mut lo, mut hi) = (0., 1.);
    let mut t = u;
    for _ in 0..40 {
        let x = sample(x1, x2, t);
        if (x - u).abs() < 1e-7 {
            break;
        }
        if x < u {
            lo = t;
        } else {
            hi = t;
        }
        t = (lo + hi) / 2.;
    }
    sample(y1, y2, t)
}

pub fn band_pose(motion: Motion, showing: bool, elapsed_ms: f64) -> (f64, f64) {
    let p = cubic_bezier(motion.curve, elapsed_ms / motion.duration_ms);
    if showing {
        (motion.distance * (1. - p), p.clamp(0., 1.))
    } else {
        (motion.distance * p, (1. - p).clamp(0., 1.))
    }
}

/// How long ago, in the steps the caption under each card uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ago {
    JustNow,
    Minutes(usize),
    Hours(usize),
    Yesterday,
    Days(usize),
}

pub fn ago(now_millis: f64, created_millis: f64) -> Ago {
    let minutes = ((now_millis - created_millis).max(0.) / 60_000.) as usize;
    match minutes {
        0 => Ago::JustNow,
        1..60 => Ago::Minutes(minutes),
        60..1440 => Ago::Hours(minutes / 60),
        1440..2880 => Ago::Yesterday,
        _ => Ago::Days(minutes / 1440),
    }
}

impl Ago {
    fn label(self) -> String {
        match self {
            Self::JustNow => tr::capture_history::just_now().to_string(),
            Self::Minutes(count) => tr::capture_history::minutes_ago(count),
            Self::Hours(count) => tr::capture_history::hours_ago(count),
            Self::Yesterday => tr::capture_history::yesterday().to_string(),
            Self::Days(count) => tr::capture_history::days_ago(count),
        }
    }
}

fn now_millis() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.
}

/// Library items inside the retention window, before the hidden list is
/// applied. Blocking: runs off the main thread.
/// `limit` counts removed items too, since they are dropped after the scan.
fn scan(prefs: &Prefs, now: f64, limit: usize) -> Vec<HistoryItem> {
    let Some(since) = prefs.since(now) else {
        return Vec::new();
    };
    let screenshots = library::screenshots_since(since, limit)
        .into_iter()
        .map(|item| HistoryItem {
            kind: Kind::Screenshot,
            created_millis: item.sort_time_millis,
            thumbnail: item.thumbnail,
            name: item.pretty_name,
            path: item.path,
            bundle: item.bundle,
        });
    let recordings = library::recordings_since(since, limit)
        .into_iter()
        .filter(|item| item.status.is_complete())
        .map(|item| HistoryItem {
            kind: match item.mode {
                library::RecordingMode::Studio => Kind::Studio,
                library::RecordingMode::Instant => Kind::Instant,
            },
            created_millis: item.sort_time_millis,
            thumbnail: item.thumbnail,
            name: item.pretty_name,
            bundle: item.path.clone(),
            path: item.path,
        });
    let mut items: Vec<_> = screenshots.chain(recordings).collect();
    items.sort_by(|a, b| b.created_millis.total_cmp(&a.created_millis));
    items.truncate(limit);
    items
}

// ---------------------------------------------------------------------------
// Hooks for the post-capture card and pinning
// ---------------------------------------------------------------------------

type ItemHandler = Rc<dyn Fn(&HistoryItem, &mut App)>;

struct RestoreHook(ItemHandler);

impl Global for RestoreHook {}

struct PinHook(ItemHandler);

impl Global for PinHook {}

struct LinkHook(ItemHandler);

impl Global for LinkHook {}

/// The post-capture card registers here so Restore hands it the item. Until
/// one does, a screenshot or Studio recording comes back on the floating card
/// Cap shows after a recording, and an Instant recording opens its link.
#[allow(dead_code)]
pub fn set_restore_handler(handler: impl Fn(&HistoryItem, &mut App) + 'static, cx: &mut App) {
    cx.set_global(RestoreHook(Rc::new(handler)));
}

/// Pin to the Screen shows in the item menu only once pinning registers here.
#[allow(dead_code)]
pub fn set_pin_handler(handler: impl Fn(&HistoryItem, &mut App) + 'static, cx: &mut App) {
    cx.set_global(PinHook(Rc::new(handler)));
}

/// The card registers here so L uploads and copies a link with its progress
/// on the card. Until one does, the floating card Cap shows after a
/// recording does the same.
#[allow(dead_code)]
pub fn set_link_handler(handler: impl Fn(&HistoryItem, &mut App) + 'static, cx: &mut App) {
    cx.set_global(LinkHook(Rc::new(handler)));
}

fn pin_handler(cx: &App) -> Option<ItemHandler> {
    cx.try_global::<PinHook>().map(|hook| hook.0.clone())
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

/// L: a link for a screenshot or a recording. A recording's saved link goes
/// straight to the clipboard. A screenshot always goes to the card stack,
/// which reuses a saved link only when it was made from the current edit,
/// so a link made before a redaction is never handed out.
fn get_link(item: &HistoryItem, cx: &mut App) {
    tracing::info!(path = %item.bundle.display(), kind = ?item.kind, "capture history get link");
    if item.kind == Kind::Screenshot {
        get_link_via_card(item, cx);
        return;
    }
    let item = item.clone();
    let bundle = item.bundle.clone();
    let claimed = crate::screenshot_output::clipboard::begin_copy();
    cx.spawn(async move |cx| {
        let existing = cx
            .background_executor()
            .spawn(async move { crate::recordings_overlay::saved_recording_link(&bundle) })
            .await;
        cx.update(|cx| {
            if !crate::screenshot_output::clipboard::is_latest(claimed) {
                return;
            }
            if let Ok(Some(link)) = existing {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(link));
                crate::app_sounds::play_notification();
            } else {
                get_link_via_card(&item, cx);
            }
        });
    })
    .detach();
}

fn get_link_via_card(item: &HistoryItem, cx: &mut App) {
    if let Some(handler) = cx.try_global::<LinkHook>().map(|hook| hook.0.clone()) {
        handler(item, cx);
        return;
    }
    match item.kind {
        Kind::Screenshot => {
            let Some(file) = item.file() else {
                return;
            };
            crate::recordings_overlay::share_screenshot_from(file, cx)
        }
        Kind::Studio => crate::recordings_overlay::share_recording_from(item.bundle.clone(), cx),
        // An Instant recording uploads as it records; one without a link
        // opens the way the menu bar's Previous item does.
        Kind::Instant => crate::tray::open_previous_item(item.bundle.clone(), cx),
    }
}

/// How long a recording runs: the Studio segments' display tracks, or an
/// Instant recording's MP4. Blocking: reads media headers.
fn recording_duration(item: &HistoryItem) -> Option<f64> {
    let seconds = |path: &Path| {
        let input = ffmpeg::format::input(path).ok()?;
        let duration = input.duration();
        (duration > 0).then(|| duration as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE))
    };
    match item.kind {
        Kind::Screenshot => None,
        Kind::Instant => seconds(&item.bundle.join("content/output.mp4")),
        Kind::Studio => {
            let meta = cap_project::RecordingMeta::load_for_project(&item.bundle).ok()?;
            let displays: Vec<PathBuf> = match meta.studio_meta()? {
                cap_project::StudioRecordingMeta::SingleSegment { segment } => {
                    vec![meta.path(&segment.display.path)]
                }
                cap_project::StudioRecordingMeta::MultipleSegments { inner } => inner
                    .segments
                    .iter()
                    .map(|segment| meta.path(&segment.display.path))
                    .collect(),
            };
            let total: f64 = displays.iter().filter_map(|path| seconds(path)).sum();
            (total > 0.).then_some(total)
        }
    }
}

/// Copies `item` once its edit can be handed out: an editor open on it
/// writes what it shows first, and an older edit is drawn again. The copy
/// takes its place in line at the click, so one that waits never lands over
/// a copy made after it.
fn copy_when_ready(
    item: HistoryItem,
    cx: &mut App,
    copy: impl FnOnce(&HistoryItem, u64, &mut App) + 'static,
) {
    let claimed = crate::screenshot_output::clipboard::begin_copy();
    let bundle = item.bundle.clone();
    crate::screenshot_canvas::stale_edit::when_ready(&bundle, cx, move |cx| {
        copy(&item, claimed, cx)
    });
}

fn copy(item: &HistoryItem, claimed: u64, cx: &mut App) {
    let current = move || crate::screenshot_output::clipboard::is_latest(claimed);
    copy_with(item, current, cx, |file, current, cx| {
        platform::copy_image_to_clipboard_while(file, cx, current)
    });
}

/// A copy whose turn has passed (`current` says) never starts a write: that
/// would take the clipboard's turn from the newer one. A screenshot reads its
/// file before it writes, so `write_image` asks `current` again right before
/// the write.
fn copy_with(
    item: &HistoryItem,
    current: impl Fn() -> bool + 'static,
    cx: &mut App,
    write_image: impl FnOnce(
        PathBuf,
        Box<dyn FnOnce() -> bool>,
        &mut App,
    ) -> gpui::Task<Result<(), String>>,
) {
    if !current() {
        return;
    }
    match item.kind {
        Kind::Screenshot => {
            let Some(file) = item.file() else {
                return;
            };
            let copied = write_image(file, Box::new(current), cx);
            cx.spawn(async move |_| {
                if let Err(error) = copied.await {
                    tracing::error!("capture history: copying the screenshot failed: {error}");
                }
            })
            .detach();
        }
        Kind::Instant | Kind::Studio => {
            let Some(file) = item.file() else {
                return;
            };
            if let Err(error) = platform::copy_file_to_clipboard(&file, cx) {
                tracing::error!("capture history: copying the recording failed: {error}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

#[derive(Default)]
struct HistoryWindows {
    band: Option<WindowHandle<HistoryView>>,
    preview: Option<WindowHandle<PreviewView>>,
}

impl Global for HistoryWindows {}

/// `bundle`'s saved link shows its current edit now: an open Recent drops its
/// mark.
pub(crate) fn link_caught_up(bundle: &Path, cx: &mut App) {
    if let Some(band) = band_window(cx) {
        let _ = band.update(cx, |view, _, cx| {
            view.caught_up.insert(bundle.to_path_buf());
            if view.earlier_links.remove(bundle) {
                cx.notify();
            }
        });
    }
}

fn band_window(cx: &App) -> Option<WindowHandle<HistoryView>> {
    cx.try_global::<HistoryWindows>()
        .and_then(|windows| windows.band)
}

pub fn is_open(cx: &App) -> bool {
    band_window(cx).is_some()
}

/// Esc that reached Cap as a global shortcut (the card preview holds Esc
/// while it is open): Recent is on top, so it takes the key as if it had been
/// pressed in the band. True when the band was open.
pub fn escape(cx: &mut App) -> bool {
    let Some(band) = band_window(cx) else {
        return false;
    };
    band.update(cx, |view, _, cx| {
        view.press_key("escape", false, false, cx);
    })
    .is_ok()
}

pub fn toggle(cx: &mut App) {
    if is_open(cx) {
        close(cx);
    } else {
        open(cx);
    }
}

pub fn close(cx: &mut App) {
    close_preview(cx);
    if !cx.has_global::<HistoryWindows>() {
        return;
    }
    let Some(handle) = cx.global_mut::<HistoryWindows>().band.take() else {
        return;
    };
    crate::screenshot_card::set_history_open(false, cx);
    #[cfg(target_os = "macos")]
    if !crate::meetings_ui::documents::style::reduce_motion()
        && let Some(ns_window) = handle
            .update(cx, |_, window, _| platform::ns_window(window))
            .ok()
            .flatten()
    {
        ns_window.setIgnoresMouseEvents(true);
        cx.spawn(async move |cx| {
            mac::animate(&ns_window, HIDE, false, cx).await;
            handle
                .update(cx, |_, window, _| window.remove_window())
                .ok();
        })
        .detach();
        return;
    }
    #[cfg(not(target_os = "macos"))]
    if !crate::meetings_ui::documents::style::reduce_motion() {
        handle.update(cx, |view, _, cx| view.hide_inside(cx)).ok();
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HIDE.duration_ms as u64))
                .await;
            handle
                .update(cx, |_, window, _| window.remove_window())
                .ok();
        })
        .detach();
        return;
    }
    handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
}

/// Takes the band down at once, without its animation: the screenshot
/// picker grabs the screen right after. True when it was open.
/// The band and its preview on screen now, for a picker that orders them
/// out before its freeze grab.
pub(crate) fn windows_on_screen(cx: &App) -> Vec<gpui::AnyWindowHandle> {
    cx.try_global::<HistoryWindows>()
        .map(|windows| {
            windows
                .band
                .map(Into::into)
                .into_iter()
                .chain(windows.preview.map(Into::into))
                .collect()
        })
        .unwrap_or_default()
}

pub fn close_now(cx: &mut App) -> bool {
    close_preview(cx);
    let Some(handle) = cx
        .try_global::<HistoryWindows>()
        .and_then(|windows| windows.band)
    else {
        return false;
    };
    cx.global_mut::<HistoryWindows>().band = None;
    crate::screenshot_card::set_history_open(false, cx);
    handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
    true
}

fn close_preview(cx: &mut App) {
    if !cx.has_global::<HistoryWindows>() {
        return;
    }
    let Some(handle) = cx.global_mut::<HistoryWindows>().preview.take() else {
        return;
    };
    handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
}

/// A window rectangle in global logical points, top-left origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

const BAND_INSET: f64 = 40.;
const BAND_HEIGHT: f64 = 240.;
const PREVIEW_SHARE: f64 = 0.8;

/// Inset from the left, top and right of the display, a fixed height.
/// The widest the band gets, so on an ultrawide display a short list stays
/// near the middle rather than spread across the whole width.
const BAND_MAX_WIDTH: f64 = 1840.;

pub fn band_frame(display: Frame) -> Frame {
    let width = (display.width - BAND_INSET * 2.).clamp(320., BAND_MAX_WIDTH);
    Frame {
        x: display.x + ((display.width - width) / 2.).max(0.),
        y: display.y + BAND_INSET,
        width,
        height: BAND_HEIGHT,
    }
}

/// Where named drag copies live; each is kept long enough for a drop.
#[cfg(not(target_os = "linux"))]
fn drag_dir() -> Option<PathBuf> {
    Some(std::env::temp_dir().join("cap-recent-drag"))
}

#[cfg(target_os = "linux")]
fn drag_dir() -> Option<PathBuf> {
    match crate::linux_private_temp::subdir("recent-drag") {
        Ok(dir) => Some(dir),
        Err(error) => {
            tracing::warn!(%error, "capture history: no private folder for drag copies");
            None
        }
    }
}

const DRAG_COPY_KEEP: Duration = Duration::from_secs(60 * 60);

/// Drops named drag copies older than [`DRAG_COPY_KEEP`]. Blocking.
fn sweep_drag_copies() {
    let Some(Ok(entries)) = drag_dir().map(std::fs::read_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > DRAG_COPY_KEEP);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Which copy a drag would hand out: the file, when it last changed and the
/// name it goes out under, so a later edit or File name template gets a
/// fresh copy.
type DragKey = (PathBuf, Option<SystemTime>, String);

fn drag_key(bundle: &Path, file: &Path) -> DragKey {
    let modified = std::fs::metadata(file)
        .and_then(|meta| meta.modified())
        .ok();
    (file.to_path_buf(), modified, drag_out_name(bundle, file))
}

fn drag_out_name(bundle: &Path, file: &Path) -> String {
    let extension = file
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("png");
    crate::screenshot_output::drag_out_file_name(bundle, extension)
}

pub(crate) fn open_edits_written(bundle: &Path, cx: &mut App) -> bool {
    edits_on_disk(crate::app_windows::save_open_screenshot_edits(bundle, cx))
}

fn edits_on_disk(written: Option<tokio::sync::oneshot::Receiver<bool>>) -> bool {
    match written {
        None => true,
        Some(mut written) => matches!(written.try_recv(), Ok(true)),
    }
}

/// An editor open on `bundle` writes what it shows now, so a drag that
/// follows finds it on disk.
fn write_open_edits(bundle: &Path, cx: &mut App) {
    if !crate::app_windows::screenshot_editor_open(bundle, cx) {
        return;
    }
    let bundle = bundle.to_path_buf();
    cx.spawn(async move |cx| {
        if let Err(error) = crate::screenshot_card::take_open_edits(&bundle, cx).await {
            tracing::warn!(
                error,
                "an open editor's edits were not written ahead of a drag"
            );
        }
    })
    .detach();
}

/// A screenshot's named copy, made ahead of a drag: a drag hands over a file
/// under the capture's own name, like a card's, not the library's
/// `original.png` or `edited.png`. Blocking: copies the image.
fn make_drag_copy(item: &HistoryItem) -> Option<PathBuf> {
    named_drag_copy(&item.bundle, &item.file()?)
}

/// The folder for `bundle`'s drag copies, keyed by its full path: two
/// captures with the same folder name never share one.
fn bundle_drag_dir(bundle: &Path) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bundle.hash(&mut hasher);
    drag_dir().map(|dir| dir.join(format!("{:016x}", hasher.finish())))
}

/// Drops the named drag copies made for `bundle`, from this run or an
/// earlier one. Blocking.
pub(crate) fn drop_drag_copies(bundle: &Path) {
    if let Some(dir) = bundle_drag_dir(bundle) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Blocking: copies the image.
pub(crate) fn named_drag_copy(bundle: &Path, file: &Path) -> Option<PathBuf> {
    let dir = bundle_drag_dir(bundle)?;
    let named = dir.join(drag_out_name(bundle, file));
    // Each writer copies to its own file and renames it into place, so the
    // named path only ever holds a whole image, even when a drag and the
    // background copy race.
    static WRITER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let writer = WRITER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let part = dir.join(format!(".{}-{writer}.part", std::process::id()));
    let copied = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::copy(file, &part))
        .and_then(|_| std::fs::rename(&part, &named));
    if copied.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    match copied {
        Ok(_) => Some(named),
        Err(error) => {
            tracing::warn!(%error, "capture history: naming the dragged file failed");
            None
        }
    }
}

/// The image at its own aspect, never enlarged, within most of the display,
/// centred.
pub fn preview_frame(display: Frame, image_width: f64, image_height: f64) -> Frame {
    let max_width = display.width * PREVIEW_SHARE;
    let max_height = display.height * PREVIEW_SHARE;
    let scale = if image_width > 0. && image_height > 0. {
        (max_width / image_width)
            .min(max_height / image_height)
            .min(1.)
    } else {
        1.
    };
    let (width, height) = if image_width > 0. && image_height > 0. {
        (image_width * scale, image_height * scale)
    } else {
        (max_width, max_height)
    };
    Frame {
        x: display.x + (display.width - width) / 2.,
        y: display.y + (display.height - height) / 2.,
        width,
        height,
    }
}

fn display_frame(display: &scap_targets::Display, cx: &App) -> Option<Frame> {
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        let bounds = display.raw_handle().logical_bounds()?;
        Some(Frame {
            x: bounds.position().x(),
            y: bounds.position().y(),
            width: bounds.size().width(),
            height: bounds.size().height(),
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let bounds = crate::app_windows::display_work_area(Some(display), cx)?;
        Some(Frame {
            x: f64::from(f32::from(bounds.origin.x)),
            y: f64::from(f32::from(bounds.origin.y)),
            width: f64::from(f32::from(bounds.size.width)),
            height: f64::from(f32::from(bounds.size.height)),
        })
    }
}

/// A borderless panel above other windows. It stays in screen captures and
/// recordings, as the reference's band does (it shows in every reference
/// screen recording).
fn open_panel<V: 'static + Render>(
    display: &scap_targets::Display,
    frame: Frame,
    focus: bool,
    band: bool,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    cx: &mut App,
) -> Option<WindowHandle<V>> {
    let origin = if cfg!(target_os = "macos") {
        gpui::point(px(0.), px(0.))
    } else {
        gpui::point(px(frame.x as f32), px(frame.y as f32))
    };
    let bounds = gpui::Bounds {
        origin,
        size: gpui::size(px(frame.width as f32), px(frame.height as f32)),
    };
    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: crate::app_windows::gpui_display_id(Some(display), cx),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: focus && !cfg!(target_os = "macos"),
            // macOS shows it once it is on its display.
            show: !cfg!(target_os = "macos"),
            is_resizable: false,
            is_minimizable: false,
            #[cfg(target_os = "macos")]
            app_owns_titlebar_drag: true,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| build(window, cx)),
    );
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("capture history window failed to open: {error:#}");
            return None;
        }
    };
    crate::app_windows::keep_out_of_recording(handle, cx);
    let native = handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    #[cfg(not(target_os = "macos"))]
    crate::app_windows::remove_popup_window_chrome(native, cx);
    #[cfg(target_os = "macos")]
    {
        let ns_window = handle
            .update(cx, |_, window, _| platform::ns_window(window))
            .ok()
            .flatten();
        let animate = band && !crate::meetings_ui::documents::style::reduce_motion();
        let any: gpui::AnyWindowHandle = handle.into();
        cx.spawn(async move |cx| {
            let Some(native) = &native else {
                return;
            };
            if let Some(ns_window) = &ns_window
                && animate
            {
                mac::set_alpha(ns_window, 0.);
            }
            platform::place_overlay_panel(
                native,
                frame.x,
                frame.y,
                frame.width,
                frame.height,
                platform::target_overlay_level(),
            );
            let Some(ns_window) = ns_window else {
                return;
            };
            if band && mac::install_material(&ns_window, f64::from(BAND_RADIUS)) {
                cx.update_window(any, |view, _, cx| {
                    if let Ok(view) = view.downcast::<HistoryView>() {
                        view.update(cx, |view, cx| {
                            view.material = true;
                            cx.notify();
                        });
                    }
                })
                .ok();
            }
            if animate {
                mac::animate(&ns_window, SHOW, true, cx).await;
            }
        })
        .detach();
    }
    let _ = band;
    Some(handle)
}

pub fn open(cx: &mut App) {
    if let Some(handle) = band_window(cx) {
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
    let Some(screen) = display_frame(&display, cx) else {
        tracing::warn!("capture history: no display to open on");
        return;
    };
    #[cfg(target_os = "macos")]
    mac::reset_painted();
    let Some(handle) = open_panel(
        &display,
        band_frame(screen),
        true,
        true,
        move |window, cx| HistoryView::new(display, window, cx),
        cx,
    ) else {
        return;
    };
    cx.default_global::<HistoryWindows>().band = Some(handle);
    // The screenshot cards step under the band while it is up.
    crate::screenshot_card::set_history_open(true, cx);
    tracing::info!("capture history opened");
    cx.background_executor()
        .spawn(async { sweep_drag_copies() })
        .detach();
    cx.spawn(async move |cx| {
        handle
            .update(cx, |view, window, cx| {
                platform::kick_display_link(window);
                window.activate_window();
                window.focus(&view.focus, cx);
                window.refresh();
            })
            .ok();
    })
    .detach();
}

fn open_preview(display: &scap_targets::Display, image: Arc<RenderImage>, cx: &mut App) {
    close_preview(cx);
    let Some(screen) = display_frame(display, cx) else {
        return;
    };
    let pixels = image.size(0);
    let frame = preview_frame(
        screen,
        f64::from(pixels.width.0),
        f64::from(pixels.height.0),
    );
    let Some(handle) = open_panel(
        display,
        frame,
        false,
        false,
        move |_, _| PreviewView { image },
        cx,
    ) else {
        return;
    };
    cx.default_global::<HistoryWindows>().preview = Some(handle);
}

/// Run `action` after the band is gone, so whatever it opens lands on top.
fn close_then(action: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    close(cx);
    cx.defer(action);
}

struct PreviewView {
    image: Arc<RenderImage>,
}

impl Render for PreviewView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("capture-history-preview")
            .size_full()
            .child(
                img(self.image.clone())
                    .size_full()
                    .rounded(px(10.))
                    .object_fit(ObjectFit::Contain),
            )
            .children(crate::streaming_mode::veil(10., rgba(0x000000ff).into()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.defer(close_preview))
    }
}

// ---------------------------------------------------------------------------
// The band
// ---------------------------------------------------------------------------

const BAND_BG: u32 = 0x141414ff;
/// The accent, set so the selection ring and Restore pill land on the
/// reference's colour through the same screen capture.
const BLUE: u32 = 0x0179fdff;

/// `CAP_GPUI_CAPTURE_HISTORY_ACCENT=0179fd` tries another accent from the
/// parity rig. Debug builds only.
fn blue() -> u32 {
    static ACCENT: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *ACCENT.get_or_init(|| {
        cfg!(debug_assertions)
            .then(|| std::env::var("CAP_GPUI_CAPTURE_HISTORY_ACCENT").ok())
            .flatten()
            .and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok())
            .map_or(BLUE, |rgb| (rgb << 8) | 0xff)
    })
}
const BAND_RADIUS: f32 = 20.;
/// Over the native material: the popover material alone reads a few levels
/// lighter than the reference over the same page.
const MATERIAL_TINT: u32 = 0x00000011;

/// Colours for the band and everything on it. The band follows the system
/// appearance; dark is the measured reference, light mirrors it with black
/// where dark uses white (the light band and dots are measured too).
struct Palette {
    /// The band where there is no native material (Windows, Linux).
    band: u32,
    /// Over the native material.
    tint: u32,
    text: u32,
    pill_fill: u32,
    pill_hover: u32,
    pill_text: u32,
    dots: u32,
    button_hover: u32,
    caption: u32,
    empty: u32,
    surface: u32,
    placeholder: u32,
    menu: u32,
    menu_border: u32,
    menu_quiet: u32,
    separator: u32,
    menu_text: u32,
    menu_disabled: u32,
    dialog: u32,
    dialog_body: u32,
    button: u32,
    button_pressed: u32,
    danger: u32,
    scrim: u32,
}

const DARK: Palette = Palette {
    band: BAND_BG,
    tint: MATERIAL_TINT,
    text: 0xffffffff,
    pill_fill: PILL_FILL,
    pill_hover: 0x363636ff,
    pill_text: PILL_TEXT,
    dots: DOTS,
    button_hover: 0xffffff1a,
    caption: CAPTION_TEXT,
    empty: 0x5b5d5fff,
    surface: 0x2c2c2eff,
    placeholder: 0xffffff66,
    menu: 0x2a2a2cf5,
    menu_border: 0xffffff1f,
    menu_quiet: 0xffffff66,
    separator: 0xffffff1f,
    menu_text: 0xffffffeb,
    menu_disabled: 0xffffff4d,
    dialog: 0x2a2a2cff,
    dialog_body: 0xffffffb3,
    button: 0xffffff1f,
    button_pressed: 0xffffff2e,
    danger: 0xff6961ff,
    scrim: 0x00000080,
};

const LIGHT: Palette = Palette {
    band: 0xedece7ff,
    tint: LIGHT_MATERIAL_TINT,
    text: 0x000000e0,
    pill_fill: 0x00000019,
    pill_hover: 0x00000026,
    pill_text: 0x000000a3,
    dots: 0x0000008a,
    button_hover: 0x0000001a,
    caption: 0x00000070,
    empty: 0x00000073,
    surface: 0xe3e3e6ff,
    placeholder: 0x00000040,
    menu: 0xf6f6f6f5,
    menu_border: 0x0000001f,
    menu_quiet: 0x00000066,
    separator: 0x0000001a,
    menu_text: 0x000000e0,
    menu_disabled: 0x0000004d,
    dialog: 0xf6f6f6ff,
    dialog_body: 0x000000b3,
    button: 0x0000000f,
    button_pressed: 0x0000001a,
    danger: 0xe5372bff,
    scrim: 0x00000040,
};

/// Over the native material in light mode.
const LIGHT_MATERIAL_TINT: u32 = 0x00000000;
const PILL_TOP: f32 = 15.;
const PILL_HEIGHT: f32 = 22.;
const PILL_GAP: f32 = 15.;
const PILL_RADIUS: f32 = 8.;
const PILL_PAD: f32 = 11.;
// White over the band, so each reads the same as the reference over a dark
// desktop (#2B2B2B, #AAAAAA, #787878, #959595) and over a light one.
const PILL_FILL: u32 = 0xffffff19;
const PILL_TEXT: u32 = 0xffffffa3;
const CARD_TOP: f32 = 59.;
const CARD_W: f32 = 185.;
const CARD_H: f32 = 130.;
const CARD_RADIUS: f32 = 10.;
const CARD_STEP: f32 = 256.;
const SIDE_PAD: f32 = 55.;
const OUTLINE: f32 = 4.;
const OUTLINE_GAP: f32 = 1.;
/// Not concentric with the card: the reference rounds the ring more.
const OUTLINE_RADIUS: f32 = 17.;
/// Top of the caption line under each card.
const CAPTION_TOP: f32 = CARD_TOP + CARD_H + 9.;
const CAPTION_HEIGHT: f32 = 18.;
/// The row of keys along the bottom of the band.
const KEY_ROW_TOP: f32 = 216.;
const KEY_ROW_HEIGHT: f32 = 18.;
const CAPTION_TEXT: u32 = 0xffffff70;
const DOTS: u32 = 0xffffff8c;
/// The soft shadow under each card that darkens the band just below it.
const CARD_SHADOW_ALPHA: f32 = 0.35;
const MENU_WIDTH: f32 = 230.;
const MENU_ROW: f32 = 24.;
/// Cards decoded on either side of what is in view.
const DECODE_AHEAD: usize = 4;
const DRAG_THRESHOLD: f32 = 5.;
/// Decoded thumbnails kept beyond the ones in and near view.
const THUMB_CACHE: usize = 48;
/// How long the selection stays on a card before its preview image is
/// decoded ahead of Space.
const PREVIEW_SETTLE: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Popup {
    More,
    Item { slot: usize, at: (f32, f32) },
    ConfirmClear,
    ConfirmRemove { slot: usize },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Keep(Keep),
    ClearHistory,
    OpenEditor,
    Pin,
    Preview,
    Copy,
    GetLink,
    Restore,
    Remove,
}

enum Row {
    Header(&'static str),
    Item {
        label: &'static str,
        shortcut: Option<&'static str>,
        checked: bool,
        enabled: bool,
        action: Action,
    },
    Separator,
}

fn menu_height(rows: &[Row]) -> f32 {
    rows.iter()
        .map(|row| match row {
            Row::Separator => 9.,
            _ => MENU_ROW,
        })
        .sum::<f32>()
        + 10.
}

const fn shortcut(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

struct Press {
    slot: usize,
    position: Point<Pixels>,
    dragged: bool,
}

pub struct HistoryView {
    /// Redraws at the display rate while the band moves (it is never key).
    frames: crate::motion::Driver,
    focus: FocusHandle,
    display: scap_targets::Display,
    prefs: Prefs,
    /// Before removed items are hidden, so the hidden list can be pruned.
    in_window: Vec<HistoryItem>,
    items: Vec<HistoryItem>,
    earlier_links: std::collections::HashSet<PathBuf>,
    /// Links that caught up while the marks were being worked out: the pass
    /// must not mark them again.
    caught_up: std::collections::HashSet<PathBuf>,
    loaded: bool,
    filter: Filter,
    selected: usize,
    /// How far the row is scrolled, in points. It follows the wheel 1:1.
    scroll: f32,
    /// The width the cards scroll within, from the last layout.
    row: f32,
    /// A trackpad push past either end, before the rubber band is applied.
    overscroll: f32,
    /// The give left over when the fingers lifted, easing back to rest.
    spring: Option<(f32, std::time::Instant)>,
    /// The row's speed during a trackpad gesture, in points per frame.
    velocity: f32,
    last_scroll: Option<std::time::Instant>,
    /// After the fingers lift the row keeps going: speed and last step.
    coast: Option<(f32, std::time::Instant)>,
    /// The pointer over the band and the card it last entered, so the
    /// highlight follows hover the way the reference's tracking areas do.
    pointer: Option<Point<Pixels>>,
    hovered: Option<usize>,
    painted: bool,
    /// The system appearance, from the last frame.
    dark: bool,
    /// The remove confirm's "Don't ask for confirmation" box.
    dont_ask: bool,
    /// Show or hide drawn inside a fixed window, where the window itself
    /// cannot move (Windows, Linux). macOS moves the window instead.
    motion: Option<(bool, std::time::Instant)>,
    /// Set once the band's native material is behind it, which replaces the
    /// plain fill.
    material: bool,
    thumbs: HashMap<PathBuf, Arc<RenderImage>>,
    decoding: HashSet<PathBuf>,
    /// The selected card's preview image, decoded for that card alone
    /// rather than kept for every card (see [`HistoryView::prepare_preview`]).
    preview_image: Option<(PathBuf, Arc<RenderImage>)>,
    /// The decode in flight: which capture, and whether it waits for the
    /// selection to settle first.
    preview_decode: Option<(PathBuf, bool, gpui::Task<()>)>,
    /// A capture whose preview image did not decode: not tried again ahead
    /// of Space, only when Space asks for it.
    preview_failed: Option<PathBuf>,
    /// Recording lengths by bundle, read in the background for cards near
    /// view; `None` once read means the length is unknown.
    durations: HashMap<PathBuf, Option<f64>>,
    /// Named copies made for a drag out, ready before the drag starts.
    drag_copies: HashMap<DragKey, PathBuf>,
    drag_preparing: HashSet<DragKey>,
    preview: bool,
    popup: Option<Popup>,
    press: Option<Press>,
    now: f64,
    window: gpui::AnyWindowHandle,
    tile_generation: u64,
    /// Only the newest scan's result is applied.
    scan: u64,
}

impl HistoryView {
    fn new(display: scap_targets::Display, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() && this.press.as_ref().is_none_or(|p| !p.dragged) {
                // Only while this window is still the band: one hiding after a
                // reopen must not close its replacement.
                let this_window = window.window_handle();
                cx.defer(move |cx| {
                    if band_window(cx)
                        .is_some_and(|band| gpui::AnyWindowHandle::from(band) == this_window)
                    {
                        close(cx);
                    }
                });
            }
        })
        .detach();
        let mut view = Self {
            frames: crate::motion::Driver::default(),
            focus,
            display,
            prefs: Prefs::load(),
            in_window: Vec::new(),
            earlier_links: Default::default(),
            caught_up: Default::default(),
            items: Vec::new(),
            loaded: false,
            filter: Filter::All,
            selected: 0,
            scroll: 0.,
            row: 0.,
            overscroll: 0.,
            spring: None,
            velocity: 0.,
            last_scroll: None,
            coast: None,
            pointer: None,
            hovered: None,
            painted: false,
            dark: true,
            dont_ask: false,
            motion: (!cfg!(target_os = "macos")
                && !crate::meetings_ui::documents::style::reduce_motion())
            .then(|| (true, std::time::Instant::now())),
            material: false,
            thumbs: HashMap::new(),
            decoding: HashSet::new(),
            preview_image: None,
            preview_decode: None,
            preview_failed: None,
            durations: HashMap::new(),
            drag_copies: HashMap::new(),
            drag_preparing: HashSet::new(),
            preview: false,
            popup: None,
            press: None,
            now: now_millis(),
            window: window.window_handle(),
            tile_generation: 0,
            scan: 0,
        };
        view.rescan(cx);
        view
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.scan += 1;
        let generation = self.scan;
        let prefs = self.prefs.clone();
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let now = now_millis();
            let items = cx
                .background_executor()
                .spawn(async move {
                    // Hidden items are dropped after the scan, so they must
                    // not use up the band's slots.
                    let limit = MAX_ITEMS + prefs.hidden.len();
                    scan(&prefs, now, limit)
                })
                .await;
            // The marks hash edits, so they come in after the band shows.
            let shared: Vec<PathBuf> = items
                .iter()
                .filter(|item| item.kind == Kind::Screenshot)
                .map(|item| item.bundle.clone())
                .collect();
            this.update(cx, |view, cx| {
                if view.scan != generation {
                    return;
                }
                view.loaded = true;
                view.now = now;
                view.in_window = items;
                view.caught_up.clear();
                view.apply_prefs(cx);
                view.prepare_drag(cx);
                tracing::info!(
                    count = view.in_window.len(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "capture history items loaded"
                );
            })
            .ok();
            let earlier = cx
                .background_executor()
                .spawn(async move {
                    shared
                        .into_iter()
                        .filter(|bundle| crate::screenshot_card::link_shows_earlier(bundle))
                        .collect::<std::collections::HashSet<PathBuf>>()
                })
                .await;
            this.update(cx, |view, cx| {
                if view.scan == generation {
                    let mut earlier = earlier;
                    earlier.retain(|bundle| !view.caught_up.contains(bundle));
                    tracing::info!(
                        count = earlier.len(),
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "capture history earlier links marked"
                    );
                    view.earlier_links = earlier;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn change_keep(&mut self, keep: Keep, cx: &mut Context<Self>) {
        self.prefs.keep = keep;
        self.now = now_millis();
        self.set_preview(false, cx);
        self.preview_image = None;
        self.preview_decode = None;
        self.apply_prefs(cx);
        self.rescan(cx);
    }

    fn apply_prefs(&mut self, cx: &mut Context<Self>) {
        if band_window(cx).map(Into::into) != Some(self.window) {
            return;
        }
        self.items = visible(self.in_window.clone(), &self.prefs, self.now);
        self.decoding.clear();
        self.tile_generation += 1;
        let visible: HashSet<_> = self
            .items
            .iter()
            .filter_map(|i| i.thumbnail.as_deref())
            .collect();
        self.thumbs
            .retain(|path, _| visible.contains(path.as_path()));
        retain_cached_tiles(|path| visible.contains(path));
        let len = self.shown().len();
        self.selected = self.selected.min(len.saturating_sub(1));
        self.scroll = self.scroll.min(max_scroll(len, self.row));
        cx.notify();
    }

    fn shown(&self) -> Vec<usize> {
        filtered(&self.items, self.filter)
    }

    fn item_at(&self, slot: usize) -> Option<HistoryItem> {
        self.shown()
            .get(slot)
            .and_then(|index| self.items.get(*index))
            .cloned()
    }

    fn selected_item(&self) -> Option<HistoryItem> {
        self.item_at(self.selected)
    }

    fn palette(&self) -> &'static Palette {
        if self.dark { &DARK } else { &LIGHT }
    }

    fn select(&mut self, selected: usize, cx: &mut Context<Self>) {
        self.stop_motion();
        self.selected = selected;
        self.scroll = scroll_to_show(self.scroll, selected, self.row);
        if self.preview {
            self.show_preview(cx);
        }
        self.prepare_drag(cx);
        cx.notify();
    }

    /// Makes the selected screenshot's named copy in the background, so a
    /// drag out never waits on a copy.
    fn prepare_drag(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        if item.kind != Kind::Screenshot {
            return;
        }
        write_open_edits(&item.bundle, cx);
        let Some(file) = item.file() else {
            return;
        };
        let bundle = item.bundle.clone();
        cx.spawn(async move |this, cx| {
            let key = cx
                .background_executor()
                .spawn(async move { drag_key(&bundle, &file) })
                .await;
            let start = this
                .update(cx, |view, _| {
                    let ready = view
                        .drag_copies
                        .get(&key)
                        .is_some_and(|copy| copy.is_file());
                    !ready && view.drag_preparing.insert(key.clone())
                })
                .unwrap_or(false);
            if !start {
                return;
            }
            let copy = cx
                .background_executor()
                .spawn(async move { make_drag_copy(&item) })
                .await;
            this.update(cx, |view, _| {
                view.drag_preparing.remove(&key);
                if let Some(copy) = copy {
                    view.drag_copies.insert(key, copy);
                }
            })
            .ok();
        })
        .detach();
    }

    /// What a drag of `item` hands over: its named copy. Hover and press
    /// make it in the background; a drag that beats them makes it here,
    /// which on APFS is a clone, not a byte copy.
    fn drag_file(&mut self, item: &HistoryItem) -> Option<PathBuf> {
        let Some(file) = item.file() else {
            // A drag cannot wait for an older edit to be drawn again; the
            // person is told if that fails.
            if item.kind == Kind::Screenshot {
                crate::screenshot_canvas::stale_edit::asked(&item.bundle);
            }
            return None;
        };
        if item.kind != Kind::Screenshot {
            return Some(file);
        }
        let key = drag_key(&item.bundle, &file);
        if let Some(copy) = self.drag_copies.get(&key).filter(|copy| copy.is_file()) {
            return Some(copy.clone());
        }
        let Some(copy) = make_drag_copy(item) else {
            return Some(file);
        };
        self.drag_copies.insert(key, copy.clone());
        Some(copy)
    }

    fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if filter == self.filter {
            return;
        }
        self.filter = filter;
        self.stop_motion();
        self.selected = 0;
        self.scroll = 0.;
        self.popup = None;
        self.set_preview(false, cx);
        cx.notify();
    }

    /// A fling or spring back from before the row changed must not move it.
    fn stop_motion(&mut self) {
        self.coast = None;
        self.spring = None;
        self.overscroll = 0.;
        self.velocity = 0.;
    }

    /// `bundle`'s older edit was drawn again while the band is open: its
    /// thumbnail and preview come from it now.
    fn edit_drawn(&mut self, bundle: &Path, cx: &mut Context<Self>) {
        let thumbnail = crate::screenshot_canvas::output::edited_image(bundle);
        for item in self.in_window.iter_mut().chain(self.items.iter_mut()) {
            if item.kind == Kind::Screenshot && item.bundle == bundle {
                item.thumbnail = thumbnail.clone();
            }
        }
        self.apply_prefs(cx);
        if let Some(path) = thumbnail {
            self.thumbs.remove(&path);
        }
        self.preview_image = None;
        self.preview_decode = None;
        if self.preview {
            self.show_preview(cx);
        }
        cx.notify();
    }

    fn set_preview(&mut self, on: bool, cx: &mut Context<Self>) {
        self.preview = on;
        if on {
            self.show_preview(cx);
        } else {
            cx.defer(close_preview);
        }
        cx.notify();
    }

    fn show_preview(&mut self, cx: &mut Context<Self>) {
        let display = self.display;
        let path = self.selected_item().and_then(|item| item.thumbnail);
        let ready = self
            .preview_image
            .as_ref()
            .filter(|(shown, _)| path.as_ref() == Some(shown))
            .map(|(_, image)| image.clone());
        match (ready, path) {
            (Some(image), _) => cx.defer(move |cx| open_preview(&display, image, cx)),
            (None, Some(_)) => {
                cx.defer(close_preview);
                self.prepare_preview(false, cx);
            }
            (None, None) => {
                self.preview_decode = None;
                cx.defer(close_preview);
            }
        }
    }

    /// Decodes the selected capture's preview image ahead of Space, once the
    /// selection has stayed on it for [`PREVIEW_SETTLE`] (`settle`), so a
    /// pointer passing over the cards decodes nothing. Opens the preview
    /// when it is up and waiting for this image.
    fn prepare_preview(&mut self, settle: bool, cx: &mut Context<Self>) {
        let Some(path) = self.selected_item().and_then(|item| item.thumbnail) else {
            self.preview_decode = None;
            return;
        };
        let ready = self
            .preview_image
            .as_ref()
            .is_some_and(|(shown, _)| *shown == path);
        let pending = self
            .preview_decode
            .as_ref()
            .is_some_and(|(asked, settling, _)| *asked == path && (settle || !*settling));
        let failed = settle && self.preview_failed.as_ref() == Some(&path);
        // One decode at a time: a fling with the preview up would otherwise
        // decode every card it passes at once. The running one starts the
        // selection's when it lands.
        let busy = self
            .preview_decode
            .as_ref()
            .is_some_and(|(asked, settling, _)| *asked != path && !*settling);
        if ready || pending || failed || busy {
            return;
        }
        let display = self.display;
        let source = path.clone();
        let task = cx.spawn(async move |this, cx| {
            if settle {
                cx.background_executor().timer(PREVIEW_SETTLE).await;
                this.update(cx, |view, _| {
                    if let Some((_, settling, _)) = view.preview_decode.as_mut() {
                        *settling = false;
                    }
                })
                .ok();
            }
            let decoded = source.clone();
            let image = cx
                .background_executor()
                .spawn(async move { decode_preview(&decoded) })
                .await;
            this.update(cx, |view, cx| {
                view.preview_decode = None;
                if view.selected_item().and_then(|item| item.thumbnail) != Some(source.clone()) {
                    let settle = !view.preview;
                    view.prepare_preview(settle, cx);
                    return;
                }
                match image {
                    Some(image) => {
                        view.preview_failed = None;
                        view.preview_image = Some((source, image.clone()));
                        // Not once the band has started hiding: the
                        // preview would open over whatever the band closed for.
                        if view.preview && is_open(cx) {
                            cx.defer(move |cx| open_preview(&display, image, cx));
                        }
                    }
                    None => {
                        view.preview_failed = Some(source);
                        if view.preview && is_open(cx) {
                            cx.defer(close_preview);
                        }
                    }
                }
            })
            .ok();
        });
        self.preview_decode = Some((path, settle, task));
    }

    fn run(&mut self, action: Action, cx: &mut Context<Self>) {
        // The item menu acts on the card it was opened on.
        if let Some(Popup::Item { slot, .. }) = self.popup {
            self.selected = slot;
        }
        self.popup = None;
        cx.notify();
        let item = self.selected_item();
        match action {
            Action::Keep(keep) => {
                self.change_keep(keep, cx);
                let save = cx.background_executor().spawn(async move {
                    if !save_keep(keep) {
                        tracing::error!("capture history: saving Keep History failed");
                    }
                });
                // The menu's Recent rows follow, as after Remove and Clear History.
                cx.spawn(async move |_, cx| {
                    save.await;
                    cx.update(crate::tray::refresh_previous);
                })
                .detach();
            }
            Action::ClearHistory => self.popup = Some(Popup::ConfirmClear),
            Action::OpenEditor => {
                if let Some(item) = item {
                    cx.defer(move |cx| {
                        close_then(
                            move |cx| crate::tray::open_previous_item(item.bundle, cx),
                            cx,
                        )
                    });
                }
            }
            Action::Pin => {
                if let Some(item) = item {
                    cx.defer(move |cx| {
                        let Some(pin) = pin_handler(cx) else {
                            return;
                        };
                        close_then(move |cx| pin(&item, cx), cx);
                    });
                }
            }
            Action::Preview => {
                let on = !self.preview;
                // An older edit shows once it is drawn again.
                if on
                    && let Some(item) = item.filter(|item| {
                        item.kind == Kind::Screenshot
                            && crate::screenshot_canvas::stale_edit::is_stale(&item.bundle)
                    })
                {
                    let view = cx.weak_entity();
                    let bundle = item.bundle.clone();
                    crate::screenshot_canvas::stale_edit::when_ready(&item.bundle, cx, move |cx| {
                        view.update(cx, |view, cx| view.edit_drawn(&bundle, cx))
                            .ok();
                    });
                }
                self.set_preview(on, cx);
            }
            Action::Copy => {
                if let Some(item) = item {
                    cx.defer(move |cx| copy_when_ready(item, cx, copy));
                }
            }
            // Like Bring Back, the band stays open; the link work shows on
            // the card stack.
            Action::GetLink => {
                if let Some(item) = item {
                    cx.defer(move |cx| get_link(&item, cx));
                }
            }
            // The band stays open; the item comes back on the card stack.
            Action::Restore => {
                if let Some(item) = item {
                    cx.defer(move |cx| restore(&item, cx));
                }
            }
            Action::Remove => {
                if item.is_none() {
                    return;
                }
                if self.prefs.skip_remove_confirm {
                    self.confirm_remove(self.selected, cx);
                } else {
                    self.dont_ask = false;
                    self.popup = Some(Popup::ConfirmRemove {
                        slot: self.selected,
                    });
                }
            }
        }
    }

    fn confirm_remove(&mut self, slot: usize, cx: &mut Context<Self>) {
        self.popup = None;
        if self.dont_ask && !self.prefs.skip_remove_confirm {
            self.prefs.skip_remove_confirm = true;
            cx.background_executor()
                .spawn(async {
                    if !set_skip_remove_confirm(true) {
                        tracing::error!("capture history: saving the confirm choice failed");
                    }
                })
                .detach();
        }
        if let Some(item) = self.item_at(slot) {
            self.remove(item.bundle, cx);
        }
    }

    fn remove(&mut self, bundle: PathBuf, cx: &mut Context<Self>) {
        self.prefs.hidden = hide(&self.prefs.hidden, &bundle, &self.in_window);
        let in_window = self.in_window.clone();
        let save = cx.background_executor().spawn(async move {
            if !save_hidden(&bundle, &in_window) {
                tracing::error!("capture history: saving a removed item failed");
            }
        });
        cx.spawn(async move |_, cx| {
            save.await;
            cx.update(crate::tray::refresh_previous);
        })
        .detach();
        self.set_preview(false, cx);
        self.apply_prefs(cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        let now = now_millis();
        self.prefs.cleared_at = Some(now);
        self.prefs.hidden.clear();
        self.popup = None;
        self.set_preview(false, cx);
        let save = cx.background_executor().spawn(async move {
            if !save_cleared(now) {
                tracing::error!("capture history: saving Clear History failed");
            }
        });
        cx.spawn(async move |_, cx| {
            save.await;
            cx.update(crate::tray::refresh_previous);
        })
        .detach();
        self.apply_prefs(cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = &event.keystroke.modifiers;
        let command = if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control
        };
        let _ = window;
        if self.press_key(&event.keystroke.key, command, modifiers.shift, cx) {
            cx.stop_propagation();
        }
    }

    fn press_key(&mut self, key: &str, command: bool, shift: bool, cx: &mut Context<Self>) -> bool {
        if self.hiding() {
            return true;
        }
        if key == "escape" {
            if self.popup.is_some() {
                self.popup = None;
                cx.notify();
            } else if self.preview {
                self.set_preview(false, cx);
            } else {
                cx.defer(close);
            }
            return true;
        }
        match self.popup {
            Some(Popup::ConfirmClear) => {
                if key == "enter" {
                    self.clear(cx);
                }
                return true;
            }
            Some(Popup::ConfirmRemove { slot }) => {
                if key == "enter" {
                    self.confirm_remove(slot, cx);
                }
                return true;
            }
            _ => {}
        }
        let len = self.shown().len();
        match (key, command) {
            ("left", false) => self.select(step(self.selected, len, -1), cx),
            ("right", false) => self.select(step(self.selected, len, 1), cx),
            ("space", false) if len > 0 => self.run(Action::Preview, cx),
            ("enter", false) => self.run(Action::Restore, cx),
            ("backspace" | "delete", _) => self.run(Action::Remove, cx),
            ("e", _) => self.run(Action::OpenEditor, cx),
            ("l", false) => self.run(Action::GetLink, cx),
            ("c", true) => self.run(Action::Copy, cx),
            ("tab", false) => {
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

    fn decode_around(&mut self, shown: &[usize], window: &mut Window, cx: &mut Context<Self>) {
        if band_window(cx).map(Into::into) != Some(self.window) {
            return;
        }
        self.prepare_preview(true, cx);
        let first = (self.scroll / CARD_STEP).floor() as usize;
        let fits = (self.row / CARD_STEP).ceil() as usize + 1;
        let start = first.saturating_sub(DECODE_AHEAD);
        let end = (first + fits + DECODE_AHEAD).min(shown.len());
        let start = start.min(end);
        let wanted: Vec<PathBuf> = shown[start..end]
            .iter()
            .filter_map(|index| self.items[*index].thumbnail.clone())
            .collect();

        // Kept up to a bound, so switching filters back shows cards at once.
        let evicted: Vec<PathBuf> = self
            .thumbs
            .keys()
            .filter(|path| !wanted.contains(*path))
            .take(self.thumbs.len().saturating_sub(THUMB_CACHE))
            .cloned()
            .collect();
        for path in evicted {
            // The preview window holds its own copy on its own atlas.
            if let Some(tile) = self.thumbs.remove(&path) {
                let _ = window.drop_image(tile);
            }
        }

        let recordings: Vec<HistoryItem> = shown[start..end]
            .iter()
            .map(|index| &self.items[*index])
            .filter(|item| {
                item.kind != Kind::Screenshot && !self.durations.contains_key(&item.bundle)
            })
            .cloned()
            .collect();
        for item in recordings {
            self.durations.insert(item.bundle.clone(), None);
            cx.spawn(async move |this, cx| {
                let bundle = item.bundle.clone();
                let seconds = cx
                    .background_executor()
                    .spawn(async move { recording_duration(&item) })
                    .await;
                this.update(cx, |view, cx| {
                    if seconds.is_some() {
                        view.durations.insert(bundle, seconds);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        for path in wanted {
            if self.thumbs.contains_key(&path) || !self.decoding.insert(path.clone()) {
                continue;
            }
            let generation = self.tile_generation;
            let cache_generation = tile_cache_generation();
            cx.spawn(async move |this, cx| {
                let source = path.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { load_thumbnail(&source, cache_generation) })
                    .await;
                this.update(cx, |view, cx| {
                    if generation != view.tile_generation {
                        return;
                    }
                    // A file that fails to decode stays marked, so it is not
                    // retried every frame.
                    match result {
                        TileLoad::Ready(image) => {
                            view.decoding.remove(&path);
                            view.thumbs.insert(path, image);
                            cx.notify();
                        }
                        TileLoad::Retry => {
                            view.decoding.remove(&path);
                            cx.notify();
                        }
                        TileLoad::Failed => {}
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pointer = Some(event.position);
        if self.press.is_none() {
            if self.follow_pointer(cx) {
                cx.notify();
            }
            return;
        }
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
        let slot = press.slot;
        let Some(item) = self.item_at(slot) else {
            return;
        };
        // A drag cannot wait: an editor open on the capture with a change it
        // has not written yet hands out nothing now and writes it, for the
        // next drag.
        if item.kind == Kind::Screenshot && !open_edits_written(&item.bundle, cx) {
            return;
        }
        let Some(file) = self.drag_file(&item) else {
            return;
        };
        if platform::begin_file_drag(window, &file) {
            tracing::info!(path = %file.display(), "capture history drag out");
        }
    }

    fn on_scroll(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        let limit = max_scroll(self.shown().len(), self.row);
        let gesture = matches!(event.delta, ScrollDelta::Pixels(_));
        self.pointer = Some(event.position);
        let delta = event.delta.pixel_delta(px(20.));
        let travel = f32::from(delta.x) + f32::from(delta.y);
        if gesture && event.touch_phase == TouchPhase::Started {
            self.coast = None;
            self.velocity = 0.;
            // Catch a spring back mid-way, so the row does not jump.
            if let Some(give) = self.spring_give() {
                self.overscroll = rubber_band_raw(give, self.row);
            }
            self.spring = None;
        }
        if !gesture {
            self.overscroll = 0.;
            self.spring = None;
            self.coast = None;
            self.scroll = (self.scroll - travel).clamp(0., limit);
            self.follow_pointer(cx);
            cx.notify();
            return;
        }
        let now = std::time::Instant::now();
        if let Some(last) = self.last_scroll {
            let frames = now.saturating_duration_since(last).as_secs_f32() * 60.;
            if frames > 0.05 && frames < 6. {
                self.velocity = self.velocity * 0.5 - travel / frames * 0.5;
            }
        }
        self.last_scroll = Some(now);
        // One position past either end becomes overscroll, so pushing back
        // unwinds the give before the row scrolls again.
        let wanted = self.scroll + self.overscroll - travel;
        if wanted < 0. {
            self.scroll = 0.;
            self.overscroll = wanted;
        } else if wanted > limit {
            self.scroll = limit;
            self.overscroll = wanted - limit;
        } else {
            self.scroll = wanted;
            self.overscroll = 0.;
        }
        if matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.last_scroll = None;
            if self.overscroll != 0. {
                self.spring = Some((
                    rubber_band(self.overscroll, self.row),
                    std::time::Instant::now(),
                ));
                self.overscroll = 0.;
            } else if self.velocity.abs() > COAST_STOP {
                self.coast = Some((self.velocity, now));
            }
            self.velocity = 0.;
        }
        self.follow_pointer(cx);
        cx.notify();
    }

    #[cfg(not(target_os = "macos"))]
    fn hide_inside(&mut self, cx: &mut Context<Self>) {
        self.popup = None;
        self.motion = Some((false, std::time::Instant::now()));
        cx.notify();
    }

    fn hiding(&self) -> bool {
        matches!(self.motion, Some((false, _)))
    }

    /// The band's offset above its rest place and its opacity for this frame
    /// of an in-window show or hide, and whether another frame is needed.
    fn content_pose(&mut self) -> (f32, f32, bool) {
        let Some((showing, started)) = self.motion else {
            return (0., 1., false);
        };
        let motion = if showing { SHOW } else { HIDE };
        let elapsed = started.elapsed().as_secs_f64() * 1000.;
        if showing && elapsed >= motion.duration_ms {
            self.motion = None;
            return (0., 1., false);
        }
        let (up, alpha) = band_pose(motion, showing, elapsed);
        (up as f32, alpha as f32, elapsed < motion.duration_ms)
    }

    /// The give still showing while the row springs back to rest.
    fn spring_give(&self) -> Option<f32> {
        let (from, started) = self.spring?;
        let elapsed = started.elapsed().as_secs_f64() * 1000.;
        let p = cubic_bezier(SPRING_BACK.curve, elapsed / SPRING_BACK.duration_ms) as f32;
        (elapsed < SPRING_BACK.duration_ms).then_some(from * (1. - p))
    }

    /// Advance the coast by the whole frames since its last step.
    fn step_coast(&mut self) -> bool {
        let Some((mut velocity, last)) = self.coast else {
            return false;
        };
        let frames = (last.elapsed().as_secs_f32() * 60.).floor() as u32;
        if frames == 0 {
            return true;
        }
        let limit = max_scroll(self.shown().len(), self.row);
        for _ in 0..frames {
            self.scroll += velocity;
            velocity *= COAST_DECAY;
        }
        let clamped = self.scroll.clamp(0., limit);
        let stopped = clamped != self.scroll || velocity.abs() < COAST_STOP;
        self.scroll = clamped;
        self.coast = (!stopped).then(|| {
            (
                velocity,
                last + std::time::Duration::from_secs_f32(frames as f32 / 60.),
            )
        });
        !stopped
    }

    fn slot_at(&self, position: Point<Pixels>) -> Option<usize> {
        let ring = OUTLINE + OUTLINE_GAP;
        let y = f32::from(position.y);
        if y < CARD_TOP - ring || y > CARD_TOP + CARD_H + ring {
            return None;
        }
        let x = f32::from(position.x) - SIDE_PAD + self.shown_scroll();
        let slot = (x / CARD_STEP).floor();
        let within = x - slot * CARD_STEP;
        (slot >= 0. && within <= CARD_W + ring && (slot as usize) < self.shown().len())
            .then_some(slot as usize)
    }

    /// Select the card the pointer has just entered, whether the pointer or
    /// the row moved. Returns whether the selection changed. Frozen while a
    /// menu or the Clear confirm is open, so they keep acting on their card.
    fn follow_pointer(&mut self, cx: &mut Context<Self>) -> bool {
        if self.popup.is_some() {
            return false;
        }
        let Some(pointer) = self.pointer else {
            return false;
        };
        let hovered = self.slot_at(pointer);
        if hovered == self.hovered {
            return false;
        }
        self.hovered = hovered;
        match hovered {
            Some(slot) if slot != self.selected => {
                self.selected = slot;
                if self.preview {
                    self.show_preview(cx);
                }
                self.prepare_drag(cx);
                true
            }
            _ => false,
        }
    }

    /// Where the row is drawn: the scroll, plus any rubber-band give.
    fn shown_scroll(&self) -> f32 {
        let give = self
            .spring_give()
            .unwrap_or_else(|| rubber_band(self.overscroll, self.row));
        self.scroll + give
    }

    fn menu_rows(&self, popup: Popup, cx: &App) -> Vec<Row> {
        match popup {
            Popup::More => {
                let mut rows = vec![Row::Header(tr::capture_history::keep_history())];
                rows.extend(Keep::ALL.into_iter().map(|keep| Row::Item {
                    label: keep.label(),
                    shortcut: None,
                    checked: keep == self.prefs.keep,
                    enabled: true,
                    action: Action::Keep(keep),
                }));
                rows.push(Row::Separator);
                rows.push(Row::Item {
                    label: tr::capture_history::clear_history(),
                    shortcut: None,
                    checked: false,
                    enabled: !self.items.is_empty(),
                    action: Action::ClearHistory,
                });
                rows
            }
            Popup::Item { slot, .. } => {
                let item = self.item_at(slot);
                let has_file = item.as_ref().is_some_and(|item| item.file().is_some());
                let mut rows = vec![Row::Item {
                    label: tr::capture_history::open_editor(),
                    shortcut: Some("E"),
                    checked: false,
                    enabled: true,
                    action: Action::OpenEditor,
                }];
                if pin_handler(cx).is_some() {
                    rows.push(Row::Item {
                        label: tr::capture_history::pin(),
                        shortcut: None,
                        checked: false,
                        enabled: item
                            .as_ref()
                            .is_some_and(|item| item.kind == Kind::Screenshot),
                        action: Action::Pin,
                    });
                }
                rows.extend([
                    Row::Item {
                        label: tr::capture_history::preview(),
                        shortcut: Some(tr::capture_history::space_key()),
                        checked: false,
                        enabled: true,
                        action: Action::Preview,
                    },
                    Row::Separator,
                    Row::Item {
                        label: tr::capture_history::copy(),
                        shortcut: Some(shortcut("⌘C", "Ctrl+C")),
                        checked: false,
                        enabled: has_file,
                        action: Action::Copy,
                    },
                    Row::Item {
                        label: tr::capture_history::get_link(),
                        shortcut: Some("L"),
                        checked: false,
                        enabled: true,
                        action: Action::GetLink,
                    },
                    Row::Item {
                        label: tr::capture_history::restore(),
                        shortcut: Some("↩"),
                        checked: false,
                        enabled: true,
                        action: Action::Restore,
                    },
                    Row::Separator,
                    Row::Item {
                        label: tr::capture_history::remove(),
                        shortcut: Some("⌫"),
                        checked: false,
                        enabled: true,
                        action: Action::Remove,
                    },
                ]);
                rows
            }
            Popup::ConfirmClear | Popup::ConfirmRemove { .. } => Vec::new(),
        }
    }

    fn render_menu(
        &self,
        popup: Popup,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.menu_rows(popup, cx);
        let palette = self.palette();
        let menu_h = menu_height(&rows);
        let (left, top) = match popup {
            Popup::More => (width - MENU_WIDTH - 24., 40.),
            Popup::Item { at, .. } => (at.0, at.1),
            Popup::ConfirmClear | Popup::ConfirmRemove { .. } => (0., 0.),
        };
        let left = left.clamp(8., (width - MENU_WIDTH - 8.).max(8.));
        let top = top.clamp(8., (height - menu_h - 8.).max(8.));
        div()
            .id("history-menu")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(MENU_WIDTH))
            .py(px(5.))
            .px(px(5.))
            .rounded(px(10.))
            .bg(rgba(palette.menu))
            .border_1()
            .border_color(rgba(palette.menu_border))
            .shadow_lg()
            .text_size(px(13.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .children(rows.into_iter().enumerate().map(|(index, row)| {
                match row {
                    Row::Header(label) => div()
                        .h(px(MENU_ROW))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .text_color(rgba(palette.menu_quiet))
                        .child(label)
                        .into_any_element(),
                    Row::Separator => div()
                        .my(px(4.))
                        .mx(px(10.))
                        .h(px(1.))
                        .bg(rgba(palette.separator))
                        .into_any_element(),
                    Row::Item {
                        label,
                        shortcut,
                        checked,
                        enabled,
                        action,
                    } => div()
                        .id(SharedString::from(format!("history-menu-{index}")))
                        .h(px(MENU_ROW))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(5.))
                        .text_color(if enabled {
                            rgba(palette.menu_text)
                        } else {
                            rgba(palette.menu_disabled)
                        })
                        .when(enabled, |row| {
                            row.cursor_pointer()
                                .hover(|row| row.bg(rgba(blue())).text_color(rgba(0xffffffff)))
                                .on_click(cx.listener(move |this, _, _, cx| this.run(action, cx)))
                        })
                        .child(div().w(px(12.)).when(checked, |mark| mark.child("✓")))
                        .child(div().flex_1().child(label))
                        .children(
                            shortcut
                                .map(|keys| div().text_color(rgba(palette.menu_quiet)).child(keys)),
                        )
                        .into_any_element(),
                }
            }))
            .into_any_element()
    }

    /// Clear History's confirm, or (with `remove`) one item's.
    fn render_confirm(
        &self,
        width: f32,
        height: f32,
        remove: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.palette();
        let button = |id: &'static str, label: &'static str, danger: bool| {
            div()
                .id(id)
                .flex_1()
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(rgba(palette.button))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(if danger {
                    palette.danger
                } else {
                    palette.menu_text
                }))
                .cursor_pointer()
                .hover(|button| button.bg(rgba(palette.button_pressed)))
                .child(label)
        };
        let (title, body, accept) = match remove {
            Some(_) => (
                tr::capture_history::remove_title(),
                tr::capture_history::remove_body(),
                tr::capture_history::remove_confirm(),
            ),
            None => (
                tr::capture_history::clear_title(),
                tr::capture_history::clear_body(),
                tr::capture_history::clear_all(),
            ),
        };
        // The capture's name gets a line of its own, cut in the middle when
        // long, so the title stays short and nothing else is cut off.
        let name: Option<SharedString> = remove.map(|slot| {
            self.item_at(slot)
                .map(|item| item.shown_name())
                .unwrap_or_default()
                .into()
        });
        let dialog_height = if remove.is_some() { 192. } else { 214. };
        let dont_ask = self.dont_ask;
        div()
            .absolute()
            .inset_0()
            .rounded(px(BAND_RADIUS))
            .bg(rgba(palette.scrim))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .absolute()
                    .left(px((width - 260.) / 2.))
                    .top(px(((height - dialog_height) / 2.).max(4.)))
                    .w(px(260.))
                    .px(px(18.))
                    .py(px(if remove.is_some() { 14. } else { 18. }))
                    .flex()
                    .flex_col()
                    .gap(px(if remove.is_some() { 6. } else { 8. }))
                    .rounded(px(14.))
                    .bg(rgba(palette.dialog))
                    .border_1()
                    .border_color(rgba(palette.menu_border))
                    .shadow_lg()
                    .text_color(rgba(palette.menu_text))
                    .child(img("icons/logo-mark.svg").size(px(if remove.is_some() {
                        36.
                    } else {
                        48.
                    })))
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(16.))
                            .font_weight(FontWeight::BOLD)
                            .child(title),
                    )
                    .when_some(name, |dialog, name| {
                        dialog.child(
                            div()
                                .id("history-remove-name")
                                .w_full()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .text_size(px(12.))
                                .line_height(px(15.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(name),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(15.))
                            .text_color(rgba(palette.dialog_body))
                            .child(body),
                    )
                    .when(remove.is_some(), |dialog| {
                        dialog.child(
                            div()
                                .id("history-remove-dont-ask")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(12.))
                                .cursor_pointer()
                                .child(
                                    div()
                                        .size(px(14.))
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(rgba(palette.menu_quiet))
                                        .when(dont_ask, |check| {
                                            check
                                                .bg(rgba(blue()))
                                                .border_color(rgba(blue()))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(10.))
                                                .text_color(rgba(0xffffffff))
                                                .child("✓")
                                        }),
                                )
                                .child(tr::capture_history::dont_ask())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dont_ask = !this.dont_ask;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        div()
                            .mt(px(6.))
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .child(
                                button("history-confirm-cancel", tr::common::cancel(), false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.popup = None;
                                        cx.notify();
                                    })),
                            )
                            .child(button("history-confirm-accept", accept, true).on_click(
                                cx.listener(move |this, _, _, cx| match remove {
                                    Some(slot) => this.confirm_remove(slot, cx),
                                    None => this.clear(cx),
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_pills(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        div()
            .flex()
            .flex_row()
            .justify_center()
            .gap(px(PILL_GAP))
            .children(Filter::ALL.into_iter().map(|filter| {
                let selected = filter == self.filter;
                div()
                    .id(SharedString::from(format!("history-filter-{filter:?}")))
                    .h(px(PILL_HEIGHT))
                    .px(px(PILL_PAD))
                    .flex()
                    .items_center()
                    .rounded(px(PILL_RADIUS))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .when(selected, |pill| {
                        pill.bg(rgba(blue())).text_color(rgba(0xffffffff))
                    })
                    .when(!selected, |pill| {
                        pill.bg(rgba(palette.pill_fill))
                            .text_color(rgba(palette.pill_text))
                            .hover(|pill| pill.bg(rgba(palette.pill_hover)))
                    })
                    .child(filter.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_filter(filter, cx)))
            }))
    }

    fn render_card(
        &self,
        slot: usize,
        item: &HistoryItem,
        x: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = slot == self.selected;
        let image = item
            .thumbnail
            .as_ref()
            .and_then(|path| self.thumbs.get(path))
            .cloned();
        let palette = self.palette();
        let surface = Hsla::from(rgba(palette.surface));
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
                        .size(px(28.))
                        .text_color(rgba(palette.placeholder)),
                )
                .into_any_element(),
        };
        let ring = OUTLINE + OUTLINE_GAP;
        let caption = div()
            .h(px(CAPTION_HEIGHT))
            .flex()
            .items_center()
            .text_size(px(12.))
            .text_color(rgba(if selected {
                palette.text
            } else {
                palette.caption
            }))
            .child(ago(self.now, item.created_millis).label());
        let duration = self
            .durations
            .get(&item.bundle)
            .copied()
            .flatten()
            .map(crate::recordings_overlay::format_duration);
        div()
            .absolute()
            .left(px(x - ring))
            .top(px(CARD_TOP - ring))
            .w(px(CARD_W + ring * 2.))
            .child(
                div()
                    .id(SharedString::from(format!("history-card-{slot}")))
                    .w(px(CARD_W + ring * 2.))
                    .h(px(CARD_H + ring * 2.))
                    .p(px(OUTLINE_GAP))
                    .rounded(px(OUTLINE_RADIUS))
                    .border(px(OUTLINE))
                    .border_color(if selected {
                        rgba(blue())
                    } else {
                        rgba(0x00000000)
                    })
                    .cursor_pointer()
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .rounded(px(CARD_RADIUS))
                            .bg(surface)
                            .shadow(vec![gpui::BoxShadow {
                                color: gpui::hsla(0., 0., 0., CARD_SHADOW_ALPHA),
                                offset: gpui::point(px(0.), px(2.)),
                                blur_radius: px(8.),
                                spread_radius: px(0.),
                                inset: false,
                            }])
                            .child(body)
                            .when(self.earlier_links.contains(&item.bundle), |card| {
                                let theme = if self.dark {
                                    crate::theme::Theme::dark()
                                } else {
                                    crate::theme::Theme::light()
                                };
                                card.child(
                                    div()
                                        .id(SharedString::from(format!("history-earlier-{slot}")))
                                        .absolute()
                                        .right(px(6.))
                                        .top(px(6.))
                                        .size(px(22.))
                                        .rounded_full()
                                        .bg(rgba(0x000000a6))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .path("icons/refresh-cw.svg")
                                                .size(px(12.))
                                                .text_color(rgba(0xffffffff)),
                                        )
                                        .tooltip(move |_, cx| {
                                            crate::ui::Tooltip::new(
                                                &theme,
                                                tr::screenshot_card::link_earlier(),
                                            )
                                            .view(cx)
                                        }),
                                )
                            })
                            .children(crate::streaming_mode::veil(CARD_RADIUS, surface))
                            .when(item.kind != Kind::Screenshot, |card| {
                                // A recording shows its length once read.
                                card.child(
                                    div()
                                        .absolute()
                                        .left(px(8.))
                                        .bottom(px(8.))
                                        .h(px(22.))
                                        .min_w(px(22.))
                                        .px(px(if duration.is_some() { 7. } else { 0. }))
                                        .rounded_full()
                                        .bg(rgba(0x000000a6))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(4.))
                                        .text_size(px(11.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgba(0xffffffff))
                                        .child(
                                            svg()
                                                .path("icons/play.svg")
                                                .size(px(10.))
                                                .text_color(rgba(0xffffffff)),
                                        )
                                        .children(duration.clone()),
                                )
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.popup = None;
                            this.select(slot, cx);
                            if event.click_count >= 2 {
                                this.press = None;
                                this.run(Action::OpenEditor, cx);
                                return;
                            }
                            this.press = Some(Press {
                                slot,
                                position: event.position,
                                dragged: false,
                            });
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.select(slot, cx);
                            this.popup = Some(Popup::Item {
                                slot,
                                at: (f32::from(event.position.x), f32::from(event.position.y)),
                            });
                            cx.notify();
                        }),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(CAPTION_TOP - CARD_TOP + ring))
                    .w(px(CARD_W + ring * 2.))
                    .flex()
                    .justify_center()
                    .child(caption),
            )
            .into_any_element()
    }

    /// What the keys do, once, along the bottom of the band. Each is also a
    /// button for the selected capture.
    fn render_keys(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let palette = self.palette();
        let (text, pill_fill, pill_text) = (palette.text, palette.pill_fill, palette.pill_text);
        // A Studio recording is a project, not a file to put on the clipboard.
        let has_file = self
            .selected_item()
            .is_some_and(|item| item.file().is_some());
        let keys: [(&'static str, &'static str, &'static str, Action); 4] = [
            (
                "history-key-bring-back",
                "↩",
                tr::capture_history::restore(),
                Action::Restore,
            ),
            (
                "history-key-copy",
                shortcut("⌘C", "Ctrl+C"),
                tr::capture_history::copy(),
                Action::Copy,
            ),
            (
                "history-key-edit",
                "E",
                tr::capture_history::open_editor(),
                Action::OpenEditor,
            ),
            (
                "history-key-link",
                "L",
                tr::capture_history::get_link(),
                Action::GetLink,
            ),
        ];
        div()
            .absolute()
            .left(px(SIDE_PAD))
            .top(px(KEY_ROW_TOP))
            .w(px((width - SIDE_PAD * 2.).max(0.)))
            .h(px(KEY_ROW_HEIGHT))
            .flex()
            .items_center()
            .gap(px(14.))
            .overflow_hidden()
            .text_size(px(11.))
            .text_color(rgba(palette.caption))
            .children(keys.into_iter().map(|(id, key, label, action)| {
                let enabled = action != Action::Copy || has_file;
                div()
                    .id(id)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .when(!enabled, |row| row.opacity(0.4))
                    .when(enabled, |row| {
                        row.cursor_pointer()
                            .hover(move |row| row.text_color(rgba(text)))
                    })
                    .child(
                        div()
                            .px(px(4.))
                            .h(px(16.))
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .bg(rgba(pill_fill))
                            .text_color(rgba(pill_text))
                            .child(key),
                    )
                    .child(label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if enabled {
                            this.run(action, cx);
                        }
                    }))
            }))
            .into_any_element()
    }

    fn render_empty(&self) -> AnyElement {
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(CARD_TOP))
            .h(px(CARD_H + 40.))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.))
            .text_color(rgba(self.palette().empty))
            .when(self.loaded, |empty| {
                empty.child(tr::capture_history::nothing_to_restore())
            })
            .into_any_element()
    }
}

impl Render for HistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        self.row = (width - SIDE_PAD * 2.).max(CARD_W);
        self.dark = matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        );
        let (dots, dots_hover) = (self.palette().dots, self.palette().button_hover);
        if self.spring.is_some() {
            if self.spring_give().is_some() {
                window.request_animation_frame();
                self.frames.keep_moving(cx);
            } else {
                self.spring = None;
            }
        }
        if self.coast.is_some() {
            if self.step_coast() {
                window.request_animation_frame();
                self.frames.keep_moving(cx);
            }
            self.follow_pointer(cx);
        }
        if self.spring.is_some() {
            self.follow_pointer(cx);
        }
        #[cfg(target_os = "macos")]
        if !self.painted {
            self.painted = true;
            window.on_next_frame(|_, _| mac::mark_painted());
        }
        let offset = self.shown_scroll();
        let (lift, opacity, moving) = self.content_pose();
        if moving {
            window.request_animation_frame();
            self.frames.keep_moving(cx);
        }

        let shown = self.shown();
        self.decode_around(&shown, window, cx);
        let cards: Vec<AnyElement> = shown
            .iter()
            .enumerate()
            .filter_map(|(slot, index)| {
                let x = SIDE_PAD + slot as f32 * CARD_STEP - offset;
                (x > -CARD_STEP && x < width + CARD_STEP).then(|| {
                    let item = self.items[*index].clone();
                    self.render_card(slot, &item, x, cx)
                })
            })
            .collect();
        let has_items = !shown.is_empty();
        let popup = self.popup;

        div()
            .id("capture-history")
            .track_focus(&self.focus)
            .key_context("CaptureHistory")
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .relative()
            .top(px(-lift))
            .opacity(opacity)
            .size_full()
            .overflow_hidden()
            .rounded(px(BAND_RADIUS))
            .bg(rgba(if self.material {
                self.palette().tint
            } else {
                self.palette().band
            }))
            .text_color(rgba(self.palette().text))
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.press = None;
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.popup.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(PILL_TOP))
                    .w(px(width))
                    .child(self.render_pills(cx)),
            )
            .child(
                div()
                    .id("history-more")
                    .absolute()
                    .right(px(19.))
                    .top(px(PILL_TOP))
                    .w(px(30.))
                    .h(px(PILL_HEIGHT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(3.))
                    .rounded(px(PILL_RADIUS))
                    .cursor_pointer()
                    .hover(move |button| button.bg(rgba(dots_hover)))
                    .children((0..3).map(move |_| div().size(px(4.)).rounded_full().bg(rgba(dots))))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.popup = match this.popup {
                            Some(Popup::More) => None,
                            _ => Some(Popup::More),
                        };
                        cx.notify();
                    })),
            )
            .when(has_items, |band| {
                band.children(cards).child(self.render_keys(width, cx))
            })
            .when(!has_items, |band| band.child(self.render_empty()))
            .when_some(popup, |band, popup| match popup {
                Popup::ConfirmClear => band.child(self.render_confirm(width, height, None, cx)),
                Popup::ConfirmRemove { slot } => {
                    band.child(self.render_confirm(width, height, Some(slot), cx))
                }
                _ => band.child(self.render_menu(popup, width, height, cx)),
            })
    }
}

/// `CAP_GPUI_AUTO_HISTORY=open,right,space,space,filter:screenshots,enter`:
/// drive the band from the real-app harness, one step every
/// `CAP_GPUI_AUTO_HISTORY_STEP_MS` (default 1200), since synthetic clicks do
/// not reach unprivileged sessions. Keys are the names the band handles, with
/// `cmd-` for the command modifier; `filter:<all|screenshots|recordings>`,
/// `keep:<json>`, `more`, `menu` (the selected card's), `confirm`, `clear`
/// and `wait` are extra.
#[cfg(debug_assertions)]
pub fn drive_from_env(cx: &mut App) {
    let Some(spec) = std::env::var("CAP_GPUI_AUTO_HISTORY")
        .ok()
        .filter(|spec| !spec.is_empty())
    else {
        return;
    };
    let step_ms = std::env::var("CAP_GPUI_AUTO_HISTORY_STEP_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1200);
    let steps: Vec<String> = spec
        .split(',')
        .map(|step| step.trim().to_string())
        .collect();
    cx.spawn(async move |cx| {
        for name in steps {
            cx.background_executor()
                .timer(Duration::from_millis(step_ms))
                .await;
            tracing::info!(step = %name, "capture history auto step");
            cx.update(|cx| {
                match name.as_str() {
                    "open" => return open(cx),
                    "close" => return close(cx),
                    "wait" => return,
                    _ => {}
                }
                let Some(handle) = band_window(cx) else {
                    tracing::warn!(step = %name, "capture history is not open");
                    return;
                };
                handle
                    .update(cx, |view, window, cx| {
                        let _ = window;
                        match name.as_str() {
                            "more" => view.popup = Some(Popup::More),
                            "menu" => {
                                let slot = view.selected;
                                let x = SIDE_PAD + slot as f32 * CARD_STEP - view.scroll;
                                view.popup = Some(Popup::Item {
                                    slot,
                                    at: (x + CARD_W / 2., CARD_TOP + 30.),
                                });
                            }
                            "confirm" => view.popup = Some(Popup::ConfirmClear),
                            "clear" => view.clear(cx),
                            other => {
                                if let Some(filter) = other.strip_prefix("filter:") {
                                    match filter {
                                        "screenshots" => view.set_filter(Filter::Screenshots, cx),
                                        "recordings" => view.set_filter(Filter::Recordings, cx),
                                        _ => view.set_filter(Filter::All, cx),
                                    }
                                } else if let Some(keep) =
                                    other.strip_prefix("keep:").and_then(Keep::from_json)
                                {
                                    view.run(Action::Keep(keep), cx);
                                } else if let Some(key) = other.strip_prefix("cmd-") {
                                    view.press_key(key, true, false, cx);
                                } else {
                                    view.press_key(other, false, false, cx);
                                }
                            }
                        }
                        cx.notify();
                    })
                    .ok();
            });
        }
    })
    .detach();
}

fn decode_capture(path: &Path) -> Option<image::DynamicImage> {
    let image = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    Some(if image.width() > 1600 || image.height() > 1000 {
        image.thumbnail(1600, 1000)
    } else {
        image
    })
}

struct TileCache {
    generation: u64,
    entries: VecDeque<(PathBuf, u128, Arc<RenderImage>)>,
}

static TILE_CACHE: Mutex<TileCache> = Mutex::new(TileCache {
    generation: 0,
    entries: VecDeque::new(),
});

enum TileLoad {
    Ready(Arc<RenderImage>),
    Retry,
    Failed,
}

fn tile_cache_generation() -> u64 {
    TILE_CACHE.lock().unwrap().generation
}

fn retain_cached_tiles(keep: impl Fn(&Path) -> bool) {
    let mut cache = TILE_CACHE.lock().unwrap();
    cache.generation = cache.generation.wrapping_add(1);
    cache.entries.retain(|(path, _, _)| keep(path));
}

fn load_thumbnail(path: &Path, generation: u64) -> TileLoad {
    let Some(version) = library::source_version(path) else {
        return TileLoad::Failed;
    };
    {
        let mut cache = TILE_CACHE.lock().unwrap();
        if cache.generation != generation {
            return TileLoad::Failed;
        }
        if let Some(i) = cache.entries.iter().position(|(p, _, _)| p == path) {
            let entry = cache.entries.remove(i).unwrap();
            if entry.1 == version {
                let image = entry.2.clone();
                cache.entries.push_front(entry);
                return TileLoad::Ready(image);
            }
        }
    }
    let Some(image) = decode_thumbnail(path) else {
        return TileLoad::Failed;
    };
    let current = library::source_version(path);
    if current != Some(version) {
        return if current.is_some() {
            TileLoad::Retry
        } else {
            TileLoad::Failed
        };
    }
    let mut cache = TILE_CACHE.lock().unwrap();
    if cache.generation == generation {
        cache.entries.retain(|(p, _, _)| p != path);
        cache
            .entries
            .push_front((path.to_owned(), version, image.clone()));
        cache.entries.truncate(THUMB_CACHE);
    }
    TileLoad::Ready(image)
}

/// A card's image, already cut to the card's shape, because a cover-fit
/// image draws past a card it doesn't match (a tall scrolling capture ran
/// over the caption). Only this stays decoded per card: the larger image
/// the Space preview shows is decoded for the preview alone.
fn decode_thumbnail(path: &Path) -> Option<Arc<RenderImage>> {
    Some(library::rgba_to_render_image(card_tile(&decode_capture(
        path,
    )?)))
}

fn decode_preview(path: &Path) -> Option<Arc<RenderImage>> {
    Some(library::rgba_to_render_image(
        decode_capture(path)?.into_rgba8(),
    ))
}

/// Where in a `width` x `height` capture its card tile is cut from.
fn tile_rect(width: u32, height: u32) -> (u32, u32, u32, u32) {
    let (width, height) = (width.max(1), height.max(1));
    let card = CARD_W / CARD_H;
    if width as f32 / height as f32 >= card {
        let w = ((height as f32 * card).round() as u32).clamp(1, width);
        ((width - w) / 2, 0, w, height)
    } else {
        let h = ((width as f32 / card).round() as u32).clamp(1, height);
        let y = if height > h * 2 { 0 } else { (height - h) / 2 };
        (0, y, width, h)
    }
}

/// The part of `image` a card shows, at twice the card's size: the centre,
/// as a cover fit would show it, except that a capture more than twice as
/// tall as the card's shape (a scrolling capture) shows its top.
fn card_tile(image: &image::DynamicImage) -> image::RgbaImage {
    use image::GenericImageView as _;
    let (x, y, w, h) = tile_rect(image.width(), image.height());
    // Sampled through a view: cropping first copied most of the capture
    // once more for every card.
    let width = (CARD_W * 2.) as u32;
    let height = (CARD_H * 2.) as u32;
    let filter = image::imageops::FilterType::Triangle;
    if let image::DynamicImage::ImageRgba8(rgba) = image
        && rgba.color_space() == image::metadata::Cicp::SRGB
    {
        return image::imageops::resize(&*rgba.view(x, y, w, h), width, height, filter);
    }
    image::imageops::resize(&*image.view(x, y, w, h), width, height, filter)
}

/// The band's native material and its show and hide, which move the whole
/// window (material included) rather than what gpui draws inside it.
#[cfg(target_os = "macos")]
mod mac {
    use std::{cell::Cell, time::Instant};

    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
        NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowOrderingMode,
    };
    use objc2_foundation::{MainThreadMarker, NSRect};

    use super::{HIDE_LEAD_MS, Motion, band_pose};

    /// `NSVisualEffectMaterial::Popover`: of every material, the closest to
    /// the reference over the same page (within a few levels at both
    /// sampled points).
    const MATERIAL: isize = 6;

    thread_local! {
        /// Bumped by each show or hide, so a hide stops a show still running.
        static RUN: Cell<u64> = const { Cell::new(0) };
        /// Where the band rests, captured once a show places it.
        static REST: Cell<Option<NSRect>> = const { Cell::new(None) };
        /// Set once gpui has presented the band's first frame, so the show
        /// never starts on an empty window.
        static PAINTED: Cell<bool> = const { Cell::new(false) };
    }

    pub fn reset_painted() {
        PAINTED.with(|painted| painted.set(false));
    }

    pub fn mark_painted() {
        PAINTED.with(|painted| painted.set(true));
    }

    fn material() -> isize {
        if cfg!(debug_assertions)
            && let Some(kind) = std::env::var("CAP_GPUI_CAPTURE_HISTORY_MATERIAL")
                .ok()
                .and_then(|value| value.parse().ok())
        {
            return kind;
        }
        MATERIAL
    }

    pub fn install_material(ns_window: &NSWindow, radius: f64) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(content) = ns_window.contentView() else {
            return false;
        };
        content.setWantsLayer(true);
        unsafe {
            let layer: *mut AnyObject = msg_send![&*content, layer];
            if !layer.is_null() {
                let _: () = msg_send![layer, setCornerRadius: radius];
                let _: () = msg_send![layer, setMasksToBounds: true];
            }
        }
        let effect = NSVisualEffectView::initWithFrame(mtm.alloc(), content.bounds());
        effect.setMaterial(NSVisualEffectMaterial(material()));
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::Active);
        effect.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        // No appearance of its own: it follows the system, light or dark.
        content.addSubview_positioned_relativeTo(&effect, NSWindowOrderingMode::Below, None);
        true
    }

    pub fn set_alpha(ns_window: &NSWindow, alpha: f64) {
        // `platform::set_window_alpha` keeps windows at least 45% opaque.
        let _: () = unsafe { msg_send![ns_window, setAlphaValue: alpha] };
    }

    /// Moves the window and sets its opacity on the fitted curve, every few
    /// milliseconds. The frame changes without a redisplay: a forced redraw
    /// of the whole window on each step is what drops frames. Runs on the
    /// main thread with no gpui borrow held: moving the window calls back
    /// into gpui.
    pub async fn animate(
        ns_window: &Retained<NSWindow>,
        motion: Motion,
        showing: bool,
        cx: &mut gpui::AsyncApp,
    ) {
        let run = RUN.with(|run| {
            run.set(run.get() + 1);
            run.get()
        });
        if showing {
            let waited = Instant::now();
            while !PAINTED.with(Cell::get) && waited.elapsed().as_millis() < 300 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(4))
                    .await;
            }
        }
        let rest = if showing {
            let frame = ns_window.frame();
            REST.with(|rest| rest.set(Some(frame)));
            frame
        } else {
            REST.with(Cell::get).unwrap_or_else(|| ns_window.frame())
        };
        let lead = if showing { 0. } else { HIDE_LEAD_MS };
        let started = Instant::now();
        loop {
            if RUN.with(Cell::get) != run {
                return;
            }
            let elapsed = started.elapsed().as_secs_f64() * 1000. + lead;
            let (up, alpha) = band_pose(motion, showing, elapsed);
            let mut frame = rest;
            // AppKit's y grows upwards.
            frame.origin.y += up;
            ns_window.setFrame_display(frame, false);
            set_alpha(ns_window, alpha);
            if elapsed >= motion.duration_ms {
                return;
            }
            cx.background_executor()
                .timer(std::time::Duration::from_millis(2))
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: f64 = 60. * 60. * 1000.;

    #[cfg(target_os = "linux")]
    #[test]
    fn drag_copies_are_whole_private_files_that_stay_after_a_drag() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().file_name().unwrap().to_string_lossy().into_owned();
        let bundle = dir.path().join(format!("{key}.cap"));
        std::fs::create_dir_all(&bundle).unwrap();
        let file = bundle.join("original.png");
        let bytes = vec![7u8; 256 * 1024];
        std::fs::write(&file, &bytes).unwrap();
        let copy = named_drag_copy(&bundle, &file).unwrap();
        let again = named_drag_copy(&bundle, &file).unwrap();
        let root = crate::linux_private_temp::root().unwrap();
        let folder = copy.parent().unwrap().to_path_buf();
        let listed: Vec<_> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        let (read, root_mode) = (
            std::fs::read(&copy).ok(),
            std::fs::metadata(&root).map(|meta| meta.permissions().mode() & 0o777),
        );
        drop_drag_copies(&bundle);
        assert!(copy.is_absolute() && copy.starts_with(&root), "{}", copy.display());
        assert!(!copy.starts_with(std::env::temp_dir()));
        assert_eq!(copy.file_name().unwrap().to_string_lossy(), drag_out_name(&bundle, &file));
        assert_eq!(again, copy, "a later drag hands out the same file");
        assert_eq!(read.as_deref(), Some(&bytes[..]), "the copy is whole and still there");
        assert_eq!(root_mode.unwrap(), 0o700);
        assert_eq!(listed.len(), 1, "no partial copies left beside it: {listed:?}");
        assert!(!folder.exists());
    }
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
            name: name.to_string(),
        }
    }

    fn names(items: &[HistoryItem]) -> Vec<String> {
        items
            .iter()
            .map(|item| {
                item.bundle
                    .file_stem()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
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
                vec![
                    "shot-1h",
                    "instant-5h",
                    "studio-30h",
                    "shot-100h",
                    "shot-500h",
                ],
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
        let edge = vec![
            item(Kind::Screenshot, "edge", 24.),
            item(Kind::Screenshot, "past", 24.001),
        ];
        assert_eq!(names(&visible(edge, &prefs, NOW)), ["edge"]);
    }

    #[test]
    fn clear_hides_everything_before_it_and_keeps_later_captures() {
        let prefs = Prefs {
            keep: Keep::OneMonth,
            cleared_at: Some(NOW - 3. * HOUR),
            hidden: Vec::new(),
            skip_remove_confirm: false,
        };
        assert_eq!(names(&visible(sample(), &prefs, NOW)), ["shot-1h"]);
    }

    #[test]
    fn a_clear_older_than_the_window_changes_nothing() {
        let prefs = Prefs {
            keep: Keep::OneDay,
            cleared_at: Some(NOW - 1000. * HOUR),
            hidden: Vec::new(),
            skip_remove_confirm: false,
        };
        assert_eq!(
            names(&visible(sample(), &prefs, NOW)),
            ["shot-1h", "instant-5h"]
        );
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
    fn restore_last_takes_the_newest_item_the_band_would_show() {
        let prefs = Prefs::default();
        let newest = |prefs: &Prefs| match latest(sample(), prefs, NOW) {
            Restorable::Item(item) => names(&[item]),
            other => panic!("expected an item, got {other:?}"),
        };
        assert_eq!(newest(&prefs), ["shot-1h"]);

        let hidden = vec![PathBuf::from("/lib/shot-1h.cap")];
        let prefs = Prefs { hidden, ..prefs };
        assert_eq!(newest(&prefs), ["instant-5h"]);
    }

    #[test]
    fn restore_last_says_disabled_or_empty() {
        let never = Prefs {
            keep: Keep::Never,
            ..Prefs::default()
        };
        assert_eq!(latest(sample(), &never, NOW), Restorable::Disabled);
        assert_eq!(latest(Vec::new(), &never, NOW), Restorable::Disabled);

        let cleared = Prefs {
            cleared_at: Some(NOW),
            ..Prefs::default()
        };
        assert_eq!(latest(sample(), &cleared, NOW), Restorable::Empty);
        assert_eq!(
            latest(Vec::new(), &Prefs::default(), NOW),
            Restorable::Empty
        );

        let only_old = vec![item(Kind::Screenshot, "shot-500h", 500.)];
        assert_eq!(latest(only_old, &Prefs::default(), NOW), Restorable::Empty);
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
            [
                "shot-1h",
                "instant-5h",
                "studio-30h",
                "shot-100h",
                "shot-500h"
            ]
        );
        assert_eq!(
            pick(Filter::Screenshots),
            ["shot-1h", "shot-100h", "shot-500h"]
        );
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
    fn hidden_items_do_not_use_up_the_cap() {
        let many: Vec<_> = (0..MAX_ITEMS + 1)
            .map(|index| item(Kind::Screenshot, &format!("s{index}"), index as f64 * 0.01))
            .collect();
        let hidden: Vec<PathBuf> = many[..MAX_ITEMS]
            .iter()
            .map(|item| item.bundle.clone())
            .collect();
        let prefs = Prefs {
            hidden,
            ..Prefs::default()
        };
        assert_eq!(
            names(&visible(many, &prefs, NOW)),
            [format!("s{MAX_ITEMS}")]
        );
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
    fn the_row_scrolls_only_to_keep_the_selection_in_view() {
        let row = 7. * CARD_STEP;
        assert_eq!(scroll_to_show(0., 3, row), 0.);
        assert_eq!(scroll_to_show(0., 7, row), 7. * CARD_STEP + CARD_W - row);
        assert_eq!(scroll_to_show(900., 2, row), 2. * CARD_STEP);
        assert_eq!(max_scroll(0, row), 0.);
        assert_eq!(max_scroll(5, row), 0.);
        assert_eq!(max_scroll(10, row), 9. * CARD_STEP + CARD_W - row);
    }

    #[test]
    fn the_row_gives_stiffly_past_its_ends_and_the_give_inverts() {
        let row = 1810.;
        assert_eq!(rubber_band(0., row), 0.);
        // The reference gave about 39 to 61 pt for a 625 px push.
        let give = rubber_band(-625., row);
        assert!((-61.0..=-35.).contains(&give), "{give}");
        assert!(rubber_band(625., row) > 0.);
        for shown in [-50., -5., 5., 40.] {
            assert!((rubber_band(rubber_band_raw(shown, row), row) - shown).abs() < 0.01);
        }
    }

    #[test]
    fn dark_keeps_the_measured_values_and_light_mirrors_them() {
        assert_eq!(DARK.band, 0x141414ff);
        assert_eq!(DARK.pill_fill, 0xffffff19);
        assert_eq!(DARK.pill_text, 0xffffffa3);
        assert_eq!(DARK.caption, 0xffffff70);
        assert_eq!(DARK.dots, 0xffffff8c);
        assert_eq!(DARK.tint, 0x00000011);
        // Light uses black at the same strength wherever dark uses white.
        for (dark, light) in [
            (DARK.pill_fill, LIGHT.pill_fill),
            (DARK.pill_text, LIGHT.pill_text),
            (DARK.caption, LIGHT.caption),
        ] {
            assert_eq!(dark >> 8, 0xffffff);
            assert_eq!(light >> 8, 0);
            assert_eq!(dark & 0xff, light & 0xff);
        }
        assert_eq!(LIGHT.band, 0xedece7ff);
    }

    #[test]
    fn a_coast_runs_about_half_a_second() {
        // About 7.3 frames' worth of the release speed, nearly all of it in
        // the first 30 frames (0.5 s).
        let total = coast_distance(10.);
        assert!((total - 83.3).abs() < 0.5, "{total}");
        let mut v = 10.;
        let mut moved = 0.;
        for _ in 0..30 {
            moved += v;
            v *= COAST_DECAY;
        }
        assert!(moved / total > 0.97);
    }

    #[test]
    fn show_and_hide_follow_the_fitted_curves() {
        assert_eq!(band_pose(SHOW, true, 0.), (SHOW.distance, 0.));
        assert_eq!(band_pose(SHOW, true, SHOW.duration_ms), (0., 1.));
        assert_eq!(band_pose(HIDE, false, 0.), (0., 1.));
        let (up, alpha) = band_pose(HIDE, false, HIDE.duration_ms);
        assert!((up - HIDE.distance).abs() < 1e-6 && alpha.abs() < 1e-6);
        // Reference frames: progress about 0.24, 0.59 and 0.90 at 27, 77 and
        // 144 ms into the show.
        for (ms, p) in [(27., 0.24), (77., 0.59), (144., 0.90)] {
            let (_, alpha) = band_pose(SHOW, true, ms);
            assert!((alpha - p).abs() < 0.04, "{ms} ms: {alpha}");
        }
        for u in [0., 0.25, 0.5, 0.75, 1.] {
            assert!((cubic_bezier((0., 0., 1., 1.), u) - u).abs() < 1e-5);
        }
        // The hide's lead is one 60 Hz frame: the band has barely moved.
        let (up, alpha) = band_pose(HIDE, false, HIDE_LEAD_MS);
        assert!((HIDE_LEAD_MS - 16.67).abs() < 0.01);
        assert!(
            up > 0. && up < 0.15 * HIDE.distance && alpha > 0.85,
            "{up} {alpha}"
        );
    }

    #[test]
    fn captions_count_up_in_whole_steps() {
        let minute = 60_000.;
        assert_eq!(ago(NOW, NOW), Ago::JustNow);
        assert_eq!(ago(NOW, NOW + 5. * minute), Ago::JustNow);
        assert_eq!(ago(NOW, NOW - 59_000.), Ago::JustNow);
        assert_eq!(ago(NOW, NOW - 7. * minute), Ago::Minutes(7));
        assert_eq!(ago(NOW, NOW - 59. * minute), Ago::Minutes(59));
        assert_eq!(ago(NOW, NOW - 60. * minute), Ago::Hours(1));
        assert_eq!(ago(NOW, NOW - 23.9 * HOUR), Ago::Hours(23));
        assert_eq!(ago(NOW, NOW - 30. * HOUR), Ago::Yesterday);
        assert_eq!(ago(NOW, NOW - 72. * HOUR), Ago::Days(3));
        assert_eq!(Ago::Minutes(7).label(), "7 minutes ago");
        assert_eq!(Ago::Minutes(1).label(), "1 minute ago");
        assert_eq!(Ago::Hours(2).label(), "2 hours ago");
        assert_eq!(Ago::Days(3).label(), "3 days ago");
    }

    #[test]
    fn the_band_sits_inset_along_the_top() {
        let display = Frame {
            x: 1920.,
            y: 0.,
            width: 1512.,
            height: 982.,
        };
        assert_eq!(
            band_frame(display),
            Frame {
                x: 1960.,
                y: 40.,
                width: 1432.,
                height: 240.,
            }
        );
    }

    #[test]
    fn the_band_stays_centred_and_capped_on_an_ultrawide() {
        let display = Frame {
            x: 0.,
            y: 0.,
            width: 5120.,
            height: 1440.,
        };
        assert_eq!(
            band_frame(display),
            Frame {
                x: 1640.,
                y: 40.,
                width: 1840.,
                height: 240.,
            }
        );
        let full_hd = Frame {
            x: 0.,
            y: 0.,
            width: 1920.,
            height: 1080.,
        };
        assert_eq!(band_frame(full_hd).x, 40.);
        assert_eq!(band_frame(full_hd).width, 1840.);
    }

    #[test]
    fn a_dragged_screenshot_goes_out_under_its_saved_name() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Mi TV (Area) 2026-12-04 11.28 PM.cap");
        std::fs::create_dir_all(&bundle).unwrap();
        crate::screenshot_output::capture_config()
            .write(&bundle)
            .unwrap();
        let original = bundle.join("original.png");
        std::fs::write(&original, b"original").unwrap();
        std::fs::write(
            crate::screenshot_canvas::output::edited_path(&bundle),
            b"edited",
        )
        .unwrap();
        let shot = HistoryItem {
            kind: Kind::Screenshot,
            bundle,
            path: original,
            created_millis: NOW,
            thumbnail: None,
            name: "Mi TV (Area) 2026-12-04 11.28 PM".into(),
        };
        let file = make_drag_copy(&shot).unwrap();
        assert_eq!(
            file.file_name().unwrap().to_string_lossy(),
            crate::screenshot_output::drag_out_file_name(&shot.bundle, "png")
        );
        assert!(
            !file
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains("Mi TV")
        );
        assert_ne!(file.file_name().unwrap(), "edited.png");
        assert_eq!(std::fs::read(&file).unwrap(), b"edited");
    }

    #[test]
    fn racing_drag_copies_only_ever_show_a_whole_image() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join(format!("race-{}.cap", std::process::id()));
        std::fs::create_dir_all(&bundle).unwrap();
        let original = bundle.join("original.png");
        let image = vec![7u8; 4 << 20];
        std::fs::write(&original, &image).unwrap();
        let shot = HistoryItem {
            kind: Kind::Screenshot,
            bundle,
            path: original,
            created_millis: NOW,
            thumbnail: None,
            name: "Race".into(),
        };
        let named = make_drag_copy(&shot).unwrap();
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let shot = shot.clone();
                std::thread::spawn(move || make_drag_copy(&shot).unwrap())
            })
            .collect();
        for _ in 0..50 {
            assert_eq!(std::fs::metadata(&named).unwrap().len(), image.len() as u64);
        }
        for writer in writers {
            assert_eq!(writer.join().unwrap(), named);
        }
        assert_eq!(std::fs::read(&named).unwrap(), image);
        let left: Vec<_> = std::fs::read_dir(named.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(left, vec![named.file_name().unwrap().to_owned()]);
        std::fs::remove_dir_all(named.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_preview_keeps_the_image_shape_and_centres_it() {
        let display = Frame {
            x: 0.,
            y: 0.,
            width: 1000.,
            height: 1000.,
        };
        let frame = preview_frame(display, 2000., 1000.);
        assert_eq!((frame.width, frame.height), (800., 400.));
        assert_eq!((frame.x, frame.y), (100., 300.));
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
        assert_eq!(
            prefs.hidden,
            [PathBuf::from("/a.cap"), PathBuf::from("/b.cap")]
        );
        assert!(!prefs.skip_remove_confirm);
        let skip = serde_json::json!({ "skipRemoveConfirm": true });
        assert!(Prefs::from_section(skip.as_object().unwrap()).skip_remove_confirm);

        let future = serde_json::json!({ "keep": "forever" });
        assert_eq!(
            Prefs::from_section(future.as_object().unwrap()).keep,
            Keep::ThreeDays
        );
        assert_eq!(Prefs::from_section(&Map::new()), Prefs::default());
    }

    #[gpui::test]
    fn get_link_never_hands_out_a_screenshot_link_by_itself(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir_all(&bundle).unwrap();
        let original = bundle.join("original.png");
        std::fs::write(&original, b"original").unwrap();
        // Shared before a redaction: the saved link shows the original.
        std::fs::write(
            bundle.join("recording-meta.json"),
            r#"{"platform":"MacOS","pretty_name":"Shot","sharing":{"id":"old","link":"https://cap.link/old"},"display":{"path":"original.png","fps":0,"start_time":0.0}}"#,
        )
        .unwrap();
        std::fs::write(
            crate::screenshot_canvas::output::edited_path(&bundle),
            b"edited",
        )
        .unwrap();
        let shot = HistoryItem {
            kind: Kind::Screenshot,
            bundle: bundle.clone(),
            path: original,
            created_millis: NOW,
            thumbnail: None,
            name: "Shot".into(),
        };
        let handed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|cx| {
            let handed = handed.clone();
            set_link_handler(
                move |item, _| handed.borrow_mut().push(item.bundle.clone()),
                cx,
            );
            get_link(&shot, cx);
        });
        assert_eq!(*handed.borrow(), vec![bundle]);
        assert!(cx.read_from_clipboard().is_none());
    }

    fn screenshot_item(dir: &Path, name: &str) -> HistoryItem {
        let bundle = dir.join(format!("{name}.cap"));
        std::fs::create_dir_all(&bundle).unwrap();
        crate::screenshot_output::capture_config()
            .write(&bundle)
            .unwrap();
        let original = bundle.join("original.png");
        std::fs::write(&original, b"original").unwrap();
        HistoryItem {
            kind: Kind::Screenshot,
            bundle,
            path: original,
            created_millis: NOW,
            thumbnail: None,
            name: name.into(),
        }
    }

    /// A copy held back by an editor open on its capture and then a copy of
    /// another: the later click goes out at once, the held one runs once the
    /// editor has written, behind it in line, and never starts a write.
    #[gpui::test]
    fn a_copy_waiting_for_an_open_editor_yields_to_a_later_copy(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let held = screenshot_item(dir.path(), "Held");
        let later = screenshot_item(dir.path(), "Later");
        crate::screenshot_canvas::stale_edit::editor_open(&held.bundle, true);
        let ran = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let writes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        for item in [held.clone(), later] {
            let (ran, writes) = (ran.clone(), writes.clone());
            cx.update(|cx| {
                copy_when_ready(item, cx, move |item, claimed, cx| {
                    let name = item.name.clone();
                    ran.borrow_mut().push((name.clone(), claimed));
                    let current = move || crate::screenshot_output::clipboard::is_latest(claimed);
                    copy_with(item, current, cx, move |_, _, _| {
                        writes.borrow_mut().push(name);
                        gpui::Task::ready(Ok(()))
                    });
                })
            });
        }
        assert_eq!(ran.borrow().len(), 1, "the later copy goes out at once");
        cx.run_until_parked();
        crate::screenshot_canvas::stale_edit::editor_open(&held.bundle, false);
        let ran = ran.borrow();
        let [(first, later_claim), (second, held_claim)] = ran.as_slice() else {
            panic!("both copies run: {ran:?}");
        };
        assert_eq!((first.as_str(), second.as_str()), ("Later", "Held"));
        assert!(held_claim < later_claim);
        assert!(
            !writes.borrow().iter().any(|name| name == "Held"),
            "the held copy never starts a write"
        );
    }

    /// A Recent Copy reads its file before it writes; a copy made meanwhile
    /// (a card's, say) is newer, so the Recent one's write does not go.
    #[gpui::test]
    fn a_recent_copy_yields_to_a_copy_made_while_it_reads(cx: &mut gpui::TestAppContext) {
        use std::cell::{Cell, RefCell};
        use std::rc::Rc;

        let dir = tempfile::tempdir().unwrap();
        let shot = screenshot_item(dir.path(), "Shot");
        let latest = Rc::new(Cell::new(1));
        let current = {
            let latest = latest.clone();
            move || latest.get() == 1
        };
        let pending = Rc::new(RefCell::new(None::<Box<dyn FnOnce() -> bool>>));
        cx.update(|cx| {
            let pending = pending.clone();
            copy_with(&shot, current, cx, move |_, current, _| {
                *pending.borrow_mut() = Some(current);
                gpui::Task::ready(Ok(()))
            });
        });
        let current = pending.borrow_mut().take().expect("the screenshot is read");
        latest.set(2);
        assert!(!current(), "a newer copy took over while the file was read");
    }

    /// A drag goes out only when the open editor has already answered that
    /// what it shows is on disk; an answer still to come, or a no, holds it.
    #[test]
    fn a_drag_waits_until_an_open_editor_has_written() {
        assert!(edits_on_disk(None), "no editor open");
        let (done, written) = tokio::sync::oneshot::channel();
        let _ = done.send(true);
        assert!(edits_on_disk(Some(written)), "already on disk");
        let (_pending, written) = tokio::sync::oneshot::channel::<bool>();
        assert!(!edits_on_disk(Some(written)), "a write still on its way");
        let (done, written) = tokio::sync::oneshot::channel();
        let _ = done.send(false);
        assert!(!edits_on_disk(Some(written)), "the editor cannot write now");
    }

    #[gpui::test]
    fn a_drag_goes_out_with_no_editor_open(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| assert!(open_edits_written(Path::new("/nowhere/Shot.cap"), cx)));
    }

    #[test]
    fn copy_and_drag_use_the_edited_screenshot() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir_all(&bundle).unwrap();
        crate::screenshot_output::capture_config()
            .write(&bundle)
            .unwrap();
        let original = bundle.join("original.png");
        std::fs::write(&original, b"original").unwrap();
        let shot = HistoryItem {
            kind: Kind::Screenshot,
            bundle: bundle.clone(),
            path: original.clone(),
            created_millis: NOW,
            thumbnail: None,
            name: "Shot".into(),
        };
        assert_eq!(shot.file(), Some(original));
        let edited = crate::screenshot_canvas::output::edited_path(&bundle);
        std::fs::write(&edited, b"edited").unwrap();
        assert_eq!(shot.file(), Some(edited));
    }

    #[test]
    fn only_files_another_app_can_open_drag_out() {
        let shot = item(Kind::Screenshot, "shot", 1.);
        assert_eq!(shot.file(), Some(shot.path.clone()));
        assert_eq!(item(Kind::Studio, "studio", 1.).file(), None);
        assert_eq!(item(Kind::Instant, "missing", 1.).file(), None);
    }

    #[test]
    fn removals_saved_out_of_order_both_stick() {
        let path = std::env::temp_dir().join(format!(
            "cap-history-store-{}.json",
            crate::store::new_uuid_v4()
        ));
        std::fs::write(&path, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(path.clone()));
        let in_window = sample();
        let first = Path::new("/lib/shot-1h.cap");
        let second = Path::new("/lib/studio-30h.cap");
        // The view hid `first` then `second`; the saves land the other way round.
        assert!(save_hidden(second, &in_window));
        assert!(save_hidden(first, &in_window));
        let saved = Prefs::load().hidden;
        crate::store::set_test_tauri_store_path(None);
        let _ = std::fs::remove_file(&path);
        assert_eq!(saved.len(), 2);
        assert!(saved.contains(&first.to_path_buf()));
        assert!(saved.contains(&second.to_path_buf()));
    }

    #[test]
    fn reset_warning_dialogs_brings_the_remove_confirm_back() {
        let path = std::env::temp_dir().join(format!(
            "cap-history-store-{}.json",
            crate::store::new_uuid_v4()
        ));
        std::fs::write(&path, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(path.clone()));
        assert!(set_skip_remove_confirm(true));
        let skipped = Prefs::load().skip_remove_confirm;
        assert!(reset_warning_dialogs());
        let after = Prefs::load();
        crate::store::set_test_tauri_store_path(None);
        let _ = std::fs::remove_file(&path);
        assert!(skipped);
        assert!(!after.skip_remove_confirm);
        assert_eq!(after.keep, Keep::ThreeDays);
    }

    #[test]
    fn english_strings_read_as_written() {
        let pairs: &[(&str, &str)] = &[
            (tr::capture_history::all(), "All"),
            (tr::capture_history::screenshots(), "Screenshots"),
            (tr::capture_history::recordings(), "Recordings"),
            (tr::capture_history::restore(), "Bring back"),
            (
                disabled_message(),
                "Recent captures is off. Turn it on in Settings.",
            ),
            (tr::capture_history::keep_history(), "Keep captures for"),
            (tr::capture_history::clear_history(), "Clear Recent…"),
            (tr::capture_history::clear_title(), "Clear recent captures?"),
            (
                tr::capture_history::clear_body(),
                "Your screenshots and recordings stay in your library.",
            ),
            (tr::capture_history::clear_all(), "Clear all"),
            (tr::capture_history::open_editor(), "Edit"),
            (tr::capture_history::pin(), "Pin"),
            (tr::capture_history::preview(), "Preview"),
            (tr::capture_history::space_key(), "Space"),
            (tr::capture_history::copy(), "Copy"),
            (tr::capture_history::get_link(), "Get link"),
            (tr::capture_history::remove(), "Remove from Recent"),
            (
                tr::capture_history::nothing_to_restore(),
                "Nothing yet. New captures show up here.",
            ),
            (
                tr::capture_history::remove_body(),
                "It stays in your library.",
            ),
            (tr::capture_history::remove_confirm(), "Remove"),
            (tr::capture_history::dont_ask(), "Don't ask again"),
            (tr::capture_history::just_now(), "Just now"),
            (tr::capture_history::yesterday(), "Yesterday"),
            (tr::capture_history::tray_item(), "Recent captures…"),
            (
                tr::capture_history::shortcut_label(),
                "Open recent captures",
            ),
            (
                tr::capture_history::shortcut_effect(),
                "open your recent screenshots and recordings",
            ),
            (
                tr::capture_history::shortcut_sentence(),
                "Open your recent screenshots and recordings.",
            ),
            (tr::settings::capture_history::title(), "Recent captures"),
            (
                tr::settings::capture_history::keep_label(),
                "Keep captures for",
            ),
            (
                tr::settings::capture_history::keep_description(),
                "Find them under Recent captures in the menu bar.",
            ),
            (
                tr::settings::capture_history::keep_description_tray(),
                "Find them under Recent captures in the tray menu.",
            ),
            (tr::settings::capture_history::other_title(), "Other"),
            (
                tr::settings::capture_history::reset_warnings(),
                "Show every “Don't ask again” question again",
            ),
        ];
        for (translated, literal) in pairs {
            assert_eq!(translated, literal);
        }
        assert_eq!(tr::capture_history::remove_title(), "Remove from Recent?");
        let labels: Vec<_> = Keep::ALL.iter().map(|keep| keep.label()).collect();
        assert_eq!(labels, ["Off", "1 day", "3 days", "1 week", "1 month"]);
    }

    #[test]
    fn card_tiles_fit_the_card_and_show_a_tall_capture_from_the_top() {
        let tall = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(400, 3000, |_, y| {
            if y < 200 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        }));
        let tile = card_tile(&tall);
        assert_eq!(
            tile.dimensions(),
            ((CARD_W * 2.) as u32, (CARD_H * 2.) as u32)
        );
        assert_eq!(tile.get_pixel(tile.width() / 2, 4)[0], 255);

        for (width, height) in [(1600, 1000), (370, 260), (1000, 1000), (3000, 40), (1, 1)] {
            let image = image::DynamicImage::new_rgba8(width, height);
            let tile = card_tile(&image);
            assert_eq!(
                (tile.width(), tile.height()),
                ((CARD_W * 2.) as u32, (CARD_H * 2.) as u32),
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn card_tiles_match_the_dynamic_view_for_small_and_grayscale_images() {
        use image::GenericImageView as _;

        for mut input in [
            image::DynamicImage::new_rgb8(17, 23),
            image::DynamicImage::new_rgba8(23, 17),
            image::DynamicImage::ImageLuma16(image::ImageBuffer::from_fn(31, 19, |x, y| {
                image::Luma([(x * 2000 + y * 13) as u16])
            })),
        ] {
            input.set_transfer_function(image::metadata::CicpTransferCharacteristics::Linear);
            let (x, y, w, h) = tile_rect(input.width(), input.height());
            let expected = image::imageops::resize(
                &*input.view(x, y, w, h),
                (CARD_W * 2.) as u32,
                (CARD_H * 2.) as u32,
                image::imageops::FilterType::Triangle,
            );
            let tile = card_tile(&input);
            assert_eq!(tile.color_space(), expected.color_space());
            assert!(tile == expected);
        }
    }

    #[gpui::test]
    fn cached_thumbnails_validate_sources_and_respect_retention_changes(
        cx: &mut gpui::TestAppContext,
    ) {
        let load = |path: &Path| match load_thumbnail(path, tile_cache_generation()) {
            TileLoad::Ready(image) => image,
            _ => panic!("expected decoded tile"),
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.png");
        image::RgbaImage::new(8, 8).save(&path).unwrap();
        let first = load(&path);
        assert!(Arc::ptr_eq(&first, &load(&path)));
        let time = path.metadata().unwrap().modified().unwrap();
        image::RgbaImage::new(128, 128).save(&path).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let updated = load(&path);
        assert!(!Arc::ptr_eq(&first, &updated));
        let stale_gen = tile_cache_generation();
        retain_cached_tiles(|p| p != path);
        assert!(matches!(load_thumbnail(&path, stale_gen), TileLoad::Failed));
        let reloaded = load(&path);
        assert!(!Arc::ptr_eq(&updated, &reloaded));
        for i in 0..THUMB_CACHE {
            let extra = dir.path().join(format!("{i}.png"));
            image::RgbaImage::new(4, 4).save(&extra).unwrap();
            load(&extra);
        }
        assert!(!Arc::ptr_eq(&reloaded, &load(&path)));

        let queued = tile_cache_generation();
        crate::store::set_test_tauri_store_path(Some(dir.path().to_owned()));
        cx.update(|cx| assert!(!set_keep(Keep::Never, cx)));
        assert_eq!(tile_cache_generation(), queued);

        let store = dir.path().join("store.json");
        std::fs::write(&store, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(store));
        for policy in [Keep::OneDay, Keep::Never] {
            let tile = load(&path);
            let queued = tile_cache_generation();
            cx.update(|cx| assert!(set_keep(policy, cx)));
            assert_eq!(keep(), policy);
            assert!(TILE_CACHE.lock().unwrap().entries.is_empty());
            assert!(matches!(load_thumbnail(&path, queued), TileLoad::Failed));
            assert_eq!(Arc::strong_count(&tile), 1);
        }
        crate::store::set_test_tauri_store_path(None);
    }

    #[test]
    #[ignore = "manual capture history benchmark"]
    fn benchmark_history_card_tile() {
        use image::GenericImageView as _;

        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/main-window-expanded.png");
        let image = decode_capture(&path).unwrap();
        for input in [
            image::DynamicImage::ImageRgb8(image.to_rgb8()),
            image::DynamicImage::ImageRgba8(image.into_rgba8()),
        ] {
            let (x, y, w, h) = tile_rect(input.width(), input.height());
            let expected = image::imageops::resize(
                &*input.view(x, y, w, h),
                (CARD_W * 2.) as u32,
                (CARD_H * 2.) as u32,
                image::imageops::FilterType::Triangle,
            );
            let mut samples = Vec::new();
            for _ in 0..21 {
                let start = std::time::Instant::now();
                let tile = card_tile(&input);
                samples.push(start.elapsed().as_micros());
                assert!(tile == expected);
            }
            samples.sort_unstable();
            eprintln!("history {:?} {} us", input.color(), samples[10]);
        }
    }

    #[test]
    fn card_tiles_match_a_crop_then_resize() {
        let pattern = |x: u32, y: u32| [(x * 7 + y * 3) as u8, (x * y) as u8, (x ^ y) as u8];
        let rgb = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(1600, 900, |x, y| {
            image::Rgb(pattern(x, y))
        }));
        let rgba = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(900, 1600, |x, y| {
            let [r, g, b] = pattern(x, y);
            image::Rgba([r, g, b, (x % 256) as u8])
        }));
        for image in [&rgb, &rgba] {
            let (x, y, w, h) = tile_rect(image.width(), image.height());
            let cropped = image
                .crop_imm(x, y, w, h)
                .resize_exact(
                    (CARD_W * 2.) as u32,
                    (CARD_H * 2.) as u32,
                    image::imageops::FilterType::Triangle,
                )
                .to_rgba8();
            assert!(card_tile(image) == cropped);
        }
    }

    /// Two captures with the same folder name in different places: each
    /// one's drag copy is its own, and dropping one's copies keeps the other's.
    /// A folder an earlier version kept under the capture's name is never
    /// handed out or written to, so the age sweep clears it.
    #[test]
    fn same_named_captures_keep_their_own_drag_copies() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store.json");
        std::fs::write(&store, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(store));
        let name = format!("Shot-{}.cap", std::process::id());
        let first = dir.path().join("a").join(&name);
        let second = dir.path().join("b").join(&name);
        for (bundle, bytes) in [(&first, b"first"), (&second, b"other")] {
            std::fs::create_dir_all(bundle).unwrap();
            std::fs::write(bundle.join("edited.png"), bytes).unwrap();
        }
        let earlier = drag_dir().unwrap().join(&name);
        let earlier_copy = earlier.join(drag_out_name(&first, &first.join("edited.png")));
        std::fs::create_dir_all(&earlier).unwrap();
        std::fs::write(&earlier_copy, b"stale").unwrap();

        let first_copy = named_drag_copy(&first, &first.join("edited.png")).unwrap();
        let second_copy = named_drag_copy(&second, &second.join("edited.png")).unwrap();
        assert_ne!(first_copy, second_copy);
        assert_eq!(std::fs::read(&first_copy).unwrap(), b"first");
        assert_eq!(std::fs::read(&second_copy).unwrap(), b"other");
        assert!(!first_copy.starts_with(&earlier) && !second_copy.starts_with(&earlier));
        assert_eq!(std::fs::read(&earlier_copy).unwrap(), b"stale");

        drop_drag_copies(&first);
        assert!(!first_copy.exists());
        assert_eq!(std::fs::read(&second_copy).unwrap(), b"other");
        drop_drag_copies(&second);
        std::fs::remove_dir_all(&earlier).unwrap();
        crate::store::set_test_tauri_store_path(None);
    }
}
