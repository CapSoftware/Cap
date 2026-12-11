//! The card that follows every screenshot: a floating thumbnail in a bottom
//! corner of the screen the person is using, newest on top. Hovering shows
//! Copy and Save, plus Close, Annotate and Upload in the corners; the keys
//! work only while the pointer is over a card. Dragging the card drops the
//! file into another app, a two-finger swipe closes it or folds the stack
//! into a tab, and Restore Last Capture brings back what was closed.
//!
//! The Studio recording cards (`crate::recordings_overlay`) are a separate
//! window and keep working as before; when both are up in the same corner,
//! these cards sit above them.
//!
//! What happens after a capture (card, copy, save, upload, editor) is read
//! from [`settings`].

mod actions;
pub(crate) mod anim;
mod hover_keys;
mod layout;
mod link_options;
mod native;
pub(crate) use native::choose_save_path_in;
mod preparing;
pub(crate) use preparing::{Arrival, PendingCapture};
mod preview;
pub mod settings;
mod tips;
mod tooltip;
pub(crate) mod settings_ui;
mod typing;
mod view;
#[cfg(target_os = "linux")]
mod wayland_keys;

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use cap_project::RecordingMeta;
use gpui::{
    App, AppContext as _, Context, Entity, Global, Task, WindowBounds, WindowHandle, WindowKind,
    WindowOptions,
};

use crate::{i18n::tr, platform};
pub(crate) use hover_keys::Key;
use layout::Closed;
use settings::{AutoCloseAction, CardPrefs, SaveButton, Settings};
use view::CardView;

/// How long "Copied" / "Saved" stay before the card closes.
const DONE_VISIBLE: Duration = Duration::from_millis(700);
/// How long "Link copied" stays.
const LINK_VISIBLE: Duration = Duration::from_millis(1500);
const FAILURE_VISIBLE: Duration = Duration::from_secs(5);
/// How long "Moved to Trash" and its Undo stay before the card closes.
const TRASHED_VISIBLE: Duration = Duration::from_secs(5);
/// Thumbnails are drawn at this many times the largest card width, so they
/// stay sharp on Retina screens.
const THUMBNAIL_SCALE: f32 = 2.;
/// The folded tab's frost, in thumbnail pixels.
const BLUR_SIGMA: f32 = 6.;
/// The frost is blurred at this fraction of the thumbnail's size: drawn at
/// the tab's size it looks the same, for a small part of the work.
const FROST_SHRINK: u32 = 4;

/// What the capture itself asked for, on top of the settings: one type with
/// the capture overlay's (⌃ copies, ⇧ skips the background preset).
#[allow(unused_imports)]
pub use crate::capture_overlay::CaptureOptions;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Job {
    Copy,
    Save,
    Upload,
    Change,
    Trash,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CardState {
    Idle,
    Busy(Job),
    Done(Job),
    Failed(Job, String),
}

impl CardState {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Busy(_))
    }

    pub fn title(&self) -> Option<&'static str> {
        Some(match self {
            Self::Idle => return None,
            Self::Busy(Job::Copy) => tr::recordings_overlay::progress::copying(),
            Self::Busy(Job::Save) => tr::recordings_overlay::progress::saving_image(),
            Self::Busy(Job::Upload) => tr::screenshot_card::uploading(),
            Self::Done(Job::Copy) => tr::recordings_overlay::progress::copied(),
            Self::Done(Job::Save) => tr::recordings_overlay::progress::saved_image(),
            Self::Done(Job::Upload) => tr::recordings_overlay::progress::link_copied(),
            Self::Failed(Job::Copy, _) => tr::recordings_overlay::progress::copy_failed(),
            Self::Failed(Job::Save, _) => tr::recordings_overlay::progress::save_failed(),
            Self::Failed(Job::Upload, _) => tr::recordings_overlay::progress::share_failed(),
            Self::Busy(Job::Change) | Self::Done(Job::Change) => return None,
            Self::Failed(Job::Change, _) => tr::screenshot_card::change_failed(),
            Self::Busy(Job::Trash) => return None,
            Self::Done(Job::Trash) => trashed_title(),
            Self::Failed(Job::Trash, _) => tr::screenshot_card::trash_failed(),
        })
    }
}

fn trashed_title() -> &'static str {
    if cfg!(windows) {
        tr::screenshot_card::moved_to_recycle_bin()
    } else {
        tr::screenshot_card::moved_to_trash()
    }
}

/// What happens to a card once its job is done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Then {
    Stay,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum QuietSave {
    Preparing,
    Writing(u32),
}

pub(crate) struct Card {
    pub id: u64,
    pub png: PathBuf,
    bundle: PathBuf,
    /// A file name for saves and drags, from the capture's name.
    stem: String,
    /// Off when the card exists only to run an after-capture save or upload
    /// with "Show card" turned off; it goes away when that finishes.
    pub visible: bool,
    pub sharp: Option<PathBuf>,
    initial: Option<Entity<std::sync::Arc<gpui::RenderImage>>>,
    /// The frosted copy the folded tab shows for the newest card.
    pub blurred: Option<PathBuf>,
    /// The capture's saved link shows an earlier version (see
    /// [`link_shows_earlier`]), until Get link updates it.
    pub link_earlier: bool,
    /// Counts the link updates that landed, so a check that started before
    /// one cannot mark the card again.
    link_epoch: u64,
    /// Width over height of the capture, once its thumbnail is made.
    aspect: Option<f32>,
    /// The latest thumbnail request: an older one that finishes later is
    /// dropped, so a bigger size never loses to a smaller one.
    thumbs_asked: u64,
    drag_file: Option<PathBuf>,
    pub state: CardState,
    /// The last upload put its link on the clipboard (the Clipboard setting
    /// can keep the copied image there instead).
    pub link_copied: bool,
    saved_to: Option<PathBuf>,
    /// The saved file just moved to the Trash and a copy of it, while Undo
    /// can put it back exactly as it was.
    trashed: Option<(PathBuf, PathBuf)>,
    pub added: Instant,
    pub swipe_dx: f32,
    pub swipe_dy: f32,
    pub swiping: bool,
    /// Pointer over it: the action strip and the corner controls ease in and
    /// out together.
    pub hover: anim::Toggle,
    /// Sliding out after a close: when it started and the x offset it
    /// started from.
    pub leaving: Option<(Instant, f32)>,
    /// Which slide it leaves with.
    pub exit: anim::Exit,
    /// Out of the stack's flow while it leaves: how far its bottom sits above
    /// the stack's, so the cards above can drop into its place at once.
    pub slot_bottom: Option<f32>,
    /// Dropping into a slot a card left: when it started and the y offset
    /// it started from (negative is above its place).
    pub drop: Option<(Instant, f32)>,
    /// The edited image the editor's Done wrote for this capture. Shown,
    /// copied, saved and dragged instead of the original when set.
    edited: Option<PathBuf>,
    /// How many times the editor has updated it; each update draws its
    /// thumbnails under new paths so no cached image is shown.
    edits: u32,
    /// Copy or Save just worked: its pill shows ✓ for a moment.
    pub check: Option<(Job, Instant)>,
    /// Opacity easing to a new value: start, from, to, how long, and
    /// whether it follows the drag spring instead of CSS ease.
    pub dim: Option<(Instant, f32, f32, Duration, bool)>,
    /// A save panel is open for it: auto-close and the stack limit leave it.
    choosing: bool,
    saving: std::collections::HashSet<QuietSave>,
    job: Option<Task<()>>,
    settle: Option<Task<()>>,
    auto_close: Option<Task<()>>,
}

impl Card {
    fn thumbnail_dir(&self) -> PathBuf {
        cache_root().join(self.id.to_string())
    }

    /// Whether After capture or Save wrote the capture to a file. Read while
    /// drawing, so it does not look at the disk.
    fn has_saved_file(&self) -> bool {
        self.saved_to.is_some()
    }

    /// The image the card stands for: the edited one once the editor has
    /// written it, otherwise the capture.
    fn content(&self) -> &Path {
        self.edited.as_deref().unwrap_or(&self.png)
    }

    /// [`Card::content`] for handing to another app or window, or `None`
    /// while its edit is drawn again or for the first time. An edit drawn
    /// since the card last heard of one is on disk, so that is what goes out.
    fn ready_content(&self) -> Option<PathBuf> {
        if crate::screenshot_canvas::stale_edit::is_stale(&self.bundle) {
            crate::screenshot_canvas::stale_edit::request(&self.bundle);
            return None;
        }
        Some(
            self.edited
                .clone()
                .or_else(|| crate::screenshot_canvas::output::edited_image(&self.bundle))
                .unwrap_or_else(|| self.png.clone()),
        )
    }
}

/// A control's tooltip with its shortcut in brackets: "Copy (⌘C)", or
/// "(Ctrl+C)" off macOS.
fn tooltip_text(label: &str, chips: &[&str]) -> String {
    if chips.is_empty() {
        return label.to_string();
    }
    let joiner = if cfg!(target_os = "macos") { "" } else { "+" };
    let keys: Vec<String> = chips
        .iter()
        .map(|chip| crate::ui::kbd_symbol(chip).to_string())
        .collect();
    format!("{label} ({})", keys.join(joiner))
}

/// How far above its place a dropping card is drawn at `now`.
fn drop_offset(card: &Card, now: Instant) -> f32 {
    card.drop.map_or(0., |(since, from)| {
        from * anim::damped(now.saturating_duration_since(since), anim::DROP_OMEGA, anim::DROP_ZETA)
    })
}

fn cache_root() -> PathBuf {
    std::env::temp_dir().join(format!("cap-screenshot-cards-{}", std::process::id()))
}

#[derive(Default)]
pub(crate) struct Stack {
    pub cards: Vec<Card>,
    preparing: Vec<preparing::Preparing>,
    saving_captures: usize,
    next_id: u64,
    pub prefs: CardPrefs,
    window: Option<WindowHandle<CardView>>,
    /// What the open window was laid out for.
    shape: Option<Shape>,
    /// Folded into the tab at the bottom edge for now.
    pub folded: bool,
    hidden_for_recording: bool,
    hidden_for_screenshot: bool,
    pub emptied_for_screenshot: bool,
    closed: Closed,
    keys: hover_keys::HoverKeys,
    pub hovered: Option<u64>,
    display: Option<scap_targets::Display>,
    /// How many cards fit on the screen the window last opened on.
    limit: usize,
    /// Debug harness: draw this card as if the pointer were over it.
    pub shown_hovered: Option<u64>,
    /// The card being dragged out, drawn faded until the drag ends.
    pub dragging: Option<u64>,
    /// The stack sliding into the tab (`true`) or back out of it.
    pub fold_anim: Option<(Instant, bool)>,
    /// How far that slide goes.
    pub fold_distance: f32,
    /// How far the window has grown below the stack so the slide is not cut
    /// off at its edge.
    pub extend: f32,
    /// Lay the cards out from the window's top while it grows or shrinks
    /// below them for a fold, so the resize itself moves nothing.
    pub top_anchor: bool,
    /// A card arrived while the stack was still sliding into the tab: bring
    /// it back up as soon as the slide ends.
    unfold_when_folded: bool,
    /// The first-use tip to show above the stack, its window, and where that
    /// window last went.
    note: Option<tips::Tip>,
    note_window: Option<(WindowHandle<tips::TipNoteView>, gpui::Bounds<gpui::Pixels>)>,
    /// The note's own height once it has drawn; until then `tips::HEIGHT`.
    note_height: Option<f32>,
    /// Every card window is left out of screen captures: always where the
    /// system can do it per window, otherwise while recording.
    capture_excluded: bool,
    /// Where the pointer last was over the stack, in screen points.
    pointer: Option<gpui::Point<gpui::Pixels>>,
    /// The control the pointer rests on, waiting for its tooltip.
    tip_owner: Option<gpui::SharedString>,
    tip_pending: Option<Task<()>>,
    tip_window: Option<WindowHandle<tooltip::TipView>>,
    /// Tooltips still fading out, kept until they close so a capture can
    /// close them first.
    tip_fading: Vec<WindowHandle<tooltip::TipView>>,
    /// Whether the account has Pro, read when a card is hovered (its
    /// controls only show then): Get link takes the middle for Pro.
    pub pro: bool,
    /// Cards whose capture an open editor is still writing (see
    /// [`take_open_edits`]): a drag out of them waits for it.
    committing: std::collections::HashSet<u64>,
    /// Cards whose open editor could not write its edits: a drag waits until
    /// a retry has.
    edits_unwritten: std::collections::HashSet<u64>,
    /// The hovered card's key row beside it, and the wait before it shows.
    key_row: Option<(u64, WindowHandle<tooltip::TipView>)>,
    key_row_pending: Option<Task<()>>,
    /// Where the open window sits, for placing the preview beside a card.
    placed: Option<Placed>,
    preview: Option<(u64, WindowHandle<preview::PreviewView>)>,
    /// While the preview is up: Esc, held as a global key, and a watch for
    /// clicks in other apps, both of which close it.
    preview_esc: Vec<global_hotkey::hotkey::HotKey>,
    /// Space was pressed for this card and its preview is about to open.
    preview_opening: Option<u64>,
    preview_watch: Option<(native::ClickWatch, Task<()>)>,
    following: bool,
    /// Cards whose ring is an update of their capture's shared link.
    updating_link: std::collections::HashSet<u64>,
    /// While a card is hovered: whether the person has typed since the
    /// pointer arrived, which hands Space back to their app.
    typing: Option<(std::sync::Arc<typing::Typing>, Task<()>)>,
}

#[derive(Clone, Copy, Debug)]
struct Placed {
    bounds: gpui::Bounds<gpui::Pixels>,
    work_area: gpui::Bounds<gpui::Pixels>,
    display_id: Option<gpui::DisplayId>,
    on: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    folded: bool,
    cards: usize,
    card_width: f32,
    side: settings::Side,
    lifted: f32,
    /// The display asked for, as [`display_key`]: a change moves the window.
    display: Option<u64>,
}

fn display_key(display: Option<&scap_targets::Display>) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    display.map(|display| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        display.id().to_string().hash(&mut hasher);
        hasher.finish()
    })
}

const FOLLOW_EVERY: Duration = Duration::from_millis(500);

/// Whether a stack showing on display `on` moves to `pointer`, the display
/// the pointer is on: only to a known display it is not already on.
fn moves_to(on: Option<u64>, pointer: Option<u64>) -> bool {
    pointer.is_some() && pointer != on
}

/// While the stack window is open and "Follow the pointer to other
/// displays" is on, moves it to the display the pointer is on. Nothing runs
/// otherwise: the check stops when the last card closes or the setting goes
/// off, and starts again when a window opens or the setting comes back on.
fn follow_pointer(model: &Entity<Stack>, cx: &mut App) {
    let start = model.update(cx, |stack, _| {
        let start = !stack.following && stack.keeps_following();
        stack.following |= start;
        start
    });
    if !start {
        return;
    }
    let model = model.downgrade();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(FOLLOW_EVERY).await;
            let open = cx.update(|cx| {
                let Some(model) = model.upgrade() else {
                    return false;
                };
                if !model.read(cx).keeps_following() {
                    model.update(cx, |stack, _| stack.following = false);
                    return false;
                }
                if model.update(cx, |stack, _| stack.move_to_pointer()) {
                    sync_window(&model, cx);
                }
                true
            });
            if !open {
                break;
            }
        }
    })
    .detach();
}

struct StackGlobal(Entity<Stack>);

impl Global for StackGlobal {}

fn model(cx: &mut App) -> Entity<Stack> {
    if let Some(global) = cx.try_global::<StackGlobal>() {
        return global.0.clone();
    }
    let model = cx.new(|_| Stack {
        prefs: Settings::load().card,
        capture_excluded: ALWAYS_EXCLUDED,
        ..Stack::default()
    });
    cx.observe(&model, |model, cx| {
        cx.defer(move |cx| sync_window(&model, cx));
    })
    .detach();
    let drags = native::drag_events();
    let weak = model.downgrade();
    cx.spawn(async move |cx| {
        while let Ok(ended) = drags.recv_async().await {
            let Some(model) = weak.upgrade() else {
                return;
            };
            cx.update(|cx| model.update(cx, |stack, cx| stack.drag_ended(ended, cx)));
        }
    })
    .detach();
    cx.set_global(StackGlobal(model.clone()));
    model
}

/// A card's own menu opened or closed (Linux, where the menu is a window of
/// its own): while it is open the card stays whatever auto-close says, as it
/// does for a save panel, and its timer starts again once it closes. The
/// stack is looked up each time, so a stack window replaced while the menu
/// was open (a new capture) never leaves a hold behind.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn set_menu_open(id: u64, open: bool, cx: &mut App) {
    if let Some(model) = existing_model(cx) {
        model.update(cx, |stack, cx| stack.set_choosing(id, open, cx));
    }
}

fn existing_model(cx: &App) -> Option<Entity<Stack>> {
    cx.try_global::<StackGlobal>().map(|global| global.0.clone())
}

/// A screenshot was written. Shows its card and runs the after-capture save
/// and upload the settings ask for. Copy and the editor are handled by the
/// caller, which already owns those.
pub(crate) fn captured(png: &Path, settings: &Settings, arrival: Arrival, cx: &mut App) {
    let mut after = settings.after;
    after.show_card &= !arrival.dismissed;
    if after.pin && settings::pin_available() {
        crate::pinned_screenshots::pin_screenshot(png.to_path_buf(), cx);
    }
    if !after.show_card && !after.save && !after.upload {
        return;
    }
    let model = model(cx);
    model.update(cx, |stack, cx| {
        stack.prefs = settings.card.clone();
        if after.show_card && stack.prefs.follow_active_screen {
            stack.display = active_display();
        }
        let id = if after.show_card {
            let id = stack.bring_back(png.to_path_buf(), cx);
            if let Some(card) = stack.card_mut(id)
                && card.edited.is_none()
            {
                card.initial = arrival.image;
            }
            stack.offer_capture_tip(cx);
            id
        } else {
            stack.add(png.to_path_buf(), false, cx)
        };
        if after.save {
            stack.save_after_capture(id, cx);
        }
        if after.upload {
            let keep_image =
                after.copy && stack.prefs.clipboard_when_both == settings::ClipboardWhenBoth::Image;
            stack.upload_and_copy(id, !keep_image, None, cx);
        }
    });
    #[cfg(debug_assertions)]
    run_auto_actions(model, cx);
}

/// `CAP_GPUI_AUTO_SCREENSHOT_CARD=hover,key:copy,close,restore,...`: drive the
/// newest card after a capture, one step a second, so real-app tests can
/// prove each action without synthetic clicks (unprivileged sessions drop
/// them). Steps: `hover`, `unhover`, `copy`, `save`, `save_as:<path>`,
/// `upload`, `annotate`, `close`, `restore`, `fold`, `unfold`, `preview`,
/// `swipe:<dx>:<dy>`, `toggle_overlays`, `save_all`, `close_all`,
/// `key:<copy|save|annotate|upload|close|preview>`
/// (through the held keys, as a press would arrive), `drag_end`,
/// `drag_end_keep`, `wait` to let a second go by, and `after:<path>` to hold
/// the next step until that file exists.
#[cfg(debug_assertions)]
fn run_auto_actions(model: Entity<Stack>, cx: &mut App) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static STARTED: AtomicBool = AtomicBool::new(false);
    let Ok(spec) = std::env::var("CAP_GPUI_AUTO_SCREENSHOT_CARD") else {
        return;
    };
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let steps: Vec<String> = spec
        .split(',')
        .map(|step| step.trim().to_string())
        .filter(|step| !step.is_empty())
        .collect();
    cx.spawn(async move |cx| {
        for step in steps {
            if let Some(path) = step.strip_prefix("after:") {
                while !Path::new(path).exists() {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                }
                continue;
            }
            cx.background_executor().timer(Duration::from_secs(1)).await;
            tracing::info!(step = %step, "screenshot card auto action");
            cx.update(|cx| {
                let newest = model.read(cx).visible_cards().next().map(|card| card.id);
                let key = |name: &str| match name {
                    "copy" => Some(Key::Copy),
                    "save" => Some(Key::Save),
                    "annotate" => Some(Key::Annotate),
                    "upload" => Some(Key::Upload),
                    "close" => Some(Key::Close),
                    "preview" => Some(Key::QuickLook),
                    _ => None,
                };
                match (step.as_str(), newest) {
                    ("restore", _) => restore_last(cx),
                    ("toggle_overlays", _) => toggle_overlays(cx),
                    ("save_all", _) => save_all(cx),
                    ("close_all", _) => close_all(cx),
                    ("unfold", _) => model.update(cx, |stack, cx| stack.set_folded(false, cx)),
                    ("hover", Some(id)) => model.update(cx, |stack, cx| {
                        stack.set_hovered(id, true, cx);
                        stack.shown_hovered = Some(id);
                        cx.notify();
                    }),
                    ("unhover", Some(id)) => model.update(cx, |stack, cx| {
                        stack.set_hovered(id, false, cx);
                        stack.shown_hovered = None;
                        cx.notify();
                    }),
                    ("copy", Some(id)) => model.update(cx, |stack, cx| stack.copy(id, false, cx)),
                    ("save", Some(id)) => model.update(cx, |stack, cx| {
                        stack.save_to_export_location(id, Then::Close, cx)
                    }),
                    ("upload", Some(id)) => model.update(cx, |stack, cx| stack.upload(id, cx)),
                    ("annotate", Some(id)) => model.update(cx, |stack, cx| stack.annotate(id, cx)),
                    ("close", Some(id)) => model.update(cx, |stack, cx| stack.close(id, cx)),
                    ("fold", Some(_)) => model.update(cx, |stack, cx| stack.set_folded(true, cx)),
                    ("preview", Some(id)) => {
                        model.update(cx, |stack, cx| stack.toggle_preview(id, cx))
                    }
                    ("drag_end", Some(id)) | ("drag_end_keep", Some(id)) => {
                        let keep = step == "drag_end_keep";
                        model.update(cx, |stack, cx| {
                            stack.drag_ended(
                                native::DragEnded {
                                    card: id,
                                    dropped: true,
                                    keep,
                                },
                                cx,
                            )
                        });
                    }
                    ("wait", _) => {}
                    (step, Some(id)) if step.starts_with("swipe:") => {
                        let mut parts = step["swipe:".len()..].split(':');
                        let dx: f32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.);
                        let dy: f32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.);
                        model.update(cx, |stack, cx| {
                            stack.swipe(id, gpui::TouchPhase::Started, 0., 0., cx);
                            stack.swipe(id, gpui::TouchPhase::Moved, dx, dy, cx);
                            stack.swipe(id, gpui::TouchPhase::Ended, 0., 0., cx);
                        });
                    }
                    (step, Some(id)) if step.starts_with("save_as:") => {
                        let file = PathBuf::from(&step["save_as:".len()..]);
                        model.update(cx, |stack, cx| stack.save_to_file(id, file, cx));
                    }
                    (step, Some(_)) if step.starts_with("key:") => {
                        match key(&step["key:".len()..]) {
                            Some(key) => {
                                let held = hotkey_event(key.hotkey().id(), true, cx);
                                hotkey_event(key.hotkey().id(), false, cx);
                                tracing::info!(?key, held, "screenshot card key step");
                            }
                            None => tracing::warn!(step, "unknown card key"),
                        }
                    }
                    (step, None) => tracing::warn!(step, "no screenshot card for this step"),
                    (step, _) => tracing::warn!(step, "unknown screenshot card step"),
                }
            });
        }
    })
    .detach();
}

/// The fingerprint a link made from an edit is saved with: the edited image's
/// own bytes, so a link is reused only while it carries exactly that image.
const EDIT_FINGERPRINT_PREFIX: &str = "edited-png-sha256:";

fn edit_fingerprint(edited: &Path) -> Option<String> {
    Some(edit_bytes_fingerprint(&std::fs::read(edited).ok()?))
}

fn edit_bytes_fingerprint(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(bytes);
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{EDIT_FINGERPRINT_PREFIX}{hex}")
}

/// The capture has a saved link, a redaction, and an edit drawn since that
/// link was made: the link shows an earlier version of the capture. Blocking:
/// hashes the edit.
pub(crate) fn link_shows_earlier(bundle: &Path) -> bool {
    type Key = [Option<(std::time::SystemTime, u64)>; 3];
    type Seen = std::collections::HashMap<PathBuf, (Key, bool)>;
    static SEEN: std::sync::OnceLock<std::sync::Mutex<Seen>> = std::sync::OnceLock::new();
    let version = |path: PathBuf| {
        std::fs::metadata(path)
            .ok()
            .and_then(|meta| Some((meta.modified().ok()?, meta.len())))
    };
    let key: Key = [
        version(bundle.join("recording-meta.json")),
        version(crate::screenshot_canvas::output::edited_path(bundle)),
        version(bundle.join("project-config.json")),
    ];
    let seen = SEEN.get_or_init(Default::default);
    if let Some((at, earlier)) = seen.lock().ok().and_then(|seen| seen.get(bundle).copied())
        && at == key
    {
        return earlier;
    }
    let earlier = RecordingMeta::load_for_project(bundle)
        .ok()
        .and_then(|meta| meta.sharing)
        .is_some_and(|sharing| {
            crate::screenshot_canvas::stale_edit::redacted_edit(bundle)
                .is_some_and(|edited| sharing.content_hash != edit_fingerprint(&edited))
        });
    if let Ok(mut seen) = seen.lock() {
        seen.insert(bundle.to_path_buf(), (key, earlier));
    }
    earlier
}

/// What Get link hands out for a capture: the image it shows (the last
/// Done edit, else `shown`), and the saved link only when that link was made
/// from this same image. An edit Done after the link was made is uploaded
/// into the same record, so the link never shows what the edit hides.
struct ShareSource {
    image: PathBuf,
    /// The saved link, when it already shows `image`.
    link: Option<String>,
    /// The saved record to upload into (its link stays the same).
    video_id: Option<String>,
    /// The capture's saved record, whether or not its link is current.
    saved_id: Option<String>,
    saved_hash: Option<String>,
    /// The edited image's fingerprint, saved with the link, so a later Get
    /// link knows whether the link still shows the current edit.
    content_hash: Option<String>,
}

fn share_source(bundle: &Path, shown: &Path) -> ShareSource {
    let sharing = RecordingMeta::load_for_project(bundle)
        .ok()
        .and_then(|meta| meta.sharing);
    let saved_id = sharing.as_ref().map(|sharing| sharing.id.clone());
    let saved_hash = sharing
        .as_ref()
        .and_then(|sharing| sharing.content_hash.clone());
    let Some(edited) = crate::screenshot_canvas::output::edited_image(bundle) else {
        return ShareSource {
            image: shown.to_path_buf(),
            link: sharing.map(|sharing| sharing.link),
            video_id: None,
            saved_id,
            saved_hash,
            content_hash: None,
        };
    };
    let content_hash = edit_fingerprint(&edited);
    match sharing {
        Some(sharing) if content_hash.is_some() && sharing.content_hash == content_hash => {
            ShareSource {
                image: edited,
                link: Some(sharing.link),
                video_id: None,
                saved_id,
                saved_hash,
                content_hash,
            }
        }
        sharing => ShareSource {
            image: edited,
            link: None,
            video_id: sharing.map(|sharing| sharing.id),
            saved_id,
            saved_hash,
            content_hash,
        },
    }
}

/// Uploads a capture the way the card's Upload does, for callers with no
/// card (a pinned screenshot): its existing link when it has one, sign-in or
/// the upgrade page when needed, then the same private share, with the link
/// on the clipboard.
pub fn upload_capture(png: PathBuf, cx: &mut App) {
    let Some(bundle) = png
        .parent()
        .filter(|parent| parent.extension().and_then(|ext| ext.to_str()) == Some("cap"))
        .map(Path::to_path_buf)
    else {
        tracing::warn!(path = %png.display(), "only a capture in the library can be uploaded");
        return;
    };
    cx.spawn(
        async move |cx| match share_link(bundle.clone(), png, cx).await {
            Ok(Some(share)) => {
                let link = share.link;
                cx.update(|cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(link));
                    link_now_current(&bundle, cx);
                });
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!("uploading the screenshot failed: {error}");
                if error == tr::screenshot_card::editor_busy() && crate::notifications::enabled() {
                    cx.background_executor()
                        .spawn(async move {
                            if let Err(error) = crate::notifications::show("Cap", &error) {
                                tracing::warn!(error, "the upload notice did not show");
                            }
                        })
                        .detach();
                }
            }
        },
    )
    .detach();
}

/// The saved link of the capture at `bundle` shows its current edit now: a
/// card of it and an open Recent drop the earlier-link mark.
fn link_now_current(bundle: &Path, cx: &mut App) {
    let card = existing_model(cx).and_then(|model| {
        let id = model
            .read(cx)
            .visible_cards()
            .find(|card| card.bundle == bundle)?
            .id;
        Some((model, id))
    });
    match card {
        Some((model, id)) => model.update(cx, |stack, cx| stack.link_caught_up(id, cx)),
        None => crate::capture_history::link_caught_up(bundle, cx),
    }
}

thread_local! {
    /// Captures whose open editor has just written what it shows, while the
    /// hand-out that asked for it runs.
    static EDITS_TAKEN: std::cell::RefCell<std::collections::HashSet<PathBuf>> =
        std::cell::RefCell::default();
}

/// How often a card asks an open editor to write its edits before giving up,
/// while a render or export holds the editor's output.
const OPEN_EDIT_TRIES: usize = 10;

/// An editor open on the capture at `bundle` writes the edits it shows into
/// the capture first, so whatever the card hands on next (a link, a copy, a
/// save, a drag) is the image as it is on screen, redactions and all. An
/// error when the editor cannot write them, rather than handing on what it
/// would hide.
pub(crate) async fn take_open_edits(
    bundle: &Path,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    for _ in 0..OPEN_EDIT_TRIES {
        let Some(written) =
            cx.update(|cx| crate::app_windows::save_open_screenshot_edits(bundle, cx))
        else {
            return Ok(());
        };
        if written.await == Ok(true) {
            return Ok(());
        }
        cx.background_executor()
            .timer(Duration::from_millis(150))
            .await;
    }
    Err(tr::screenshot_card::editor_busy().to_string())
}

async fn prepare_card_save(bundle: &Path, cx: &mut gpui::AsyncApp) -> Result<(), String> {
    crate::screenshot_output::take_open_edits(bundle, cx).await?;
    // The editor can change while its first render runs. Keep the final
    // flush before sampling the edit that the pixel task will read.
    if cx.update(|cx| crate::screenshot_output::editor_open(bundle, cx)) {
        crate::screenshot_output::take_open_edits(bundle, cx).await?;
    }
    Ok(())
}

/// The link for the capture at `bundle`, which shows `shown` unless it has
/// an edit: see [`share_turn`]. `None` when a newer request for the same
/// capture took over (that one hands out the link), or when the plan has no
/// links and the Pro dialog took over. Every Get link of a
/// screenshot goes through here: the card's, the pin's and the editor's.
pub(crate) async fn share_link(
    bundle: PathBuf,
    shown: PathBuf,
    cx: &mut gpui::AsyncApp,
) -> Result<Option<SavedShare>, String> {
    share_link_with(bundle, shown, None, cx).await
}

/// What the person chose for a new link: its name and organization. A
/// capture that already has a link keeps it as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LinkOptions {
    pub name: Option<String>,
    pub organization_id: Option<String>,
}

