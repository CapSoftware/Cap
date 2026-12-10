//! Cap's tray on Linux: a StatusNotifierItem with a dbusmenu menu, shown by
//! Plasma, Ubuntu's GNOME (AppIndicator) and waybar. GNOME without the
//! AppIndicator extension has no tray host; there the item waits for one and
//! the main window stays the way into Cap.
//!
//! Same seam as `windows.rs`: the bus side only reports which row was
//! clicked, and a foreground task runs it through [`handle_item`] with a
//! clean borrow. The rows are [`current_menu_entries`], so they match macOS
//! and Windows by construction.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Duration;

use cap_utils::linux_status_item::{
    Activation, ItemStatus, MenuRow, StatusIcon, StatusItem, StatusItemEvent, StatusItemState,
    TrayHost,
};
use gpui::{App, Global};

use super::{
    Accelerator, Entry, IconState, PreviousItem, TrayItem, capture_running, current_menu_entries,
    handle_item, icon_state, scan_previous, tooltip,
};
use crate::{
    hotkeys,
    i18n::tr,
    main_window::Mode,
    session::{Phase, RecordingSession},
};

const ITEM_ID: &str = "cap";
const ICON_SIZES: [u32; 6] = [16, 22, 24, 32, 48, 64];

/// What a row does: a shared tray row, or Pause, which only Linux puts in
/// the menu because a recording that keeps the capture clean has no bar.
#[derive(Clone, Debug, PartialEq)]
enum Action {
    Tray(TrayItem),
    TogglePause,
}

static ICONS: LazyLock<[Vec<StatusIcon>; 3]> = LazyLock::new(|| {
    [IconState::Idle, IconState::Recording, IconState::Paused]
        .map(|state| status_icons(icon_png(state)))
});

fn icons(state: IconState) -> Vec<StatusIcon> {
    let index = match state {
        IconState::Idle => 0,
        IconState::Recording => 1,
        IconState::Paused => 2,
    };
    ICONS[index].clone()
}

/// The Windows set: full-colour tiles that read on light and dark panels.
/// StatusNotifier hosts draw pixmaps as they are, so a black macOS template
/// would vanish on a dark panel.
fn icon_png(state: IconState) -> &'static [u8] {
    match state {
        IconState::Idle => include_bytes!("../../assets/tray/tray-default-icon.png"),
        IconState::Recording => {
            include_bytes!("../../assets/tray/tray-icon-windows-recording.png")
        }
        IconState::Paused => include_bytes!("../../assets/tray/tray-icon-windows-paused.png"),
    }
}

fn status_icons(png: &[u8]) -> Vec<StatusIcon> {
    let Ok(image) = image::load_from_memory(png) else {
        tracing::warn!("could not decode a tray icon");
        return Vec::new();
    };
    ICON_SIZES
        .iter()
        .filter_map(|&size| {
            let scaled = image
                .resize_exact(size, size, image::imageops::FilterType::Lanczos3)
                .into_rgba8();
            StatusIcon::from_rgba(size, size, scaled.as_raw()).ok()
        })
        .collect()
}