/// [`share_link`], with `options` for a link made now.
pub(crate) async fn share_link_with(
    bundle: PathBuf,
    shown: PathBuf,
    options: Option<LinkOptions>,
    cx: &mut gpui::AsyncApp,
) -> Result<Option<SavedShare>, String> {
    take_open_edits(&bundle, cx).await?;
    let slot = upload_slot(&bundle);
    match share_turn(&slot, &bundle, &shown, &AppShare(cx.clone(), options)).await? {
        Shared::Link(link) => Ok(Some(link)),
        Shared::Superseded => Ok(None),
        Shared::SignIn => {
            cx.update(|cx| {
                crate::sign_in::SignIn::global(cx).update(cx, |sign_in, cx| {
                    sign_in.start(crate::sign_in::SignInOrigin::Settings, cx)
                });
            });
            Err(tr::editor::export::sign_in_required().to_string())
        }
        // The Pro dialog says why; the card or editor just goes back to rest.
        Shared::Upgrade => {
            cx.update(crate::auth::offer_pro_for_links);
            Ok(None)
        }
        Shared::Gone | Shared::NoLink => {
            Err("The screenshot's record no longer exists.".to_string())
        }
    }
}

fn can_share_original(bundle: &Path, image: &Path) -> bool {
    use crate::screenshot_canvas::output;
    image != output::edited_path(bundle) && output::display_image(bundle).as_deref() == Some(image)
}

fn read_share_image(image: &Path, expected: Option<&str>) -> Result<Option<Vec<u8>>, String> {
    let bytes =
        std::fs::read(image).map_err(|error| format!("Could not read the screenshot: {error}"))?;
    let Some(bundle) = image.parent() else {
        return Err(tr::screenshot_card::editor_busy().to_string());
    };
    let matches = match expected {
        Some(hash) => edit_bytes_fingerprint(&bytes) == hash,
        None => can_share_original(bundle, image),
    };
    Ok((matches && !crate::screenshot_canvas::stale_edit::is_stale(bundle)).then_some(bytes))
}

async fn upload_with_options(
    bytes: Vec<u8>,
    options: LinkOptions,
    cx: &mut gpui::AsyncApp,
) -> Result<crate::recordings_overlay::ScreenshotUpload, String> {
    use crate::recordings_overlay::ScreenshotUpload;
    use crate::upload::ScreenshotShareOutcome;
    let upload = gpui_tokio::Tokio::spawn(cx, async move {
        crate::upload::upload_named_screenshot(
            bytes,
            "image/png",
            options.organization_id,
            options.name,
        )
        .await
    });
    match upload.await {
        Ok(Ok(Some(ScreenshotShareOutcome::Uploaded(item)))) => Ok(ScreenshotUpload::Uploaded {
            id: item.id,
            link: item.link,
        }),
        Ok(Ok(Some(ScreenshotShareOutcome::NotAuthenticated))) => Ok(ScreenshotUpload::SignIn),
        Ok(Ok(Some(ScreenshotShareOutcome::UpgradeRequired))) => Ok(ScreenshotUpload::Upgrade),
        Ok(Ok(None)) => Ok(ScreenshotUpload::Gone),
        Ok(Err(error)) => Err(error),
        Err(error) => Err(format!("Upload task failed: {error}")),
    }
}

/// What a Get link request for a capture ended with.
#[derive(Debug, PartialEq, Eq)]
enum Shared {
    Link(SavedShare),
    /// A newer request for the same capture took over.
    Superseded,
    SignIn,
    Upgrade,
    /// The saved record was deleted on the web (a link update only).
    Gone,
    /// No saved record to update (a link update only).
    NoLink,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingUpload {
    id: String,
    options: Option<LinkOptions>,
}

/// Get link requests for one capture take turns, and the newest one wins:
/// requests share a slot per bundle, numbered as they come.
struct UploadSlot {
    latest: std::sync::atomic::AtomicU64,
    turn: futures_util::lock::Mutex<()>,
    /// A record an overtaken request uploaded into without saving: the
    /// request that takes over uploads into it rather than making another.
    pending: std::sync::Mutex<Option<PendingUpload>>,
}

impl UploadSlot {
    fn new() -> Self {
        Self {
            latest: std::sync::atomic::AtomicU64::new(0),
            turn: futures_util::lock::Mutex::new(()),
            pending: std::sync::Mutex::new(None),
        }
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, Option<PendingUpload>> {
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn remember(&self, id: &str, options: Option<&LinkOptions>) {
        *self.pending() = Some(PendingUpload {
            id: id.to_string(),
            options: options.cloned(),
        });
    }

    fn overtaken(&self, ticket: u64) -> bool {
        self.latest.load(std::sync::atomic::Ordering::SeqCst) != ticket
    }
}

fn upload_slot(bundle: &Path) -> std::sync::Arc<UploadSlot> {
    static SLOTS: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, std::sync::Arc<UploadSlot>>>,
    > = std::sync::LazyLock::new(Default::default);
    SLOTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .entry(bundle.to_path_buf())
        .or_insert_with(|| std::sync::Arc::new(UploadSlot::new()))
        .clone()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ShareDestination {
    New(Option<LinkOptions>),
    Record { id: String, require_existing: bool },
}

/// The capture's state and the network, for a turn.
trait ShareOps {
    fn options(&self) -> Option<&LinkOptions>;
    async fn source(&self, bundle: &Path, shown: &Path) -> ShareSource;
    /// The fingerprint of the edit the capture has now, if any.
    async fn current(&self, bundle: &Path) -> Result<CheckedEdit, String>;
    /// An `update` never makes a deleted record again.
    async fn upload(
        &self,
        image: PathBuf,
        expected: Option<&str>,
        destination: ShareDestination,
    ) -> Result<crate::recordings_overlay::ScreenshotUpload, String>;
    fn save(&self, bundle: &Path, id: String, link: String, content_hash: Option<String>);
    /// See [`crate::recordings_overlay::forget_share_link`].
    fn forget(&self, bundle: &Path, id: &str);
    /// The saved record `id` now holds a new image behind its old link.
    fn replaced(&self, id: &str);
    /// Before an upload into the saved record `id`: see
    /// [`crate::recordings_overlay::distrust_share_link`].
    fn distrust(&self, bundle: &Path, id: &str) -> Result<(), String>;
}

struct AppShare(gpui::AsyncApp, Option<LinkOptions>);

/// Get link for a capture from outside the card stack, by the card's rule:
/// its saved link only when that link shows the current edit, else the edit
/// uploaded into the same record. An older edit is drawn again first.
pub(crate) async fn share_capture(
    bundle: PathBuf,
    shown: PathBuf,
    cx: &mut gpui::AsyncApp,
) -> Result<crate::recordings_overlay::ShareOutcome, String> {
    use crate::recordings_overlay::ShareOutcome;
    take_open_edits(&bundle, cx).await?;
    let slot = upload_slot(&bundle);
    match share_turn(&slot, &bundle, &shown, &AppShare(cx.clone(), None)).await? {
        Shared::Link(share) => Ok(ShareOutcome::Link(share.link)),
        Shared::Superseded => Ok(ShareOutcome::Superseded),
        Shared::SignIn => Ok(ShareOutcome::SignIn),
        Shared::Upgrade => Ok(ShareOutcome::Upgrade),
        Shared::Gone | Shared::NoLink => {
            Err("The screenshot's record no longer exists.".to_string())
        }
    }
}

impl ShareOps for AppShare {
    fn options(&self) -> Option<&LinkOptions> {
        self.1.as_ref()
    }

    async fn source(&self, bundle: &Path, shown: &Path) -> ShareSource {
        let mut cx = self.0.clone();
        if crate::screenshot_canvas::stale_edit::ensure(bundle, &mut cx)
            .await
            .is_err()
        {
            // No saved link and no record to update: the upload, which
            // refuses a stale edit, is the only way on.
            return ShareSource {
                image: crate::screenshot_canvas::output::edited_path(bundle),
                link: None,
                video_id: None,
                saved_id: None,
                saved_hash: None,
                content_hash: None,
            };
        }
        let (bundle, shown) = (bundle.to_path_buf(), shown.to_path_buf());
        self.0
            .background_executor()
            .spawn(async move { share_source(&bundle, &shown) })
            .await
    }

    async fn current(&self, bundle: &Path) -> Result<CheckedEdit, String> {
        let editor_edit = || {
            self.0.update(|cx| {
                let Some(handle) = crate::app_windows::screenshot_editor_handle(bundle, cx) else {
                    return Ok(None);
                };
                handle
                    .read(cx)
                    .map_err(|_| tr::screenshot_card::editor_busy().to_string())?
                    .link_edit()
                    .map(|edit| Some((handle.window_id(), edit)))
            })
        };
        let before = editor_edit()?;
        let check = bundle.to_path_buf();
        let edit = self
            .0
            .background_executor()
            .spawn(async move { CheckedEdit::load(&check) })
            .await;
        let after = editor_edit()?;
        if after.is_some() && after != before {
            return Err(tr::screenshot_card::editor_busy().to_string());
        }
        edit
    }

    async fn upload(
        &self,
        image: PathBuf,
        expected: Option<&str>,
        destination: ShareDestination,
    ) -> Result<crate::recordings_overlay::ScreenshotUpload, String> {
        let mut cx = self.0.clone();
        if let Some(bundle) = image.parent() {
            crate::screenshot_canvas::stale_edit::ensure(bundle, &mut cx).await?;
        }
        let expected = expected.map(str::to_owned);
        let Some(bytes) = cx
            .background_executor()
            .spawn(async move { read_share_image(&image, expected.as_deref()) })
            .await?
        else {
            return Ok(crate::recordings_overlay::ScreenshotUpload::Changed);
        };
        #[cfg(test)]
        if let Some(upload) =
            cx.update(|cx| cx.try_global::<share_turn_tests::TestUpload>().cloned())
        {
            upload.started.send(bytes).unwrap();
            upload.release.recv_async().await.unwrap();
            return Ok(crate::recordings_overlay::ScreenshotUpload::Uploaded {
                id: "test".into(),
                link: "https://example.invalid/test".into(),
            });
        }
        match destination {
            ShareDestination::New(Some(options)) => {
                upload_with_options(bytes, options, &mut cx).await
            }
            ShareDestination::New(None) => {
                crate::recordings_overlay::upload_screenshot_bytes(bytes, None, false, &mut cx)
                    .await
            }
            ShareDestination::Record {
                id,
                require_existing,
            } => {
                crate::recordings_overlay::upload_screenshot_bytes(
                    bytes,
                    Some(id),
                    require_existing,
                    &mut cx,
                )
                .await
            }
        }
    }

    fn save(&self, bundle: &Path, id: String, link: String, content_hash: Option<String>) {
        crate::recordings_overlay::save_share_link(bundle, id, link, content_hash);
    }

    fn forget(&self, bundle: &Path, id: &str) {
        crate::recordings_overlay::forget_share_link(bundle, id);
    }

    fn replaced(&self, id: &str) {
        let id = id.to_string();
        let mut cx = self.0.clone();
        gpui_tokio::Tokio::spawn(&mut cx, crate::upload::screenshot_replaced(id)).detach();
    }

    fn distrust(&self, bundle: &Path, id: &str) -> Result<(), String> {
        crate::recordings_overlay::distrust_share_link(bundle, id)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CheckedEdit {
    version: Option<crate::automation::FileFingerprint>,
    hash: Option<String>,
}

impl CheckedEdit {
    fn matches_display(&self, bundle: &Path, shown: &Path) -> bool {
        self.hash.is_some() || can_share_original(bundle, shown)
    }

    fn version(bundle: &Path) -> Result<Option<crate::automation::FileFingerprint>, String> {
        let image = crate::screenshot_canvas::output::edited_path(bundle);
        match crate::automation::file_fingerprint(&image) {
            Ok(version) => Ok(Some(version)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(tr::screenshot_card::editor_busy().to_string()),
        }
    }

    fn load(bundle: &Path) -> Result<Self, String> {
        let version = Self::version(bundle)?;
        let hash = version
            .as_ref()
            .map(|_| {
                let image = crate::screenshot_canvas::output::edited_path(bundle);
                edit_fingerprint(&image)
                    .ok_or_else(|| tr::screenshot_card::editor_busy().to_string())
            })
            .transpose()?;
        Ok(Self { version, hash })
    }

    fn is_current(&self, bundle: &Path) -> bool {
        !crate::screenshot_canvas::stale_edit::is_stale(bundle)
            && Self::version(bundle).is_ok_and(|version| version == self.version)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SavedShare {
    id: String,
    pub(crate) link: String,
    saved_hash: Option<String>,
    edit: CheckedEdit,
}

impl SavedShare {
    fn is_current(&self, bundle: &Path) -> bool {
        RecordingMeta::load_for_project(bundle)
            .ok()
            .and_then(|meta| meta.sharing)
            .is_some_and(|sharing| {
                sharing.id == self.id
                    && sharing.link == self.link
                    && sharing.content_hash == self.saved_hash
            })
            && self.edit.is_current(bundle)
    }

    fn can_return(&self, bundle: &Path, shown: &Path) -> bool {
        self.is_current(bundle) && self.edit.matches_display(bundle, shown)
    }

    pub(crate) fn run_rules(&self, bundle: &Path) -> bool {
        if self.edit.hash.is_none() || !self.is_current(bundle) {
            return false;
        }
        crate::automation::upload_completed(
            bundle,
            Some(crate::screenshot_canvas::output::edited_path(bundle)),
            Some((self.link.clone(), self.id.clone())),
        );
        true
    }
}

/// How many times a turn uploads again because the capture's edit changed
/// while its upload ran.
const SHARE_ATTEMPTS: usize = 3;

/// One Get link request for the capture at `bundle`. Requests for a capture
/// take turns, so uploads into one saved record never overlap and the
/// newest request's upload lands last. A request overtaken by a newer one,
/// before its turn or by the end of its upload, steps aside without handing
/// out a link. An upload whose image is no longer what the capture shows when
/// it ends is never saved: the edit is uploaded again into the same record
/// first. So no link, saved or handed out, ever ends up showing what an edit
/// hides.
async fn share_turn(
    slot: &UploadSlot,
    bundle: &Path,
    shown: &Path,
    ops: &impl ShareOps,
) -> Result<Shared, String> {
    share_turn_as(slot, bundle, shown, ops, true).await
}

/// A turn as [`share_turn`] takes it. One that does not `take_over` (a link
/// update, see [`update_link_turn`]) waits its turn like any other but never
/// makes a Get link step aside, nor steps aside itself: the link a Get link
/// hands out is the one the person asked for.
async fn share_turn_as(
    slot: &UploadSlot,
    bundle: &Path,
    shown: &Path,
    ops: &impl ShareOps,
    take_over: bool,
) -> Result<Shared, String> {
    use crate::recordings_overlay::ScreenshotUpload;
    let ticket = take_over.then(|| {
        slot.latest
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    });
    let overtaken = || ticket.is_some_and(|ticket| slot.overtaken(ticket));
    let _turn = slot.turn.lock().await;
    // A record uploaded into without its result being saved, by this turn or
    // an earlier one: what it holds is unknown, so its saved link is never
    // trusted and the next upload goes into it. It is marked before every
    // upload into a record, here and on disk, and cleared only once an
    // upload of the capture's current edit has landed and been saved, so
    // every other way out of a turn (failure, sign-in, upgrade, overtaken,
    // out of attempts) leaves it marked.
    for _ in 0..SHARE_ATTEMPTS {
        if overtaken() {
            return Ok(Shared::Superseded);
        }
        let source = ops.source(bundle, shown).await;
        let record = slot.pending().clone();
        // Read again now the turn is this update's: an update before it may
        // have found the record deleted and forgotten it.
        if !take_over && source.saved_id.is_none() && record.is_none() {
            return Ok(Shared::NoLink);
        }
        if let Some(link) = source.link
            && record
                .as_ref()
                .is_none_or(|pending| Some(&pending.id) != source.saved_id.as_ref())
        {
            let edit = ops.current(bundle).await?;
            if edit.hash != source.content_hash {
                continue;
            }
            let id = source
                .saved_id
                .ok_or_else(|| tr::screenshot_card::editor_busy().to_string())?;
            let saved = SavedShare {
                id,
                link,
                saved_hash: source.saved_hash,
                edit,
            };
            if !saved.can_return(bundle, shown) {
                return Err(tr::screenshot_card::editor_busy().to_string());
            }
            return Ok(if overtaken() {
                Shared::Superseded
            } else {
                Shared::Link(saved)
            });
        }
        let has_saved_record = source.saved_id.is_some();
        let video_id = source.saved_id.or_else(|| {
            record
                .filter(|pending| pending.options.as_ref() == ops.options())
                .map(|pending| pending.id)
        });
        if let Some(id) = &video_id {
            slot.remember(id, ops.options());
            ops.distrust(bundle, id)?;
        }
        let into_saved = video_id.is_some();
        let destination = match &video_id {
            Some(id) => ShareDestination::Record {
                id: id.clone(),
                require_existing: !take_over || !has_saved_record,
            },
            None => ShareDestination::New(ops.options().cloned()),
        };
        let (id, link) = match ops
            .upload(source.image, source.content_hash.as_deref(), destination)
            .await?
        {
            ScreenshotUpload::Changed => continue,
            ScreenshotUpload::Uploaded { id, link } => (id, link),
            ScreenshotUpload::SignIn => return Ok(Shared::SignIn),
            ScreenshotUpload::Upgrade => return Ok(Shared::Upgrade),
            ScreenshotUpload::Gone if take_over && !has_saved_record && into_saved => {
                *slot.pending() = None;
                continue;
            }
            ScreenshotUpload::Gone => {
                if let Some(id) = &video_id {
                    ops.forget(bundle, id);
                }
                *slot.pending() = None;
                return Ok(Shared::Gone);
            }
        };
        slot.remember(&id, ops.options());
        let edit = ops.current(bundle).await?;
        if edit.hash != source.content_hash || !edit.matches_display(bundle, shown) {
            continue;
        }
        if !edit.is_current(bundle) {
            return Err(tr::screenshot_card::editor_busy().to_string());
        }
        if into_saved {
            ops.replaced(&id);
        }
        ops.save(bundle, id.clone(), link.clone(), source.content_hash);
        let saved = SavedShare {
            id,
            link,
            saved_hash: edit.hash.clone(),
            edit,
        };
        if !saved.can_return(bundle, shown) {
            return Err(tr::screenshot_card::editor_busy().to_string());
        }
        *slot.pending() = None;
        if overtaken() {
            return Ok(Shared::Superseded);
        }
        return Ok(Shared::Link(saved));
    }
    Err("The screenshot kept changing while it uploaded.".to_string())
}

/// What updating a capture's shared link ended with.
#[derive(Debug, PartialEq, Eq)]
enum LinkUpdate {
    /// The capture has no saved link.
    NoLink,
    /// The link shows the capture's current edit.
    Updated,
    /// The link's record was deleted on the web; the capture forgot it.
    Gone,
}

/// The capture at `bundle` has a saved link: the image behind it becomes
/// the capture's current edit, uploaded into the same record in a turn like
/// Get link's (see [`share_turn_as`]), so the link stays as it is and anyone
/// holding it sees the edit. Nothing for a capture without a link.
async fn update_link_turn(
    slot: &UploadSlot,
    bundle: &Path,
    shown: &Path,
    ops: &impl ShareOps,
) -> Result<LinkUpdate, String> {
    if ops.source(bundle, shown).await.saved_id.is_none() {
        return Ok(LinkUpdate::NoLink);
    }
    match share_turn_as(slot, bundle, shown, ops, false).await? {
        Shared::Link(_) | Shared::Superseded => Ok(LinkUpdate::Updated),
        Shared::Gone => Ok(LinkUpdate::Gone),
        Shared::NoLink => Ok(LinkUpdate::NoLink),
        Shared::SignIn => Err(tr::editor::export::sign_in_required().to_string()),
        Shared::Upgrade => Err(tr::editor::export::upgrade_message().to_string()),
    }
}

/// The capture at `bundle` has a saved link that is owed its last Done edit:
/// the record is untrusted (an update failed, or Cap quit during one), or it
/// was made from an earlier Done edit. A link the editor's Share made before
/// it took these turns carries a different kind of fingerprint and shows what
/// the editor did, so it is left alone.
fn link_behind_edit(bundle: &Path) -> bool {
    let Some(sharing) = RecordingMeta::load_for_project(bundle)
        .ok()
        .and_then(|meta| meta.sharing)
    else {
        return false;
    };
    let owed = match &sharing.content_hash {
        None => true,
        Some(hash) => hash.starts_with(EDIT_FINGERPRINT_PREFIX),
    };
    // An edit only drawn again from its project waits for a press: the
    // card marks it (see `link_shows_earlier`). One not drawn again yet is
    // left too, so the upload's own redraw cannot stand in for a press.
    owed && !crate::screenshot_canvas::stale_edit::is_stale(bundle)
        && crate::screenshot_canvas::output::edited_image(bundle)
            .filter(|edited| !crate::screenshot_canvas::stale_edit::drawn_again(edited))
            .and_then(|edited| edit_fingerprint(&edited))
            .is_some_and(|current| sharing.content_hash.as_ref() != Some(&current))
}

/// Link updates running with no card to show them, which an app restart
/// waits for like a card's upload.
static LINK_UPDATES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct LinkUpdateRunning;

impl LinkUpdateRunning {
    fn start() -> Self {
        LINK_UPDATES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for LinkUpdateRunning {
    fn drop(&mut self) {
        LINK_UPDATES.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The capture image of every bundle in `dir` whose link is behind its edit.
fn links_behind_edits(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|bundle| bundle.extension().and_then(|ext| ext.to_str()) == Some("cap"))
        .filter(|bundle| link_behind_edit(bundle))
        .filter_map(|bundle| crate::screenshot_editor::bundle_image_path(&bundle))
        .collect()
}

/// Launch is busy for its first seconds; nothing here is urgent.
const RESUME_LINK_UPDATES_AFTER: Duration = Duration::from_secs(10);

/// At launch: every shared capture whose link is behind its edit gets the
/// update it is owed (see [`update_shared_link`]).
pub fn resume_link_updates(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(RESUME_LINK_UPDATES_AFTER)
            .await;
        let dir = crate::library::screenshots_dir();
        let behind = cx
            .background_executor()
            .spawn(async move { links_behind_edits(&dir) })
            .await;
        if !behind.is_empty() {
            tracing::info!(count = behind.len(), "updating shared screenshot links");
        }
        for png in behind {
            cx.update(|cx| update_shared_link(&png, cx));
        }
    })
    .detach();
}

/// The editor wrote an edit of the capture at `png` (its Done, or a card
/// taking an open editor's edits): a link the capture already has is
/// updated to show it, with no new link and nothing on the clipboard. A
/// card of the capture shows the ring meanwhile. A failure leaves the record
/// untrusted, so the next Get link or launch uploads again, and says so
/// quietly.
fn update_shared_link(png: &Path, cx: &mut App) {
    let Some(bundle) = png
        .parent()
        .filter(|parent| parent.extension().and_then(|ext| ext.to_str()) == Some("cap"))
        .map(Path::to_path_buf)
    else {
        return;
    };
    let png = png.to_path_buf();
    let running = LinkUpdateRunning::start();
    cx.spawn(async move |cx| {
        let _running = running;
        let has_link = {
            let bundle = bundle.clone();
            cx.background_executor()
                .spawn(async move {
                    RecordingMeta::load_for_project(&bundle)
                        .ok()
                        .is_some_and(|meta| meta.sharing.is_some())
                })
                .await
        };
        if !has_link {
            return;
        }
        let card = cx.update(|cx| {
            existing_model(cx)
                .and_then(|model| model.update(cx, |stack, cx| stack.begin_link_update(&png, cx)))
        });
        let slot = upload_slot(&bundle);
        let result = update_link_turn(&slot, &bundle, &png, &AppShare(cx.clone(), None)).await;
        match &result {
            Ok(LinkUpdate::Updated) => tracing::info!("screenshot share link updated to the edit"),
            Ok(LinkUpdate::Gone) => tracing::info!("screenshot share link was deleted on the web"),
            Ok(LinkUpdate::NoLink) => {}
            Err(error) => tracing::warn!(error, "updating the screenshot share link failed"),
        }
        let failed = result.is_err();
        let shown = cx.update(|cx| {
            existing_model(cx).is_some_and(|model| {
                model.update(cx, |stack, cx| stack.end_link_update(card, failed, cx))
            })
        });
        if failed && !shown && crate::notifications::enabled() {
            let notice = tr::screenshot_card::link_update_failed().to_string();
            cx.background_executor()
                .spawn(async move {
                    if let Err(error) = crate::notifications::show("Cap", &notice) {
                        tracing::warn!(error, "the link update notice did not show");
                    }
                })
                .await;
        }
    })
    .detach();
}

/// The three Quick Access Overlay shortcut slots, for the shortcut list to
/// register: everything a slot needs, unbound by default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OverlayAction {
    /// Show or hide cards.
    Toggle,
    SaveAll,
    CloseAll,
}

impl OverlayAction {
    pub const ALL: [Self; 3] = [Self::Toggle, Self::SaveAll, Self::CloseAll];

    pub fn run(self) -> fn(&mut App) {
        match self {
            Self::Toggle => toggle_overlays,
            Self::SaveAll => save_all,
            Self::CloseAll => close_all,
        }
    }

    /// Stable store keys for the shortcut bindings.
    pub fn store_key(self) -> &'static str {
        match self {
            Self::Toggle => "toggleOverlays",
            Self::SaveAll => "saveAllOverlays",
            Self::CloseAll => "closeAllOverlays",
        }
    }

    pub fn menu_title(self, hidden: bool) -> &'static str {
        match self {
            Self::Toggle if hidden => tr::screenshot_card::actions::show_overlays(),
            Self::Toggle => tr::screenshot_card::actions::hide_overlays(),
            Self::SaveAll => tr::screenshot_card::actions::save_all(),
            Self::CloseAll => tr::screenshot_card::actions::close_all(),
        }
    }

    /// The slot's name in the app and tray menus, in Title Case.
    pub fn menu_label(self) -> &'static str {
        match self {
            Self::Toggle => tr::screenshot_card::actions::toggle_label(),
            Self::SaveAll => tr::screenshot_card::actions::save_all(),
            Self::CloseAll => tr::screenshot_card::actions::close_all(),
        }
    }

    /// The slot's name on Settings › Shortcuts, in sentence case.
    pub fn settings_label(self) -> &'static str {
        match self {
            Self::Toggle => tr::screenshot_card::actions::toggle_setting(),
            Self::SaveAll => tr::screenshot_card::actions::save_all_setting(),
            Self::CloseAll => tr::screenshot_card::actions::close_all_setting(),
        }
    }

    /// `(phrase, sentence)` for the shortcut list.
    pub fn effect(self) -> (fn() -> &'static str, fn() -> &'static str) {
        match self {
            Self::Toggle => (
                tr::screenshot_card::actions::toggle_effect,
                tr::screenshot_card::actions::toggle_sentence,
            ),
            Self::SaveAll => (
                tr::screenshot_card::actions::save_all_effect,
                tr::screenshot_card::actions::save_all_sentence,
            ),
            Self::CloseAll => (
                tr::screenshot_card::actions::close_all_effect,
                tr::screenshot_card::actions::close_all_sentence,
            ),
        }
    }

    /// The settings group these slots sit in.
    pub fn group_title() -> &'static str {
        tr::screenshot_card::actions::group()
    }
}

/// Show or hide cards: folds the stack into its tab, or brings it back.
pub fn toggle_overlays(cx: &mut App) {
    let Some(model) = existing_model(cx) else {
        return;
    };
    model.update(cx, |stack, cx| {
        if stack.folded || stack.fold_anim.is_some_and(|(_, hiding)| hiding) {
            stack.set_folded(false, cx);
        } else if stack.row_count() > 0 {
            stack.set_folded(true, cx);
        }
    });
}

/// Whether the stack is folded into its tab: the menu row reads Show.
pub fn overlays_hidden(cx: &App) -> bool {
    existing_model(cx).is_some_and(|model| model.read(cx).folded)
}

/// Save All Cards: every card's capture to the export location. The
/// cards stay.
pub fn save_all(cx: &mut App) {
    let Some(model) = existing_model(cx) else {
        return;
    };
    model.update(cx, |stack, cx| {
        let ids: Vec<u64> = stack
            .visible_cards()
            .filter(|card| card.leaving.is_none())
            .map(|card| card.id)
            .collect();
        for id in ids {
            stack.save_quietly(id, cx);
        }
    });
}

/// Close All Cards: every card closes at once, with no question. Nothing is
/// lost: each capture stays in the library, and Restore Last Capture and
/// Recent Captures bring it back.
pub fn close_all(cx: &mut App) {
    let Some(model) = existing_model(cx) else {
        return;
    };
    model.update(cx, |stack, cx| {
        while let Some(row) = stack.preparing.last() {
            stack.dismiss_preparing(row.id, cx);
        }
        let ids: Vec<u64> = stack.visible_cards().map(|card| card.id).collect();
        for id in ids {
            stack.close(id, cx);
        }
    });
}

/// Keep native capture protection on between screenshots. ScreenCaptureKit
/// can still record a window with NSWindowSharingNone.
const ALWAYS_EXCLUDED: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Whether captures leave the cards out on their own, so a screenshot need
/// not take them down first: every card window on screen has to report it
/// (Windows keeps them capturable on a streamed desktop or when exclusion is
/// switched off, and then they are taken down as before).
pub fn stays_out_of_captures(cx: &mut App) -> bool {
    if !ALWAYS_EXCLUDED {
        return false;
    }
    windows_on_screen(cx).into_iter().all(|handle| {
        handle
            .update(cx, |_, window, _| platform::native_window(window))
            .ok()
            .flatten()
            .is_some_and(|native| platform::window_capture_hidden(&native))
    })
}

pub fn set_capture_excluded(excluded: bool, cx: &mut App) {
    let model = model(cx);
    if cfg!(target_os = "macos") && excluded {
        hide_for(Capture::Recording, cx);
        return;
    }
    let excluded = excluded || ALWAYS_EXCLUDED;
    let windows = model.update(cx, |stack, _| {
        stack.capture_excluded = excluded;
        (
            stack.window,
            stack.tip_windows(),
            stack.preview.map(|(_, handle)| handle),
            stack.note_window.map(|(handle, _)| handle),
        )
    });
    let (stack, tips, preview, note) = windows;
    if let Some(handle) = stack {
        exclude_window(handle, excluded, cx);
    }
    for handle in tips {
        exclude_window(handle, excluded, cx);
    }
    if let Some(handle) = preview {
        exclude_window(handle, excluded, cx);
    }
    if let Some(handle) = note {
        exclude_window(handle, excluded, cx);
    }
}

/// Brings back the most recently closed card. Tray, shortcut and the card's
/// own menu all end here.
pub fn restore_last(cx: &mut App) {
    let hooks = hooks(cx);
    if let Some(message) = hooks.history_off.and_then(|off| off()) {
        show_alert(message, "", cx);
        return;
    }
    let model = model(cx);
    let (plan, on_screen) = model.update(cx, |stack, _| {
        // A card kept only while its save finishes is closed, not on screen.
        let on_screen: Vec<PathBuf> = stack
            .visible_cards()
            .map(|card| card.png.clone())
            .collect();
        let session = stack.closed.pop(&on_screen, |path| path.exists());
        (
            plan_restore(session, hooks.latest_capture.is_some()),
            on_screen,
        )
    });
    match plan {
        RestorePlan::Card(png) => bring_back_card(&model, png, cx),
        RestorePlan::AskHistory => {
            let Some(latest) = hooks.latest_capture else {
                return;
            };
            let found = cx.background_executor().spawn(async move { latest() });
            cx.spawn(async move |cx| {
                let found = found.await;
                cx.update(|cx| match restore_outcome(found) {
                    RestoreOutcome::Run(restore) => restore(cx),
                    RestoreOutcome::Alert(title, body) => show_alert(title, body, cx),
                });
            })
            .detach();
        }
        RestorePlan::AskLibrary => {
            // Reading the library walks every bundle, so it runs off the
            // main thread.
            let found = cx
                .background_executor()
                .spawn(async move { latest_capture(&on_screen) });
            cx.spawn(async move |cx| {
                let found = found.await;
                cx.update(|cx| match found {
                    Some(png) => {
                        let showing = model.read(cx).visible_cards().any(|card| card.png == png);
                        if !showing {
                            bring_back_card(&model, png, cx);
                        }
                    }
                    None => {
                        tracing::info!("no closed screenshot card to restore");
                        show_alert(
                            tr::screenshot_card::nothing_to_restore(),
                            tr::screenshot_card::nothing_to_restore_body(),
                            cx,
                        );
                    }
                });
            })
            .detach();
        }
    }
}

/// What Restore Last Capture does, before anything blocking runs.
#[derive(Debug, PartialEq)]
enum RestorePlan {
    /// A card for this capture comes back.
    Card(PathBuf),
    /// History decides, off the main thread.
    AskHistory,
    /// The newest library capture comes back, read off the main thread.
    AskLibrary,
}

/// A card closed this session comes back first. After that History decides
/// when it is there; only without it does the newest library capture come
/// back.
fn plan_restore(session: Option<PathBuf>, history: bool) -> RestorePlan {
    match (session, history) {
        (Some(png), _) => RestorePlan::Card(png),
        (None, true) => RestorePlan::AskHistory,
        (None, false) => RestorePlan::AskLibrary,
    }
}

enum RestoreOutcome {
    Run(Box<dyn FnOnce(&mut App) + Send>),
    Alert(&'static str, &'static str),
}

fn restore_outcome(found: LatestCapture) -> RestoreOutcome {
    match found {
        LatestCapture::Item(restore) => RestoreOutcome::Run(restore),
        LatestCapture::Disabled(message) => RestoreOutcome::Alert(message, ""),
        LatestCapture::Empty => RestoreOutcome::Alert(
            tr::screenshot_card::nothing_to_restore(),
            tr::screenshot_card::nothing_to_restore_body(),
        ),
    }
}

fn bring_back_card(model: &Entity<Stack>, png: PathBuf, cx: &mut App) {
    model.update(cx, |stack, cx| {
        stack.prefs = Settings::load().card;
        if stack.prefs.follow_active_screen {
            stack.display = active_display();
        }
        stack.bring_back(png, cx);
    });
}

/// A modal runs its own event loop, so it waits for a clean borrow.
fn show_alert(title: &'static str, body: &'static str, cx: &mut App) {
    cx.spawn(async move |_| platform::alert_dialog(title, body))
        .detach();
}

/// A failure in the card's own words: the shared sign-in message talks
/// about recordings.
fn card_message(message: String) -> String {
    if message == tr::editor::export::sign_in_required() {
        tr::screenshot_card::sign_in_to_upload().to_string()
    } else {
        message
    }
}

/// The newest screenshot in the library that is not on screen: Restore Last
/// Capture after a relaunch when History is not there to decide.
fn latest_capture(on_screen: &[PathBuf]) -> Option<PathBuf> {
    let shots = crate::library::list_screenshots_limited(8)
        .into_iter()
        .map(|shot| Shot {
            png: shot.path,
            taken_ms: shot.sort_time_millis,
        })
        .collect();
    pick_latest(shots, on_screen, |shot| shot.png.exists())
}

/// A capture in the library, as Restore Last Capture weighs it.
struct Shot {
    png: PathBuf,
    taken_ms: f64,
}

/// The newest of `shots` that is not on screen and that `allowed` accepts.
fn pick_latest(
    mut shots: Vec<Shot>,
    on_screen: &[PathBuf],
    allowed: impl Fn(&Shot) -> bool,
) -> Option<PathBuf> {
    shots.sort_by(|a, b| b.taken_ms.total_cmp(&a.taken_ms));
    shots
        .into_iter()
        .find(|shot| !on_screen.contains(&shot.png) && allowed(shot))
        .map(|shot| shot.png)
}

/// History's Restore for a screenshot: the capture comes back as a new card
/// on top of the stack, exactly as a fresh capture would, unless it is
/// already showing.
pub fn restore(png: PathBuf, cx: &mut App) {
    // The card is all Restore wants; which one it is does not matter here.
    let _ = card_for(png, cx);
}

/// Recent Captures' Get link for a screenshot: the capture comes up as a
/// card (or the card already showing it is used), and Get link runs there,
/// exactly as a click on the card's own Get link: one click, the ring, the
/// link on the clipboard.
pub fn get_link(png: PathBuf, cx: &mut App) {
    if let Some((model, id)) = card_for(png, cx) {
        model.update(cx, |stack, cx| stack.upload(id, cx));
    }
}

/// The card for `png`: the one showing it, or a new one on top of the stack,
/// as a fresh capture brings. `None` when the file is gone.
fn card_for(png: PathBuf, cx: &mut App) -> Option<(Entity<Stack>, u64)> {
    if !png.exists() {
        return None;
    }
    let model = model(cx);
    let id = model.update(cx, |stack, cx| {
        if let Some(card) = stack.visible_cards().find(|card| card.png == png) {
            return card.id;
        }
        stack.prefs = Settings::load().card;
        if stack.prefs.follow_active_screen {
            stack.display = active_display();
        }
        stack.bring_back(png, cx)
    });
    Some((model, id))
}

/// What other features lend the card, registered once at startup. Each is
/// optional: without it the card leaves that part out or uses its own
/// default.
#[derive(Clone, Copy, Default)]
pub struct Hooks {
    /// Copy Text from Screen's recognition on an image file. Adds "Copy Text" to
    /// the card's menu.
    pub extract_text: Option<fn(PathBuf, &mut App)>,
    /// Where Save As starts and the file name it suggests, for a capture's
    /// bundle: the export folder and the file-name template.
    pub save_as: Option<fn(&Path) -> (PathBuf, String)>,
    /// History's message when it keeps nothing (Keep History: Never).
    /// Restore Last Capture shows it instead of restoring anything, even a
    /// card closed this session.
    pub history_off: Option<fn() -> Option<&'static str>>,
    /// The newest capture History can bring back, with retention, Clear and
    /// removed items applied, so it survives a relaunch. Restore Last
    /// Capture asks when nothing was closed this session. Blocking: it runs
    /// off the main thread. Without it, the newest screenshot in the library
    /// comes back.
    pub latest_capture: Option<fn() -> LatestCapture>,
}

/// What History has for Restore Last Capture.
pub enum LatestCapture {
    /// History keeps nothing; the message to show.
    Disabled(&'static str),
    /// Nothing left to bring back.
    Empty,
    /// Brings the item back (a screenshot comes back as a card).
    Item(Box<dyn FnOnce(&mut App) + Send>),
}

struct HooksGlobal(Hooks);

impl Global for HooksGlobal {}

pub fn register_hooks(hooks: Hooks, cx: &mut App) {
    cx.set_global(HooksGlobal(hooks));
}

pub(crate) fn hooks(cx: &App) -> Hooks {
    cx.try_global::<HooksGlobal>()
        .map(|hooks| hooks.0)
        .unwrap_or_default()
}

/// The editor's Done wrote `image` for the capture at `png` (the card's own
/// file, or a rendered copy): the card stays and shows, copies, saves and
/// drags the edited image from now on.
pub fn edited(png: &Path, image: &Path, cx: &mut App) {
    update_shared_link(png, cx);
    let Some(model) = existing_model(cx) else {
        return;
    };
    model.update(cx, |stack, cx| {
        let Some(id) = stack.cards.iter().find(|card| card.png == png).map(|card| card.id) else {
            return;
        };
        if let Some(card) = stack.card_mut(id) {
            card.edited = (image != png).then(|| image.to_path_buf());
            card.edits += 1;
            // A save or a drag copy from before the edit no longer matches
            // what is shown.
            card.saved_to = None;
            card.drag_file = None;
        }
        stack.prepare_thumbnails(id, cx);
        cx.notify();
    });
}

/// The settings page changed a card preference: lay the stack out again.
pub fn settings_changed(cx: &mut App) {
    if let Some(model) = existing_model(cx) {
        model.update(cx, |stack, cx| {
            let was = stack.prefs.size;
            stack.prefs = Settings::load().card;
            if stack.prefs.size > was {
                let ids: Vec<u64> = stack.visible_cards().map(|card| card.id).collect();
                for id in ids {
                    stack.prepare_thumbnails(id, cx);
                }
            }
            stack.reschedule_auto_close(cx);
            cx.notify();
        });
        follow_pointer(&model, cx);
    }
}

/// Something else in the corner changed size (the Studio stack): place the
/// cards again if that moves them.
pub fn relayout(cx: &mut App) {
    if let Some(model) = existing_model(cx) {
        let wanted = model.read(cx).wanted_shape(cx);
        if wanted != model.read(cx).shape && model.read(cx).window.is_some() {
            model.update(cx, |_, cx| cx.notify());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    Recording,
    Screenshot,
}

/// Takes the stack off screen while a capture runs. Returns whether it was
/// up, so a screenshot can wait for the compositor to drop it.
pub fn hide_for(capture: Capture, cx: &mut App) -> bool {
    let Some(model) = existing_model(cx) else {
        return false;
    };
    let visible = model.read(cx).window.is_some();
    let (handle, preview, note) = model.update(cx, |stack, cx| {
        stack.set_hidden(capture, true, cx);
        if cfg!(target_os = "macos")
            && capture == Capture::Recording
            && let Some(id) = stack.hovered
        {
            stack.set_hovered(id, false, cx);
            stack.shown_hovered = None;
        }
        stack.close_tip_now(cx);
        stack.release_keys(cx);
        stack.shape = None;
        stack.drop_preview_watch(cx);
        (
            stack.window.take(),
            stack.preview.take(),
            stack.note_window.take(),
        )
    });
    if let Some(handle) = handle {
        close_window(handle, cx);
    }
    if let Some((_, preview)) = preview {
        preview::close(preview, cx);
    }
    // In the same turn as the rest: a grab right after must not find it.
    if let Some((note, _)) = note {
        tips::close(note, cx);
    }
    visible
}

/// Every window the cards have on screen now (the stack or its tab, the
/// tooltip and any still fading out, the preview, the first-use tip), for a
/// capture to leave out.
pub(crate) fn windows_on_screen(cx: &App) -> Vec<gpui::AnyWindowHandle> {
    let Some(model) = existing_model(cx) else {
        return Vec::new();
    };
    let stack = model.read(cx);
    stack
        .window
        .map(Into::into)
        .into_iter()
        .chain(stack.tip_windows().into_iter().map(Into::into))
        .chain(stack.preview.map(|(_, preview)| preview.into()))
        .chain(stack.note_window.map(|(note, _)| note.into()))
        .collect()
}

pub fn show_after(capture: Capture, cx: &mut App) {
    if let Some(model) = existing_model(cx) {
        // After the Studio stack has had its turn, so this one can sit above it.
        cx.defer(move |cx| {
            model.update(cx, |stack, cx| stack.set_hidden(capture, false, cx));
        });
    }
}

/// See `recordings_overlay::empty_for_screenshot`: Wayland animates a closing
/// window, so the stack and any preview draw nothing first. One receiver per
/// window, each resolving once its empty frame is on screen.
#[cfg(target_os = "linux")]
pub fn empty_for_screenshot(cx: &mut App) -> Vec<tokio::sync::oneshot::Receiver<()>> {
    fn next_frames(window: &mut gpui::Window) -> tokio::sync::oneshot::Receiver<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |_, _| {
                let _ = sender.send(());
            });
        });
        receiver
    }
    let Some(model) = existing_model(cx) else {
        return Vec::new();
    };
    let mut shown = Vec::new();
    let (window, preview, tips, note) = {
        let stack = model.read(cx);
        (
            stack.window,
            stack.preview,
            stack.tip_windows(),
            stack.note_window.map(|(handle, _)| handle),
        )
    };
    if let Some(handle) = note
        && let Ok(receiver) = handle.update(cx, |view, window, cx| {
            view.empty = true;
            cx.notify();
            next_frames(window)
        })
    {
        shown.push(receiver);
    }
    for handle in tips {
        if let Ok(receiver) = handle.update(cx, |view, window, cx| {
            view.empty = true;
            cx.notify();
            next_frames(window)
        }) {
            shown.push(receiver);
        }
    }
    if let Some(handle) = window {
        model.update(cx, |stack, cx| {
            stack.emptied_for_screenshot = true;
            cx.notify();
        });
        if let Ok(receiver) = handle.update(cx, |_, window, cx| {
            cx.notify();
            next_frames(window)
        }) {
            shown.push(receiver);
        }
    }
    if let Some((_, handle)) = preview
        && let Ok(receiver) = handle.update(cx, |view, window, cx| {
            view.empty = true;
            cx.notify();
            next_frames(window)
        })
    {
        shown.push(receiver);
    }
    shown
}

/// A save or upload is still running.
pub fn work_in_flight(cx: &App) -> bool {
    existing_model(cx).is_some_and(|model| {
        let stack = model.read(cx);
        stack.saving_captures > 0
            || stack
                .cards
                .iter()
                .any(|card| card.state.is_busy() || !card.saving.is_empty())
    }) || LINK_UPDATES.load(std::sync::atomic::Ordering::SeqCst) > 0
}

/// A global shortcut went down or up. True when it was one of the card keys
/// held while the pointer is over a card; those act on the way down.
pub fn hotkey_event(id: u32, pressed: bool, cx: &mut App) -> bool {
    let Some(model) = existing_model(cx) else {
        return false;
    };
    if model.read(cx).preview_esc.iter().any(|key| key.id() == id) {
        // Recent sits above the preview, so it takes Esc first.
        if pressed && !crate::capture_history::escape(cx) {
            model.update(cx, |stack, cx| stack.close_preview(cx));
        }
        return true;
    }
    let (owned, hovered, window) = {
        let stack = model.read(cx);
        (stack.keys.owns(id), stack.hovered, stack.window)
    };
    if !owned {
        return false;
    }
    if !pressed {
        return true;
    }
    let (Some(key), Some(card)) = (Key::from_id(id), hovered) else {
        return true;
    };
    if !model.update(cx, |stack, cx| stack.card_key_down(key, cx)) {
        return true;
    }
    tracing::info!(?key, "screenshot card key");
    match key {
        Key::Save => {
            if let Some(window) = window {
                window
                    .update(cx, |view, window, cx| view.save(card, false, window, cx))
                    .ok();
            }
        }
        Key::LinkOptions => {
            if let Some(window) = window {
                window
                    .update(cx, |view, window, cx| view.link_options(card, window, cx))
                    .ok();
            }
        }
        key => model.update(cx, |stack, cx| stack.key(card, key, cx)),
    }
    true
}

/// The display under the pointer, where a new card goes when "Move to
/// active screen" is on.
fn active_display() -> Option<scap_targets::Display> {
    scap_targets::Display::get_containing_cursor()
}

/// The stack's surface on Wayland: anchored to its display's top-left corner
/// at the stack's offset, above windows, taking the keyboard only when clicked.
#[cfg(target_os = "linux")]
fn wayland_layer_kind(
    bounds: gpui::Bounds<gpui::Pixels>,
    display: gpui::Bounds<gpui::Pixels>,
) -> WindowKind {
    use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
    WindowKind::LayerShell(LayerShellOptions {
        namespace: "cap-card".into(),
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::LEFT,
        exclusive_zone: Some(gpui::px(-1.)),
        margin: Some((
            bounds.origin.y - display.origin.y,
            gpui::px(0.),
            gpui::px(0.),
            bounds.origin.x - display.origin.x,
        )),
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        ..Default::default()
    })
}

#[cfg(all(test, target_os = "linux"))]
mod layer_shell_tests {
    use super::*;
    use gpui::{Bounds, point, px, size};

    #[test]
    fn stack_layer_is_placed_from_the_display_edge_not_below_bars() {
        let display = Bounds::new(point(px(1920.), px(0.)), size(px(1920.), px(1080.)));
        let bounds = Bounds::new(point(px(1936.), px(700.)), size(px(320.), px(364.)));
        let WindowKind::LayerShell(options) = wayland_layer_kind(bounds, display) else {
            panic!("the stack is not a layer-shell surface");
        };
        assert_eq!(options.exclusive_zone, Some(px(-1.)));
        assert_eq!(options.margin, Some((px(700.), px(0.), px(0.), px(16.))));
    }
}

/// Wayland popups opened on the cards' window (its tip note), as
/// (window, popup). A desktop drops the app that destroys a window with a
/// popup still open on it, so those go first.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct PopupsOnStack(Vec<(gpui::AnyWindowHandle, gpui::AnyWindowHandle)>);

#[cfg(target_os = "linux")]
impl Global for PopupsOnStack {}

#[cfg(target_os = "linux")]
fn popup_opened_on_stack(stack: gpui::AnyWindowHandle, popup: gpui::AnyWindowHandle, cx: &mut App) {
    cx.default_global::<PopupsOnStack>().0.push((stack, popup));
}

fn close_window(handle: WindowHandle<CardView>, cx: &mut App) {
    #[cfg(target_os = "linux")]
    crate::linux_menu::close_on(handle.into(), cx);
    #[cfg(target_os = "linux")]
    if cx.has_global::<PopupsOnStack>() {
        let stack: gpui::AnyWindowHandle = handle.into();
        let popups = &mut cx.global_mut::<PopupsOnStack>().0;
        let (open, kept): (Vec<_>, Vec<_>) = popups.drain(..).partition(|(on, _)| *on == stack);
        *popups = kept;
        for (_, popup) in open {
            popup.update(cx, |_, window, _| window.remove_window()).ok();
        }
    }
    handle
        .update(cx, |_, window, _| window.remove_window())
        .ok();
}

fn sync_window(model: &Entity<Stack>, cx: &mut App) {
    sync_stack_window(model, cx);
    sync_note(model, cx);
}

/// The tip note sits just above the top card, moving with it, and goes when
/// the stack folds, hides or empties. Each tip shows once, so one that loses
/// its place is not shown again.
fn sync_note(model: &Entity<Stack>, cx: &mut App) {
    let (wanted, shown, excluded) = {
        let stack = model.read(cx);
        let place = stack.note.and_then(|tip| {
            if !stack.preparing.is_empty() {
                return None;
            }
            let top = stack.visible_cards().next()?.id;
            if stack.folded || stack.hidden() || stack.window.is_none() {
                return None;
            }
            let placed = stack.placed?;
            let card = stack.card_rect(top, placed.bounds)?;
            let height = stack.note_height.unwrap_or(tips::HEIGHT);
            Some((
                tip,
                tips::bounds_above(card, placed.work_area, height, stack.prefs.side),
                placed.display_id,
                stack.window.map(|window| (window.into(), placed.bounds)),
            ))
        });
        (place, stack.note_window, stack.capture_excluded)
    };
    match (wanted, shown) {
        (None, None) => {}
        (None, Some((handle, _))) => {
            model.update(cx, |stack, _| {
                stack.note = None;
                stack.note_window = None;
            });
            tips::close(handle, cx);
        }
        (Some((tip, bounds, display_id, stack_window)), None) => {
            let weak = model.downgrade();
            let measured = model.downgrade();
            let handle = tips::open(
                tip,
                bounds,
                display_id,
                excluded,
                stack_window,
                move |cx| {
                    if let Some(model) = weak.upgrade() {
                        model.update(cx, |stack, cx| {
                            stack.note = None;
                            cx.notify();
                        });
                    }
                },
                move |height, cx| {
                    if let Some(model) = measured.upgrade() {
                        model.update(cx, |stack, cx| {
                            stack.note_height = Some(height);
                            cx.notify();
                        });
                    }
                },
                cx,
            );
            model.update(cx, |stack, _| {
                stack.note_window = handle.map(|handle| (handle, bounds));
            });
        }
        (Some((_, bounds, _, _)), Some((handle, at))) if bounds != at => {
            model.update(cx, |stack, _| stack.note_window = Some((handle, bounds)));
            move_window(handle, bounds, cx);
        }
        _ => {}
    }
}

/// Puts a small window at `bounds` (screen points) without reopening it.
fn move_window<V: 'static>(handle: WindowHandle<V>, bounds: gpui::Bounds<gpui::Pixels>, cx: &mut App) {
    // X11: these are override-redirect windows, moved through the X server.
    #[cfg(target_os = "linux")]
    if handle
        .update(cx, |_, window, _| {
            platform::x11_window_id(window).is_some()
                && platform::set_x11_window_frame(
                    window,
                    (
                        f32::from(bounds.origin.x),
                        f32::from(bounds.origin.y),
                        f32::from(bounds.size.width),
                        f32::from(bounds.size.height),
                    ),
                )
        })
        .unwrap_or(false)
    {
        return;
    }
    let native = handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten();
    let Some(native) = native else {
        return;
    };
    // The frame change runs outside any update: AppKit calls back into gpui.
    cx.spawn(async move |_| {
        platform::place_overlay_panel(
            &native,
            f64::from(bounds.origin.x),
            f64::from(bounds.origin.y),
            f64::from(bounds.size.width),
            f64::from(bounds.size.height),
            overlay_level(),
        );
    })
    .detach();
}

/// Leaves `handle`'s window out of screen captures, or puts it back.
fn exclude_window<V: 'static>(handle: WindowHandle<V>, excluded: bool, cx: &mut App) {
    if let Ok(Some(native)) = handle.update(cx, |_, window, _| platform::native_window(window)) {
        platform::set_window_capture_hidden(&native, excluded);
    }
}

fn sync_stack_window(model: &Entity<Stack>, cx: &mut App) {
    // A preview outlives neither its card nor the stack being on screen.
    let stale_preview = {
        let stack = model.read(cx);
        stack.preview.filter(|(id, _)| {
            stack.window.is_none()
                || stack.folded
                || !stack.displayed_cards().any(|card| card.id == *id)
        })
    };
    if let Some((_, handle)) = stale_preview {
        model.update(cx, |stack, cx| {
            stack.preview = None;
            stack.drop_preview_watch(cx);
        });
        preview::close(handle, cx);
    }
    let (wanted, window, shown) = {
        let stack = model.read(cx);
        (stack.wanted_shape(cx), stack.window, stack.shape)
    };
    match (wanted, window) {
        (None, Some(handle)) => {
            model.update(cx, |stack, cx| {
                stack.window = None;
                stack.shape = None;
                stack.release_keys(cx);
            });
            close_window(handle, cx);
            // A closed card whose save is still running stays in the stack,
            // unseen: the stack is gone once none is left to see.
            #[cfg(target_os = "linux")]
            if model.read(cx).row_count() == 0 {
                crate::app_windows::cards_gone(cx);
            }
        }
        (Some(shape), None) => open_window(model, shape, cx),
        (Some(shape), Some(handle)) if Some(shape) != shown => {
            let only_count = shown.is_some_and(|shown| {
                Shape {
                    cards: shape.cards,
                    ..shown
                } == shape
                    && !shape.folded
            });
            if only_count && cfg!(any(target_os = "macos", windows)) {
                let extend = model.update(cx, |stack, _| {
                    stack.shape = Some(shape);
                    // The resize keeps the window's bottom where it is; the
                    // stored bounds follow, since card positions count from
                    // the top. Room a fold is using below the stack stays.
                    let height = gpui::px(
                        layout::stack_height(shape.cards, stack.prefs.card_height()) + stack.extend,
                    );
                    if let Some(placed) = &mut stack.placed {
                        let bottom = placed.bounds.origin.y + placed.bounds.size.height;
                        placed.bounds.origin.y = bottom - height;
                        placed.bounds.size.height = height;
                    }
                    stack.extend
                });
                resize_window(handle, shape, extend, cx);
            } else if shown.is_some_and(|shown| shown.folded != shape.folded) {
                // Into the tab or out of it: the new window opens first and the
                // old one stays, frozen on its last frame and letting the
                // pointer through, until the new one has had time to draw, so
                // nothing blinks out between the two.
                #[cfg(target_os = "linux")]
                crate::linux_menu::close_on(handle.into(), cx);
                handle
                    .update(cx, |view, window, _| {
                        view.retire();
                        if let Some(native) = platform::native_window(window) {
                            platform::set_window_click_through(&native, true);
                        }
                    })
                    .ok();
                model.update(cx, |stack, cx| {
                    stack.window = None;
                    stack.shape = None;
                    stack.release_keys(cx);
                });
                open_window(model, shape, cx);
                // Gone once the new window has drawn (two frames, so the
                // first has reached the screen); the timer is a fallback.
                if let Some(new) = model.read(cx).window {
                    new.update(cx, |_, window, _| {
                        window.on_next_frame(move |window, _| {
                            window.on_next_frame(move |_, cx| close_window(handle, cx));
                        });
                    })
                    .ok();
                }
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(SWAP_OVERLAP).await;
                    cx.update(|cx| close_window(handle, cx));
                })
                .detach();
            } else {
                model.update(cx, |stack, cx| {
                    stack.window = None;
                    stack.shape = None;
                    stack.release_keys(cx);
                });
                close_window(handle, cx);
                let model = model.clone();
                cx.defer(move |cx| sync_window(&model, cx));
            }
        }
        _ => {}
    }
}

/// How long a window being replaced (stack and tab) stays up after its
/// replacement opens: long enough for the new one's first frame.
const SWAP_OVERLAP: Duration = Duration::from_millis(400);

/// `kCGPopUpMenuWindowLevel`: where macOS puts every pop-up menu.
pub(crate) const POP_UP_MENU_LEVEL: isize = 101;

/// Cap windows the cards step under while they are open, one bit each: a
/// capture picker (Cap's target overlay) and the History band.
static UNDER: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
const UNDER_PICKER: u8 = 1;
const UNDER_HISTORY: u8 = 2;

/// On macOS the cards sit two levels above pop-up menus, as the reference's
/// do, so other apps' floating panels never cover them. While one of Cap's
/// capture pickers or the History band is up they sit just under it
/// instead, so it gets every click and nothing of it is covered; a
/// screenshot takes them down entirely. A card also steps under the menu
/// level while its own menu is up.
pub(crate) fn overlay_level() -> isize {
    level_for(UNDER.load(std::sync::atomic::Ordering::Relaxed))
}

fn level_for(under: u8) -> isize {
    if !cfg!(target_os = "macos") {
        platform::recording_area_level()
    } else if under != 0 {
        platform::under_picker_level()
    } else {
        POP_UP_MENU_LEVEL + 2
    }
}

/// A capture picker opened or closed: every card window moves under it, or
/// back above pop-up menus.
pub fn set_picker_open(open: bool, cx: &mut App) {
    set_under(UNDER_PICKER, open, cx);
}

/// The History band opened or closed: the cards step under it while it is
/// up, so they never cover its items.
pub fn set_history_open(open: bool, cx: &mut App) {
    set_under(UNDER_HISTORY, open, cx);
}

fn set_under(reason: u8, open: bool, cx: &mut App) {
    use std::sync::atomic::Ordering;
    let before = if open {
        UNDER.fetch_or(reason, Ordering::Relaxed)
    } else {
        UNDER.fetch_and(!reason, Ordering::Relaxed)
    };
    let after = if open {
        before | reason
    } else {
        before & !reason
    };
    if level_for(before) == level_for(after) || !cfg!(target_os = "macos") {
        return;
    }
    let Some(model) = existing_model(cx) else {
        return;
    };
    let (stack, tips, preview, note) = {
        let stack = model.read(cx);
        (
            stack.window,
            stack.tip_windows(),
            stack.preview.map(|(_, handle)| handle),
            stack.note_window.map(|(handle, _)| handle),
        )
    };
    let mut natives = Vec::new();
    if let Some(handle) = stack {
        natives.extend(native_of(handle, cx));
    }
    for handle in tips {
        natives.extend(native_of(handle, cx));
    }
    if let Some(handle) = preview {
        natives.extend(native_of(handle, cx));
    }
    if let Some(handle) = note {
        natives.extend(native_of(handle, cx));
    }
    // Ordering calls run outside any update.
    cx.spawn(async move |_| {
        let level = overlay_level();
        for native in &natives {
            platform::set_panel_level(native, level);
        }
    })
    .detach();
}

fn native_of<V: 'static>(handle: WindowHandle<V>, cx: &mut App) -> Option<platform::NativeWindow> {
    handle
        .update(cx, |_, window, _| platform::native_window(window))
        .ok()
        .flatten()
}

fn open_window(model: &Entity<Stack>, shape: Shape, cx: &mut App) {
    #[cfg(target_os = "linux")]
    if crate::app_windows::clean_capture_active(cx) {
        return;
    }
    let display = model
        .read(cx)
        .display
        .or_else(active_display)
        .or_else(|| Some(scap_targets::Display::primary()));
    let Some(work_area) = crate::app_windows::display_work_area(display.as_ref(), cx) else {
        tracing::warn!("screenshot card has no display to open on");
        return;
    };
    let prefs = model.read(cx).prefs.clone();
    let card_height = prefs.card_height();
    let display_id = crate::app_windows::gpui_display_id(display.as_ref(), cx);
    let screen_bottom = display_id
        .and_then(|id| cx.find_display(id))
        .or_else(|| {
            cx.displays()
                .into_iter()
                .find(|screen| screen.bounds().contains(&work_area.center()))
        })
        .map(|screen| {
            let bounds = screen.bounds();
            bounds.origin.y + bounds.size.height
        })
        .unwrap_or(work_area.origin.y + work_area.size.height);
    // gpui's X11 display is the whole X screen: with more than one monitor,
    // the stack sits above its own monitor's bottom edge.
    #[cfg(target_os = "linux")]
    let screen_bottom = display
        .as_ref()
        .and_then(|display| crate::app_windows::x11_monitor_area(display, cx))
        .map_or(screen_bottom, |monitor| monitor.origin.y + monitor.size.height);
    let limit = layout::max_cards(work_area, screen_bottom, card_height, shape.lifted);
    model.update(cx, |stack, cx| {
        stack.limit = limit;
        stack.enforce_limit(limit, cx)
    });
    // Remembered as asked for, so cards that could not be dropped (busy)
    // do not make every later sync reopen the window.
    let wanted = model.read(cx).wanted_shape(cx).unwrap_or(shape);
    let shape = Shape {
        cards: shape.cards.min(limit),
        ..shape
    };
    let bounds = if shape.folded {
        layout::tab_bounds(work_area, shape.side, shape.card_width)
    } else {
        let mut bounds = layout::stack_bounds(
            work_area,
            screen_bottom,
            shape.side,
            shape.card_width,
            card_height,
            shape.cards,
            shape.lifted,
        );
        // Coming back from the tab: room below for the cards to rise from.
        bounds.size.height += gpui::px(model.read(cx).extend);
        bounds
    };
    let options = |kind| WindowOptions {
        #[cfg(target_os = "linux")]
        app_id: Some(crate::app_windows::app_id().into()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        titlebar: None,
        kind,
        focus: false,
        show: true,
        is_resizable: false,
        is_minimizable: false,
        window_background: gpui::WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    // Wayland places no window where an app asks: a layer-shell surface held
    // at the stack's place on its display, where the desktop has layer shell.
    #[cfg(target_os = "linux")]
    let layer = cap_recording::screenshot::uses_wayland_portal()
        .then(|| {
            let view_model = model.clone();
            cx.open_window(options(wayland_layer_kind(bounds, work_area)), |window, cx| {
                cx.new(|cx| CardView::new(view_model, window, cx))
            })
            .inspect_err(|error| {
                tracing::info!("cards open as normal windows here (no layer shell): {error:#}")
            })
            .ok()
        })
        .flatten();
    #[cfg(not(target_os = "linux"))]
    let layer: Option<WindowHandle<CardView>> = None;
    let handle = match layer {
        Some(handle) => Ok(handle),
        None => {
            let view_model = model.clone();
            cx.open_window(options(WindowKind::PopUp), |window, cx| {
                cx.new(|cx| CardView::new(view_model, window, cx))
            })
        }
    };
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("screenshot card window failed to open: {error:#}");
            return;
        }
    };
    model.update(cx, |stack, _| {
        stack.window = Some(handle);
        stack.shape = Some(wanted);
        stack.placed = Some(Placed {
            bounds,
            work_area,
            display_id,
            on: display_key(display.as_ref()),
        });
    });
    tracing::info!(cards = shape.cards, folded = shape.folded, "screenshot cards shown");
    let native = handle
        .update(cx, |_, window, _| {
            platform::apply_panel_behavior(
                window,
                platform::PanelBehavior {
                    level: overlay_level(),
                    join_all_spaces: true,
                    shadow: false,
                },
            );
            platform::show_window_without_focus(window);
            platform::native_window(window)
        })
        .ok()
        .flatten();
    if let Some(native) = &native
        && model.read(cx).capture_excluded
    {
        platform::set_window_capture_hidden(native, true);
    }
    crate::app_windows::remove_popup_window_chrome(native, cx);
    follow_pointer(model, cx);
}