struct Open {
    item: Arc<StatusItem>,
    updates: tokio::sync::watch::Sender<StatusItemState>,
    worker: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct RecordingHosts {
    session: Option<u64>,
    generation: u64,
    pending: bool,
    original: Vec<String>,
    registered: Vec<String>,
}

impl RecordingHosts {
    fn update(&mut self, active: bool, session: u64) -> Option<u64> {
        if self.session.is_some() == active {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.session = active.then_some(session);
        self.original.clear();
        if active {
            self.original.clone_from(&self.registered);
        }
        self.pending = active && self.original.is_empty();
        self.pending.then_some(self.generation)
    }

    fn registration(&mut self, session: u64, owners: Vec<String>) {
        self.registered = owners;
        if self.session.is_some() {
            self.session = Some(session);
        }
        if self.pending && self.original.is_empty() {
            self.original.clone_from(&self.registered);
        }
    }

    fn finish_snapshot(&mut self, generation: u64, mut owners: Vec<String>) {
        if !self.pending || self.generation != generation {
            return;
        }
        if !self.original.is_empty() {
            owners.retain(|owner| self.original.contains(owner));
        }
        self.original = owners;
        self.pending = false;
    }

    fn allows(&self, session: u64, sender: &str) -> bool {
        self.session.is_none_or(|pinned| {
            !self.pending
                && pinned == session
                && self.original.iter().any(|host| host == sender)
                && self.registered.iter().any(|host| host == sender)
        })
    }
}

struct Tray {
    recording_hosts: RecordingHosts,
    link_review: bool,
    open: Option<Open>,
    opening: bool,
    /// Step-asides that came while an open was in progress: told once that
    /// open has settled and its item, if any, is off the bus.
    closing: Vec<flume::Sender<()>>,
    /// Bumped whenever the item opens or closes, so an open that lands after
    /// Settings hid the icon is closed again.
    session: u64,
    visible: bool,
    /// The recording Stop control has its own item up; Cap's steps aside.
    aside: bool,
    /// Whether a host shows the item; None until the bus has answered.
    host_shown: Option<bool>,
    ids: HashMap<String, i32>,
    /// The ids handed out for the menu being built.
    used: HashSet<i32>,
    next_id: i32,
    actions: HashMap<i32, Action>,
    mode: Mode,
    recording: bool,
    paused: bool,
    notes_recording: bool,
    previous_generation: u64,
    meeting_title: Option<String>,
}

impl Global for Tray {}

fn sync_recording_hosts(cx: &mut App) {
    let tray = cx.global_mut::<Tray>();
    let Some(generation) = tray
        .recording_hosts
        .update(tray.recording || tray.notes_recording, tray.session)
    else {
        return;
    };
    if tray.host_shown == Some(false) {
        tray.recording_hosts.finish_snapshot(generation, Vec::new());
        return;
    }
    // The icon may be hidden or still opening. Only owners present at
    // recording start can gain controls when the icon appears later.
    let snapshot =
        gpui_tokio::Tokio::spawn(cx, cap_utils::linux_status_item::current_panel_owners());
    cx.spawn(async move |cx| {
        let owners = snapshot.await.unwrap_or_default();
        cx.update(|cx| {
            cx.global_mut::<Tray>()
                .recording_hosts
                .finish_snapshot(generation, owners);
        });
    })
    .detach();
}

impl Tray {
    fn new(mode: Mode) -> Self {
        Self {
            recording_hosts: RecordingHosts::default(),
            link_review: false,
            open: None,
            opening: false,
            closing: Vec::new(),
            session: 0,
            visible: false,
            aside: false,
            host_shown: None,
            ids: HashMap::new(),
            used: HashSet::new(),
            next_id: 1,
            actions: HashMap::new(),
            mode,
            recording: false,
            paused: false,
            notes_recording: false,
            previous_generation: 0,
            meeting_title: None,
        }
    }
}

pub fn init(cx: &mut App) {
    if cx.has_global::<Tray>() {
        return;
    }
    cx.set_global(Tray::new(Mode::from_store()));
    let (requests, received) = flume::unbounded::<AsideRequest>();
    let _ = ASIDE.set(requests);
    cx.spawn(async move |cx| {
        while let Ok(request) = received.recv_async().await {
            cx.update(|cx| step_aside(request, cx));
        }
    })
    .detach();
    set_visible(
        !crate::store::GeneralSettings::load().hide_menu_bar_icon,
        cx,
    );
    refresh_previous(cx);
}

/// A login launch hid the main window; the tray has not yet said whether a
/// host shows Cap's icon.
static LOGIN_HIDDEN: AtomicBool = AtomicBool::new(false);
/// Whether a tray host shows Cap's icon, for code that has no `App`.
static HOST_SHOWS_ICON: AtomicBool = AtomicBool::new(false);

/// How long a login launch waits for a panel that starts after Cap.
const LOGIN_HOST_GRACE: Duration = Duration::from_secs(5);
/// A tray that never starts or never answers still gives the window back.
const LOGIN_DEADLINE: Duration = Duration::from_secs(8);

/// Called by a login launch before the main window is first drawn. Returns
/// whether it should start hidden: not when the tray is switched off, since
/// then nothing would bring Cap back. The tray shows the window again when
/// no host shows its icon, or when it has not said so by the deadline.
pub fn start_hidden_at_login(cx: &mut App) -> bool {
    // X11: gpui maps every window as it opens, so hiding it now would flash
    // it at login. A Wayland window hidden before its first frame never shows.
    if !crate::app_windows::uses_wayland()
        || crate::store::GeneralSettings::load().hide_menu_bar_icon
    {
        return false;
    }
    LOGIN_HIDDEN.store(true, Ordering::Release);
    tracing::info!("launched at login; main window hidden until a tray shows Cap");
    cx.spawn(async move |cx| {
        cx.background_executor().timer(LOGIN_DEADLINE).await;
        cx.update(|cx| reveal_after_login("the tray did not answer", cx));
    })
    .detach();
    true
}

fn host_shows_icon() -> bool {
    HOST_SHOWS_ICON.load(Ordering::Acquire)
}

/// Whether a login launch starts in the background here: Wayland, with a
/// tray showing Cap's icon. Settings words "Open at login" by it.
pub fn login_starts_in_background() -> bool {
    crate::app_windows::uses_wayland() && host_shows_icon()
}

/// Anything that shows the main window takes over from a pending login
/// reveal, so the reveal never reopens a window the user has since closed.
pub fn login_window_shown() {
    LOGIN_HIDDEN.store(false, Ordering::Release);
}

fn reveal_after_login(reason: &str, cx: &mut App) {
    if !LOGIN_HIDDEN.swap(false, Ordering::AcqRel) {
        return;
    }
    // A recording started during the wait (a shortcut, say) owns the screen:
    // showing the window now would ask a clean capture for its controls,
    // which pauses or stops it.
    if RecordingSession::global(cx).read(cx).phase != Phase::Idle {
        tracing::info!(
            reason,
            "a recording started during the login wait; the main window stays hidden"
        );
        return;
    }
    tracing::info!(reason, "showing the main window after a login launch");
    crate::app_windows::show_main_window(cx);
}

fn login_host_changed(host: TrayHost, cx: &mut App) {
    if !LOGIN_HIDDEN.load(Ordering::Acquire) {
        return;
    }
    match host {
        TrayHost::Shown => {
            LOGIN_HIDDEN.store(false, Ordering::Release);
            tracing::info!("launched at login; a tray shows Cap, so the window stays hidden");
        }
        // At login the panel or its tray extension can start after Cap, so
        // a missing watcher gets the same grace as a silent one.
        TrayHost::NoWatcher | TrayHost::NoHost => {
            let reason = if host == TrayHost::NoWatcher {
                "no tray on this desktop"
            } else {
                "no tray showed Cap"
            };
            cx.spawn(async move |cx| {
                cx.background_executor().timer(LOGIN_HOST_GRACE).await;
                cx.update(|cx| {
                    if !host_shows_icon() {
                        reveal_after_login(reason, cx);
                    }
                });
            })
            .detach();
        }
    }
}

/// `(aside, done)`: done is told once the item is gone from the bus.
type AsideRequest = (bool, Option<flume::Sender<()>>);

static ASIDE: OnceLock<flume::Sender<AsideRequest>> = OnceLock::new();

/// While the recording Stop control (`hotkeys::run_tray_stop`) has its own
/// item up, it is the one Cap icon: Cap's item leaves the bus before that
/// item opens and comes back once it closes, so a tray never shows two Cap
/// icons and a host's click always reaches the control.
pub struct StepAside(());

impl StepAside {
    /// Waits, at most two seconds, for Cap's item to leave the bus. Removal
    /// itself is bounded by the item's one second unlist wait; the deadline
    /// only matters with a host that stops answering, and the Stop control
    /// still has to appear then.
    pub async fn begin() -> Self {
        if let Some(requests) = ASIDE.get() {
            let (done, gone) = flume::bounded(1);
            if requests.send((true, Some(done))).is_ok()
                && tokio::time::timeout(Duration::from_secs(2), gone.recv_async())
                    .await
                    .is_err()
            {
                tracing::warn!("Cap's tray item had not left the bus before the Stop control");
            }
        }
        Self(())
    }
}

impl Drop for StepAside {
    fn drop(&mut self) {
        if let Some(requests) = ASIDE.get() {
            let _ = requests.send((false, None));
        }
    }
}

fn step_aside((aside, done): AsideRequest, cx: &mut App) {
    let tray = cx.global_mut::<Tray>();
    tray.aside = aside;
    tracing::info!(
        aside,
        "tray item steps aside for the recording Stop control"
    );
    if aside {
        close_with(done, cx);
    } else if tray.visible {
        reopen(cx);
    }
}

/// Opens the item once the tray has dropped the Stop item, so it never
/// lists both.
fn reopen(cx: &mut App) {
    let gone = gpui_tokio::Tokio::spawn(
        cx,
        cap_utils::linux_status_item::wait_until_unlisted(STOP_ITEM_ID),
    );
    cx.spawn(async move |cx| {
        let _ = gone.await;
        cx.update(|cx| {
            let tray = cx.global::<Tray>();
            if tray.visible && !tray.aside {
                open(cx);
            }
        });
    })
    .detach();
}

/// The Id `cap_utils::linux_recording_stop` gives the recording Stop item.
const STOP_ITEM_ID: &str = "cap-recording-stop";

/// Whether a tray host shows Cap's icon: Some(false) on a desktop with no
/// tray (plain GNOME), None before the bus has answered or with the icon off.
pub fn host_shown(cx: &App) -> Option<bool> {
    cx.try_global::<Tray>()
        .filter(|tray| tray.visible)
        .and_then(|tray| tray.host_shown)
}

pub fn set_visible(visible: bool, cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    tray.visible = visible;
    if visible && !tray.aside {
        open(cx);
    } else {
        if !visible {
            HOST_SHOWS_ICON.store(false, Ordering::Release);
        }
        close(cx);
    }
}

fn open(cx: &mut App) {
    let tray = cx.global_mut::<Tray>();
    if tray.open.is_some() || tray.opening {
        return;
    }
    tray.opening = true;
    tray.session = tray.session.wrapping_add(1);
    let session = tray.session;
    let state = snapshot(cx);
    let opened = gpui_tokio::Tokio::spawn(cx, StatusItem::open(ITEM_ID, state));
    cx.spawn(async move |cx| {
        let result = opened
            .await
            .unwrap_or_else(|error| Err(format!("The tray task failed: {error}")));
        cx.update(|cx| {
            let tray = cx.global_mut::<Tray>();
            tray.opening = false;
            let waiting = std::mem::take(&mut tray.closing);
            let item = match result {
                Ok(item) => Arc::new(item),
                Err(error) => {
                    tell(waiting);
                    tracing::warn!("the tray is not available: {error}");
                    cx.global_mut::<Tray>().host_shown = Some(false);
                    HOST_SHOWS_ICON.store(false, Ordering::Release);
                    reveal_after_login("the tray could not open", cx);
                    cx.refresh_windows();
                    return;
                }
            };
            let tray = cx.global::<Tray>();
            let wanted = tray.visible && !tray.aside;
            if tray.session != session || !wanted {
                close_item(item, None, waiting, cx);
                // Turned off and on again while this open was pending: the
                // icon is still wanted, so open a fresh item.
                if wanted {
                    reopen(cx);
                }
                return;
            }
            tell(waiting);
            let events = item.events();
            let (updates, mut latest) = tokio::sync::watch::channel(snapshot(cx));
            let worker_item = item.clone();
            let worker = gpui_tokio::Tokio::handle(cx).spawn(async move {
                while latest.changed().await.is_ok() {
                    let state = latest.borrow_and_update().clone();
                    if let Err(error) = worker_item.update(state).await {
                        tracing::warn!("{error}");
                    }
                }
            });
            let tray = cx.global_mut::<Tray>();
            tray.open = Some(Open {
                item,
                updates,
                worker,
            });
            tray.recording_hosts.registration(session, Vec::new());
            tracing::info!("tray item open");
            cx.spawn(async move |cx| {
                while let Ok(event) = events.recv_async().await {
                    let live = cx.update(|cx| {
                        let live = cx
                            .try_global::<Tray>()
                            .is_some_and(|tray| tray.session == session && tray.open.is_some());
                        if live {
                            handle_event(event, cx);
                        }
                        live
                    });
                    if !live {
                        break;
                    }
                }
            })
            .detach();
            push(cx);
        });
    })
    .detach();
}

fn close(cx: &mut App) {
    close_with(None, cx);
}

fn close_with(done: Option<flume::Sender<()>>, cx: &mut App) {
    let tray = cx.global_mut::<Tray>();
    tray.session = tray.session.wrapping_add(1);
    tray.host_shown = None;
    tray.recording_hosts.registration(tray.session, Vec::new());
    let Some(Open {
        item,
        updates,
        worker,
    }) = tray.open.take()
    else {
        // An open still in progress may list its item any moment; the step
        // aside waits until that open has settled and closed it again.
        match done {
            Some(done) if tray.opening => tray.closing.push(done),
            done => tell(done),
        }
        return;
    };
    drop(updates);
    close_item(item, Some(worker), done.into_iter().collect(), cx);
    tracing::info!("tray item removed");
}

/// Closes the item's connection once its update worker has let go of it, so
/// the host drops the icon at once. The worker is stopped, not awaited: an
/// update still in flight would hold the item past `StepAside`'s deadline.
fn close_item(
    item: Arc<StatusItem>,
    worker: Option<tokio::task::JoinHandle<()>>,
    done: Vec<flume::Sender<()>>,
    cx: &App,
) {
    gpui_tokio::Tokio::handle(cx).spawn(async move {
        if let Some(worker) = worker {
            worker.abort();
            let _ = worker.await;
        }
        match Arc::try_unwrap(item) {
            Ok(item) => {
                if let Err(error) = item.close().await {
                    tracing::warn!("{error}");
                }
            }
            Err(item) => drop(item),
        }
        tell(done);
    });
}

fn tell(done: impl IntoIterator<Item = flume::Sender<()>>) {
    for done in done {
        let _ = done.send(());
    }
}

fn handle_event(event: StatusItemEvent, cx: &mut App) {
    let tray = cx.global::<Tray>();
    if let StatusItemEvent::Clicked { host, .. } | StatusItemEvent::Activated { host, .. } = &event
        && (!tray.recording_hosts.allows(tray.session, host)
            || (tray.recording || tray.notes_recording)
                && !tray
                    .open
                    .as_ref()
                    .is_some_and(|open| open.item.has_registered_host(host)))
    {
        return;
    }
    match event {
        StatusItemEvent::Clicked { id, .. } => {
            let action = cx.global::<Tray>().actions.get(&id).cloned();
            match action {
                Some(Action::Tray(item)) => handle_item(item, cx),
                Some(Action::TogglePause) => {
                    tracing::info!("tray pause toggled");
                    RecordingSession::global(cx).update(cx, |session, cx| session.toggle_pause(cx));
                }
                None => tracing::warn!(id, "tray click with no row behind it"),
            }
        }
        // A host that ignores ItemIsMenu calls Activate on a left click.
        StatusItemEvent::Activated {
            kind: Activation::Primary,
            ..
        } if !hidden_recording(cx) => handle_item(TrayItem::OpenCap, cx),
        StatusItemEvent::Activated { kind, .. } => {
            tracing::debug!(?kind, "tray activation ignored");
        }
        StatusItemEvent::HostChanged { host, owners } => {
            let shown = host == TrayHost::Shown;
            HOST_SHOWS_ICON.store(shown, Ordering::Release);
            login_host_changed(host, cx);
            let tray = cx.global_mut::<Tray>();
            tray.recording_hosts.registration(tray.session, owners);
            if tray.host_shown != Some(shown) {
                tray.host_shown = Some(shown);
                if shown {
                    tracing::info!("a tray host shows Cap's icon");
                } else {
                    tracing::info!(
                        "no StatusNotifier host shows Cap's tray; the main window is the way in"
                    );
                }
                cx.refresh_windows();
            }
        }
    }
}

/// A recording that keeps the capture clean hides every Cap window, so a row
/// that opens one would put it in the video.
fn hidden_recording(cx: &App) -> bool {
    crate::app_windows::clean_capture_owned(cx)
}

fn push(cx: &mut App) {
    if cx.global::<Tray>().open.is_none() {
        return;
    }
    let state = snapshot(cx);
    if let Some(open) = &cx.global::<Tray>().open {
        open.updates.send_replace(state);
    }
}

impl Tray {
    /// A row's id, the same for the same key across rebuilds. A key seen
    /// twice in one menu (one action in two places) gets a second id, so
    /// every row the host is sent stays distinct.
    fn id_for(&mut self, key: String) -> i32 {
        let mut key = key;
        loop {
            let id = match self.ids.get(&key) {
                Some(id) => *id,
                None => {
                    let id = self.next_id;
                    self.next_id += 1;
                    self.ids.insert(key.clone(), id);
                    id
                }
            };
            if self.used.insert(id) {
                return id;
            }
            key.push('+');
        }
    }
}

pub(crate) fn set_link_review(pending: bool, cx: &mut App) {
    if cx.has_global::<Tray>() {
        cx.global_mut::<Tray>().link_review = pending;
        push(cx);
    }
}

fn snapshot(cx: &mut App) -> StatusItemState {
    let (mode, recording, paused, notes_recording, meeting) = {
        let tray = cx.global::<Tray>();
        (
            tray.mode,
            tray.recording,
            tray.paused,
            tray.notes_recording,
            tray.meeting_title.clone(),
        )
    };
    let entries = fold_notes(fold_sections(menu_entries(mode, cx)));
    let pause = pause_row(paused, cx);
    let state = icon_state(recording, paused, notes_recording);
    let tray = cx.global_mut::<Tray>();
    let mut actions = HashMap::new();
    tray.used.clear();
    let mut menu = rows(&entries, "", tray, &mut actions);
    if let Some((title, enabled, accelerator)) = pause {
        let id = tray.id_for("pause".into());
        actions.insert(id, Action::TogglePause);
        let row = MenuRow::Item {
            id,
            label: title.into(),
            enabled,
            icon_png: None,
            shortcut: accelerator.map(shortcut_keys),
            children: Vec::new(),
        };
        let stop = menu.iter().position(|row| {
            matches!(row, MenuRow::Item { id, .. }
                if actions.get(id) == Some(&Action::Tray(TrayItem::StopRecording)))
        });
        menu.insert(stop.map_or(0, |index| index + 1), row);
    }
    if tray.link_review {
        let index = menu
            .iter()
            .position(|row| matches!(row, MenuRow::Separator { .. }))
            .unwrap_or(menu.len());
        menu.insert(
            index,
            MenuRow::Item {
                id: tray.id_for("link-review".into()),
                label: format!("{}  ·  Cap --review-stop", tr::main::link_stop::title()),
                enabled: false,
                icon_png: None,
                shortcut: None,
                children: Vec::new(),
            },
        );
    }
    tray.actions = actions;
    StatusItemState {
        title: "Cap".into(),
        tooltip_title: tooltip(mode, state, meeting.as_deref()),
        tooltip_body: String::new(),
        icon: icons(state),
        status: if state == IconState::Idle {
            ItemStatus::Active
        } else {
            // Plasma keeps an item that needs attention out of the overflow,
            // so the recording control stays one click away.
            ItemStatus::NeedsAttention
        },
        item_is_menu: true,
        menu,
    }
}

/// GNOME's panel draws menu rows about 37 px tall and does not scroll a
/// menu, so the macOS menu with its sections inline ran past the bottom of a
/// 1080p screen and Quit could not be reached. On Linux each section
/// (Screenshot, Record, Pins, Recent) becomes a submenu under its heading.
fn fold_sections(entries: Vec<Entry>) -> Vec<Entry> {
    let ends_section = |entry: &Entry| {
        matches!(
            entry,
            Entry::Separator
                | Entry::SectionHeader { .. }
                | Entry::Item {
                    item: Some(TrayItem::ViewAllRecordings | TrayItem::ViewAllScreenshots),
                    ..
                }
        )
    };
    let mut out = Vec::with_capacity(entries.len());
    let mut entries = entries.into_iter().peekable();
    while let Some(entry) = entries.next() {
        let Entry::SectionHeader { title } = entry else {
            out.push(entry);
            continue;
        };
        let mut items = Vec::new();
        while let Some(next) = entries.next_if(|next| !ends_section(next)) {
            items.push(next);
        }
        // A heading with nothing under it has nothing to open.
        if !items.is_empty() {
            out.push(Entry::Submenu {
                title,
                enabled: true,
                items,
                icon: None,
            });
        }
    }
    out
}

/// The Notes rows (start a note, new note, open Notes, the next meeting) go
/// under one "Notes" row on Linux, in their macOS order, so the whole menu
/// fits a 1366x768 GNOME screen with room for the recording rows.
fn fold_notes(entries: Vec<Entry>) -> Vec<Entry> {
    let is_notes_row = |entry: &Entry| match entry {
        Entry::Item {
            item:
                Some(
                    TrayItem::MeetingToggle
                    | TrayItem::MeetingNewNote
                    | TrayItem::MeetingOpenNotes
                    | TrayItem::MeetingEvent(_),
                ),
            ..
        } => true,
        // The next meeting without an event to open is a plain label.
        Entry::Item { item: None, .. } => true,
        _ => false,
    };
    let Some(start) = entries.iter().position(|entry| {
        matches!(
            entry,
            Entry::Item {
                item: Some(TrayItem::MeetingToggle | TrayItem::MeetingNewNote),
                ..
            }
        )
    }) else {
        return entries;
    };
    let end = entries[start..]
        .iter()
        .position(|entry| !is_notes_row(entry))
        .map_or(entries.len(), |len| start + len);
    let mut entries = entries;
    let items: Vec<Entry> = entries.drain(start..end).collect();
    entries.insert(
        start,
        Entry::Submenu {
            title: tr::tray::section::notes().into(),
            enabled: true,
            items,
            icon: None,
        },
    );
    entries
}

/// The macOS rows, or during a recording that hides Cap only the rows that
/// open no window: Stop and Quit (Pause is added after Stop).
fn menu_entries(mode: Mode, cx: &App) -> Vec<Entry> {
    let entries = current_menu_entries(cx, mode);
    if !hidden_recording(cx) {
        return entries;
    }
    let keep = |entry: &Entry| {
        matches!(
            entry,
            Entry::Item {
                item: Some(TrayItem::StopRecording | TrayItem::Quit),
                ..
            }
        )
    };
    let mut kept: Vec<Entry> = Vec::new();
    for entry in entries.into_iter().filter(keep) {
        if matches!(
            entry,
            Entry::Item {
                item: Some(TrayItem::Quit),
                ..
            }
        ) && !kept.is_empty()
        {
            kept.push(Entry::Separator);
        }
        kept.push(entry);
    }
    kept
}

fn pause_row(paused: bool, cx: &App) -> Option<(&'static str, bool, Option<Accelerator>)> {
    if !capture_running(cx) {
        return None;
    }
    let session = RecordingSession::global(cx).read(cx);
    let title = if paused {
        tr::tray::resume_recording()
    } else {
        tr::tray::pause_recording()
    };
    let accelerator =
        hotkeys::accelerator(hotkeys::HotkeyAction::TogglePauseRecording, cx).map(Into::into);
    Some((title, !session.pause_unavailable(), accelerator))
}

fn rows(
    entries: &[Entry],
    parent: &str,
    tray: &mut Tray,
    actions: &mut HashMap<i32, Action>,
) -> Vec<MenuRow> {
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| row(entry, &format!("{parent}/{index}"), tray, actions))
        .collect()
}

fn row(entry: &Entry, place: &str, tray: &mut Tray, actions: &mut HashMap<i32, Action>) -> MenuRow {
    match entry {
        Entry::Separator => MenuRow::Separator {
            id: tray.id_for(format!("separator{place}")),
        },
        Entry::ModePicker { mode } => row(&super::mode_submenu(*mode), place, tray, actions),
        Entry::SectionHeader { title } => MenuRow::Item {
            id: tray.id_for(format!("header{place}:{title}")),
            label: title.clone(),
            enabled: false,
            icon_png: None,
            shortcut: None,
            children: Vec::new(),
        },
        Entry::Submenu {
            title,
            enabled,
            items,
            icon,
        } => MenuRow::Item {
            id: tray.id_for(format!("submenu{place}:{title}")),
            label: title.clone(),
            enabled: *enabled,
            icon_png: icon.clone(),
            shortcut: None,
            children: rows(items, place, tray, actions),
        },
        Entry::Item {
            title,
            item,
            enabled,
            icon,
            accelerator,
        } => {
            let id = match item {
                // Keyed by the action, so a menu a host opened before a
                // rebuild still runs what the person clicked.
                Some(item) => tray.id_for(format!("item:{item:?}")),
                None => tray.id_for(format!("text{place}:{title}")),
            };
            let enabled = *enabled && item.is_some();
            // State is text, as the mode rows are on Windows: GNOME's
            // AppIndicator draws dbusmenu's radio and checkmark toggles as
            // nothing at all.
            let label =
                if *item == Some(TrayItem::StreamingMode) && crate::streaming_mode::enabled() {
                    format!("\u{2713} {title}")
                } else {
                    title.clone()
                };
            if enabled && let Some(item) = item {
                actions.insert(id, Action::Tray(item.clone()));
            }
            MenuRow::Item {
                id,
                label,
                enabled,
                icon_png: icon.clone(),
                shortcut: accelerator.map(shortcut_keys),
                children: Vec::new(),
            }
        }
    }
}

/// A shortcut as dbusmenu spells it: modifier names, then the key.
fn shortcut_keys(accelerator: Accelerator) -> Vec<String> {
    use global_hotkey::hotkey::Modifiers;
    let mut keys = Vec::new();
    for (modifier, name) in [
        (Modifiers::CONTROL, "Control"),
        (Modifiers::ALT, "Alt"),
        (Modifiers::SHIFT, "Shift"),
        (Modifiers::SUPER, "Super"),
    ] {
        if accelerator.modifiers.contains(modifier) {
            keys.push(name.to_owned());
        }
    }
    let code = format!("{:?}", accelerator.code);
    let key = code
        .strip_prefix("Key")
        .or_else(|| code.strip_prefix("Digit"))
        .unwrap_or(&code);
    keys.push(key.to_owned());
    keys
}

pub fn set_recording(recording: bool, cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    tray.recording = recording;
    if !recording {
        tray.paused = false;
    }
    sync_recording_hosts(cx);
    push(cx);
    tracing::info!(recording, "tray recording state");
}

pub fn set_paused(paused: bool, cx: &mut App) {
    if !cx.has_global::<Tray>() || cx.global::<Tray>().paused == paused {
        return;
    }
    cx.global_mut::<Tray>().paused = paused;
    push(cx);
}

/// Shows a Notes recording on the icon (the menu stays as it is).
pub fn set_notes_recording(on: bool, cx: &mut App) {
    if !cx.has_global::<Tray>() || cx.global::<Tray>().notes_recording == on {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    tray.notes_recording = on;
    sync_recording_hosts(cx);
    push(cx);
}

/// The next meeting ("Standup in 5 min"), in the hover text as on Windows.
pub fn set_meeting_title(title: Option<&str>, cx: &mut App) {
    if !cx.has_global::<Tray>() || cx.global::<Tray>().meeting_title.as_deref() == title {
        return;
    }
    cx.global_mut::<Tray>().meeting_title = title.map(str::to_owned);
    push(cx);
}

pub fn mode_changed(mode: Mode, cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    cx.global_mut::<Tray>().mode = mode;
    push(cx);
}

pub fn refresh_previous(cx: &mut App) {
    if !cx.has_global::<Tray>() {
        return;
    }
    let tray = cx.global_mut::<Tray>();
    tray.previous_generation = tray.previous_generation.wrapping_add(1);
    let generation = tray.previous_generation;
    cx.spawn(async move |cx| {
        let recent = cx
            .background_executor()
            .spawn(async { super::screenshots::scan_recent() })
            .await;
        cx.update(|cx| {
            if !cx.has_global::<Tray>() || cx.global::<Tray>().previous_generation != generation {
                return;
            }
            super::screenshots::set_recent(recent, cx);
            push(cx);
        });
    })
    .detach();
}

pub fn refresh_menu(cx: &mut App) {
    if cx.has_global::<Tray>() {
        push(cx);
    }
}

/// Read on demand, as before Linux had a tray: the harness picks
/// `previous:N` from it.
pub fn previous_items(_cx: &App) -> Vec<PreviousItem> {
    scan_previous(false)
}

pub fn menu_snapshot(cx: &App) -> Vec<Entry> {
    let mode = cx
        .try_global::<Tray>()
        .map_or_else(Mode::from_store, |tray| tray.mode);
    current_menu_entries(cx, mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use global_hotkey::hotkey::{Code, Modifiers};

    #[test]
    fn recording_controls_stay_with_the_original_registration() {
        let mut hosts = RecordingHosts::default();
        assert!(hosts.allows(1, ":1.99"));
        hosts.registration(1, vec![":1.42".into(), ":1.43".into()]);
        assert_eq!(hosts.update(true, 1), None);
        assert!(hosts.allows(1, ":1.42"));
        assert!(hosts.allows(1, ":1.43"));
        assert!(!hosts.allows(1, ":1.99"));
        hosts.registration(1, vec![":1.99".into()]);
        assert!(!hosts.allows(1, ":1.99"));
        assert!(!hosts.allows(2, ":1.42"));
        assert_eq!(hosts.update(false, 1), None);
        assert!(hosts.allows(1, ":1.99"));
        hosts.registration(2, vec![":1.99".into()]);
        assert_eq!(hosts.update(true, 2), None);
        assert!(hosts.allows(2, ":1.99"));
        assert!(!hosts.allows(2, ":1.42"));
    }

    #[test]
    fn recording_controls_follow_the_original_panel_across_icon_reopens() {
        let mut hosts = RecordingHosts::default();
        let generation = hosts.update(true, 1).unwrap();
        hosts.finish_snapshot(generation, vec![":1.42".into()]);
        assert!(!hosts.allows(1, ":1.42"));
        hosts.registration(2, Vec::new());
        hosts.registration(2, vec![":1.42".into()]);
        assert!(hosts.allows(2, ":1.42"));
        hosts.registration(3, Vec::new());
        assert!(!hosts.allows(2, ":1.42"));
        assert!(!hosts.allows(3, ":1.42"));
        hosts.registration(3, vec![":1.42".into(), ":1.99".into()]);
        assert!(hosts.allows(3, ":1.42"));
        assert!(!hosts.allows(3, ":1.99"));
        hosts.registration(3, vec![":1.99".into()]);
        assert!(!hosts.allows(3, ":1.42"));
        assert!(!hosts.allows(3, ":1.99"));
        hosts.registration(3, vec![":1.42".into()]);
        assert!(hosts.allows(3, ":1.42"));
    }

    #[test]
    fn queued_registrations_preserve_the_first_owner_set() {
        let mut hosts = RecordingHosts::default();
        let generation = hosts.update(true, 1).unwrap();
        let events = [vec![":1.42".into()], vec![":1.42".into(), ":1.99".into()]].map(|owners| {
            StatusItemEvent::HostChanged {
                host: TrayHost::Shown,
                owners,
            }
        });
        for event in events {
            let StatusItemEvent::HostChanged { owners, .. } = event else {
                unreachable!()
            };
            hosts.registration(1, owners);
        }
        assert!(!hosts.allows(1, ":1.42"));
        hosts.finish_snapshot(generation, vec![":1.42".into(), ":1.99".into()]);
        assert!(hosts.allows(1, ":1.42"));
        assert!(!hosts.allows(1, ":1.99"));
    }

    #[test]
    fn a_late_panel_cannot_take_over_a_trayless_recording() {
        let mut hosts = RecordingHosts::default();
        let first = hosts.update(true, 1).unwrap();
        hosts.registration(1, vec![":1.99".into()]);
        assert!(!hosts.allows(1, ":1.99"));
        hosts.finish_snapshot(first, Vec::new());
        hosts.registration(2, vec![":1.99".into()]);
        assert!(!hosts.allows(2, ":1.99"));
        assert_eq!(hosts.update(true, 2), None);
        assert_eq!(hosts.update(false, 2), None);
        hosts.registration(3, Vec::new());
        let next = hosts.update(true, 3).unwrap();
        hosts.finish_snapshot(first, vec![":1.99".into()]);
        hosts.registration(3, vec![":1.99".into()]);
        assert!(!hosts.allows(3, ":1.99"));
        hosts.finish_snapshot(next, vec![":1.99".into()]);
        assert!(hosts.allows(3, ":1.99"));
    }

    #[gpui::test]
    fn a_login_reveal_leaves_a_recording_alone(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let session = RecordingSession::init(cx);
            session.update(cx, |session, _| {
                session.phase = Phase::Recording { paused: false };
            });
            LOGIN_HIDDEN.store(true, Ordering::Release);
            // No windows here: a reveal that shows the main window panics.
            reveal_after_login("test", cx);
            assert!(!LOGIN_HIDDEN.load(Ordering::Acquire));
            assert_eq!(session.read(cx).phase, Phase::Recording { paused: false });
        });
    }

    #[gpui::test]
    fn a_step_aside_during_an_open_waits_for_that_open(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Tray::new(Mode::Studio));
            cx.global_mut::<Tray>().opening = true;
            let (done, gone) = flume::bounded(1);
            close_with(Some(done), cx);
            assert!(
                gone.try_recv().is_err(),
                "told before the pending open settled"
            );

            cx.global_mut::<Tray>().opening = false;
            let (done, gone) = flume::bounded(1);
            close_with(Some(done), cx);
            assert!(
                gone.try_recv().is_ok(),
                "nothing open or opening: told at once"
            );
        });
    }

    #[test]
    fn shortcuts_use_dbusmenu_key_names() {
        let keys = shortcut_keys(Accelerator {
            modifiers: Modifiers::CONTROL | Modifiers::SHIFT,
            code: Code::KeyA,
        });
        assert_eq!(keys, ["Control", "Shift", "A"]);
        let keys = shortcut_keys(Accelerator {
            modifiers: Modifiers::SUPER,
            code: Code::Digit4,
        });
        assert_eq!(keys, ["Super", "4"]);
        let keys = shortcut_keys(Accelerator {
            modifiers: Modifiers::ALT,
            code: Code::F9,
        });
        assert_eq!(keys, ["Alt", "F9"]);
    }

    fn full_menu() -> Vec<Entry> {
        let mut entries = super::super::build_menu(Mode::Studio, "0.7.0");
        super::super::screenshots::insert(
            &mut entries,
            super::super::screenshots::entries(
                &super::super::screenshots::ShotMenu::everything(),
                &[],
            ),
        );
        entries
    }

    fn actions(entries: &[Entry]) -> Vec<TrayItem> {
        entries
            .iter()
            .flat_map(|entry| match entry {
                Entry::Item {
                    item: Some(item), ..
                } => vec![item.clone()],
                Entry::Submenu { items, .. } => actions(items),
                _ => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn sections_fold_into_submenus_and_keep_every_row() {
        let entries = full_menu();
        let folded = fold_sections(entries.clone());
        assert_eq!(actions(&folded), actions(&entries));
        assert!(
            !folded
                .iter()
                .any(|entry| matches!(entry, Entry::SectionHeader { .. }))
        );
        let rows = folded
            .iter()
            .filter(|entry| !matches!(entry, Entry::Separator))
            .count();
        // About 37 px each in GNOME's panel menu: this keeps the whole menu,
        // separators included, inside a 1080p screen under the top bar.
        assert!(rows <= 20, "{rows} top-level rows");
        let with_notes = fold_notes(folded.clone());
        assert_eq!(actions(&with_notes), actions(&folded));
        assert!(matches!(
            folded.last(),
            Some(Entry::Item {
                item: Some(TrayItem::Quit),
                ..
            })
        ));
        // Library stays a row of its own after the Recent section.
        assert!(folded.iter().any(|entry| matches!(
            entry,
            Entry::Item {
                item: Some(TrayItem::ViewAllRecordings),
                ..
            }
        )));
    }

    #[test]
    fn notes_rows_fold_under_one_row_in_order() {
        let entries = vec![
            Entry::item("Library…", TrayItem::ViewAllRecordings),
            Entry::Separator,
            Entry::item("Start note", TrayItem::MeetingToggle),
            Entry::item("New note", TrayItem::MeetingNewNote),
            Entry::item("Open Notes", TrayItem::MeetingOpenNotes),
            Entry::item("9:30 Standup", TrayItem::MeetingEvent("e1".into())),
            Entry::Separator,
            Entry::item("Import media…", TrayItem::ImportMedia),
        ];
        let folded = fold_notes(entries.clone());
        assert_eq!(actions(&folded), actions(&entries));
        assert_eq!(folded.len(), 5);
        let Entry::Submenu { items, .. } = &folded[2] else {
            panic!("the Notes rows are not a submenu: {folded:?}");
        };
        assert_eq!(items.len(), 4);
        assert!(matches!(folded[3], Entry::Separator));
        // No Notes rows (Notes off): nothing changes.
        let plain = vec![Entry::item("Import media…", TrayItem::ImportMedia)];
        assert_eq!(fold_notes(plain.clone()), plain);
    }

    #[test]
    fn a_heading_with_no_rows_is_dropped() {
        let folded = fold_sections(vec![
            Entry::SectionHeader {
                title: "Recent".into(),
            },
            Entry::Separator,
        ]);
        assert_eq!(folded, vec![Entry::Separator]);
    }

    #[test]
    fn every_icon_state_has_every_size() {
        for state in [IconState::Idle, IconState::Recording, IconState::Paused] {
            assert_eq!(icons(state).len(), ICON_SIZES.len());
        }
    }
}