/// Grows the window downward by `extra` points (shrinks it for a negative
/// value), keeping its top where it is, then runs `done`. The frame change
/// runs in a task: AppKit calls straight back into gpui while it resizes,
/// which a change made inside an update would lose. False where the
/// platform cannot move a window's frame directly.
fn grow_window(
    handle: WindowHandle<CardView>,
    extra: f32,
    cx: &mut App,
    done: impl FnOnce(&mut App) + 'static,
) -> bool {
    #[cfg(any(target_os = "macos", windows))]
    {
        let Ok((Some(native), scale)) = handle.update(cx, |_, window, _| {
            (platform::native_window(window), window.scale_factor())
        }) else {
            return false;
        };
        cx.spawn(async move |cx| {
            let (x, y, width, height) = platform::window_frame(&native);
            if width > 0. {
                let extra = f64::from(extra);
                #[cfg(target_os = "macos")]
                {
                    // AppKit frames grow up from the bottom-left corner.
                    let _ = scale;
                    platform::set_window_frame(&native, x, y - extra, width, height + extra);
                }
                #[cfg(windows)]
                {
                    platform::set_window_frame(
                        &native,
                        x,
                        y,
                        width,
                        height + extra * f64::from(scale),
                    );
                }
            }
            cx.update(done);
        })
        .detach();
        true
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (handle, extra, cx, done);
        false
    }
}

/// `extend` is the room a fold animation has added below the stack; it is
/// kept so the fold's own shrink later lands on the stack's height.
fn resize_window(handle: WindowHandle<CardView>, shape: Shape, extend: f32, cx: &mut App) {
    #[cfg(any(target_os = "macos", windows))]
    {
        let card_height = Settings::load().card.card_height();
        let height = f64::from(layout::stack_height(shape.cards, card_height) + extend);
        if let Ok((Some(native), scale)) = handle.update(cx, |_, window, _| {
            (platform::native_window(window), window.scale_factor())
        }) {
            // Outside any update, as in `grow_window`: AppKit redraws the
            // window inside the frame change, which it cannot do while gpui
            // is mid-update, and the window would show empty for a frame.
            cx.spawn(async move |_| {
                let (x, y, width, current) = platform::window_frame(&native);
                if width <= 0. {
                    return;
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = (current, scale);
                    platform::set_window_frame(&native, x, y, width, height);
                }
                #[cfg(windows)]
                {
                    let height = height * f64::from(scale);
                    platform::set_window_frame(&native, x, y + current - height, width, height);
                }
            })
            .detach();
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (handle, shape, extend, cx);
    }
}

impl Stack {
    pub fn visible_cards(&self) -> impl Iterator<Item = &Card> {
        self.cards.iter().filter(|card| card.visible)
    }

    fn hidden(&self) -> bool {
        self.hidden_for_recording || self.hidden_for_screenshot
    }

    fn wanted_shape(&self, cx: &App) -> Option<Shape> {
        let cards = self.row_count();
        if cards == 0 || self.hidden() {
            return None;
        }
        let lifted = if !self.folded && self.prefs.side == settings::Side::Left {
            crate::recordings_overlay::visible_height(cx).unwrap_or(0.)
        } else {
            0.
        };
        // An overflowed card sliding out sits in the bottom slot, out of the
        // flow, so the window never needs room past the limit.
        let cards = if self.limit > 0 { cards.min(self.limit) } else { cards };
        Some(Shape {
            folded: self.folded,
            cards: if self.folded { 1 } else { cards },
            card_width: self.prefs.card_width(),
            side: self.prefs.side,
            lifted,
            display: display_key(self.display.as_ref()),
        })
    }

    /// Takes the stack to the display the pointer is on, if the setting asks
    /// for it and no card is in use. True when it changed displays.
    fn move_to_pointer(&mut self) -> bool {
        let in_use = self.hovered.is_some()
            || self.dragging.is_some()
            || self.fold_anim.is_some()
            || self.preview.is_some()
            || self.hidden();
        if !self.prefs.follow_active_screen || in_use {
            return false;
        }
        let Some(placed) = self.placed else {
            return false;
        };
        let active = active_display();
        if !moves_to(placed.on, display_key(active.as_ref())) {
            return false;
        }
        self.display = active;
        true
    }

    fn keeps_following(&self) -> bool {
        self.window.is_some() && self.prefs.follow_active_screen
    }

    fn set_hidden(&mut self, capture: Capture, hidden: bool, cx: &mut Context<Self>) {
        let flag = match capture {
            Capture::Recording => &mut self.hidden_for_recording,
            Capture::Screenshot => &mut self.hidden_for_screenshot,
        };
        if *flag == hidden {
            return;
        }
        *flag = hidden;
        if !hidden && capture == Capture::Screenshot {
            self.emptied_for_screenshot = false;
        }
        if !self.hidden() {
            self.cards
                .retain(|card| card.state.is_busy() || card.png.exists());
        }
        cx.notify();
    }

    /// The hover is over: the card's keys go back, and its key row goes at
    /// once (the callers that let it fade hide it first).
    fn release_keys(&mut self, cx: &mut App) {
        self.keys.release(cx);
        self.typing = None;
        self.hovered = None;
        self.key_row_pending = None;
        if let Some((_, handle)) = self.key_row.take() {
            tooltip::close(handle, cx);
        }
    }

    pub fn pointer_moved(&mut self, at: gpui::Point<gpui::Pixels>) {
        self.pointer = Some(at);
    }

    /// The pointer came onto (or left) a control with a tooltip. Each
    /// control waits the full delay again; leaving fades the shown one out.
    pub fn tip_hover(
        &mut self,
        key: gpui::SharedString,
        tip: (crate::theme::Theme, &'static str, &'static [&'static str]),
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            self.hide_tip(cx);
            self.tip_owner = Some(key.clone());
            let due = Instant::now() + anim::TOOLTIP_DELAY;
            self.tip_pending = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(anim::TOOLTIP_DELAY.saturating_sub(anim::TOOLTIP_OPEN_EARLY))
                    .await;
                this.update(cx, |stack, cx| stack.show_tip(&key, tip, due, cx)).ok();
            }));
        } else if self.tip_owner.as_ref() == Some(&key) {
            self.tip_owner = None;
            self.hide_tip(cx);
        }
    }

    fn show_tip(
        &mut self,
        key: &gpui::SharedString,
        (theme, label, chips): (crate::theme::Theme, &'static str, &'static [&'static str]),
        due: Instant,
        cx: &mut Context<Self>,
    ) {
        self.tip_pending = None;
        if self.tip_owner.as_ref() != Some(key) || self.window.is_none() {
            return;
        }
        let (Some(pointer), Some(placed)) = (self.pointer, self.placed) else {
            return;
        };
        let bounds = tooltip::bounds_for(pointer, placed.work_area);
        // Light on a light system and dark on a dark one, like a system
        // tooltip.
        let tip = crate::ui::Tooltip::new(&theme, tooltip_text(label, chips))
            .style(crate::ui::TooltipStyle::Light);
        self.tip_window = tooltip::open(
            move |_, cx| cx.new(|_| tip).into(),
            false,
            bounds,
            placed.display_id,
            due,
            cx,
        );
        if let Some(handle) = self.tip_window
            && self.capture_excluded
        {
            exclude_window(handle, true, cx);
        }
    }

    /// Every tooltip window up: the shown one, the key row, and those still
    /// fading out.
    fn tip_windows(&self) -> Vec<WindowHandle<tooltip::TipView>> {
        self.tip_window
            .into_iter()
            .chain(self.key_row.map(|(_, handle)| handle))
            .chain(self.tip_fading.iter().copied())
            .collect()
    }

    /// The key row for a hovered card: it shows once the card's hover has
    /// eased in, beside the card, and fades out when the pointer leaves.
    fn schedule_key_row(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.key_row.is_some_and(|(shown, _)| shown == id) {
            return;
        }
        self.hide_key_row(cx);
        let due = Instant::now() + anim::HOVER_IN;
        self.key_row_pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(anim::HOVER_IN).await;
            this.update(cx, |stack, cx| stack.show_key_row(id, due, cx))
                .ok();
        }));
    }

    fn show_key_row(&mut self, id: u64, due: Instant, cx: &mut Context<Self>) {
        self.key_row_pending = None;
        if self.hovered != Some(id) || self.folded || self.hidden() || self.window.is_none() {
            return;
        }
        let Some(placed) = self.placed else {
            return;
        };
        let Some(card) = self.card_rect(id, placed.bounds) else {
            return;
        };
        let (bounds, align_end) = tooltip::key_row_bounds(card, placed.work_area, self.prefs.side);
        let handle = tooltip::open(
            |window, cx| {
                let theme = crate::theme::Theme::for_window(window, cx, false);
                cx.new(|_| tooltip::KeyRow::new(theme)).into()
            },
            align_end,
            bounds,
            placed.display_id,
            due,
            cx,
        );
        if let Some(handle) = handle {
            if self.capture_excluded {
                exclude_window(handle, true, cx);
            }
            self.key_row = Some((id, handle));
        }
    }

    fn hide_key_row(&mut self, cx: &mut Context<Self>) {
        self.key_row_pending = None;
        if let Some((_, handle)) = self.key_row.take() {
            self.fade_out_tip(handle, cx);
        }
    }

    /// Fades the shown tooltip out, then closes it.
    fn hide_tip(&mut self, cx: &mut Context<Self>) {
        self.tip_pending = None;
        let Some(handle) = self.tip_window.take() else {
            return;
        };
        self.fade_out_tip(handle, cx);
    }

    fn fade_out_tip(&mut self, handle: WindowHandle<tooltip::TipView>, cx: &mut Context<Self>) {
        let now = Instant::now();
        handle
            .update(cx, |view, _, cx| view.fade_out(now, cx))
            .ok();
        self.tip_fading.push(handle);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(tooltip::OUT).await;
            this.update(cx, |stack, cx| {
                // A capture may have closed it already.
                if let Some(index) = stack.tip_fading.iter().position(|fading| *fading == handle) {
                    stack.tip_fading.remove(index);
                    tooltip::close(handle, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Gone at once, for a capture about to grab the screen.
    fn close_tip_now(&mut self, cx: &mut App) {
        self.tip_pending = None;
        self.tip_owner = None;
        self.key_row_pending = None;
        let fading = std::mem::take(&mut self.tip_fading);
        let key_row = self.key_row.take().map(|(_, handle)| handle);
        for handle in self.tip_window.take().into_iter().chain(key_row).chain(fading) {
            tooltip::close(handle, cx);
        }
    }

    /// A leaving card keeps its place on screen but stops holding a slot:
    /// the cards above it drop into the gap on the drop spring while it
    /// slides away.
    fn take_out_of_flow(&mut self, id: u64, now: Instant) {
        let pitch = self.prefs.card_height() + layout::GAP;
        // Top (newest) first, as drawn.
        let order: Vec<u64> = self.visible_cards().map(|card| card.id).collect();
        let Some(position) = order.iter().position(|other| *other == id) else {
            return;
        };
        let in_flow_below = order[position + 1..]
            .iter()
            .filter(|other| self.card(**other).is_some_and(|card| card.slot_bottom.is_none()))
            .count();
        let lift = self.card(id).map_or(0., |card| drop_offset(card, now));
        if let Some(card) = self.card_mut(id) {
            card.slot_bottom = Some(layout::PADDING + in_flow_below as f32 * pitch - lift);
            card.drop = None;
        }
        for other in &order[..position] {
            // A card that has only just arrived (the one that pushed an
            // overflowed card out) fades in at its place instead.
            if let Some(card) = self.card_mut(*other)
                && card.slot_bottom.is_none()
                && now.saturating_duration_since(card.added) >= Duration::from_millis(50)
            {
                card.drop = Some((now, drop_offset(card, now) - pitch));
            }
        }
    }

    /// More cards than fit: the oldest idle ones are saved to the export
    /// location and slide out, and the rest drop into their places.
    fn enforce_limit(&mut self, limit: usize, cx: &mut Context<Self>) {
        let staying: Vec<&Card> = self
            .cards
            .iter()
            .filter(|card| card.leaving.is_none())
            .collect();
        let busy: Vec<bool> = staying
            .iter()
            .map(|card| {
                card.state.is_busy() || card.choosing || !card.saving.is_empty() || !card.visible
            })
            .collect();
        let dropped: Vec<u64> = layout::overflow(&busy, limit)
            .into_iter()
            .map(|index| staying[index].id)
            .collect();
        // Bottom first, so each one's place is worked out before the next.
        for id in dropped {
            self.save_quietly(id, cx);
            self.close(id, cx);
        }
        cx.notify();
    }

    pub fn card(&self, id: u64) -> Option<&Card> {
        self.cards.iter().find(|card| card.id == id)
    }

    fn card_mut(&mut self, id: u64) -> Option<&mut Card> {
        self.cards.iter_mut().find(|card| card.id == id)
    }

    /// A card for `png` arrives on top, as a capture does: it fades in where
    /// it lands, the stack limit applies, and a folded stack slides back up
    /// with it (or does so as soon as a fold under way finishes).
    fn bring_back(&mut self, png: PathBuf, cx: &mut Context<Self>) -> u64 {
        self.unfold_for_capture(cx);
        self.add(png, true, cx)
    }

    fn unfold_for_capture(&mut self, cx: &mut Context<Self>) {
        if self.folded {
            self.set_folded(false, cx);
        } else if self.fold_anim.is_some_and(|(_, hiding)| hiding) {
            self.unfold_when_folded = true;
        }
    }

    fn add(&mut self, png: PathBuf, visible: bool, cx: &mut Context<Self>) -> u64 {
        if let Some(existing) = self.cards.iter_mut().find(|card| card.png == png) {
            let revived = visible && !existing.visible;
            existing.visible |= visible;
            if revived {
                // Back from a slide-out that was waiting on its save: it
                // returns on top like any restored card.
                existing.leaving = None;
                existing.slot_bottom = None;
                existing.drop = None;
                existing.exit = anim::Exit::Close;
                existing.hover = anim::Toggle::default();
                existing.check = None;
                existing.settle = None;
                // A finished or failed job's message would otherwise stay
                // with no timer left to clear it; a running job keeps going.
                if !existing.state.is_busy() {
                    existing.state = CardState::Idle;
                }
                existing.added = Instant::now();
            }
            let id = existing.id;
            // An edit Done while the card was away (from Recent, say) is
            // what it shows, copies and uploads from now on.
            let newer_edit = crate::screenshot_canvas::output::edited_image(&existing.bundle)
                .filter(|image| existing.edited.as_ref() != Some(image));
            if let Some(image) = newer_edit {
                existing.edited = Some(image);
                existing.edits += 1;
                existing.saved_to = None;
                self.prepare_thumbnails(id, cx);
            }
            if revived {
                if let Some(index) = self.cards.iter().position(|card| card.id == id) {
                    let card = self.cards.remove(index);
                    self.cards.insert(0, card);
                }
                self.schedule_auto_close(id, cx);
                if self.limit > 0 {
                    self.enforce_limit(self.limit, cx);
                }
            }
            cx.notify();
            return id;
        }
        let id = self.next_id;
        self.next_id += 1;
        let bundle = png
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| png.clone());
        let pretty = RecordingMeta::load_for_project(&bundle)
            .map(|meta| meta.pretty_name)
            .unwrap_or_default();
        let file_name = crate::editor_export::export_file_name(&pretty, "png");
        let stem = Path::new(&file_name)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .filter(|stem| !stem.trim().is_empty())
            .unwrap_or_else(|| "Screenshot".into());
        // A capture brought back after an edit (Restore, Recent) stands for
        // the edited image from its first frame.
        let edited = crate::screenshot_canvas::output::edited_image(&bundle);
        self.closed.forget(&png);
        self.cards.insert(
            0,
            Card {
                id,
                png: png.clone(),
                bundle,
                stem,
                visible,
                sharp: None,
                initial: None,
                blurred: None,
                link_earlier: false,
                link_epoch: 0,
                aspect: None,
                thumbs_asked: 0,
                drag_file: None,
                state: CardState::Idle,
                link_copied: true,
                saved_to: None,
                trashed: None,
                added: Instant::now(),
                swipe_dx: 0.,
                swipe_dy: 0.,
                swiping: false,
                hover: anim::Toggle::default(),
                leaving: None,
                exit: anim::Exit::Close,
                slot_bottom: None,
                drop: None,
                edited,
                edits: 0,
                check: None,
                dim: None,
                choosing: false,
                saving: Default::default(),
                job: None,
                settle: None,
                auto_close: None,
            },
        );
        if visible {
            self.prepare_thumbnails(id, cx);
            self.schedule_auto_close(id, cx);
        }
        if self.limit > 0 {
            self.enforce_limit(self.limit, cx);
        }
        cx.notify();
        id
    }

    fn prepare_thumbnails(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(card) = self.card_mut(id) else {
            return;
        };
        card.thumbs_asked += 1;
        let asked = card.thumbs_asked;
        let card = &*card;
        let png = card.content().to_path_buf();
        let edits = card.edits;
        let root = card.thumbnail_dir();
        let dir = match edits {
            0 => root.clone(),
            edits => root.join(format!("edit-{edits}")),
        };
        let bundle = card.bundle.clone();
        let link_epoch = card.link_epoch;
        // Sized to the card as it is now; a bigger card size makes new ones.
        let width = (self.prefs.card_width() * THUMBNAIL_SCALE) as u32;
        cx.spawn(async move |this, cx| {
            // An edit drawn before redactions followed the text is drawn
            // again before the thumbnails and the drag copy are made from it.
            if crate::screenshot_canvas::stale_edit::ensure(&bundle, cx)
                .await
                .is_err()
            {
                return;
            }
            // The gate may have drawn the edit just now: what the card
            // stands for is on disk, and it is a new edit for the card.
            let check = bundle.clone();
            let known = png.clone();
            let png = cx
                .background_executor()
                .spawn(async move {
                    crate::screenshot_canvas::output::edited_image(&check).unwrap_or(png)
                })
                .await;
            let found = (png != known).then(|| root.join(format!("edit-{}", edits + 1)));
            let dir = found.clone().unwrap_or(dir);
            let refreshed = png.clone();
            let _ = cx.update(|cx| evict_images(vec![refreshed], cx));
            let source = png.clone();
            let (made, link_earlier) = cx
                .background_executor()
                .spawn(async move {
                    let drag_name = crate::screenshot_output::drag_out_file_name(&bundle, "png");
                    (
                        write_thumbnails(&source, &dir, &drag_name, width),
                        link_shows_earlier(&bundle),
                    )
                })
                .await;
            this.update(cx, |stack, cx| {
                let previewing = stack.preview.is_some_and(|(shown, _)| shown == id);
                let updating = stack.updating_link.contains(&id);
                if let Some(card) = stack.card_mut(id).filter(|card| card.thumbs_asked == asked) {
                    if found.is_some() && card.edits == edits {
                        card.edited = Some(png);
                        card.edits += 1;
                        card.saved_to = None;
                    }
                    if !updating && card.link_epoch == link_epoch {
                        card.link_earlier = link_earlier;
                    }
                    match made {
                        Ok(made) => {
                            // The card draws the thumbnails from now on:
                            // the full-size capture (unless its preview is
                            // up) and any older thumbnails can go.
                            let mut spent: Vec<PathBuf> = card
                                .sharp
                                .iter()
                                .chain(card.blurred.iter())
                                .cloned()
                                .collect();
                            if !previewing {
                                spent.push(card.png.clone());
                                spent.extend(card.edited.clone());
                            }
                            spent.retain(|path| *path != made.sharp && *path != made.blurred);
                            card.sharp = Some(made.sharp);
                            card.blurred = Some(made.blurred);
                            card.drag_file = Some(made.drag_file);
                            card.aspect = Some(made.aspect);
                            evict_images(spent, cx);
                        }
                        Err(error) => tracing::warn!("screenshot card thumbnail failed: {error}"),
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn schedule_auto_close(&mut self, id: u64, cx: &mut Context<Self>) {
        let prefs = self.prefs.clone();
        let Some(card) = self.card_mut(id) else {
            return;
        };
        if !prefs.auto_close || !card.visible {
            card.auto_close = None;
            return;
        }
        let delay = Duration::from_secs(u64::from(prefs.auto_close_secs)) + anim::AUTO_CLOSE_EXTRA;
        card.auto_close = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |stack, cx| stack.auto_close(id, cx)).ok();
        }));
    }

    fn reschedule_auto_close(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.cards.iter().map(|card| card.id).collect();
        for id in ids {
            self.schedule_auto_close(id, cx);
        }
    }

    fn auto_close(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.hovered == Some(id) {
            // Waits for the pointer to leave; `set_hovered` starts it again.
            return;
        }
        let Some(card) = self.card(id) else {
            return;
        };
        if card.state.is_busy() || card.choosing {
            // Tries again once the interval has passed again.
            self.schedule_auto_close(id, cx);
            return;
        }
        match self.prefs.auto_close_action {
            AutoCloseAction::SaveAndClose if card.saved_to.is_none() => {
                self.save_to_export_location(id, Then::Close, cx);
            }
            _ => self.close(id, cx),
        }
    }

    pub fn set_hovered(&mut self, id: u64, hovered: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        let leaving = self.card(id).is_some_and(|card| card.leaving.is_some());
        if let Some(card) = self.card_mut(id) {
            card.hover.set(hovered && !leaving, now);
        }
        if hovered && !leaving {
            self.hovered = Some(id);
            self.pro = crate::store::auth_snapshot().is_upgraded();
            self.keys.hold(cx);
            self.watch_typing(cx);
            self.schedule_key_row(id, cx);
            self.take_open_edits_for_drag(id, cx);
        } else if self.hovered == Some(id) {
            self.hovered = None;
            self.keys.release(cx);
            self.typing = None;
            self.hide_key_row(cx);
            self.schedule_auto_close(id, cx);
        }
        cx.notify();
    }

    /// Closes a card: it slides out towards the screen edge, then goes, and
    /// is remembered for Restore Last Capture.
    pub fn close(&mut self, id: u64, cx: &mut Context<Self>) {
        self.leave_from(id, 0., cx);
    }

    fn leave_from(&mut self, id: u64, offset: f32, cx: &mut Context<Self>) {
        let now = Instant::now();
        let (visible, exit) = {
            let Some(card) = self.card_mut(id) else {
                return;
            };
            if card.leaving.is_some() {
                return;
            }
            card.leaving = Some((now, offset));
            card.hover.set(false, now);
            card.auto_close = None;
            (card.visible, card.exit)
        };
        if self.hovered == Some(id) {
            self.hide_key_row(cx);
            self.release_keys(cx);
            self.tip_owner = None;
            self.hide_tip(cx);
        }
        if !visible || cx.reduce_motion() {
            self.remove_now(id, cx);
            return;
        }
        self.take_out_of_flow(id, now);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(exit.length()).await;
            this.update(cx, |stack, cx| stack.remove_now(id, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// Where a leaving card ends up: just past the screen edge on its side.
    pub fn leave_distance(&self) -> f32 {
        let travel = layout::EDGE + self.prefs.card_width() + layout::PADDING;
        match self.prefs.side {
            settings::Side::Left => -travel,
            settings::Side::Right => travel,
        }
    }

    fn remove_now(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.cards.iter().position(|card| card.id == id) else {
            return;
        };
        if !self.cards[index].saving.is_empty() {
            // Off screen, but still counted as work in flight until its save
            // lands; `drop_if_spent` lets it go then.
            let card = &mut self.cards[index];
            if card.visible {
                tracing::info!(id, "screenshot card closed while saving");
                card.visible = false;
                let png = card.png.clone();
                self.closed.push(png);
            }
        } else {
            let card = self.cards.remove(index);
            if card.visible {
                tracing::info!(id, "screenshot card closed");
                self.closed.push(card.png.clone());
            }
            forget_thumbnails(&card, cx);
        }
        if self.hovered == Some(id) {
            self.release_keys(cx);
        }
        if self.row_count() == 0 {
            self.folded = false;
            self.fold_anim = None;
        }
        cx.notify();
    }

    /// Folds the stack into the tab (sliding down first) or brings it back
    /// (sliding up out of it).
    pub fn set_folded(&mut self, folded: bool, cx: &mut Context<Self>) {
        if folded {
            if self.folded || self.fold_anim.is_some_and(|(_, hiding)| hiding) {
                return;
            }
            self.hide_key_row(cx);
            self.release_keys(cx);
            self.tip_owner = None;
            self.hide_tip(cx);
            if cx.reduce_motion() {
                self.folded = true;
                cx.notify();
                return;
            }
            self.fold_distance = self.measure_fold_distance();
            // Cards hang from the top while the window grows below them, so
            // the resize moves nothing; the slide starts once the room is there.
            self.top_anchor = true;
            cx.notify();
            let distance = self.fold_distance;
            let this = cx.weak_entity();
            let window = self.window;
            // After this update: a swipe or the card's menu folds from inside
            // the stack window's own update, where the window cannot be
            // reached, and the slide would run without the room below it.
            cx.defer(move |cx| {
                let grown_this = this.clone();
                let grown = window.is_some_and(|handle| {
                    grow_window(handle, distance, cx, move |cx| {
                        grown_this
                            .update(cx, |stack, cx| {
                                stack.extend = distance;
                                if let Some(placed) = &mut stack.placed {
                                    placed.bounds.size.height += gpui::px(distance);
                                }
                                stack.start_fold_slide(true, cx);
                            })
                            .ok();
                    })
                });
                if !grown {
                    this.update(cx, |stack, cx| stack.start_fold_slide(true, cx)).ok();
                }
            });
            return;
        }
        if !self.folded {
            return;
        }
        self.unfold_when_folded = false;
        self.folded = false;
        self.release_keys(cx);
        if cx.reduce_motion() {
            cx.notify();
            return;
        }
        // The stack window opens with the room below already there, and the
        // cards start where they went in.
        if self.fold_distance <= 0. {
            self.fold_distance = self.measure_fold_distance();
        }
        self.extend = if cfg!(any(target_os = "macos", windows)) {
            self.fold_distance
        } else {
            0.
        };
        self.top_anchor = true;
        self.start_fold_slide(false, cx);
    }

    /// Runs the slide into the tab (`hiding`) or back out of it, and tidies
    /// up when it ends.
    fn start_fold_slide(&mut self, hiding: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.fold_anim = Some((now, hiding));
        let length = if hiding { anim::HIDE } else { anim::RESTORE_TIME };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(length).await;
            this.update(cx, |stack, cx| {
                if stack.fold_anim != Some((now, hiding)) {
                    return;
                }
                stack.fold_anim = None;
                if hiding {
                    // The tab replaces the window, extension and all.
                    stack.extend = 0.;
                    stack.top_anchor = false;
                    stack.folded = true;
                    if std::mem::take(&mut stack.unfold_when_folded) {
                        stack.set_folded(false, cx);
                    }
                    cx.notify();
                    return;
                }
                let extra = stack.extend;
                let this = cx.weak_entity();
                let shrinking = extra > 0.
                    && stack.window.is_some_and(|handle| {
                        grow_window(handle, -extra, cx, move |cx| {
                            this.update(cx, |stack, cx| {
                                stack.extend = 0.;
                                if let Some(placed) = &mut stack.placed {
                                    placed.bounds.size.height -= gpui::px(extra);
                                }
                                stack.top_anchor = false;
                                cx.notify();
                            })
                            .ok();
                        })
                    });
                if !shrinking {
                    stack.extend = 0.;
                    stack.top_anchor = false;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The slide into the tab for the stack as it stands on screen.
    fn measure_fold_distance(&self) -> f32 {
        let height = self.prefs.card_height();
        let Some(placed) = self.placed.filter(|_| !self.folded) else {
            // Not measured from a stack on screen (a fold made under reduced
            // motion): the distance the reference geometry gives.
            return layout::BOTTOM - layout::TAB_HEIGHT - layout::TAB_TUCK + height;
        };
        // Counted from the window's top, which no extension moves; the first
        // card is the bottom one.
        let above = self.row_count().saturating_sub(1) as f32;
        let first_top =
            placed.bounds.origin.y + gpui::px(layout::PADDING + above * (height + layout::GAP));
        layout::fold_distance(placed.work_area, first_top)
    }

    fn set_state(&mut self, id: u64, state: CardState, then: Then, cx: &mut Context<Self>) {
        let Some(card) = self.card_mut(id) else {
            return;
        };
        let visible = card.visible;
        let linger = match &state {
            CardState::Done(Job::Upload) => Some(LINK_VISIBLE),
            CardState::Done(Job::Trash) => Some(TRASHED_VISIBLE),
            CardState::Done(_) => Some(DONE_VISIBLE),
            CardState::Failed(..) => Some(FAILURE_VISIBLE),
            _ => None,
        };
        card.state = state;
        card.settle = None;
        if let Some(linger) = linger {
            if !visible {
                // Nothing on screen to show it on.
                self.drop_if_spent(id, cx);
                return;
            }
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(linger).await;
                this.update(cx, |stack, cx| {
                    let failed = stack
                        .card(id)
                        .is_some_and(|card| matches!(card.state, CardState::Failed(..)));
                    if then == Then::Close && !failed {
                        stack.close(id, cx);
                    } else if let Some(card) = stack.card_mut(id) {
                        card.state = CardState::Idle;
                        card.settle = None;
                        cx.notify();
                    }
                })
                .ok();
            });
            if let Some(card) = self.card_mut(id) {
                card.settle = Some(task);
            }
        }
        cx.notify();
    }

    /// Whether a new job may start on the card. One showing ✓ is about to
    /// leave or settle, and a new job would be cut off.
    fn can_start(&self, id: u64) -> bool {
        self.card(id).is_some_and(|card| {
            !card.state.is_busy() && card.leaving.is_none() && card.check.is_none()
        })
    }

    /// The ring on the card of `png`, if it has one at rest, while its
    /// shared link is updated (see [`update_shared_link`]).
    fn begin_link_update(&mut self, png: &Path, cx: &mut Context<Self>) -> Option<u64> {
        let id = self.visible_cards().find(|card| card.png == png)?.id;
        if !self.can_start(id) {
            return None;
        }
        self.updating_link.insert(id);
        self.set_state(id, CardState::Busy(Job::Upload), Then::Stay, cx);
        Some(id)
    }

    /// The update the card's ring showed has ended: back to rest, or the
    /// notice that it failed. True when a card showed the notice.
    fn end_link_update(&mut self, card: Option<u64>, failed: bool, cx: &mut Context<Self>) -> bool {
        let Some(id) = card.filter(|id| self.updating_link.remove(id)) else {
            return false;
        };
        let visible = self.card(id).is_some_and(|card| card.visible);
        let state = if failed {
            // A check made while it ran was set aside: the link is still the
            // earlier one, so look again.
            self.recheck_link(id, cx);
            CardState::Failed(
                Job::Upload,
                tr::screenshot_card::link_update_failed().to_string(),
            )
        } else {
            self.link_caught_up(id, cx);
            CardState::Idle
        };
        self.set_state(id, state, Then::Stay, cx);
        failed && visible
    }

    /// The card's saved link shows its current edit now: the card and an
    /// open Recent drop the mark.
    fn link_caught_up(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(card) = self.card_mut(id) else {
            return;
        };
        card.link_earlier = false;
        card.link_epoch += 1;
        let bundle = card.bundle.clone();
        cx.notify();
        cx.defer(move |cx| crate::capture_history::link_caught_up(&bundle, cx));
    }

    fn recheck_link(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(card) = self.card(id) else {
            return;
        };
        let (bundle, epoch) = (card.bundle.clone(), card.link_epoch);
        cx.spawn(async move |this, cx| {
            let earlier = cx
                .background_executor()
                .spawn(async move { link_shows_earlier(&bundle) })
                .await;
            this.update(cx, |stack, cx| {
                if stack.updating_link.contains(&id) {
                    return;
                }
                if let Some(card) = stack.card_mut(id).filter(|card| card.link_epoch == epoch) {
                    card.link_earlier = earlier;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn begin(&mut self, id: u64, job: Job, cx: &mut Context<Self>) -> bool {
        if !self.can_start(id) {
            return false;
        }
        let Some(card) = self.card(id) else {
            return false;
        };
        if !card.png.exists() {
            self.close(id, cx);
            return false;
        }
        self.set_state(id, CardState::Busy(job), Then::Stay, cx);
        true
    }

    fn finish(
        &mut self,
        id: u64,
        job: Job,
        result: Result<(), String>,
        then: Then,
        cx: &mut Context<Self>,
    ) {
        let visible = match self.card_mut(id) {
            Some(card) => {
                card.job = None;
                card.visible
            }
            None => return,
        };
        // Copy and Save answer in their own pill: ✓ for a moment, then the
        // card leaves (or the label comes back).
        if result.is_ok() && visible && matches!(job, Job::Copy | Job::Save) {
            crate::screenshot_output::play_screenshot_sound(
                crate::screenshot_output::ScreenshotSound::Action,
            );
            let now = Instant::now();
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(anim::CHECK).await;
                this.update(cx, |stack, cx| {
                    if let Some(card) = stack.card_mut(id) {
                        card.settle = None;
                    }
                    if then == Then::Close {
                        if let Some(card) = stack.card_mut(id) {
                            card.exit = match job {
                                Job::Save => anim::Exit::Saved,
                                _ => anim::Exit::Copied,
                            };
                        }
                        stack.close(id, cx);
                    } else if let Some(card) = stack.card_mut(id)
                        && card.check.is_some_and(|(_, at)| at == now)
                    {
                        card.check = None;
                        cx.notify();
                    }
                })
                .ok();
            });
            if let Some(card) = self.card_mut(id) {
                card.state = CardState::Idle;
                card.check = Some((job, now));
                // Held here so the card going away first cancels it.
                card.settle = Some(task);
            }
            cx.notify();
            return;
        }
        let state = match result {
            Ok(()) => {
                if matches!(job, Job::Copy | Job::Save) {
                    crate::screenshot_output::play_screenshot_sound(
                        crate::screenshot_output::ScreenshotSound::Action,
                    );
                } else {
                    crate::app_sounds::play_notification();
                }
                if job == Job::Upload {
                    self.link_caught_up(id, cx);
                }
                CardState::Done(job)
            }
            Err(error) => {
                tracing::error!(?job, error, "screenshot card action failed");
                CardState::Failed(
                    job,
                    card_message(crate::recordings_overlay::failure_message(
                        match job {
                            Job::Upload => crate::recordings_overlay::ActionKind::Share,
                            Job::Save | Job::Change | Job::Trash => {
                                crate::recordings_overlay::ActionKind::Save
                            }
                            Job::Copy => crate::recordings_overlay::ActionKind::Copy,
                        },
                        error,
                    )),
                )
            }
        };
        self.set_state(id, state, then, cx);
    }

    pub fn copy(&mut self, id: u64, keep: bool, cx: &mut Context<Self>) {
        if !self.begin(id, Job::Copy, cx) {
            return;
        }
        let Some(bundle) = self.card(id).map(|card| card.bundle.clone()) else {
            return;
        };
        let then = if keep { Then::Stay } else { Then::Close };
        let copied = crate::screenshot_output::copy_card_bundle(bundle, cx);
        let task = cx.spawn(async move |this, cx| {
            let result = copied.await;
            this.update(cx, |stack, cx| match result {
                Ok(false) => {
                    if let Some(card) = stack.card_mut(id) {
                        card.job = None;
                    }
                    stack.set_state(id, CardState::Idle, Then::Stay, cx);
                    stack.drop_if_spent(id, cx);
                }
                result => stack.finish(id, Job::Copy, result.map(drop), then, cx),
            })
            .ok();
        });
        if let Some(card) = self.card_mut(id) {
            card.job = Some(task);
        }
    }

    pub fn save_to_export_location(&mut self, id: u64, then: Then, cx: &mut Context<Self>) {
        let dir = settings::export_dir();
        self.save_into(id, SaveTarget::Folder(dir), then, cx);
    }

    pub fn save_to_file(&mut self, id: u64, file: PathBuf, cx: &mut Context<Self>) {
        self.save_into(id, SaveTarget::File(file), Then::Close, cx);
    }

    /// After Capture's Save: written beside whatever else the card does, so
    /// an Upload asked for at the same time still runs. Only a failure shows
    /// on the card.
    fn save_after_capture(&mut self, id: u64, cx: &mut Context<Self>) {
        self.save_quietly(id, cx);
    }

    /// Writes the card's capture to the export location without showing
    /// anything on the card unless it fails.
    fn save_quietly(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(card) = self.card_mut(id) else {
            return;
        };
        let requested = card.edits;
        if !card.saving.insert(QuietSave::Preparing) {
            return;
        }
        let bundle = card.bundle.clone();
        cx.spawn(async move |this, cx| {
            let written = prepare_card_save(&bundle, cx).await;
            let Ok(Some((edits, saved))) = this.update(cx, |stack, _| {
                let card = stack.card_mut(id)?;
                card.saving.remove(&QuietSave::Preparing);
                let edits = if written.is_ok() {
                    card.edits
                } else {
                    requested
                };
                if !card.saving.insert(QuietSave::Writing(edits)) {
                    return None;
                }
                let saved = card.saved_to.as_ref().is_some_and(|saved| saved.exists());
                Some((edits, saved))
            }) else {
                return;
            };
            let result = match written {
                Ok(()) if saved => Ok(None),
                // Through the output settings: export location, file name,
                // format.
                Ok(()) => {
                    cx.update(|cx| crate::screenshot_output::save_bundle_now(bundle, cx))
                        .await
                }
                Err(error) => Err(error),
            };
            this.update(cx, |stack, cx| {
                if let Some(card) = stack.card_mut(id) {
                    card.saving.remove(&QuietSave::Writing(edits));
                    if card.edits != edits {
                        if let Err(error) = result {
                            tracing::error!(error, "saving an earlier screenshot edit failed");
                        }
                        stack.drop_if_spent(id, cx);
                        return;
                    }
                }
                match result {
                    Ok(Some(destination)) => stack.after_capture_saved(id, Ok(destination), cx),
                    // Already saved, or the name prompt was cancelled.
                    Ok(None) => stack.drop_if_spent(id, cx),
                    Err(error) => stack.after_capture_saved(id, Err(error), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn after_capture_saved(
        &mut self,
        id: u64,
        result: Result<PathBuf, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(destination) => {
                tracing::info!(path = %destination.display(), "screenshot saved after capture");
                if let Some(card) = self.card_mut(id) {
                    card.saved_to = Some(destination);
                }
            }
            Err(error) => {
                tracing::error!(error, "saving the screenshot after capture failed");
                if self.card(id).is_some_and(|card| !card.state.is_busy()) {
                    let message = crate::recordings_overlay::failure_message(
                        crate::recordings_overlay::ActionKind::Save,
                        error,
                    );
                    self.set_state(id, CardState::Failed(Job::Save, message), Then::Stay, cx);
                }
            }
        }
        self.drop_if_spent(id, cx);
    }

    /// A card kept only to run After Capture jobs, with "Show card" off,
    /// goes once none of them is running.
    fn drop_if_spent(&mut self, id: u64, cx: &mut Context<Self>) {
        let spent = self.cards.iter().position(|card| {
            card.id == id && !card.visible && !card.state.is_busy() && card.saving.is_empty()
        });
        if let Some(index) = spent {
            let card = self.cards.remove(index);
            forget_thumbnails(&card, cx);
            cx.notify();
        }
    }

    /// While a save panel is open the card stays, whatever auto-close says.
    pub fn set_choosing(&mut self, id: u64, choosing: bool, cx: &mut Context<Self>) {
        if let Some(card) = self.card_mut(id) {
            card.choosing = choosing;
        }
        if !choosing {
            self.schedule_auto_close(id, cx);
        }
    }

    fn save_into(&mut self, id: u64, target: SaveTarget, then: Then, cx: &mut Context<Self>) {
        if !self.begin(id, Job::Save, cx) {
            return;
        }
        let Some(card) = self.card(id) else {
            return;
        };
        let (bundle, requested) = (card.bundle.clone(), card.edits);
        // Both through the output settings (format, scale, sRGB, border):
        // a chosen file keeps its place, the folder gets the export location
        // and file name.
        let task = cx.spawn(async move |this, cx| {
            let written = prepare_card_save(&bundle, cx).await;
            // Already there from After Capture, and no edit written since
            // (one clears `saved_to`): nothing to write twice.
            if written.is_ok()
                && matches!(target, SaveTarget::Folder(_))
                && this
                    .update(cx, |stack, _| {
                        stack
                            .card(id)
                            .and_then(|card| card.saved_to.as_ref())
                            .is_some_and(|saved| saved.exists())
                    })
                    .unwrap_or(false)
            {
                this.update(cx, |stack, cx| {
                    if let Some(card) = stack.card_mut(id) {
                        card.job = None;
                    }
                    stack.set_state(id, CardState::Idle, Then::Stay, cx);
                    stack.drop_if_spent(id, cx);
                    if then == Then::Close {
                        stack.close(id, cx);
                    }
                })
                .ok();
                return;
            }
            let edits = if written.is_ok() {
                let Ok(Some(edits)) =
                    this.update(cx, |stack, _| stack.card(id).map(|card| card.edits))
                else {
                    return;
                };
                edits
            } else {
                requested
            };
            let result = match written {
                Ok(()) => match target {
                    SaveTarget::File(file) => cx
                        .update(|cx| crate::screenshot_output::save_bundle_to_now(bundle, file, cx))
                        .await
                        .map(Some),
                    SaveTarget::Folder(_) => {
                        cx.update(|cx| crate::screenshot_output::save_bundle_now(bundle, cx))
                            .await
                    }
                },
                Err(error) => Err(error),
            };
            this.update(cx, |stack, cx| {
                let Some(card) = stack.card_mut(id) else {
                    return;
                };
                let result = match result {
                    Ok(Some(destination)) if card.edits == edits => {
                        tracing::info!(path = %destination.display(), "screenshot card saved");
                        card.saved_to = Some(destination);
                        Ok(())
                    }
                    Err(error) if card.edits == edits => Err(error),
                    stale => {
                        if let Err(error) = stale {
                            tracing::error!(error, "saving an earlier screenshot edit failed");
                        }
                        card.job = None;
                        stack.set_state(id, CardState::Idle, Then::Stay, cx);
                        stack.drop_if_spent(id, cx);
                        return;
                    }
                };
                stack.finish(id, Job::Save, result, then, cx);
            })
            .ok();
        });
        if let Some(card) = self.card_mut(id) {
            card.job = Some(task);
        }
    }

    pub fn upload(&mut self, id: u64, cx: &mut Context<Self>) {
        self.upload_and_copy(id, true, None, cx);
    }

    /// Get link with the name and organization chosen in its options. Only
    /// ever from the person's own click or key.
    pub fn upload_with(&mut self, id: u64, options: LinkOptions, cx: &mut Context<Self>) {
        self.upload_and_copy(id, true, Some(options), cx);
    }

    /// Whether the capture already has a link, which keeps its name.
    pub fn has_link(&self, id: u64) -> bool {
        self.card(id).is_some_and(|card| {
            RecordingMeta::load_for_project(&card.bundle)
                .ok()
                .and_then(|meta| meta.sharing)
                .is_some()
        })
    }

    /// The name Save would give the capture, to start its link's name from.
    pub fn link_name(&self, id: u64) -> Option<String> {
        let card = self.card(id)?;
        Some(crate::screenshot_output::template_stem(
            &crate::screenshot_output::OutputSettings::load(),
            &crate::screenshot_output::CaptureInfo::load(&card.bundle),
        ))
    }

    /// Uploads the card, and copies the link when `copy_link`. Only an
    /// after-capture upload that runs next to an after-capture Copy may
    /// leave the clipboard alone (the Clipboard setting).
    fn upload_and_copy(
        &mut self,
        id: u64,
        copy_link: bool,
        options: Option<LinkOptions>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start(id) {
            return;
        }
        if let Some(card) = self.card_mut(id) {
            card.link_copied = copy_link;
        }
        let Some(card) = self.card(id) else {
            return;
        };
        let bundle = card.bundle.clone();
        let shown = card.content().to_path_buf();
        let then = if self.prefs.close_after_upload {
            Then::Close
        } else {
            Then::Stay
        };
        if !self.begin(id, Job::Upload, cx) {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let (result, then) = match share_link_with(bundle, shown, options, cx).await {
                Ok(Some(share)) => {
                    let link = share.link;
                    if copy_link {
                        cx.update(|cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(link))
                        });
                    }
                    (Ok(()), then)
                }
                // A newer Get link for this capture (a pin's, say) hands out
                // the link; this card goes back to rest.
                Ok(None) => {
                    this.update(cx, |stack, cx| {
                        if let Some(card) = stack.card_mut(id) {
                            card.job = None;
                        }
                        stack.set_state(id, CardState::Idle, Then::Stay, cx);
                    })
                    .ok();
                    return;
                }
                Err(error) => (Err(error), Then::Stay),
            };
            this.update(cx, |stack, cx| stack.finish(id, Job::Upload, result, then, cx))
                .ok();
        });
        if let Some(card) = self.card_mut(id) {
            card.job = Some(task);
        }
    }

    /// Opens the editor. The card stays; the editor's Done updates it
    /// through [`edited`].
    pub fn annotate(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(png) = self.card(id).map(|card| card.png.clone()) else {
            return;
        };
        if png.exists() {
            cx.defer(move |cx| crate::app_windows::open_screenshot_editor(png, cx));
        }
    }

    /// Space: the preview popover beside the card, or closes it when it is
    /// already open for that card.
    /// Fades the preview out. Space, Esc and a click elsewhere end here; the
    /// pointer leaving the card does not.
    fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.drop_preview_watch(cx);
        if let Some((id, handle)) = self.preview.take() {
            tracing::info!(id, "screenshot preview closed");
            cx.defer(move |cx| preview::fade_close(handle, cx));
        }
    }

    fn watch_preview(&mut self, cx: &mut Context<Self>) {
        self.drop_preview_watch(cx);
        self.preview_esc = crate::hotkeys::hold(
            &[global_hotkey::hotkey::HotKey::new(None, global_hotkey::hotkey::Code::Escape)],
            cx,
        );
        let (clicked, clicks) = flume::unbounded();
        if let Some(watch) = native::watch_clicks_elsewhere(clicked) {
            let task = cx.spawn(async move |this, cx| {
                if clicks.recv_async().await.is_ok() {
                    this.update(cx, |stack, cx| stack.close_preview(cx)).ok();
                }
            });
            self.preview_watch = Some((watch, task));
        }
    }

    fn drop_preview_watch(&mut self, cx: &mut App) {
        self.preview_opening = None;
        self.preview_watch = None;
        if !self.preview_esc.is_empty() {
            crate::hotkeys::release(&std::mem::take(&mut self.preview_esc), cx);
        }
    }

    pub fn toggle_preview(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.wait_on_stack(id, cx, move |stack, cx| stack.toggle_preview(id, cx)) {
            return;
        }
        let was_open = self.preview.map(|(open, _)| open).or(self.preview_opening);
        self.close_preview(cx);
        if was_open == Some(id) {
            return;
        }
        let Some(placed) = self.placed else {
            return;
        };
        let Some(card) = self.card_rect(id, placed.bounds) else {
            return;
        };
        let Some(png) = self.card(id).and_then(|card| card.ready_content()) else {
            return;
        };
        let side = self.prefs.side;
        let bounds = preview::bounds_for(card, side, placed.work_area);
        let center = card.origin.y + card.size.height / 2.;
        let weak = cx.weak_entity();
        self.preview_opening = Some(id);
        cx.spawn(async move |_, cx| {
            // The reference's popover shows about 100 ms after Space.
            cx.background_executor().timer(preview::OPEN_DELAY).await;
            cx.update(|cx| {
                let still_wanted = weak.upgrade().is_some_and(|model| {
                    model.update(cx, |stack, _| {
                        let wanted = stack.preview_opening == Some(id)
                            && !(cfg!(target_os = "macos") && stack.hidden_for_recording);
                        stack.preview_opening = None;
                        wanted
                    })
                });
                if !still_wanted {
                    return;
                }
                let on_close = {
                    let weak = weak.clone();
                    move |cx: &mut App| {
                        if let Some(model) = weak.upgrade() {
                            model.update(cx, |stack, cx| {
                                if stack.preview.is_some_and(|(open, _)| open == id) {
                                    stack.toggle_preview(id, cx);
                                }
                            });
                        }
                    }
                };
                let handle = preview::open(png, side, bounds, center, placed.display_id, on_close, cx);
                if let (Some(handle), Some(model)) = (handle, weak.upgrade()) {
                    tracing::info!(id, "screenshot preview shown");
                    model.update(cx, |stack, cx| {
                        stack.preview = Some((id, handle));
                        if stack.capture_excluded {
                            exclude_window(handle, true, cx);
                        }
                        stack.watch_preview(cx);
                    });
                }
            });
        })
        .detach();
    }

    /// A visible card's bounds on screen, from where the window sits.
    fn card_rect(
        &self,
        id: u64,
        window: gpui::Bounds<gpui::Pixels>,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        use gpui::{point, px, size};
        let index =
            (self.preparing.len() + self.displayed_cards().position(|card| card.id == id)?) as f32;
        let (width, height) = (self.prefs.card_width(), self.prefs.card_height());
        // From the window's top, which a fold's extra room below never moves.
        let top = window.origin.y + px(layout::PADDING + index * (height + layout::GAP));
        Some(gpui::Bounds {
            origin: point(
                window.origin.x + px(layout::card_inset(self.prefs.side)),
                top,
            ),
            size: size(px(width), px(height)),
        })
    }

    pub fn reveal(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.wait_on_stack(id, cx, move |stack, cx| stack.reveal(id, cx)) {
            return;
        }
        if let Some(card) = self.card(id) {
            let path = card.saved_to.clone().filter(|path| path.exists()).unwrap_or_else(|| card.content().to_path_buf());
            crate::library::reveal_path(&path, cx);
        }
    }

    /// The file After capture or Save wrote, while it is still there.
    pub fn saved_file(&self, id: u64) -> Option<PathBuf> {
        self.card(id)?
            .saved_to
            .clone()
            .filter(|path| path.is_file())
    }

    /// The saved file can go to the Trash or Recycle Bin from the card.
    pub fn can_trash(&self, id: u64) -> bool {
        self.saved_file(id)
            .is_some_and(|path| actions::can_trash(&path))
    }

    /// Whether an editor is open on the card's capture, which then owns its
    /// turns and sizes.
    pub fn editing(&self, id: u64, cx: &App) -> bool {
        self.card(id)
            .is_some_and(|card| crate::app_windows::screenshot_editor_open(&card.bundle, cx))
    }

    /// Turns, flips or resizes the capture: the card, the saved file, a pin
    /// and Recent Captures all show the result, and the editor opens on it.
    pub fn change(
        &mut self,
        id: u64,
        change: crate::screenshot_canvas::turn::Change,
        cx: &mut Context<Self>,
    ) {
        if self.editing(id, cx) || !self.begin(id, Job::Change, cx) {
            return;
        }
        let Some((bundle, png, saved)) = self
            .card(id)
            .map(|card| (card.bundle.clone(), card.png.clone(), self.saved_file(id)))
        else {
            return;
        };
        let task = gpui_tokio::Tokio::spawn_result(cx, {
            let bundle = bundle.clone();
            async move {
                crate::screenshot_canvas::turn::change_capture(bundle, change)
                    .await
                    .map_err(anyhow::Error::msg)
            }
        });
        cx.spawn(async move |this, cx| {
            let changed = task.await;
            match changed {
                Ok(edited) => {
                    cx.update(|cx| crate::screenshot_wiring::editor_done(&png, &edited, cx));
                    let rewrite = saved.map(|file| {
                        cx.update(|cx| {
                            crate::screenshot_output::rewrite_saved_file(bundle, file.clone(), cx)
                        })
                    });
                    let rewritten = match rewrite {
                        Some(task) => Some(task.await),
                        None => None,
                    };
                    this.update(cx, |stack, cx| {
                        let failed = match rewritten {
                            Some(Ok(file)) => {
                                if let Some(card) = stack.card_mut(id) {
                                    card.saved_to = Some(file);
                                }
                                None
                            }
                            Some(Err(error)) => {
                                tracing::error!(
                                    error,
                                    "rewriting the saved file after a change failed"
                                );
                                Some(error)
                            }
                            None => None,
                        };
                        match failed {
                            Some(error) => {
                                let state = CardState::Failed(Job::Save, card_message(error));
                                stack.set_state(id, state, Then::Stay, cx);
                            }
                            None => {
                                if let Some(card) = stack.card_mut(id) {
                                    card.state = CardState::Idle;
                                }
                                cx.notify();
                            }
                        }
                    })
                    .ok();
                }
                Err(error) => {
                    tracing::error!(%error, ?change, "changing the screenshot failed");
                    this.update(cx, |stack, cx| {
                        let state = CardState::Failed(Job::Change, card_message(error.to_string()));
                        stack.set_state(id, state, Then::Stay, cx);
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Moves the saved file to the Trash or Recycle Bin. The capture stays in
    /// the library; the card says so with Undo for a moment, then closes.
    pub fn trash(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(file) = self.saved_file(id) else {
            return;
        };
        if !self.begin(id, Job::Trash, cx) {
            return;
        }
        static TRASHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let backup = cache_root().join("trashed").join(format!(
            "{id}-{}",
            TRASHED.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let task = cx.background_executor().spawn({
            let (file, backup) = (file.clone(), backup.clone());
            async move {
                let copy = backup.join(file.file_name().unwrap_or_default());
                std::fs::create_dir_all(&backup)
                    .and_then(|()| std::fs::copy(&file, &copy))
                    .map_err(|error| error.to_string())?;
                actions::move_to_trash(&file).inspect_err(|_| {
                    let _ = std::fs::remove_dir_all(&backup);
                })?;
                Ok::<_, String>(copy)
            }
        });
        cx.spawn(async move |this, cx| {
            let moved = task.await;
            this.update(cx, |stack, cx| match moved {
                Ok(copy) => {
                    tracing::info!("screenshot card moved its saved file to the trash");
                    if let Some(card) = stack.card_mut(id) {
                        card.saved_to = None;
                        card.trashed = Some((file, copy));
                    }
                    stack.set_state(id, CardState::Done(Job::Trash), Then::Close, cx);
                    // Undo goes with the card; the copy goes a little after.
                    remove_later_after(backup, TRASHED_VISIBLE * 2, cx.background_executor());
                }
                Err(error) => {
                    tracing::error!(error, "moving the saved screenshot to the trash failed");
                    let state = CardState::Failed(Job::Trash, card_message(error));
                    stack.set_state(id, state, Then::Stay, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Undo of [`Self::trash`]: the same file comes back where it was, and
    /// the card stays.
    pub fn undo_trash(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some((file, copy)) = self.card_mut(id).and_then(|card| {
            let trashed = card.trashed.take()?;
            // Cancels the close that was waiting.
            card.settle = None;
            card.state = CardState::Busy(Job::Save);
            Some(trashed)
        }) else {
            return;
        };
        cx.notify();
        let written = cx.background_executor().spawn(async move {
            if !file.exists() {
                std::fs::copy(&copy, &file)
                    .map_err(|error| format!("Could not put back {}: {error}", file.display()))?;
            }
            Ok::<_, String>(file)
        });
        cx.spawn(async move |this, cx| {
            let written = written.await;
            this.update(cx, |stack, cx| match written {
                Ok(file) => {
                    if let Some(card) = stack.card_mut(id) {
                        card.saved_to = Some(file);
                        card.state = CardState::Idle;
                    }
                    cx.notify();
                }
                Err(error) => {
                    let state = CardState::Failed(Job::Save, card_message(error));
                    stack.set_state(id, state, Then::Stay, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The file handed to another app, email, print or share: the saved
    /// file, else the copy a drag would hand over (named like a save), else
    /// the capture itself.
    pub fn hand_off(&self, id: u64) -> Option<PathBuf> {
        let card = self.card(id)?;
        let content = card.ready_content()?;
        // A file made before the edit was drawn again (outside the editor)
        // shows the older edit: the edit itself goes instead.
        let saved = self
            .saved_file(id)
            .filter(|file| written_since(file, &content));
        let drag = card
            .drag_file
            .clone()
            .filter(|file| copied_from(file, &content));
        Some(saved.or(drag).unwrap_or(content))
    }

    /// Whether the card's capture waits for its older edit to be drawn
    /// again; if so, `retry` runs once it is (or the person is told why not),
    /// outside any update.
    pub(crate) fn wait_for_edit(
        &self,
        id: u64,
        cx: &mut App,
        retry: impl FnOnce(&mut App) + 'static,
    ) -> bool {
        let Some(bundle) = self.card(id).map(|card| card.bundle.clone()) else {
            return false;
        };
        let stale = crate::screenshot_canvas::stale_edit::is_stale(&bundle);
        // An editor open on the capture writes what it shows first too; the
        // retry that follows that write goes on without asking again.
        let open = crate::screenshot_output::editor_open(&bundle, cx);
        if !stale && (!open || EDITS_TAKEN.with(|taken| taken.borrow().contains(&bundle))) {
            return false;
        }
        cx.spawn(async move |cx| {
            if open
                && let Err(error) = crate::screenshot_output::take_open_edits(&bundle, cx).await
            {
                crate::screenshot_canvas::stale_edit::refused(&bundle, &error);
                return;
            }
            if crate::screenshot_canvas::stale_edit::ensure(&bundle, cx)
                .await
                .is_err()
            {
                return;
            }
            cx.update(|cx| {
                let fresh = EDITS_TAKEN.with(|all| all.borrow_mut().insert(bundle.clone()));
                retry(cx);
                if fresh {
                    EDITS_TAKEN.with(|all| all.borrow_mut().remove(&bundle));
                }
            });
        })
        .detach();
        true
    }

    /// [`Self::wait_for_edit`] with `retry` run on the stack.
    fn wait_on_stack(
        &self,
        id: u64,
        cx: &mut Context<Self>,
        retry: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) -> bool {
        let stack = cx.weak_entity();
        self.wait_for_edit(id, cx, move |cx| {
            stack.update(cx, retry).ok();
        })
    }

    /// Pins the capture above other windows; the card stays.
    pub fn pin(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.wait_on_stack(id, cx, move |stack, cx| stack.pin(id, cx)) {
            return;
        }
        if let Some(png) = self.card(id).and_then(|card| card.ready_content()) {
            crate::pinned_screenshots::pin_screenshot(png, cx);
        }
    }

    /// Space goes back to the app being typed in once another key has gone
    /// down during this hover (see [`typing`]).
    fn watch_typing(&mut self, cx: &mut Context<Self>) {
        if self.typing.is_some() || !self.keys.owns(Key::QuickLook.hotkey().id()) {
            return;
        }
        let typing = std::sync::Arc::new(typing::Typing::default());
        let watch = typing.clone();
        let task = cx.spawn(async move |this, cx| {
            let timers = cx.background_executor().clone();
            let typed = cx
                .background_executor()
                .spawn(async move {
                    if !watch.begin() {
                        return false;
                    }
                    while !watch.typed(false) {
                        timers.timer(typing::EVERY).await;
                    }
                    true
                })
                .await;
            if typed {
                this.update(cx, |stack, cx| stack.keys.release_space(cx))
                    .ok();
            }
        });
        self.typing = Some((typing, task));
    }

    /// A card key went down. False for a Space that comes after typing: the
    /// card lets go of Space and types the one it took into the app.
    fn card_key_down(&mut self, key: Key, cx: &mut Context<Self>) -> bool {
        let Some((typing, _)) = &self.typing else {
            return true;
        };
        typing.card_key();
        let space = key == Key::QuickLook;
        if typing::card_takes(space, space && typing.typed(true)) {
            return true;
        }
        self.keys.release_space(cx);
        typing::give_back_space();
        false
    }

    fn key(&mut self, id: u64, key: Key, cx: &mut Context<Self>) {
        match key {
            Key::Copy => self.copy(id, false, cx),
            Key::Annotate => self.annotate(id, cx),
            Key::Upload => self.upload(id, cx),
            // Needs a window for its options; see `hotkey_event`.
            Key::LinkOptions => {}
            Key::Close => self.close(id, cx),
            Key::QuickLook => self.toggle_preview(id, cx),
            // Needs a window for "ask"; see `hotkey_pressed`.
            Key::Save => self.save_to_export_location(id, Then::Close, cx),
        }
    }

    /// The file a drag hands over, the picture that follows the pointer and
    /// that picture's size: 130 wide, at the capture's own shape.
    /// Whether a drag out of the card must wait: an open editor is still
    /// writing the capture's edits.
    pub fn committing(&self, id: u64) -> bool {
        self.committing.contains(&id) || self.edits_unwritten.contains(&id)
    }

    /// Hovering a card readies it for a drag: an editor open on its capture
    /// writes its edits now, so the file the drag hands over has them.
    fn take_open_edits_for_drag(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(bundle) = self.card(id).map(|card| card.bundle.clone()) else {
            return;
        };
        if self.committing.contains(&id) {
            return;
        }
        self.committing.insert(id);
        cx.spawn(async move |this, cx| {
            let written = take_open_edits(&bundle, cx).await;
            if let Err(error) = &written {
                tracing::warn!(
                    error,
                    "the open editor's edits were not written before a drag"
                );
            }
            this.update(cx, |stack, cx| {
                stack.committing.remove(&id);
                if written.is_ok() {
                    stack.edits_unwritten.remove(&id);
                } else {
                    stack.edits_unwritten.insert(id);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn drag_file(&mut self, id: u64) -> Option<(PathBuf, PathBuf, (f64, f64))> {
        const DRAG_WIDTH: f64 = 130.;
        let card = self.card_mut(id)?;
        // The name follows the File name template as it is now: a copy made
        // before a change to it is renamed, not copied again.
        if let Some(made) = card.drag_file.clone().filter(|file| file.exists()) {
            let named = made.with_file_name(crate::screenshot_output::drag_out_file_name(
                &card.bundle,
                "png",
            ));
            if named != made && std::fs::rename(&made, &named).is_ok() {
                card.drag_file = Some(named);
            }
        }
        let card = &*card;
        let Some(content) = card.ready_content() else {
            crate::screenshot_canvas::stale_edit::asked(&card.bundle);
            return None;
        };
        let file = card
            .drag_file
            .clone()
            .filter(|file| copied_from(file, &content))
            .unwrap_or(content);
        let image = card.sharp.clone().unwrap_or_else(|| card.content().to_path_buf());
        let aspect = f64::from(card.aspect.unwrap_or(1. / settings::CARD_ASPECT).max(0.1));
        Some((file, image, (DRAG_WIDTH, (DRAG_WIDTH / aspect).round())))
    }

    pub fn drag_started(&mut self, id: u64, cx: &mut Context<Self>) {
        // The edit was drawn again since the drag copy was made: the next
        // drag gets a fresh copy.
        if let Some(card) = self.card(id)
            && let Some(content) = card.ready_content()
            && !card
                .drag_file
                .as_deref()
                .is_some_and(|file| copied_from(file, &content))
        {
            self.prepare_thumbnails(id, cx);
        }
        self.dragging = Some(id);
        self.ease_opacity(id, anim::DRAGGED, anim::DRAG_DIM, true);
        cx.notify();
    }

    /// The card's opacity eases from wherever it is to `to`.
    fn ease_opacity(&mut self, id: u64, to: f32, length: Duration, spring: bool) {
        let now = Instant::now();
        if let Some(card) = self.card_mut(id) {
            let from = card_opacity(card, now);
            card.dim = Some((now, from, to, length, spring));
        }
    }

    fn drag_ended(&mut self, ended: native::DragEnded, cx: &mut Context<Self>) {
        tracing::info!(?ended, "screenshot card drag ended");
        if self.dragging.take().is_some() {
            cx.notify();
        }
        let closes = ended.dropped && !ended.keep && self.prefs.close_after_drag;
        if !closes {
            self.ease_opacity(ended.card, 1., anim::DRAG_UNDIM, false);
            cx.notify();
        }
        if ended.dropped && !ended.keep && self.prefs.close_after_drag {
            self.close(ended.card, cx);
        }
    }

    pub fn swipe(&mut self, id: u64, phase: gpui::TouchPhase, dx: f32, dy: f32, cx: &mut Context<Self>) {
        let side = self.prefs.side;
        let Some(card) = self.card_mut(id) else {
            return;
        };
        match phase {
            gpui::TouchPhase::Started => {
                card.swiping = true;
                card.swipe_dx = 0.;
                card.swipe_dy = 0.;
            }
            gpui::TouchPhase::Moved if card.swiping => {
                card.swipe_dx += dx;
                card.swipe_dy += dy;
                // A swipe down hides the stack as soon as it reads as one,
                // without waiting for the fingers to lift.
                if layout::closes_early(card.swipe_dx, card.swipe_dy, side) {
                    // Gone as soon as it reads as a close: the card carries on
                    // from where the fingers took it.
                    let offset = layout::swipe_offset(card.swipe_dx, side);
                    tracing::info!(dx = card.swipe_dx, "screenshot card swipe closes the card");
                    card.swiping = false;
                    card.swipe_dx = 0.;
                    card.swipe_dy = 0.;
                    card.exit = anim::Exit::Swiped;
                    self.leave_from(id, offset, cx);
                    return;
                }
                if layout::hides_early(card.swipe_dx, card.swipe_dy) {
                    tracing::info!(dy = card.swipe_dy, "screenshot card swipe hides the stack");
                    card.swiping = false;
                    card.swipe_dx = 0.;
                    card.swipe_dy = 0.;
                    self.set_folded(true, cx);
                    return;
                }
                cx.notify();
            }
            gpui::TouchPhase::Moved => {}
            gpui::TouchPhase::Cancelled => {
                card.swiping = false;
                card.swipe_dx = 0.;
                card.swipe_dy = 0.;
                cx.notify();
            }
            gpui::TouchPhase::Ended => {
                if !card.swiping {
                    return;
                }
                card.swiping = false;
                let outcome = layout::swipe(card.swipe_dx, card.swipe_dy, side);
                let offset = layout::swipe_offset(card.swipe_dx, side);
                tracing::info!(
                    dx = card.swipe_dx,
                    dy = card.swipe_dy,
                    ?outcome,
                    "screenshot card swipe"
                );
                card.swipe_dx = 0.;
                card.swipe_dy = 0.;
                if outcome == Some(layout::Swipe::Close) {
                    card.exit = anim::Exit::Swiped;
                }
                match outcome {
                    Some(layout::Swipe::Close) => self.leave_from(id, offset, cx),
                    Some(layout::Swipe::Hide) => self.set_folded(true, cx),
                    None => cx.notify(),
                }
            }
        }
    }

    pub fn save_button(&self) -> SaveButton {
        self.prefs.save_button
    }

    /// Shows `tip` above the stack unless it has been shown before or
    /// another tip is up. It counts as shown from now on.
    fn offer_tip(&mut self, tip: tips::Tip, cx: &mut Context<Self>) {
        if self.note.is_some() || settings::tips_shown().iter().any(|key| key == tip.key()) {
            return;
        }
        settings::mark_tip_shown(tip.key());
        self.note = Some(tip);
        self.note_height = None;
        cx.notify();
    }

    fn offer_capture_tip(&mut self, cx: &mut Context<Self>) {
        if self.note.is_some() {
            return;
        }
        let shown = settings::tips_shown();
        if let Some(tip) = tips::for_capture(&shown) {
            self.offer_tip(tip, cx);
        }
    }
}

/// A card's opacity from its drag dim, at `now`.
pub(crate) fn card_opacity(card: &Card, now: Instant) -> f32 {
    dim_opacity(card.dim, now)
}

/// Where an opacity ease stands at `now`, and whether it is still moving.
pub(crate) fn dim_opacity(dim: Option<(Instant, f32, f32, Duration, bool)>, now: Instant) -> f32 {
    let Some((since, from, to, length, spring)) = dim else {
        return 1.;
    };
    let p = if spring {
        anim::spring(now.saturating_duration_since(since), anim::DRAG_SPRING_OMEGA)
    } else {
        anim::EASE.at(anim::progress(since, now, length))
    };
    from + (to - from) * p
}

enum SaveTarget {
    Folder(PathBuf),
    File(PathBuf),
}

/// `stem.png` in `dir`, numbered when that name is taken.
/// Copies `png` into `dir` as `<stem>.png`, or `<stem> 2.png` and so on
/// when taken. Each name is claimed with `create_new`, so saves running at
/// once (Save All, cards with the same name) never land on the same file.
fn write_into_folder(png: &Path, dir: &Path, stem: &str) -> Result<PathBuf, String> {
    use std::io::ErrorKind;
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("Could not create the folder: {error}"))?;
    for n in 1..=1000u32 {
        let candidate = if n == 1 {
            dir.join(format!("{stem}.png"))
        } else {
            dir.join(format!("{stem} {n}.png"))
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                let copied = std::fs::File::open(png)
                    .and_then(|mut source| std::io::copy(&mut source, &mut file));
                return match copied {
                    Ok(_) => Ok(candidate),
                    Err(error) => {
                        let _ = std::fs::remove_file(&candidate);
                        Err(error.to_string())
                    }
                };
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err(format!("No free name for {stem} in {}", dir.display()))
}

struct Thumbnails {
    sharp: PathBuf,
    blurred: PathBuf,
    drag_file: PathBuf,
    aspect: f32,
}

/// A small sharp copy for the card, a frosted one for the folded tab, and a
/// copy of the capture as `drag_name` (the name Save would give it), which is
/// what a drag hands to other apps instead of `original.png`.
fn write_thumbnails(
    png: &Path,
    dir: &Path,
    drag_name: &str,
    width: u32,
) -> Result<Thumbnails, String> {
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let image = image::open(png).map_err(|error| error.to_string())?;
    let aspect = image.width() as f32 / image.height().max(1) as f32;
    let height = ((width as f32) * settings::CARD_ASPECT * 1.5) as u32;
    let small = image.thumbnail(width, height.max(1));
    // The width is in the name: gpui caches a decoded image by its path.
    let sharp = dir.join(format!("sharp-{width}.png"));
    save_whole(&small, &sharp)?;
    let blurred_image = small
        .thumbnail(
            (small.width() / FROST_SHRINK).max(1),
            (small.height() / FROST_SHRINK).max(1),
        )
        .blur(BLUR_SIGMA / FROST_SHRINK as f32);
    let blurred = dir.join(format!("blurred-{width}.png"));
    save_whole(&blurred_image, &blurred)?;
    let drag_dir = dir.join("file");
    std::fs::create_dir_all(&drag_dir).map_err(|error| error.to_string())?;
    let drag_file = drag_dir.join(drag_name);
    // A copy, not a link: an app that edits the dropped file in place must
    // not change the capture Cap keeps. On APFS the copy is a clone. It
    // carries the image's modification time, so a copy of an image changed
    // since (an edit drawn again in place) is told apart and made again.
    if !copied_from(&drag_file, png) {
        let part = part_file(&drag_file);
        let copied = std::fs::copy(png, &part)
            .and_then(|_| std::fs::metadata(png)?.modified())
            .and_then(|modified| {
                std::fs::File::options()
                    .write(true)
                    .open(&part)?
                    .set_modified(modified)
            })
            .and_then(|()| std::fs::rename(&part, &drag_file));
        if let Err(error) = copied {
            let _ = std::fs::remove_file(&part);
            return Err(error.to_string());
        }
    }
    Ok(Thumbnails {
        sharp,
        blurred,
        drag_file,
        aspect,
    })
}

/// A part file beside `path` no other job writes, so thumbnail jobs that
/// overlap (the card grew while its first ones were made) never share one.
fn part_file(path: &Path) -> PathBuf {
    static JOBS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let job = JOBS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.{}-{job}.part", std::process::id()))
}

fn save_whole(image: &image::DynamicImage, path: &Path) -> Result<(), String> {
    let part = part_file(path);
    image
        .save_with_format(&part, image::ImageFormat::Png)
        .map_err(|error| error.to_string())
        .and_then(|()| std::fs::rename(&part, path).map_err(|error| error.to_string()))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })
}

/// Whether `copy` was made from `source` as it is now: a copy carries its
/// source's modification time, and the two are the same length.
fn copied_from(copy: &Path, source: &Path) -> bool {
    let stamp = |path: &Path| {
        std::fs::metadata(path)
            .ok()
            .and_then(|meta| Some((meta.modified().ok()?, meta.len())))
    };
    stamp(copy).is_some_and(|copy| Some(copy) == stamp(source))
}

fn written_since(file: &Path, source: &Path) -> bool {
    let modified = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    };
    modified(file)
        .zip(modified(source))
        .is_some_and(|(file, source)| file >= source)
}

/// Lets go of decoded images gpui keeps for the paths it was asked to draw
/// (the asset cache and every window's texture atlas). Deferred so no window
/// is mid-update and every atlas is reached. Every window then draws a new
/// frame: one that showed an image only presents its last frame again, which
/// still names the texture just freed.
pub(crate) fn evict_images(paths: Vec<PathBuf>, cx: &mut App) {
    if paths.is_empty() {
        return;
    }
    cx.defer(move |cx| {
        for path in paths {
            gpui::ImageSource::from(path).evict(None, cx);
        }
        cx.refresh_windows();
    });
}

/// Every image a card may have had drawn: the capture, its edit, the
/// thumbnails.
fn card_images(card: &Card) -> Vec<PathBuf> {
    std::iter::once(card.png.clone())
        .chain(card.edited.clone())
        .chain(card.sharp.clone())
        .chain(card.blurred.clone())
        .collect()
}

/// How long a closed card's thumbnail folder stays: it also holds the named
/// copy a drag handed to another app, which may still be copying it.
const THUMBNAILS_LINGER: Duration = Duration::from_secs(60);

/// The decoded images go at once; the folder goes [`THUMBNAILS_LINGER`]
/// later.
fn forget_thumbnails(card: &Card, cx: &mut App) {
    evict_images(card_images(card), cx);
    remove_later(card.thumbnail_dir(), cx.background_executor());
}

fn remove_later_after(dir: PathBuf, after: Duration, executor: &gpui::BackgroundExecutor) {
    let timer = executor.timer(after);
    executor
        .spawn(async move {
            timer.await;
            let _ = std::fs::remove_dir_all(&dir);
        })
        .detach();
}

fn remove_later(dir: PathBuf, executor: &gpui::BackgroundExecutor) {
    let linger = executor.timer(THUMBNAILS_LINGER);
    executor
        .spawn(async move {
            linger.await;
            let _ = std::fs::remove_dir_all(dir);
        })
        .detach();
}

#[cfg(test)]
mod follow_tests {
    use super::*;

    #[test]
    fn a_stack_moves_only_to_another_known_display() {
        assert!(moves_to(Some(1), Some(2)));
        assert!(
            moves_to(None, Some(2)),
            "placed before its display was known"
        );
        assert!(!moves_to(Some(1), Some(1)), "already there");
        assert!(!moves_to(Some(1), None), "pointer on no display Cap knows");
    }

    #[test]
    fn a_stack_stays_while_the_setting_is_off_or_a_card_is_in_use() {
        let mut stack = Stack::default();
        stack.prefs.follow_active_screen = false;
        assert!(!stack.move_to_pointer());

        stack.prefs.follow_active_screen = true;
        stack.hovered = Some(0);
        assert!(!stack.move_to_pointer(), "hovered");
        stack.hovered = None;
        stack.dragging = Some(0);
        assert!(!stack.move_to_pointer(), "dragged");
        stack.dragging = None;
        stack.fold_anim = Some((Instant::now(), true));
        assert!(!stack.move_to_pointer(), "folding");
        stack.fold_anim = None;
        stack.hidden_for_screenshot = true;
        assert!(!stack.move_to_pointer(), "hidden for a capture");
        stack.hidden_for_screenshot = false;
        // Not placed on any display yet: nothing to move.
        assert!(!stack.move_to_pointer());
    }

    #[test]
    fn the_check_runs_only_while_a_window_is_up_and_the_setting_is_on() {
        let mut stack = Stack::default();
        stack.prefs.follow_active_screen = true;
        assert!(!stack.keeps_following(), "no window: the last card closed");
        stack.prefs.follow_active_screen = false;
        assert!(!stack.keeps_following());
    }
}

#[cfg(test)]
mod level_tests {
    use super::*;

    #[test]
    fn cards_step_under_a_picker_or_history_and_come_back() {
        let free = level_for(0);
        assert!(level_for(UNDER_PICKER) <= free);
        assert_eq!(level_for(UNDER_PICKER), level_for(UNDER_HISTORY));
        assert_eq!(
            level_for(UNDER_PICKER | UNDER_HISTORY),
            level_for(UNDER_PICKER)
        );
        #[cfg(target_os = "macos")]
        {
            assert_eq!(free, POP_UP_MENU_LEVEL + 2);
            assert!(level_for(UNDER_HISTORY) < platform::target_overlay_level());
            assert!(level_for(UNDER_PICKER) < POP_UP_MENU_LEVEL);
        }
    }
}

#[cfg(test)]
mod thumbnail_tests {
    use super::*;

    struct CountsRenders {
        renders: usize,
    }

    impl gpui::Render for CountsRenders {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            self.renders += 1;
            gpui::div()
        }
    }

    #[gpui::test]
    fn evicting_a_cards_images_redraws_every_window(cx: &mut gpui::TestAppContext) {
        // Two idle windows: whichever drew the image, each must draw again.
        let windows = [
            cx.add_window(|_, _| CountsRenders { renders: 0 }),
            cx.add_window(|_, _| CountsRenders { renders: 0 }),
        ];
        cx.run_until_parked();
        let renders = |cx: &mut gpui::TestAppContext| {
            windows.map(|window| {
                window
                    .update(cx, |view, _, _| view.renders)
                    .expect("the window is open")
            })
        };
        let before = renders(cx);

        cx.update(|cx| evict_images(vec![PathBuf::from("/nonexistent/capture.png")], cx));
        cx.run_until_parked();

        let after = renders(cx);
        for (index, (before, after)) in before.into_iter().zip(after).enumerate() {
            assert!(
                after > before,
                "window {index} must draw again, not present its old frame"
            );
        }
    }

    #[gpui::test]
    fn a_closed_cards_thumbnails_go_after_the_delay(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("7");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Display 03.58.png"), b"drag copy").unwrap();

        cx.update(|cx| remove_later(dir.clone(), cx.background_executor()));
        cx.executor()
            .advance_clock(THUMBNAILS_LINGER.saturating_sub(Duration::from_secs(1)));
        cx.run_until_parked();
        assert!(dir.exists(), "still there for a drag in progress");

        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert!(!dir.exists(), "gone once the delay is over");
    }

    /// Thumbnails come at the size asked for (the card's, doubled), named by
    /// width so a bigger size never reuses a cached smaller one.
    #[test]
    fn thumbnails_are_card_sized_and_named_by_width() {
        let root = std::env::temp_dir().join(format!("cap-card-thumbs-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let png = root.join("capture.png");
        image::RgbaImage::from_pixel(1920, 1080, image::Rgba([200, 100, 50, 255]))
            .save(&png)
            .unwrap();
        let width = (settings::SIZE_STEPS[2] * THUMBNAIL_SCALE) as u32;
        let made = write_thumbnails(&png, &root.join("thumbs"), "Capture.png", width).unwrap();
        assert!(made.drag_file.ends_with("file/Capture.png"));
        assert!(made.sharp.ends_with(format!("sharp-{width}.png")));
        assert!(made.blurred.ends_with(format!("blurred-{width}.png")));
        let sharp = image::open(&made.sharp).unwrap();
        assert!(sharp.width() <= width, "{}", sharp.width());
        assert!(sharp.width() < 1920 / 2);
        let frost = image::open(&made.blurred).unwrap();
        assert!(
            frost.width().abs_diff(sharp.width() / FROST_SHRINK) <= 1,
            "{}",
            frost.width()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cards_stay_out_of_captures_where_the_system_allows() {
        assert_eq!(
            ALWAYS_EXCLUDED,
            cfg!(any(target_os = "macos", target_os = "windows"))
        );
    }
}

#[cfg(test)]
mod write_into_folder_tests {
    use super::*;

    #[test]
    fn saves_with_the_same_name_each_get_their_own_file() {
        let root = std::env::temp_dir().join(format!("cap-card-save-{}", std::process::id()));
        let source = root.join("capture.png");
        let export = root.join("export");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&source, b"png bytes").unwrap();
        let first = write_into_folder(&source, &export, "Display 03.58").unwrap();
        let second = write_into_folder(&source, &export, "Display 03.58").unwrap();
        let third = write_into_folder(&source, &export, "Display 03.58").unwrap();
        assert_eq!(first, export.join("Display 03.58.png"));
        assert_eq!(second, export.join("Display 03.58 2.png"));
        assert_eq!(third, export.join("Display 03.58 3.png"));
        assert_eq!(std::fs::read(&third).unwrap(), b"png bytes");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod restore_last_tests {
    use super::*;

    fn shot(name: &str, taken_ms: f64) -> Shot {
        Shot {
            png: png(name),
            taken_ms,
        }
    }

    fn png(name: &str) -> PathBuf {
        PathBuf::from(format!("/shots/{name}.cap/original.png"))
    }

    #[test]
    fn a_card_closed_this_session_comes_back_first() {
        for history in [true, false] {
            assert_eq!(
                plan_restore(Some(png("closed")), history),
                RestorePlan::Card(png("closed"))
            );
        }
    }

    #[test]
    fn with_history_it_decides_and_the_library_is_never_read() {
        assert_eq!(plan_restore(None, true), RestorePlan::AskHistory);
    }

    #[test]
    fn without_history_the_library_fallback_decides() {
        assert_eq!(plan_restore(None, false), RestorePlan::AskLibrary);
    }

    #[test]
    fn what_history_finds_becomes_a_restore_or_a_message() {
        assert!(matches!(
            restore_outcome(LatestCapture::Item(Box::new(|_| {}))),
            RestoreOutcome::Run(_)
        ));
        assert!(matches!(
            restore_outcome(LatestCapture::Disabled("History is off.")),
            RestoreOutcome::Alert("History is off.", "")
        ));
        assert!(matches!(
            restore_outcome(LatestCapture::Empty),
            RestoreOutcome::Alert(title, _) if title == tr::screenshot_card::nothing_to_restore()
        ));
    }

    fn shots() -> Vec<Shot> {
        vec![shot("older", 1_000.), shot("newest", 3_000.), shot("middle", 2_000.)]
    }

    #[test]
    fn without_history_the_newest_capture_off_screen_comes_back() {
        assert_eq!(
            pick_latest(shots(), &[], |_| true),
            Some(PathBuf::from("/shots/newest.cap/original.png"))
        );
        let showing = [PathBuf::from("/shots/newest.cap/original.png")];
        assert_eq!(
            pick_latest(shots(), &showing, |_| true),
            Some(PathBuf::from("/shots/middle.cap/original.png"))
        );
    }

    #[test]
    fn the_library_fallback_skips_captures_that_are_gone() {
        assert_eq!(
            pick_latest(shots(), &[], |shot| shot.png != png("newest")),
            Some(png("middle"))
        );
        assert_eq!(pick_latest(shots(), &[], |_| false), None);
    }
}

#[cfg(test)]
mod tooltip_text_tests {
    use super::*;

    #[test]
    fn tooltips_carry_their_shortcut_in_brackets() {
        let copy = tooltip_text("Copy", Key::Copy.chips());
        if cfg!(target_os = "macos") {
            assert_eq!(copy, "Copy (⌘C)");
        } else {
            assert_eq!(copy, "Copy (Ctrl+C)");
        }
        assert_eq!(tooltip_text("Pin", &[]), "Pin");
    }
}

#[cfg(test)]
mod menu_hold_tests {
    use super::*;
    use gpui::AppContext as _;

    /// A card's menu holds it; a new capture lands (a new card, and the stack
    /// window is replaced) while the menu is open; closing the menu releases
    /// the hold on the live stack, and auto-close runs again for every card.
    #[gpui::test]
    fn a_menu_hold_is_released_after_the_stack_is_replaced(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.png");
        let second = dir.path().join("second.png");
        image::RgbaImage::new(4, 4).save(&first).unwrap();
        image::RgbaImage::new(4, 4).save(&second).unwrap();
        let stack = cx.update(|cx| {
            let stack = cx.new(|_| Stack::default());
            cx.set_global(StackGlobal(stack.clone()));
            stack.update(cx, |stack, cx| {
                stack.prefs.auto_close = true;
                stack.add(first.clone(), true, cx);
            });
            stack
        });
        let id = stack.read_with(cx, |stack, _| stack.cards[0].id);

        cx.update(|cx| set_menu_open(id, true, cx));
        stack.read_with(cx, |stack, _| assert!(stack.card(id).unwrap().choosing));

        // The new capture: its card joins, and the stack's window is opened
        // again for it, with a new view over the same stack.
        cx.update(|cx| {
            stack.update(cx, |stack, cx| stack.add(second.clone(), true, cx));
            stack.update(cx, |stack, _| stack.window = None);
        });

        cx.update(|cx| set_menu_open(id, false, cx));
        stack.read_with(cx, |stack, _| {
            assert_eq!(stack.cards.len(), 2);
            for card in &stack.cards {
                assert!(!card.choosing, "no card is left held");
                assert!(card.auto_close.is_some(), "auto-close runs for every card");
            }
        });
    }
}

#[cfg(test)]
mod editor_done_tests {
    use super::*;
    use gpui::AppContext as _;

    #[gpui::test]
    fn save_all_includes_an_edit_while_after_capture_is_saving(cx: &mut gpui::TestAppContext) {
        edit_during_save(cx, NextSave::WhileSaving, |stack, id, _, cx| {
            stack.save_after_capture(id, cx)
        });
    }

    #[gpui::test]
    fn save_as_finishing_after_an_edit_keeps_the_new_edit_unsaved(cx: &mut gpui::TestAppContext) {
        edit_during_save(cx, NextSave::AfterSaving, |stack, id, dir, cx| {
            stack.save_to_file(id, dir.join("Chosen.png"), cx)
        });
    }

    #[gpui::test]
    fn a_late_after_capture_error_preserves_a_newer_save(cx: &mut gpui::TestAppContext) {
        edit_during_save(cx, NextSave::AlreadySaved, |stack, id, _, cx| {
            stack.save_after_capture(id, cx)
        });
    }

    #[gpui::test]
    fn a_late_save_error_preserves_a_newer_save(cx: &mut gpui::TestAppContext) {
        edit_during_save(cx, NextSave::AlreadySaved, |stack, id, _, cx| {
            stack.save_to_export_location(id, Then::Close, cx)
        });
    }

    #[gpui::test]
    fn a_late_save_as_error_preserves_a_newer_save(cx: &mut gpui::TestAppContext) {
        edit_during_save(cx, NextSave::AlreadySaved, |stack, id, dir, cx| {
            stack.save_to_file(id, dir.join("Chosen.png"), cx)
        });
    }

    #[gpui::test]
    fn a_hidden_card_is_released_after_its_last_save(cx: &mut gpui::TestAppContext) {
        edit_during_save(cx, NextSave::Hidden, |stack, id, dir, cx| {
            stack.save_to_file(id, dir.join("Chosen.png"), cx)
        });
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum NextSave {
        WhileSaving,
        AfterSaving,
        AlreadySaved,
        Hidden,
    }

    fn edit_during_save(
        cx: &mut gpui::TestAppContext,
        next: NextSave,
        start: impl FnOnce(&mut Stack, u64, &Path, &mut Context<Stack>),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("exports");
        std::fs::create_dir(&out).unwrap();
        let store = dir.path().join("store");
        let settings = serde_json::json!({
            "general_settings": {"serverUrl": "http://127.0.0.1:9"},
            "screenshot_output": {"exportPath": out, "playSounds": false}
        });
        std::fs::write(&store, settings.to_string()).unwrap();
        crate::store::set_test_tauri_store_path(Some(store));
        let original = dir.path().join("original.png");
        let before = image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]));
        before.save(&original).unwrap();
        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (stack, id) = cx.update(|cx| {
            gpui_tokio::init_from_handle(cx, runtime.handle().clone());
            let stack = cx.new(|_| Stack {
                next_id: 4_081_000 + next as u64,
                ..Stack::default()
            });
            cx.set_global(StackGlobal(stack.clone()));
            let id = stack.update(cx, |stack, cx| stack.add(original.clone(), true, cx));
            (stack, id)
        });
        cx.run_until_parked();
        stack.update(cx, |stack, cx| start(stack, id, &out, cx));

        // Tokio reads the pixels. Leave GPUI parked before it writes the file.
        let read_pixels = |cx: &mut gpui::TestAppContext| {
            cx.run_until_parked();
            assert_eq!(runtime.metrics().num_alive_tasks(), 1);
            runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while runtime.metrics().num_alive_tasks() > 0 {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
            });
        };
        read_pixels(cx);
        let after = image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 255]));
        let image = crate::screenshot_canvas::output::write_edit(&after, dir.path()).unwrap();
        cx.update(|cx| edited(&original, &image, cx));
        if next == NextSave::AlreadySaved {
            let current = dir.path().join("new.png");
            after.save(&current).unwrap();
            stack.update(cx, |stack, cx| {
                stack.after_capture_saved(id, Ok(current.clone()), cx);
            });
            std::fs::remove_dir(&out).unwrap();
            std::fs::write(&out, b"blocked").unwrap();
            cx.run_until_parked();
            stack.read_with(cx, |stack, _| {
                let card = stack.card(id).unwrap();
                assert_eq!(card.state, CardState::Idle);
                assert_eq!(card.check, None);
                assert_eq!(stack.saved_file(id), Some(current));
                assert!(card.job.is_none());
            });
            assert_eq!(std::fs::read(&out).unwrap(), b"blocked");
            crate::store::set_test_tauri_store_path(None);
            return;
        }
        if next == NextSave::Hidden {
            stack.update(cx, |stack, cx| {
                stack.card_mut(id).unwrap().visible = false;
                stack.drop_if_spent(id, cx);
                assert!(stack.card(id).is_some());
            });
            cx.run_until_parked();
            assert!(stack.read_with(cx, |stack, _| stack.card(id).is_none()));
            crate::store::set_test_tauri_store_path(None);
            return;
        }
        if next == NextSave::WhileSaving {
            cx.update(save_all);
            cx.update(save_all);
        }
        cx.run_until_parked();
        stack.read_with(cx, |stack, _| {
            let card = stack.card(id).unwrap();
            assert_eq!(card.saved_to, None);
            assert_eq!(card.check, None);
            assert_eq!(card.state, CardState::Idle);
        });
        let first = out.read_dir().unwrap().next().unwrap().unwrap().path();
        assert_eq!(image::open(&first).unwrap().into_rgba8(), before);
        if next == NextSave::AfterSaving {
            cx.update(save_all);
        }
        read_pixels(cx);
        cx.run_until_parked();
        let current = stack.read_with(cx, |stack, _| stack.saved_file(id).unwrap());
        assert_ne!(current, first);
        assert_eq!(image::open(current).unwrap().into_rgba8(), after);
        assert_eq!(image::open(first).unwrap().into_rgba8(), before);
        assert_eq!(out.read_dir().unwrap().count(), 2);
        crate::store::set_test_tauri_store_path(None);
    }

    /// Annotate, then Done: the editor hands the card its edited image. The
    /// card stays open and shows, copies, saves and drags the edit.
    #[gpui::test]
    fn done_in_the_editor_keeps_the_card_open_on_the_edit(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        let original = dir.path().join("original.png");
        let edited_png = crate::screenshot_canvas::output::edited_path(dir.path());
        image::RgbaImage::new(4, 4).save(&original).unwrap();
        image::RgbaImage::new(6, 4).save(&edited_png).unwrap();
        let stack = cx.update(|cx| {
            let stack = cx.new(|_| Stack::default());
            cx.set_global(StackGlobal(stack.clone()));
            stack.update(cx, |stack, cx| stack.add(original.clone(), true, cx));
            stack
        });

        cx.update(|cx| edited(&original, &edited_png, cx));
        cx.run_until_parked();

        stack.read_with(cx, |stack, _| {
            assert_eq!(stack.cards.len(), 1);
            let card = &stack.cards[0];
            assert!(card.visible, "the card stays open");
            assert_eq!(card.png, original);
            assert_eq!(card.content(), edited_png.as_path());
        });

        // A Done that wrote over the capture itself is no separate edit.
        cx.update(|cx| edited(&original, &original, cx));
        stack.read_with(cx, |stack, _| {
            assert_eq!(stack.cards[0].content(), original.as_path());
        });
    }

    #[gpui::test]
    async fn screenshot_copy_order_survives_an_original_image_read(cx: &mut gpui::TestAppContext) {
        use crate::screenshot_output::{clipboard, copy_bundle};

        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        std::fs::write(
            &store,
            r#"{"screenshot_output":{"clipboardFormat":"image","playSounds":false}}"#,
        )
        .unwrap();
        crate::store::set_test_tauri_store_path(Some(store));
        let original = dir.path().join("original.png");
        image::RgbImage::new(4, 4).save(&original).unwrap();
        cx.update(|cx| cx.set_global(crate::platform::TestImageWrites::default()));

        let read = cx.update(|cx| copy_bundle(dir.path().to_owned(), cx));
        clipboard::begin_copy();
        read.await.unwrap();
        let bundle_writes =
            cx.update(|cx| cx.global::<crate::platform::TestImageWrites>().0.take());

        let stack = cx.new(|_| Stack::default());
        let id = stack.update(cx, |stack, cx| {
            stack.prefs.auto_close = false;
            let id = stack.add(original, true, cx);
            stack.copy(id, false, cx);
            assert!(stack.card(id).unwrap().state.is_busy());
            id
        });
        clipboard::begin_copy();
        cx.run_until_parked();
        let card_writes = stack.read_with(cx, |stack, cx| {
            let card = stack.card(id).unwrap();
            assert!(matches!(card.state, CardState::Idle));
            assert!(card.job.is_none() && card.settle.is_none());
            assert!(stack.can_start(id));
            cx.global::<crate::platform::TestImageWrites>().0.get()
        });
        crate::store::set_test_tauri_store_path(None);
        assert_eq!((bundle_writes, card_writes), (0, 0));
    }

    #[gpui::test]
    async fn screenshot_copy_order_includes_plain_images(cx: &mut gpui::TestAppContext) {
        use crate::screenshot_output::clipboard;

        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("pin.png");
        image::RgbImage::new(4, 4).save(&png).unwrap();
        let earlier = clipboard::begin_copy();
        let read = cx.update(|cx| {
            cx.set_global(crate::platform::TestImageWrites::default());
            crate::platform::copy_image_to_clipboard(png, cx)
        });
        let earlier_current = clipboard::is_latest(earlier);
        let stale = cx.update(|cx| {
            crate::platform::copy_claimed_image_to_clipboard(
                dir.path().join("missing.png"),
                earlier,
                cx,
            )
        });
        clipboard::begin_copy();
        stale.await.unwrap();
        read.await.unwrap();
        let writes = cx.update(|cx| cx.global::<crate::platform::TestImageWrites>().0.get());
        assert_eq!((earlier_current, writes), (false, 0));
    }

    /// A capture whose project hides something and has no edit drawn yet
    /// hands out nothing until one is; then the card hands out that edit,
    /// even though it never heard of it.
    #[gpui::test]
    fn a_card_hands_out_an_edit_drawn_behind_its_back(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut project = crate::screenshot_output::capture_config();
        project.annotations.push(cap_project::Annotation {
            id: "mask".into(),
            annotation_type: cap_project::AnnotationType::Mask,
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            stroke_color: "#000000".into(),
            stroke_width: 0.,
            fill_color: "transparent".into(),
            opacity: 1.,
            rotation: 0.,
            text: None,
            mask_type: Some(cap_project::MaskType::Pixelate),
            mask_level: Some(16.),
            points: None,
            style: None,
        });
        project.write(dir.path()).unwrap();
        let original = dir.path().join("original.png");
        image::RgbaImage::new(4, 4).save(&original).unwrap();
        let stack = cx.update(|cx| {
            let stack = cx.new(|_| Stack::default());
            cx.set_global(StackGlobal(stack.clone()));
            stack.update(cx, |stack, cx| stack.add(original.clone(), true, cx));
            stack
        });
        stack.read_with(cx, |stack, _| {
            assert_eq!(stack.cards[0].ready_content(), None, "nothing goes out yet");
        });

        let image = image::RgbaImage::new(4, 4);
        let edited_png =
            crate::screenshot_canvas::output::write_redrawn_edit(&image, dir.path()).unwrap();
        stack.read_with(cx, |stack, _| {
            assert_eq!(stack.cards[0].ready_content(), Some(edited_png.clone()));
        });
    }

    #[gpui::test]
    fn a_card_hand_off_waits_for_an_open_editor(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        let store = tempfile::tempdir().unwrap();
        let store_path = store.path().join("store.json");
        std::fs::write(&store_path, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(store_path));
        let dir = tempfile::tempdir().unwrap();
        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        let original = dir.path().join("original.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]))
            .save(&original)
            .unwrap();
        let stack = cx.update(|cx| {
            let stack = cx.new(|_| Stack {
                next_id: 4_069_000,
                ..Stack::default()
            });
            cx.set_global(StackGlobal(stack.clone()));
            stack.update(cx, |stack, cx| stack.add(original.clone(), true, cx));
            stack
        });
        cx.run_until_parked();
        let (id, bundle) = stack.read_with(cx, |stack, _| {
            (stack.cards[0].id, stack.cards[0].bundle.clone())
        });

        let ran = Rc::new(Cell::new(0));
        let looped = Rc::new(Cell::new(false));
        let hand_off = |cx: &mut gpui::TestAppContext| {
            let (ran, looped, again) = (ran.clone(), looped.clone(), stack.clone());
            cx.update(|cx| {
                stack.update(cx, |stack, cx| {
                    stack.wait_for_edit(id, cx, move |cx| {
                        let waits = again.update(cx, |stack, cx| {
                            stack.wait_for_edit(id, cx, move |_| looped.set(true))
                        });
                        if !waits {
                            ran.set(ran.get() + 1);
                        }
                    })
                })
            })
        };
        let editor = |answer: Option<Result<(), String>>| {
            crate::screenshot_canvas::stale_edit::editor_open(&bundle, answer.is_some());
            crate::screenshot_output::TEST_EDITORS.with(|editors| match answer {
                Some(answer) => editors
                    .borrow_mut()
                    .insert(bundle.clone(), std::rc::Rc::new(move |_| answer.clone())),
                None => editors.borrow_mut().remove(&bundle),
            });
        };
        assert!(!hand_off(cx), "no editor open: at once");

        editor(Some(Err("busy".to_string())));
        assert!(hand_off(cx));
        cx.run_until_parked();
        assert_eq!(ran.get(), 0, "an editor that cannot write holds the hand-out");

        editor(Some(Ok(())));
        assert!(hand_off(cx));
        assert_eq!(ran.get(), 0, "not before the editor has written");
        cx.run_until_parked();
        editor(None);
        assert_eq!(ran.get(), 1, "once, after the write");
        assert!(!looped.get());
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn save_all_saves_a_card_again_once_its_open_editor_writes(cx: &mut gpui::TestAppContext) {
        let store = tempfile::tempdir().unwrap();
        let store_path = store.path().join("store.json");
        std::fs::write(&store_path, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(store_path));
        let dir = tempfile::tempdir().unwrap();
        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        let original = dir.path().join("original.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]))
            .save(&original)
            .unwrap();
        let exported = store.path().join("After capture.png");
        std::fs::write(&exported, b"exported").unwrap();
        let stack = cx.update(|cx| {
            let stack = cx.new(|_| Stack {
                next_id: 4_070_000,
                ..Stack::default()
            });
            cx.set_global(StackGlobal(stack.clone()));
            stack.update(cx, |stack, cx| stack.add(original.clone(), true, cx));
            stack
        });
        cx.run_until_parked();
        let (id, bundle) = stack.read_with(cx, |stack, _| {
            (stack.cards[0].id, stack.cards[0].bundle.clone())
        });
        stack.update(cx, |stack, _| {
            stack.card_mut(id).unwrap().saved_to = Some(exported.clone());
        });

        let write_redaction = {
            let (bundle, original) = (bundle.clone(), original.clone());
            move |cx: &mut App| {
                let redacted = image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 255]));
                let edited = crate::screenshot_canvas::output::write_edit(&redacted, &bundle)?;
                super::edited(&original, &edited, cx);
                Ok(())
            }
        };
        crate::screenshot_canvas::stale_edit::editor_open(&bundle, true);
        crate::screenshot_output::TEST_EDITORS.with(|editors| {
            editors
                .borrow_mut()
                .insert(bundle.clone(), std::rc::Rc::new(write_redaction))
        });
        crate::screenshot_output::TEST_SAVES.with(|saves| *saves.borrow_mut() = Some(Vec::new()));

        cx.update(save_all);
        cx.run_until_parked();

        let saved = crate::screenshot_output::TEST_SAVES.with(|saves| saves.borrow_mut().take());
        crate::screenshot_output::TEST_EDITORS.with(|editors| editors.borrow_mut().remove(&bundle));
        crate::screenshot_canvas::stale_edit::editor_open(&bundle, false);
        crate::store::set_test_tauri_store_path(None);
        stack.read_with(cx, |stack, _| {
            let card = stack.card(id).unwrap();
            assert_eq!(card.saved_to, Some(bundle.join("saved.png")));
            assert!(card.saving.is_empty());
        });
        assert_eq!(saved, Some(vec![bundle]));
    }

    /// A card made before its edit existed makes its thumbnails and drag
    /// copy from the edit on disk once there is one, and stands for it.
    #[gpui::test]
    fn a_card_drags_an_edit_drawn_behind_its_back(cx: &mut gpui::TestAppContext) {
        let store = tempfile::tempdir().unwrap();
        let store_path = store.path().join("store.json");
        std::fs::write(&store_path, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(store_path));
        let dir = tempfile::tempdir().unwrap();
        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        let original = dir.path().join("original.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]))
            .save(&original)
            .unwrap();
        let stack = cx.update(|cx| {
            // Card ids start again in every stack and name the card's
            // thumbnail folder: other tests' cards must not share this one.
            let stack = cx.new(|_| Stack {
                next_id: 4_068_000,
                ..Stack::default()
            });
            cx.set_global(StackGlobal(stack.clone()));
            stack.update(cx, |stack, cx| stack.add(original.clone(), true, cx));
            stack
        });
        cx.run_until_parked();
        let id = stack.read_with(cx, |stack, _| stack.cards[0].id);

        let edit = image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 255, 255]));
        let edited_png =
            crate::screenshot_canvas::output::write_redrawn_edit(&edit, dir.path()).unwrap();
        cx.update(|cx| stack.update(cx, |stack, cx| stack.prepare_thumbnails(id, cx)));
        cx.run_until_parked();

        let (drag_file, edited) = stack.read_with(cx, |stack, _| {
            let card = stack.card(id).unwrap();
            (card.drag_file.clone().unwrap(), card.edited.clone())
        });
        let dragged = image::open(&drag_file).unwrap().to_rgba8();
        assert_eq!(dragged, edit, "the drag copy is the edit");
        assert_eq!(edited, Some(edited_png));
        crate::store::set_test_tauri_store_path(None);
    }

    /// An edit drawn again in place outside the editor (nothing tells the
    /// card): Open In, Share, Print and drags hand out the edit as it is now,
    /// not the copy made from the older one.
    #[gpui::test]
    fn a_card_hands_out_an_edit_drawn_again_in_place(cx: &mut gpui::TestAppContext) {
        let store = tempfile::tempdir().unwrap();
        let store_path = store.path().join("store.json");
        std::fs::write(&store_path, "{}").unwrap();
        crate::store::set_test_tauri_store_path(Some(store_path));
        let dir = tempfile::tempdir().unwrap();
        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        let original = dir.path().join("original.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]))
            .save(&original)
            .unwrap();
        let first = image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 255, 255]));
        crate::screenshot_canvas::output::write_redrawn_edit(&first, dir.path()).unwrap();
        let stack = cx.update(|cx| {
            let stack = cx.new(|_| Stack {
                next_id: 4_068_100,
                ..Stack::default()
            });
            cx.set_global(StackGlobal(stack.clone()));
            stack.update(cx, |stack, cx| stack.add(original.clone(), true, cx));
            stack
        });
        cx.run_until_parked();
        let id = stack.read_with(cx, |stack, _| stack.cards[0].id);
        let made = stack.read_with(cx, |stack, _| stack.card(id).unwrap().drag_file.clone());
        assert_eq!(image::open(made.unwrap()).unwrap().to_rgba8(), first);

        let second = image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 255, 0, 255]));
        let edited =
            crate::screenshot_canvas::output::write_redrawn_edit(&second, dir.path()).unwrap();
        let later = std::fs::metadata(&edited).unwrap().modified().unwrap()
            + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&edited)
            .unwrap()
            .set_modified(later)
            .unwrap();

        let handed = stack.read_with(cx, |stack, _| stack.hand_off(id)).unwrap();
        assert_eq!(image::open(&handed).unwrap().to_rgba8(), second);
        let (dragged, _, _) = stack.update(cx, |stack, _| stack.drag_file(id)).unwrap();
        assert_eq!(image::open(&dragged).unwrap().to_rgba8(), second);
        crate::store::set_test_tauri_store_path(None);
    }

    #[test]
    fn overlapping_thumbnail_jobs_leave_whole_files() {
        let dir = tempfile::tempdir().unwrap();
        let sources: Vec<PathBuf> = [[255, 0, 0, 255], [0, 0, 255, 255]]
            .iter()
            .enumerate()
            .map(|(index, color)| {
                let path = dir.path().join(format!("source-{index}.png"));
                image::RgbaImage::from_pixel(256, 256, image::Rgba(*color))
                    .save(&path)
                    .unwrap();
                path
            })
            .collect();
        let out = dir.path().join("thumbs");
        let jobs: Vec<_> = (0..6)
            .map(|job| {
                let (source, out) = (sources[job % 2].clone(), out.clone());
                std::thread::spawn(move || {
                    for _ in 0..8 {
                        write_thumbnails(&source, &out, "Shot.png", 64).unwrap();
                    }
                })
            })
            .collect();
        for job in jobs {
            job.join().unwrap();
        }
        let copy = image::open(out.join("file").join("Shot.png")).unwrap().to_rgba8();
        assert!(sources
            .iter()
            .any(|source| image::open(source).unwrap().to_rgba8() == copy));
        assert!(image::open(out.join("sharp-64.png")).is_ok());
        assert!(image::open(out.join("blurred-64.png")).is_ok());
    }

    /// A capture brought back after its edit was Done (Restore, Recent) is a
    /// card for the edit from the start: its preview, Copy, drag and Get link
    /// never see the pixels the edit hides.
    #[gpui::test]
    fn a_card_brought_back_after_an_edit_stands_for_the_edit(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        let original = dir.path().join("original.png");
        let edited_png = crate::screenshot_canvas::output::edited_path(dir.path());
        image::RgbaImage::new(4, 4).save(&original).unwrap();
        image::RgbaImage::new(4, 4).save(&edited_png).unwrap();
        let stack = cx.update(|cx| {
            let stack = cx.new(|_| Stack::default());
            cx.set_global(StackGlobal(stack.clone()));
            stack.update(cx, |stack, cx| stack.add(original.clone(), true, cx));
            stack
        });
        stack.read_with(cx, |stack, _| {
            assert_eq!(stack.cards[0].png, original);
            assert_eq!(stack.cards[0].content(), edited_png.as_path());
        });
    }

    fn save_link(bundle: &Path, content_hash: Option<String>) {
        let meta = RecordingMeta {
            platform: Some(cap_project::Platform::default()),
            project_path: bundle.to_path_buf(),
            pretty_name: "Shot".into(),
            sharing: Some(cap_project::SharingMeta {
                id: "shot1".into(),
                link: "https://cap.link/shot1".into(),
                content_hash,
            }),
            inner: cap_project::RecordingMetaInner::Studio(Box::new(
                cap_project::StudioRecordingMeta::SingleSegment {
                    segment: cap_project::SingleSegment {
                        display: cap_project::VideoMeta {
                            path: "original.png".into(),
                            fps: 0,
                            start_time: Some(0.0),
                            device_id: None,
                        },
                        camera: None,
                        audio: None,
                        cursor: None,
                    },
                },
            )),
            upload: None,
        };
        meta.save_for_project().unwrap();
    }

    /// Get link uploads what the card shows, and hands out a saved link only
    /// when it was made from that same edit: an edit Done after the link goes
    /// into the same record, so the link never shows what the edit hides.
    #[test]
    fn get_link_uploads_the_edit_and_never_reuses_a_link_made_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        let original = bundle.join("original.png");
        image::RgbaImage::new(4, 4).save(&original).unwrap();
        cap_project::ProjectConfiguration::default().write(bundle).unwrap();

        // No edit: the saved link, as before.
        save_link(bundle, None);
        let source = share_source(bundle, &original);
        assert_eq!(source.image, original);
        assert_eq!(source.link.as_deref(), Some("https://cap.link/shot1"));

        // Edited after the link was made: the edit is uploaded into the same
        // record, and the old link is not handed out.
        let edited_png = crate::screenshot_canvas::output::edited_path(bundle);
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 255]))
            .save(&edited_png)
            .unwrap();
        let first = edit_fingerprint(&edited_png).unwrap();
        let source = share_source(bundle, &original);
        assert_eq!(source.image, edited_png);
        assert_eq!(source.link, None);
        assert_eq!(source.video_id.as_deref(), Some("shot1"));
        assert_eq!(source.content_hash.as_deref(), Some(first.as_str()));

        // A link made from this edit is the current one.
        save_link(bundle, Some(first.clone()));
        let source = share_source(bundle, &original);
        assert_eq!(source.image, edited_png);
        assert_eq!(source.link.as_deref(), Some("https://cap.link/shot1"));

        // A later Done writes another image: the link made from the first edit
        // is not handed out again, however the project config changed.
        image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 255, 255, 255]))
            .save(&edited_png)
            .unwrap();
        cap_project::ProjectConfiguration::default().write(bundle).unwrap();
        let source = share_source(bundle, &original);
        assert_eq!(source.link, None);
        assert_eq!(source.video_id.as_deref(), Some("shot1"));
        assert_ne!(source.content_hash.as_deref(), Some(first.as_str()));
    }

    fn redacted_project(bundle: &Path, redaction: Option<cap_project::RedactStyle>) {
        let mut config = crate::screenshot_output::capture_config();
        if let Some(redaction) = redaction {
            config.annotations.push(cap_project::Annotation {
                id: "mask".into(),
                annotation_type: cap_project::AnnotationType::Mask,
                x: 0.,
                y: 0.,
                width: 4.,
                height: 4.,
                stroke_color: "#000000".into(),
                stroke_width: 0.,
                fill_color: "transparent".into(),
                opacity: 1.,
                rotation: 0.,
                text: None,
                mask_type: Some(cap_project::MaskType::Pixelate),
                mask_level: Some(4.),
                points: None,
                style: Some(cap_project::AnnotationStyle {
                    redact_style: Some(redaction),
                    ..Default::default()
                }),
            });
        }
        config.write(bundle).unwrap();
        // A time of its own, so a rewrite is never mistaken for the last one.
        static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let at = std::time::UNIX_EPOCH
            + Duration::from_secs(WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        std::fs::File::options()
            .write(true)
            .open(bundle.join("project-config.json"))
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    /// A link saved before an edit that was only drawn again from its
    /// project is not updated by itself; the card marks it instead. A
    /// person's later edit is still updated as before.
    #[test]
    fn a_redraw_alone_never_updates_a_link_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        image::RgbaImage::new(4, 4)
            .save(bundle.join("original.png"))
            .unwrap();
        redacted_project(bundle, Some(cap_project::RedactStyle::Pixelate));
        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255]));
        crate::screenshot_canvas::output::write_redrawn_edit(&image, bundle).unwrap();
        save_link(bundle, None);
        assert!(!link_behind_edit(bundle), "no update after a redraw");
        assert!(link_shows_earlier(bundle), "the card marks it");

        let edited = image::RgbaImage::from_pixel(4, 4, image::Rgba([7, 7, 7, 255]));
        crate::screenshot_canvas::output::write_edit(&edited, bundle).unwrap();
        assert!(link_behind_edit(bundle), "a person's edit still updates");

        // An edit from before the marker, not drawn again yet: left alone too.
        // A time of its own, so it is never mistaken for the edit before it.
        let path = crate::screenshot_canvas::output::edited_path(bundle);
        edited.save(&path).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(86_400))
            .unwrap();
        assert!(!link_behind_edit(bundle), "not before its redraw either");
    }

    /// A capture with a redaction whose saved link was made before its
    /// current edit (or by an older version that saved no fingerprint of the
    /// image) shows that its link shows an earlier version.
    #[test]
    fn a_link_made_before_the_current_redacted_edit_shows_an_earlier_version() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        image::RgbaImage::new(4, 4)
            .save(bundle.join("original.png"))
            .unwrap();
        redacted_project(bundle, Some(cap_project::RedactStyle::Pixelate));
        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255]));
        let edited = crate::screenshot_canvas::output::write_edit(&image, bundle).unwrap();
        assert!(!link_shows_earlier(bundle), "no link");

        save_link(bundle, None);
        assert!(link_shows_earlier(bundle), "a link with no fingerprint");
        save_link(bundle, Some("sha256:an-earlier-edit".into()));
        assert!(link_shows_earlier(bundle), "a link from an earlier edit");
        save_link(bundle, edit_fingerprint(&edited));
        assert!(!link_shows_earlier(bundle), "a link of the current edit");

        save_link(bundle, None);
        redacted_project(bundle, None);
        assert!(!link_shows_earlier(bundle), "no redaction");

        // An edit from before the marker: over Black Out it is handed out as
        // it is, so it is marked; over Pixelate it is held back until it is
        // drawn again.
        image.save(&edited).unwrap();
        redacted_project(bundle, Some(cap_project::RedactStyle::BlackOut));
        assert!(link_shows_earlier(bundle), "Black Out");
        redacted_project(bundle, Some(cap_project::RedactStyle::Pixelate));
        assert!(
            !link_shows_earlier(bundle),
            "an edit not yet drawn again is held back, not marked"
        );
    }
}

#[cfg(test)]
mod picker_capture_tests {
    use super::*;
    use gpui::AppContext as _;

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn cards_wait_for_the_recording_to_end_even_after_a_screenshot(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.png");
        image::RgbaImage::new(4, 4).save(&png).unwrap();
        let stack = cx.update(|cx| {
            let stack = cx.new(|_| Stack::default());
            cx.set_global(StackGlobal(stack.clone()));
            set_capture_excluded(true, cx);
            hide_for(Capture::Screenshot, cx);
            stack.update(cx, |stack, cx| stack.add(png, true, cx));
            show_after(Capture::Screenshot, cx);
            stack
        });
        cx.run_until_parked();
        stack.read_with(cx, |stack, cx| {
            assert!(stack.hidden_for_recording);
            assert!(!stack.hidden_for_screenshot);
            assert!(stack.wanted_shape(cx).is_none());
        });
        cx.update(|cx| {
            set_capture_excluded(false, cx);
            show_after(Capture::Recording, cx);
        });
        cx.run_until_parked();
        stack.read_with(cx, |stack, cx| {
            assert!(!stack.hidden());
            assert_eq!(stack.visible_cards().count(), 1);
            assert!(stack.wanted_shape(cx).is_some());
        });
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn recording_releases_a_hovered_card_and_restarts_its_timer(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.png");
        image::RgbaImage::new(4, 4).save(&png).unwrap();
        cx.update(|cx| {
            let stack = cx.new(|_| Stack::default());
            cx.set_global(StackGlobal(stack.clone()));
            let id = stack.update(cx, |stack, cx| {
                let id = stack.add(png, true, cx);
                stack.prefs.auto_close = true;
                stack.hovered = Some(id);
                let card = stack.card_mut(id).unwrap();
                card.auto_close = None;
                card.hover.set(true, Instant::now());
                stack.auto_close(id, cx);
                id
            });
            set_capture_excluded(true, cx);
            let stack = stack.read(cx);
            assert!(stack.hovered.is_none());
            let card = stack.card(id).unwrap();
            assert!(card.auto_close.is_some());
            let settled = Instant::now() + Duration::from_secs(1);
            assert_eq!(card.hover.level(settled), 0.);
        });
    }

    /// The picker takes the stack off screen; a capture another feature
    /// finishes itself (Capture Text, with or without text) must put it back.
    #[gpui::test]
    fn the_stack_comes_back_after_a_capture_the_picker_handed_off(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.png");
        image::RgbaImage::new(4, 4).save(&png).unwrap();
        let stack = cx.update(|cx| {
            let stack = cx.new(|_| Stack::default());
            cx.set_global(StackGlobal(stack.clone()));
            stack.update(cx, |stack, cx| stack.add(png.clone(), true, cx));
            stack
        });

        cx.update(|cx| hide_for(Capture::Screenshot, cx));
        stack.read_with(cx, |stack, _| {
            assert!(stack.hidden(), "the picker hides it")
        });

        cx.update(crate::app_windows::restore_captures_after_capture);
        cx.run_until_parked();
        stack.read_with(cx, |stack, _| {
            assert!(!stack.hidden(), "the stack is back");
            assert_eq!(stack.visible_cards().count(), 1);
        });
    }
}


#[cfg(test)]
mod share_turn_tests {
    use super::*;
    use crate::recordings_overlay::ScreenshotUpload;
    use std::sync::Mutex;

    fn sha(bytes: &[u8]) -> String {
        use sha2::Digest as _;
        sha2::Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Uploads go nowhere: each is recorded with the bytes it carried and the
    /// record it went into, and the first waits for `release`.
    struct FakeShare {
        options: Option<LinkOptions>,
        uploads: Mutex<Vec<(String, Option<String>)>>,
        destinations: Mutex<Vec<ShareDestination>>,
        skip_save: bool,
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
        /// The upload (1-based) that fails, as a dropped connection would.
        fail: Mutex<Option<usize>>,
        /// Marking the saved record fails, as a read-only metadata file would.
        distrust_fails: Mutex<bool>,
        after_check: Mutex<Option<fn(&Path)>>,
        /// The saved record was deleted on the web.
        gone: Mutex<bool>,
        /// Records announced as holding a new image.
        replaced: Mutex<Vec<String>>,
    }

    impl FakeShare {
        fn new() -> Self {
            Self {
                options: None,
                uploads: Mutex::new(Vec::new()),
                destinations: Mutex::new(Vec::new()),
                skip_save: false,
                started: tokio::sync::Notify::new(),
                release: tokio::sync::Notify::new(),
                fail: Mutex::new(None),
                distrust_fails: Mutex::new(false),
                after_check: Mutex::new(None),
                gone: Mutex::new(false),
                replaced: Mutex::new(Vec::new()),
            }
        }
    }

    impl ShareOps for FakeShare {
        fn options(&self) -> Option<&LinkOptions> {
            self.options.as_ref()
        }

        async fn source(&self, bundle: &Path, shown: &Path) -> ShareSource {
            share_source(bundle, shown)
        }

        async fn current(&self, bundle: &Path) -> Result<CheckedEdit, String> {
            let checked = CheckedEdit::load(bundle)?;
            if let Some(change) = self.after_check.lock().unwrap().take() {
                change(bundle);
            }
            Ok(checked)
        }

        async fn upload(
            &self,
            image: PathBuf,
            expected: Option<&str>,
            destination: ShareDestination,
        ) -> Result<ScreenshotUpload, String> {
            self.destinations.lock().unwrap().push(destination.clone());
            let video_id = match destination {
                ShareDestination::New(_) => None,
                ShareDestination::Record {
                    id,
                    require_existing,
                } => {
                    if require_existing && *self.gone.lock().unwrap() {
                        return Ok(ScreenshotUpload::Gone);
                    }
                    Some(id)
                }
            };
            let Some(bytes) = read_share_image(&image, expected)? else {
                return Ok(ScreenshotUpload::Changed);
            };
            let number = {
                let mut uploads = self.uploads.lock().unwrap();
                uploads.push((sha(&bytes), video_id.clone()));
                uploads.len()
            };
            if number == 1 {
                self.started.notify_one();
                self.release.notified().await;
            }
            if *self.fail.lock().unwrap() == Some(number) {
                return Err("The network connection was lost.".into());
            }
            let id = video_id.unwrap_or_else(|| format!("shot{number}"));
            Ok(ScreenshotUpload::Uploaded {
                link: format!("https://cap.link/{id}"),
                id,
            })
        }

        fn save(&self, bundle: &Path, id: String, link: String, content_hash: Option<String>) {
            if !self.skip_save {
                crate::recordings_overlay::save_share_link(bundle, id, link, content_hash);
            }
        }

        fn forget(&self, bundle: &Path, id: &str) {
            crate::recordings_overlay::forget_share_link(bundle, id);
        }

        fn replaced(&self, id: &str) {
            self.replaced.lock().unwrap().push(id.to_string());
        }

        fn distrust(&self, bundle: &Path, id: &str) -> Result<(), String> {
            if *self.distrust_fails.lock().unwrap() {
                return Err("read-only".into());
            }
            crate::recordings_overlay::distrust_share_link(bundle, id)
        }
    }

    fn capture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::Builder::new().suffix(".cap").tempdir().unwrap();
        let bundle = dir.path().to_path_buf();
        crate::screenshot_output::capture_config()
            .write(&bundle)
            .unwrap();
        let original = bundle.join("original.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]))
            .save(&original)
            .unwrap();
        RecordingMeta {
            platform: Some(cap_project::Platform::default()),
            project_path: bundle.clone(),
            pretty_name: "Shot".into(),
            sharing: None,
            inner: cap_project::RecordingMetaInner::Studio(Box::new(
                cap_project::StudioRecordingMeta::SingleSegment {
                    segment: cap_project::SingleSegment {
                        display: cap_project::VideoMeta {
                            path: "original.png".into(),
                            fps: 0,
                            start_time: Some(0.0),
                            device_id: None,
                        },
                        camera: None,
                        audio: None,
                        cursor: None,
                    },
                },
            )),
            upload: None,
        }
        .save_for_project()
        .unwrap();
        (dir, original)
    }

    fn edit(bundle: &Path, shade: u8) -> PathBuf {
        let edited = crate::screenshot_canvas::output::edited_path(bundle);
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, shade, 255]))
            .save(&edited)
            .unwrap();
        edited
    }

    #[derive(Clone)]
    pub(super) struct TestUpload {
        pub(super) started: flume::Sender<Vec<u8>>,
        pub(super) release: flume::Receiver<()>,
    }

    impl gpui::Global for TestUpload {}

    #[derive(Clone, Copy)]
    enum Origin {
        Editor,
        Pin,
        Card,
    }

    fn share_during_save(cx: &mut gpui::TestAppContext, origin: Origin, fail: bool) {
        use crate::screenshot_canvas::{output, stale_edit};
        use crate::screenshot_editor::{ExportRequest, ScreenshotEditorWindow};

        let (dir, original) = capture();
        let original = original.canonicalize().unwrap();
        let bundle = dir.path().canonicalize().unwrap();
        let store = bundle.join("store.json");
        std::fs::write(&store, r#"{"general_settings":{"enableNotifications":false,"serverUrl":"http://127.0.0.1:9"}}"#).unwrap();
        crate::store::set_test_tauri_store_path(Some(store));
        let (tx, mut renders) = tokio::sync::mpsc::channel(1);
        let editor = cx.add_window(|window, cx| {
            let mut view = ScreenshotEditorWindow::new(bundle.clone(), window, cx);
            view.project = crate::screenshot_output::capture_config();
            view.pending_save().borrow_mut().path = Some(bundle.clone());
            view.export_tx = Some(tx);
            view
        });
        let (started, uploads) = flume::unbounded();
        let (release, held) = flume::bounded(1);
        cx.update(|cx| {
            crate::app_windows::register_windows(WindowHandle::new(u64::MAX.into()), cx);
            cx.global_mut::<crate::app_windows::AppWindows>()
                .screenshot_editors
                .push((bundle.clone(), editor));
            stale_edit::editor_open(&bundle, true);
            cx.set_global(TestUpload {
                started,
                release: held,
            });
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        });
        editor
            .update(cx, |view, window, cx| match origin {
                Origin::Editor => view.share_screenshot(window, cx),
                _ => view.write_edit(false, window, cx, |_, _, _, _| {}),
            })
            .unwrap();
        cx.run_until_parked();
        let ExportRequest::Render { reply, .. } = renders.try_recv().unwrap();
        assert!(
            reply
                .send(Ok(crate::screenshot_export::RawFrame {
                    rgba: image::open(&original).unwrap().to_rgba8().into_raw(),
                    width: 4,
                    height: 4,
                    base_width: 4,
                    base_height: 4,
                }))
                .is_ok()
        );
        cx.run_until_parked();
        let card = cx.update(|cx| match origin {
            Origin::Editor => None,
            Origin::Pin => {
                upload_capture(original, cx);
                None
            }
            Origin::Card => {
                let stack = cx.new(|_| Stack::default());
                let id = stack.update(cx, |stack, cx| {
                    let id = stack.add(original, true, cx);
                    stack.upload(id, cx);
                    id
                });
                Some((stack, id))
            }
        });
        cx.run_until_parked();
        let image = output::edited_path(&bundle);
        assert_eq!(uploads.try_recv().unwrap(), std::fs::read(&image).unwrap());
        editor
            .update(cx, |view, window, cx| {
                view.edit_project(
                    |project| {
                        project.background.rounding = 12.;
                        true
                    },
                    window,
                    cx,
                );
                view.write_edit(false, window, cx, |_, _, _, _| {});
            })
            .unwrap();
        cx.run_until_parked();
        let ExportRequest::Render { reply, .. } = renders.try_recv().unwrap();
        if fail {
            assert!(reply.send(Err("Render failed".into())).is_ok());
            cx.run_until_parked();
        }
        assert_eq!(stale_edit::is_stale(&bundle), fail);
        release.send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
                .as_deref(),
            Some("before")
        );
        assert!(
            RecordingMeta::load_for_project(&bundle)
                .unwrap()
                .sharing
                .is_none()
        );
        assert_eq!(
            upload_slot(&bundle)
                .pending()
                .as_ref()
                .map(|pending| pending.id.as_str()),
            Some("test")
        );
        if let Some((stack, id)) = card {
            stack.read_with(cx, |stack, _| {
                assert!(matches!(
                    stack.card(id).unwrap().state,
                    CardState::Failed(Job::Upload, _)
                ));
            });
        }
        if matches!(origin, Origin::Editor) {
            editor
                .read_with(cx, |view, _| {
                    assert!(!view.export_in_flight());
                    assert!(view.error_toasts() > 0);
                })
                .unwrap();
        }
        stale_edit::editor_open(&bundle, false);
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn editor_link_during_save(cx: &mut gpui::TestAppContext) {
        share_during_save(cx, Origin::Editor, false);
    }

    #[gpui::test]
    fn editor_link_after_save_error(cx: &mut gpui::TestAppContext) {
        share_during_save(cx, Origin::Editor, true);
    }

    #[gpui::test]
    fn pin_link_during_save(cx: &mut gpui::TestAppContext) {
        share_during_save(cx, Origin::Pin, false);
    }

    #[gpui::test]
    fn pin_link_after_save_error(cx: &mut gpui::TestAppContext) {
        share_during_save(cx, Origin::Pin, true);
    }

    #[gpui::test]
    fn card_link_during_save(cx: &mut gpui::TestAppContext) {
        share_during_save(cx, Origin::Card, false);
    }

    #[gpui::test]
    fn card_link_after_save_error(cx: &mut gpui::TestAppContext) {
        share_during_save(cx, Origin::Card, true);
    }

    #[tokio::test]
    async fn a_previous_share_is_checked_again_before_reuse() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let image = edit(bundle, 20);
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://example.invalid/saved".into(),
            edit_fingerprint(&image),
        );
        assert!(crate::screenshot_canvas::stale_edit::supersede(
            bundle, false
        ));
        let ops = FakeShare::new();
        let result = share_turn(&UploadSlot::new(), bundle, &original, &ops).await;
        assert!(result.is_err());
        assert!(ops.uploads.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_retry_respects_the_selected_link_options() {
        for (organization, name, reuse) in [
            ("first", "Shot", true),
            ("second", "Shot", false),
            ("first", "Renamed", false),
        ] {
            let (dir, original) = capture();
            let bundle = dir.path();
            edit(bundle, 20);
            let slot = UploadSlot::new();
            let mut ops = FakeShare::new();
            let options = |organization: &str, name: &str| LinkOptions {
                organization_id: Some(organization.into()),
                name: Some(name.into()),
            };
            ops.options = Some(options("first", "Shot"));
            let replace = async {
                ops.started.notified().await;
                assert!(crate::screenshot_canvas::stale_edit::supersede(
                    bundle, false
                ));
                ops.release.notify_one();
            };
            let (result, ()) = tokio::join!(share_turn(&slot, bundle, &original, &ops), replace);
            assert!(result.is_err());
            assert!(
                RecordingMeta::load_for_project(bundle)
                    .unwrap()
                    .sharing
                    .is_none()
            );

            edit(bundle, 60);
            crate::screenshot_canvas::stale_edit::clear_superseded(bundle);
            ops.options = Some(options(organization, name));
            let result = share_turn(&slot, bundle, &original, &ops).await;
            let id = if reuse { "shot1" } else { "shot2" };
            assert_eq!(returned_link(&result), format!("https://cap.link/{id}"));
            assert_eq!(saved(bundle).id, id);
            let uploads = ops.uploads.lock().unwrap();
            assert_eq!(uploads.len(), 2);
            assert_eq!(uploads[1].1.as_deref(), reuse.then_some("shot1"));
        }
    }

    #[tokio::test]
    async fn a_removed_pending_record_retries_with_the_chosen_name_and_organization() {
        let (dir, original) = capture();
        let bundle = dir.path();
        edit(bundle, 20);
        let options = LinkOptions {
            name: Some("Example".into()),
            organization_id: Some("chosen".into()),
        };
        let mut ops = FakeShare::new();
        ops.options = Some(options.clone());
        ops.skip_save = true;
        ops.release.notify_one();
        let slot = UploadSlot::new();
        assert!(share_turn(&slot, bundle, &original, &ops).await.is_err());
        assert!(
            RecordingMeta::load_for_project(bundle)
                .unwrap()
                .sharing
                .is_none()
        );
        ops.skip_save = false;
        *ops.gone.lock().unwrap() = true;
        let result = share_turn(&slot, bundle, &original, &ops).await;
        assert_eq!(returned_link(&result), "https://cap.link/shot2");
        assert_eq!(saved(bundle).id, "shot2");
        assert_eq!(
            *ops.destinations.lock().unwrap(),
            [
                ShareDestination::New(Some(options.clone())),
                ShareDestination::Record {
                    id: "shot1".into(),
                    require_existing: true
                },
                ShareDestination::New(Some(options)),
            ]
        );
        assert!(slot.pending().is_none());
    }

    #[test]
    fn the_upload_checks_the_bytes_it_will_send() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let unedited = share_source(bundle, &original);
        edit(bundle, 20);
        assert!(read_share_image(&unedited.image, None).unwrap().is_none());
        let source = share_source(bundle, &original);
        let expected = source.content_hash.as_deref();
        let first = std::fs::read(&source.image).unwrap();
        edit(bundle, 60);
        let changed = read_share_image(&source.image, expected).unwrap();
        edit(bundle, 20);
        assert!(changed.is_none());
        assert_eq!(
            read_share_image(&source.image, expected).unwrap(),
            Some(first)
        );
    }

    fn rotate_after_check(bundle: &Path) {
        let image = crate::screenshot_canvas::output::edited_path(bundle);
        let mut rotated = image::imageops::rotate90(&image::open(&image).unwrap().to_rgba8());
        rotated.put_pixel(0, 0, image::Rgba([255, 80, 70, 255]));
        let before = edit_fingerprint(&image);
        crate::screenshot_canvas::output::write_edit(&rotated, bundle).unwrap();
        assert_ne!(edit_fingerprint(&image), before);
        assert!(!crate::screenshot_canvas::stale_edit::is_stale(bundle));
    }

    fn replace_record(bundle: &Path) {
        let record = saved(bundle);
        crate::recordings_overlay::save_share_link(
            bundle,
            "other".into(),
            record.link,
            record.content_hash,
        );
    }

    #[tokio::test]
    async fn sharing_checks_the_current_image_path() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let old = bundle.join("previous.png");
        std::fs::copy(&original, &old).unwrap();
        let ops = FakeShare::new();
        ops.release.notify_one();
        let slot = UploadSlot::new();
        let fresh = share_turn(&slot, bundle, &old, &ops).await;
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://example.invalid/saved".into(),
            None,
        );
        let cached = share_turn(&slot, bundle, &old, &ops).await;
        assert!(fresh.is_err() && cached.is_err());
        assert!(ops.uploads.lock().unwrap().is_empty());
        let current = share_turn(&slot, bundle, &original, &ops).await;
        assert_eq!(returned_link(&current), "https://example.invalid/saved");
    }

    #[tokio::test]
    async fn a_project_link_without_an_edited_image_keeps_its_saved_hash() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let hash = format!("sha256:{}", "1".repeat(64));
        let link = "https://example.invalid/project";
        crate::recordings_overlay::save_share_link(
            bundle,
            "project".into(),
            link.into(),
            Some(hash.clone()),
        );
        let ops = FakeShare::new();
        ops.release.notify_one();
        let slot = UploadSlot::new();
        let result = share_turn(&slot, bundle, &original, &ops).await;
        assert_eq!(returned_link(&result), link);
        assert_eq!(saved(bundle).content_hash, Some(hash));
        *ops.after_check.lock().unwrap() = Some(|bundle| {
            let record = saved(bundle);
            crate::recordings_overlay::save_share_link(
                bundle,
                record.id,
                record.link,
                Some(format!("sha256:{}", "2".repeat(64))),
            );
        });
        assert!(share_turn(&slot, bundle, &original, &ops).await.is_err());
        assert!(ops.uploads.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_previous_share_is_checked_when_the_worker_returns() {
        for change in [rotate_after_check as fn(&Path), replace_record] {
            let (dir, original) = capture();
            let bundle = dir.path();
            let image = edit(bundle, 20);
            crate::recordings_overlay::save_share_link(
                bundle,
                "saved".into(),
                "https://example.invalid/saved".into(),
                edit_fingerprint(&image),
            );
            let ops = FakeShare::new();
            *ops.after_check.lock().unwrap() = Some(change);
            let result = share_turn(&UploadSlot::new(), bundle, &original, &ops).await;
            assert!(result.is_err());
            assert!(ops.uploads.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn a_new_share_checks_the_image_before_saving() {
        let (dir, original) = capture();
        let bundle = dir.path();
        edit(bundle, 20);
        let ops = FakeShare::new();
        *ops.after_check.lock().unwrap() = Some(rotate_after_check);
        ops.release.notify_one();
        let result = share_turn(&UploadSlot::new(), bundle, &original, &ops).await;
        assert!(result.is_err());
        assert!(
            RecordingMeta::load_for_project(bundle)
                .unwrap()
                .sharing
                .is_none()
        );
    }

    #[tokio::test]
    async fn a_closed_editor_only_runs_rules_for_the_saved_edit() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let before = CheckedEdit::load(bundle).unwrap();
        edit(bundle, 20);
        assert!(!before.is_current(bundle));
        let ops = FakeShare::new();
        ops.release.notify_one();
        let Shared::Link(share) = share_turn(&UploadSlot::new(), bundle, &original, &ops)
            .await
            .unwrap()
        else {
            panic!("expected a saved screenshot");
        };
        assert!(share.is_current(bundle));
        assert!(crate::screenshot_canvas::stale_edit::supersede(
            bundle, false
        ));
        assert!(!share.run_rules(bundle));
    }

    #[tokio::test]
    async fn a_saved_share_tracks_the_image_and_record_until_rules_start() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let image = edit(bundle, 20);
        let ops = FakeShare::new();
        ops.release.notify_one();
        let Shared::Link(share) = share_turn(&UploadSlot::new(), bundle, &original, &ops)
            .await
            .unwrap()
        else {
            panic!("the upload did not return a link");
        };
        let save = |id: &str, url: &str, hash: Option<String>| {
            crate::recordings_overlay::save_share_link(bundle, id.into(), url.into(), hash);
        };
        assert!(share.is_current(bundle));
        save("another", &share.link, edit_fingerprint(&image));
        assert!(!share.run_rules(bundle));
        save(&share.id, "another link", edit_fingerprint(&image));
        assert!(!share.run_rules(bundle));
        save(&share.id, &share.link, None);
        assert!(!share.run_rules(bundle));
        save(&share.id, &share.link, edit_fingerprint(&image));
        assert!(share.is_current(bundle));
        rotate_after_check(bundle);
        assert!(!share.run_rules(bundle));
    }

    fn returned_link(result: &Result<Shared, String>) -> &str {
        let Ok(Shared::Link(share)) = result else {
            panic!("expected a link, got {result:?}");
        };
        &share.link
    }

    fn saved(bundle: &Path) -> cap_project::SharingMeta {
        RecordingMeta::load_for_project(bundle).unwrap().sharing.unwrap()
    }

    /// A shared capture is redacted and Done, and the update of its link
    /// fails: the record stays untrusted and the capture shows as behind its
    /// edit (what launch looks for). The next update uploads the edit into
    /// the same record, and the link stays the same.
    #[tokio::test]
    async fn a_failed_link_update_is_owed_until_the_edit_lands() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let a = edit(bundle, 60);
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            edit_fingerprint(&a),
        );
        assert!(!link_behind_edit(bundle));
        let b = edit(bundle, 180);
        let b_bytes = std::fs::read(&b).unwrap();
        let ops = FakeShare::new();
        ops.release.notify_one();
        *ops.fail.lock().unwrap() = Some(1);
        let slot = UploadSlot::new();

        let result = update_link_turn(&slot, bundle, &original, &ops).await;

        assert!(result.is_err(), "{result:?}");
        assert_eq!(saved(bundle).content_hash, None);
        assert_eq!(saved(bundle).link, "https://cap.link/saved");
        assert_eq!(
            slot.pending().as_ref().map(|pending| pending.id.as_str()),
            Some("saved")
        );
        assert!(link_behind_edit(bundle));

        *ops.fail.lock().unwrap() = None;
        let result = update_link_turn(&slot, bundle, &original, &ops).await;

        assert_eq!(result, Ok(LinkUpdate::Updated));
        let uploads = ops.uploads.lock().unwrap().clone();
        assert_eq!(
            uploads,
            vec![
                (sha(&b_bytes), Some("saved".into())),
                (sha(&b_bytes), Some("saved".into())),
            ]
        );
        let record = saved(bundle);
        assert_eq!(record.id, "saved");
        assert_eq!(record.link, "https://cap.link/saved");
        assert_eq!(record.content_hash, edit_fingerprint(&b));
        assert_eq!(*slot.pending(), None);
        assert!(!link_behind_edit(bundle));
        assert_eq!(*ops.replaced.lock().unwrap(), vec!["saved".to_string()]);
    }

    /// A link the editor's own Share made (its own kind of fingerprint) is
    /// not owed the older Done edit at launch.
    #[test]
    fn an_editor_share_is_not_taken_for_an_unfinished_update() {
        let (dir, _) = capture();
        let bundle = dir.path();
        let a = edit(bundle, 60);
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            edit_fingerprint(&a),
        );
        assert!(!link_behind_edit(bundle));
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            Some("editor-share-hash".into()),
        );
        assert!(!link_behind_edit(bundle));
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            None,
        );
        assert!(link_behind_edit(bundle));
    }

    /// The shared screenshot was deleted on the web: a link update does not
    /// make its record again. The capture forgets the link, so nothing is
    /// owed at launch, while a Get link still makes a new one.
    #[tokio::test]
    async fn a_link_update_never_brings_back_a_deleted_record() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let a = edit(bundle, 60);
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            edit_fingerprint(&a),
        );
        edit(bundle, 180);
        let ops = FakeShare::new();
        *ops.gone.lock().unwrap() = true;
        let slot = UploadSlot::new();

        let result = update_link_turn(&slot, bundle, &original, &ops).await;

        assert_eq!(result, Ok(LinkUpdate::Gone));
        assert!(ops.uploads.lock().unwrap().is_empty());
        assert!(
            RecordingMeta::load_for_project(bundle)
                .unwrap()
                .sharing
                .is_none()
        );
        assert_eq!(*slot.pending(), None);
        assert!(!link_behind_edit(bundle));

        // A second update queued behind the first (it saw the record before
        // the first forgot it) uploads nothing either.
        let result = share_turn_as(&slot, bundle, &original, &ops, false).await;
        assert_eq!(result, Ok(Shared::NoLink));
        assert!(ops.uploads.lock().unwrap().is_empty());

        ops.release.notify_one();
        let result = share_turn(&slot, bundle, &original, &ops).await;
        assert_eq!(returned_link(&result), "https://cap.link/shot1");
        // A brand new record replaced nothing, so no CDN copy is refreshed.
        assert!(ops.replaced.lock().unwrap().is_empty());
    }

    /// Done on a capture that was never shared uploads nothing.
    #[tokio::test]
    async fn a_link_update_leaves_an_unshared_capture_alone() {
        let (dir, original) = capture();
        let bundle = dir.path();
        edit(bundle, 90);
        let ops = FakeShare::new();
        let slot = UploadSlot::new();

        let result = update_link_turn(&slot, bundle, &original, &ops).await;

        assert_eq!(result, Ok(LinkUpdate::NoLink));
        assert!(ops.uploads.lock().unwrap().is_empty());
        assert!(
            RecordingMeta::load_for_project(bundle)
                .unwrap()
                .sharing
                .is_none()
        );
        assert!(!link_behind_edit(bundle));
    }

    /// A Get link is uploading when a link update queues behind it: the Get
    /// link still hands out its link, and the update finds it current and
    /// uploads nothing more.
    #[tokio::test]
    async fn a_link_update_never_makes_a_get_link_step_aside() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let a = edit(bundle, 60);
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            edit_fingerprint(&a),
        );
        let b = edit(bundle, 120);
        let ops = FakeShare::new();
        let slot = UploadSlot::new();

        let get_link = share_turn(&slot, bundle, &original, &ops);
        let update = async {
            ops.started.notified().await;
            let update = update_link_turn(&slot, bundle, &original, &ops);
            let release = async {
                tokio::task::yield_now().await;
                ops.release.notify_one();
            };
            tokio::join!(update, release).0
        };
        let (get_link, update) = tokio::join!(get_link, update);

        assert_eq!(returned_link(&get_link), "https://cap.link/saved");
        assert_eq!(update, Ok(LinkUpdate::Updated));
        assert_eq!(ops.uploads.lock().unwrap().len(), 1);
        assert_eq!(saved(bundle).content_hash, edit_fingerprint(&b));
    }

    /// The image editor's Get link used to save a link with a hash of its
    /// project config. That link never stands for an edit: the edit goes up
    /// into the same record, and the link is saved with the edit's own
    /// fingerprint.
    #[tokio::test]
    async fn a_link_the_editor_saved_from_its_config_is_not_reused_for_an_edit() {
        let (dir, _) = capture();
        let bundle = dir.path();
        crate::recordings_overlay::save_share_link(
            bundle,
            "editor".into(),
            "https://cap.link/editor".into(),
            Some(format!("sha256:{}", "0".repeat(64))),
        );
        let edited = edit(bundle, 90);
        let ops = FakeShare::new();
        ops.release.notify_one();

        let result = share_turn(&UploadSlot::new(), bundle, &edited, &ops).await;

        let uploads = ops.uploads.lock().unwrap().clone();
        assert_eq!(
            uploads,
            vec![(sha(&std::fs::read(&edited).unwrap()), Some("editor".into()))]
        );
        assert_eq!(saved(bundle).content_hash, edit_fingerprint(&edited));
        assert_eq!(returned_link(&result), "https://cap.link/editor");
    }

    /// What the editor's Get link hands over as the image the capture shows:
    /// the capture itself until an edit is written, then that edit, into
    /// the same record.
    #[tokio::test]
    async fn the_editor_shares_the_image_the_bundle_shows() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let ops = FakeShare::new();
        ops.release.notify_one();
        let slot = UploadSlot::new();

        let shown = crate::screenshot_canvas::output::display_image(bundle).unwrap();
        assert_eq!(shown, original);
        let first = share_turn(&slot, bundle, &shown, &ops).await;

        let edited = edit(bundle, 30);
        let shown = crate::screenshot_canvas::output::display_image(bundle).unwrap();
        assert_eq!(shown, edited);
        let second = share_turn(&slot, bundle, &shown, &ops).await;

        let uploads = ops.uploads.lock().unwrap().clone();
        assert_eq!(
            uploads,
            vec![
                (sha(&std::fs::read(&original).unwrap()), None),
                (sha(&std::fs::read(&edited).unwrap()), Some("shot1".into())),
            ]
        );
        assert_eq!(returned_link(&first), "https://cap.link/shot1");
        assert_eq!(returned_link(&second), returned_link(&first));
        assert_eq!(saved(bundle).content_hash, edit_fingerprint(&edited));
    }

    /// A pin's upload of the capture starts, the capture is redacted and
    /// Done, then the card's Get link comes while the pin's upload is still
    /// running and finishes last. The pin steps aside, the card uploads the
    /// edit after it, and the saved record and the link handed out show the
    /// edit.
    #[tokio::test]
    async fn a_stale_upload_finishing_last_never_ends_up_behind_the_link() {
        let (dir, original) = capture();
        let bundle = dir.path();
        let ops = FakeShare::new();
        let slot = UploadSlot::new();

        let pin = share_turn(&slot, bundle, &original, &ops);
        let card = async {
            ops.started.notified().await;
            let edited = edit(bundle, 200);
            share_turn(&slot, bundle, &edited, &ops).await
        };
        let release = async {
            while slot.latest.load(std::sync::atomic::Ordering::SeqCst) < 2 {
                tokio::task::yield_now().await;
            }
            ops.release.notify_one();
        };
        let (pin, card, ()) = tokio::join!(pin, card, release);

        assert_eq!(pin, Ok(Shared::Superseded));
        let edited = crate::screenshot_canvas::output::edited_path(bundle);
        let uploads = ops.uploads.lock().unwrap().clone();
        assert_eq!(uploads.len(), 2, "{uploads:?}");
        assert_eq!(uploads[0].0, sha(&std::fs::read(&original).unwrap()));
        assert_eq!(uploads[1].0, sha(&std::fs::read(&edited).unwrap()), "the edit lands last");
        let record = saved(bundle);
        assert_eq!(returned_link(&card), record.link);
        assert_eq!(record.content_hash, edit_fingerprint(&edited));
    }

    /// A capture with a saved link: the card's upload of edit B into that
    /// record starts, the capture is redacted again (C) and Done, and a pin's
    /// Get link comes while B's upload is still running. The two never upload
    /// at once, the older one steps aside, and the last upload into the
    /// saved record, its fingerprint and the link handed out are all C.
    #[tokio::test]
    async fn an_older_upload_into_a_saved_record_never_lands_after_the_redaction() {
        let (dir, _) = capture();
        let bundle = dir.path();
        let a = edit(bundle, 60);
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            edit_fingerprint(&a),
        );
        let b = edit(bundle, 120);
        let b_bytes = std::fs::read(&b).unwrap();
        let ops = FakeShare::new();
        let slot = UploadSlot::new();

        let card = share_turn(&slot, bundle, &b, &ops);
        let pin = async {
            ops.started.notified().await;
            let c = edit(bundle, 240);
            share_turn(&slot, bundle, &c, &ops).await
        };
        let release = async {
            while slot.latest.load(std::sync::atomic::Ordering::SeqCst) < 2 {
                tokio::task::yield_now().await;
            }
            ops.release.notify_one();
        };
        let (card, pin, ()) = tokio::join!(card, pin, release);

        let c_bytes = std::fs::read(crate::screenshot_canvas::output::edited_path(bundle)).unwrap();
        assert_eq!(card, Ok(Shared::Superseded));
        assert_eq!(returned_link(&pin), "https://cap.link/saved");
        let uploads = ops.uploads.lock().unwrap().clone();
        assert_eq!(
            uploads,
            vec![
                (sha(&b_bytes), Some("saved".into())),
                (sha(&c_bytes), Some("saved".into())),
            ],
            "one record, the redaction last"
        );
        let record = saved(bundle);
        assert_eq!(record.id, "saved");
        assert_eq!(
            record.content_hash,
            edit_fingerprint(&crate::screenshot_canvas::output::edited_path(bundle))
        );
        assert_eq!(*slot.pending(), None);
    }

    /// The capture is edited again while its upload runs: nothing is saved
    /// or handed out until the new edit is uploaded into the same record.
    #[tokio::test]
    async fn an_edit_during_the_upload_is_uploaded_before_the_link_is_handed_out() {
        let (dir, _) = capture();
        let bundle = dir.path();
        let first = edit(bundle, 100);
        let ops = FakeShare::new();
        let slot = UploadSlot::new();

        let request = share_turn(&slot, bundle, &first, &ops);
        let redo = async {
            ops.started.notified().await;
            edit(bundle, 220);
            ops.release.notify_one();
        };
        let (result, ()) = tokio::join!(request, redo);

        let edited = crate::screenshot_canvas::output::edited_path(bundle);
        let uploads = ops.uploads.lock().unwrap().clone();
        assert_eq!(uploads.len(), 2, "{uploads:?}");
        assert_eq!(uploads[1].0, sha(&std::fs::read(&edited).unwrap()));
        assert_eq!(uploads[1].1.as_deref(), Some("shot1"), "into the same record");
        let record = saved(bundle);
        assert_eq!(record.id, "shot1");
        assert_eq!(record.content_hash, edit_fingerprint(&edited));
        assert_eq!(returned_link(&result), "https://cap.link/shot1");
    }

    /// Edit A has a saved link; edit B goes up into its record, and A is
    /// restored while it does. The record now holds B, so A's saved link is
    /// not trusted: A goes up into the record again before the link is
    /// handed out.
    #[tokio::test]
    async fn a_saved_link_is_not_trusted_after_its_record_was_overwritten() {
        let (dir, _) = capture();
        let bundle = dir.path();
        let a = edit(bundle, 60);
        let a_bytes = std::fs::read(&a).unwrap();
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            edit_fingerprint(&a),
        );
        let b = edit(bundle, 180);
        let ops = FakeShare::new();
        let slot = UploadSlot::new();

        let request = share_turn(&slot, bundle, &b, &ops);
        let restore = async {
            ops.started.notified().await;
            std::fs::write(&a, &a_bytes).unwrap();
            ops.release.notify_one();
        };
        let (result, ()) = tokio::join!(request, restore);

        let uploads = ops.uploads.lock().unwrap().clone();
        assert_eq!(uploads.len(), 2, "{uploads:?}");
        assert_eq!(uploads[0].1.as_deref(), Some("saved"));
        assert_eq!(uploads[1], (sha(&a_bytes), Some("saved".into())), "A goes up again");
        let record = saved(bundle);
        assert_eq!(record.id, "saved");
        assert_eq!(record.content_hash, edit_fingerprint(&a));
        assert_eq!(returned_link(&result), "https://cap.link/saved");
    }

    /// Edit A has a saved link; edit B goes up into its record, A is restored
    /// while it does, and the upload of A that should put the record right
    /// fails. The record holds B, so A's link must not be handed out: not by
    /// this request, and not by the next, which uploads A into the record
    /// again before giving out the link.
    #[tokio::test]
    async fn a_failed_retry_leaves_the_record_untrusted() {
        let (dir, _) = capture();
        let bundle = dir.path();
        let a = edit(bundle, 60);
        let a_bytes = std::fs::read(&a).unwrap();
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            edit_fingerprint(&a),
        );
        let b = edit(bundle, 180);
        let ops = FakeShare::new();
        *ops.fail.lock().unwrap() = Some(2);
        let slot = UploadSlot::new();

        let request = share_turn(&slot, bundle, &b, &ops);
        let restore = async {
            ops.started.notified().await;
            std::fs::write(&a, &a_bytes).unwrap();
            ops.release.notify_one();
        };
        let (result, ()) = tokio::join!(request, restore);

        assert!(result.is_err(), "{result:?}");
        // The saved link no longer counts as showing A, and the record is
        // still due an upload.
        assert_eq!(saved(bundle).content_hash, None);
        let source = share_source(bundle, &a);
        assert_eq!(source.link, None);
        assert_eq!(source.video_id.as_deref(), Some("saved"));
        assert_eq!(
            slot.pending().as_ref().map(|pending| pending.id.as_str()),
            Some("saved")
        );

        // The next Get link puts A back into the record before the link goes out.
        *ops.fail.lock().unwrap() = None;
        let result = share_turn(&slot, bundle, &a, &ops).await;
        let uploads = ops.uploads.lock().unwrap().clone();
        assert_eq!(uploads.len(), 3, "{uploads:?}");
        assert_eq!(uploads[2], (sha(&a_bytes), Some("saved".into())));
        assert_eq!(saved(bundle).content_hash, edit_fingerprint(&a));
        assert_eq!(*slot.pending(), None);
        assert_eq!(returned_link(&result), "https://cap.link/saved");
    }

    /// The saved record cannot be marked untrusted: nothing is uploaded into
    /// it, so the image behind its trusted link never changes.
    #[tokio::test]
    async fn an_unmarkable_record_is_never_uploaded_into() {
        let (dir, _) = capture();
        let bundle = dir.path();
        let a = edit(bundle, 60);
        crate::recordings_overlay::save_share_link(
            bundle,
            "saved".into(),
            "https://cap.link/saved".into(),
            edit_fingerprint(&a),
        );
        let b = edit(bundle, 180);
        let ops = FakeShare::new();
        *ops.distrust_fails.lock().unwrap() = true;
        let slot = UploadSlot::new();

        let result = share_turn(&slot, bundle, &b, &ops).await;

        assert!(result.is_err(), "{result:?}");
        assert!(ops.uploads.lock().unwrap().is_empty());
        assert_eq!(
            slot.pending().as_ref().map(|pending| pending.id.as_str()),
            Some("saved")
        );
    }

    /// An upload goes stale (the edit changed) and a newer request takes
    /// over: the newer one uploads into the record the first one made, so
    /// the capture never gets a second cloud record.
    #[tokio::test]
    async fn a_takeover_reuses_the_record_the_stale_upload_made() {
        let (dir, _) = capture();
        let bundle = dir.path();
        let first = edit(bundle, 90);
        let ops = FakeShare::new();
        let slot = UploadSlot::new();

        let older = share_turn(&slot, bundle, &first, &ops);
        let newer = async {
            ops.started.notified().await;
            let second = edit(bundle, 240);
            share_turn(&slot, bundle, &second, &ops).await
        };
        let release = async {
            while slot.latest.load(std::sync::atomic::Ordering::SeqCst) < 2 {
                tokio::task::yield_now().await;
            }
            ops.release.notify_one();
        };
        let (older, newer, ()) = tokio::join!(older, newer, release);

        assert_eq!(older, Ok(Shared::Superseded));
        let uploads = ops.uploads.lock().unwrap().clone();
        assert_eq!(uploads.len(), 2, "{uploads:?}");
        assert_eq!(uploads[1].1.as_deref(), Some("shot1"), "into the first upload's record");
        let record = saved(bundle);
        assert_eq!(record.id, "shot1");
        assert_eq!(returned_link(&newer), "https://cap.link/shot1");
        assert_eq!(
            record.content_hash,
            edit_fingerprint(&crate::screenshot_canvas::output::edited_path(bundle))
        );
    }
}
