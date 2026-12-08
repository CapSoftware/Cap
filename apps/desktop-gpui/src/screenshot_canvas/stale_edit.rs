//! The edited image a capture keeps (`edited.png`) is what cards, history,
//! pins, drags, copies, saves and links hand out. One written before
//! redactions followed the text under them is drawn again from the project
//! before any of those use it. Edits written from now on carry a marker.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime};

use cap_gpui_kernels::image_meta;
use cap_project::{AnnotationType, ProjectConfiguration};
use gpui::App;

use crate::i18n::tr;

const KEYWORD: &str = "Cap render";
/// Raised when redactions draw differently, so edits made before are drawn
/// again: 3 keeps a pixelate block's colour.
const VERSION: &str = "3";
const REDRAWN: &str = "Cap redrawn";
const DRAWN_FROM: &str = "Cap project";

pub fn mark(png: Vec<u8>) -> Vec<u8> {
    image_meta::with_text(png, KEYWORD, VERSION)
}

pub fn mark_redrawn(png: Vec<u8>) -> Vec<u8> {
    image_meta::with_text(mark(png), REDRAWN, "1")
}

/// An edit without one (written before it was recorded) counts as drawn
/// from another project.
pub fn with_project(png: Vec<u8>, drawn_from: Option<&str>) -> Vec<u8> {
    match drawn_from {
        Some(digest) => image_meta::with_text(png, DRAWN_FROM, digest),
        None => png,
    }
}

/// The marker sits right after IHDR, so the file's head is enough.
fn head_text(edited: &Path, keyword: &str) -> Option<String> {
    use std::io::Read as _;
    let mut head = Vec::new();
    std::fs::File::open(edited)
        .and_then(|file| file.take(1 << 16).read_to_end(&mut head))
        .ok()?;
    image_meta::read_text(&head, keyword)
}

fn marked(edited: &Path) -> bool {
    head_text(edited, KEYWORD).as_deref() == Some(VERSION)
}

/// Written by a build that marks its edits, this one or an earlier one.
fn marked_by_any_version(edited: &Path) -> bool {
    head_text(edited, KEYWORD).is_some()
}

/// A marked edit drawn from another project than the one there now (changed
/// with no edit written after it), while the project hides something.
fn drawn_from_another_project(bundle: &Path, edited: &Path, project: Option<SystemTime>) -> bool {
    project.is_some()
        && head_text(edited, DRAWN_FROM) != super::output::project_digest(bundle)
        && hides_anything(bundle, false) != Some(false)
}

/// The edit is stale only because an earlier version marked it: its project
/// reads and covers a redaction, so it can be drawn again. These are drawn
/// again when handed out or shown, not all at once by the launch pass.
fn older_version_only(bundle: &Path) -> bool {
    let edited = super::output::edited_path(bundle);
    let project = std::fs::metadata(bundle.join("project-config.json"))
        .and_then(|meta| meta.modified())
        .ok();
    marked_by_any_version(&edited)
        && !marked(&edited)
        && !drawn_from_another_project(bundle, &edited, project)
}

/// The edit was drawn again from its project at launch or on first use,
/// not made by a person: a link saved before it is not updated by itself.
pub fn drawn_again(edited: &Path) -> bool {
    head_text(edited, REDRAWN).is_some()
}

/// Whether the project covers anything with a redaction; `None` when the
/// project cannot be read, which counts as yes: an edit that may hide
/// something is never handed out on a guess.
fn has_redaction(bundle: &Path) -> Option<bool> {
    hides_anything(bundle, true)
}

/// [`has_redaction`], and with no edit drawn yet (`drawn` false) any mask,
/// Black Out included: the capture itself shows what every mask covers.
fn hides_anything(bundle: &Path, drawn: bool) -> Option<bool> {
    let config = ProjectConfiguration::load(bundle).ok()?;
    Some(config.annotations.iter().any(|annotation| {
        annotation.annotation_type == AnnotationType::Mask
            && (!drawn || crate::screenshot_tools::kernel_redaction(annotation).is_some())
    }))
}

/// The project could not be read once (its loader kept a copy aside): what
/// it held is gone, so a project read since says nothing about the edit.
fn lost_project(bundle: &Path) -> bool {
    std::fs::read_dir(bundle).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("project-config.json.unreadable-")
        })
    })
}

/// The project did not read, or was read again after it was lost and no edit
/// has been saved since: what it held is not on screen.
pub fn project_lost(bundle: &Path, loaded: &std::io::Result<ProjectConfiguration>) -> bool {
    loaded
        .as_ref()
        .is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound)
        || (lost_project(bundle) && !marked_by_any_version(&super::output::edited_path(bundle)))
}

/// The capture's edit, when it can be handed out and covers a redaction of
/// any style (Black Out too) or a project that was lost.
pub fn redacted_edit(bundle: &Path) -> Option<PathBuf> {
    let edited = super::output::edited_image(bundle)?;
    if is_stale(bundle) {
        return None;
    }
    let masked = lost_project(bundle)
        || ProjectConfiguration::load(bundle).map_or(true, |config| {
            config
                .annotations
                .iter()
                .any(|annotation| annotation.annotation_type == AnnotationType::Mask)
        });
    masked.then_some(edited)
}

/// The edit's and the project's modification times.
type Seen = (Option<SystemTime>, Option<SystemTime>);

fn seen() -> &'static Mutex<HashMap<PathBuf, (Seen, bool)>> {
    static SEEN: OnceLock<Mutex<HashMap<PathBuf, (Seen, bool)>>> = OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// The capture's edit predates the marker and covers a redaction (or its
/// project was lost), so handing it out would hand out a redaction drawn the
/// old way; or no edit was drawn yet while the project hides something (or
/// cannot be read), so the capture itself would be handed out. Remembered per
/// edit and project modification time: history asks while it draws.
pub fn is_stale(bundle: &Path) -> bool {
    let edited = super::output::edited_path(bundle);
    let modified = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    };
    let key = (
        modified(&edited),
        modified(&bundle.join("project-config.json")),
    );
    if let Some((at, stale)) = seen()
        .lock()
        .ok()
        .and_then(|seen| seen.get(&edited).copied())
        && at == key
    {
        return stale;
    }
    let stale = match key {
        (Some(_), _) if !marked_by_any_version(&edited) => {
            lost_project(bundle) || has_redaction(bundle) != Some(false)
        }
        // An earlier version's edit is drawn again only where that can be
        // done: its project reads and covers a redaction. Otherwise it is
        // judged like a current one, so a good edit saved after a project
        // was recovered is still handed out.
        (Some(_), project) => {
            drawn_from_another_project(bundle, &edited, project)
                || (!marked(&edited) && has_redaction(bundle) == Some(true))
        }
        (None, project) => {
            lost_project(bundle)
                || (project.is_some() && hides_anything(bundle, false) != Some(false))
        }
    };
    if let Ok(mut seen) = seen().lock() {
        seen.insert(edited, (key, stale));
    }
    stale
}

/// Draws a stale edit again from the project and writes it in place, marked.
/// `Ok(false)` when there was nothing to do. Runs on the Tokio runtime.
pub async fn refresh(bundle: PathBuf) -> Result<bool, String> {
    static BUSY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    // One redraw per capture at a time; a second asker waits for the first.
    loop {
        {
            let mut busy = BUSY.lock().map_err(|error| error.to_string())?;
            if !busy.contains(&bundle) {
                busy.push(bundle.clone());
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let result = redraw(&bundle).await;
    let record = bundle.clone();
    let failure = result.is_err();
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(mut failed) = failed().lock() {
            if failure {
                failed.insert(record.clone(), sources(&record));
            } else {
                failed.remove(&record);
            }
        }
    })
    .await;
    if let Ok(mut busy) = BUSY.lock() {
        busy.retain(|other| *other != bundle);
    }
    result
}

/// What a redraw is drawn from: the edit, the project and the canvas edit,
/// by modification time. A redraw whose sources changed while it rendered
/// (the editor saved, the capture was turned) is dropped, not written over
/// the newer result.
fn sources(bundle: &Path) -> [Option<SystemTime>; 3] {
    [
        super::output::edited_path(bundle),
        bundle.join("project-config.json"),
        super::model::CanvasEdit::path(bundle),
    ]
    .map(|path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    })
}

async fn redraw(bundle: &Path) -> Result<bool, String> {
    let check = bundle.to_path_buf();
    let before = tokio::task::spawn_blocking(move || {
        is_stale(&check).then(|| (sources(&check), super::output::project_digest(&check)))
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some((before, drawn_from)) = before else {
        return Ok(false);
    };
    // Drawn only from a project that reads: without it the render would be
    // the capture itself, redactions and all left out.
    let readable = bundle.to_path_buf();
    if tokio::task::spawn_blocking(move || hides_anything(&readable, false))
        .await
        .map_err(|error| error.to_string())?
        != Some(true)
    {
        return Err("The capture's project cannot be read".into());
    }
    let started = Instant::now();
    let image = crate::screenshot_output::render_bundle_unedited(bundle.to_path_buf()).await?;
    let target = bundle.to_path_buf();
    let written = tokio::task::spawn_blocking(move || {
        // A turn writes the edit under this hold; the redraw waits for it.
        let _held = super::turn::hold(&target);
        if sources(&target) != before {
            return Ok(false);
        }
        super::output::write_redrawn_edit_from(&image, &target, drawn_from.as_deref()).map(|_| true)
    })
    .await
    .map_err(|error| error.to_string())??;
    if !written {
        return Ok(false);
    }
    // Thumbnails and drag copies made from the older edit go with it.
    let edited = super::output::edited_path(bundle);
    let gone = bundle.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        crate::library::drop_cached_thumbnails(&edited);
        crate::capture_history::drop_drag_copies(&gone);
    })
    .await;
    tracing::info!(
        bundle = %bundle.display(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "older edit drawn again"
    );
    Ok(true)
}

/// Redraws `bundle`'s edit first if it is stale, from a task on the main
/// thread's executor. An error means the edit is still stale and must not be
/// handed out; the person is told why.
pub async fn ensure(bundle: &Path, cx: &mut gpui::AsyncApp) -> Result<(), String> {
    // An open editor saves a change a moment after it is made: it writes
    // what it shows first.
    if in_editor(bundle)
        && let Err(error) = crate::screenshot_card::take_open_edits(bundle, cx).await
    {
        refused(bundle, &error);
        return Err(error);
    }
    let check = bundle.to_path_buf();
    if !cx
        .background_executor()
        .spawn(async move { is_stale(&check) })
        .await
    {
        return Ok(());
    }
    let bundle = bundle.to_path_buf();
    match gpui_tokio::Tokio::spawn(cx, refresh(bundle.clone())).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => tracing::warn!(%error, "could not draw an older edit again"),
        Err(error) => tracing::warn!(%error, "the redraw task failed"),
    }
    let check = bundle.clone();
    if cx
        .background_executor()
        .spawn(async move { is_stale(&check) })
        .await
    {
        let error = "The screenshot's redactions could not be drawn again";
        refused(&bundle, error);
        return Err(error.into());
    }
    Ok(())
}

/// Runs `then` once `bundle`'s edit can be handed out: at once, or after it
/// is drawn again. When that fails, nothing runs and the person is told.
pub fn when_ready(bundle: &Path, cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    if !is_stale(bundle) && !in_editor(bundle) {
        then(cx);
        return;
    }
    let bundle = bundle.to_path_buf();
    cx.spawn(async move |cx| {
        if ensure(&bundle, cx).await.is_ok() {
            let _ = cx.update(then);
        }
    })
    .detach();
}

/// Captures an editor has open. It writes their edit itself (on Done, on
/// close, or when a hand-out asks it to first), so the background pass
/// leaves them alone meanwhile.
fn in_editors() -> &'static Mutex<std::collections::HashSet<PathBuf>> {
    static OPEN: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();
    OPEN.get_or_init(Default::default)
}

fn editor_key(bundle: &Path) -> PathBuf {
    std::fs::canonicalize(bundle).unwrap_or_else(|_| bundle.to_path_buf())
}

pub fn editor_open(bundle: &Path, open: bool) {
    let key = editor_key(bundle);
    if let Ok(mut editors) = in_editors().lock() {
        if open {
            editors.insert(key);
        } else {
            editors.remove(&key);
        }
    }
}

fn in_editor(bundle: &Path) -> bool {
    let Ok(editors) = in_editors().lock() else {
        return false;
    };
    !editors.is_empty() && editors.contains(&editor_key(bundle))
}

type Job = (PathBuf, bool);

fn queue() -> &'static OnceLock<tokio::sync::mpsc::UnboundedSender<Job>> {
    static QUEUE: OnceLock<tokio::sync::mpsc::UnboundedSender<Job>> = OnceLock::new();
    &QUEUE
}

fn refusals() -> &'static OnceLock<tokio::sync::mpsc::UnboundedSender<PathBuf>> {
    static REFUSALS: OnceLock<tokio::sync::mpsc::UnboundedSender<PathBuf>> = OnceLock::new();
    &REFUSALS
}

/// Captures queued for the worker, so a list drawn every frame queues each
/// once.
fn pending() -> &'static Mutex<std::collections::HashSet<Job>> {
    static PENDING: OnceLock<Mutex<std::collections::HashSet<Job>>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

/// Captures whose redraw failed, with what it was drawn from then: drawing
/// them again waits for one of those to change or for a person to ask.
fn failed() -> &'static Mutex<HashMap<PathBuf, [Option<SystemTime>; 3]>> {
    static FAILED: OnceLock<Mutex<HashMap<PathBuf, [Option<SystemTime>; 3]>>> = OnceLock::new();
    FAILED.get_or_init(Default::default)
}

fn send(job: Job) {
    if !job.1 && in_editor(&job.0) {
        return;
    }
    let Some(queue) = queue().get() else {
        return;
    };
    if pending()
        .lock()
        .is_ok_and(|mut pending| pending.insert(job.clone()))
    {
        let _ = queue.send(job);
    }
}

/// Asks the background worker to redraw `bundle`'s edit; for callers that
/// draw from it and show nothing meanwhile.
pub fn request(bundle: &Path) {
    send((bundle.to_path_buf(), false));
}

/// [`request`] for a hand-out the person asked for that cannot wait (a drag):
/// if the redraw fails, they are told why nothing went out.
pub fn asked(bundle: &Path) {
    send((bundle.to_path_buf(), true));
}

/// Tells the person a hand-out of `bundle` was refused because its edit
/// could not be drawn again. Any thread; shown once per capture at a time.
pub fn refused(bundle: &Path, error: &str) {
    tracing::warn!(bundle = %bundle.display(), %error, "an older edit was not handed out");
    if let Some(refusals) = refusals().get() {
        let _ = refusals.send(bundle.to_path_buf());
    }
}

/// Starts the worker and queues every saved capture whose edit is stale,
/// except those only marked by an earlier version.
pub fn init(cx: &mut App) {
    let (queued, mut receive) = tokio::sync::mpsc::unbounded_channel::<Job>();
    if queue().set(queued).is_err() {
        return;
    }
    let (refused_send, mut refused_receive) = tokio::sync::mpsc::unbounded_channel::<PathBuf>();
    let _ = refusals().set(refused_send);
    let (drawn_send, mut drawn_receive) = tokio::sync::mpsc::unbounded_channel::<()>();
    gpui_tokio::Tokio::spawn(cx, async move {
        let root = crate::library::screenshots_dir();
        let found = tokio::task::spawn_blocking(move || {
            std::fs::read_dir(&root)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|bundle| is_stale(bundle) && !older_version_only(bundle))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        if !found.is_empty() {
            tracing::info!(count = found.len(), "older edits to draw again");
        }
        for bundle in found {
            send((bundle, false));
        }
        while let Some((bundle, asked)) = receive.recv().await {
            if let Ok(mut pending) = pending().lock() {
                pending.remove(&(bundle.clone(), asked));
            }
            if !asked {
                let check = bundle.clone();
                let same = tokio::task::spawn_blocking(move || {
                    failed()
                        .lock()
                        .ok()
                        .and_then(|failed| failed.get(&check).copied())
                        .is_some_and(|at| at == sources(&check))
                })
                .await
                .unwrap_or(false);
                if same {
                    continue;
                }
            }
            match refresh(bundle.clone()).await {
                Ok(true) => {
                    let _ = drawn_send.send(());
                }
                Ok(false) => {}
                Err(error) if asked => refused(&bundle, &error),
                Err(error) => {
                    tracing::warn!(bundle = %bundle.display(), %error, "could not draw an older edit again")
                }
            }
        }
    })
    .detach();
    // Lists drawn while an edit was stale left its thumbnail out: they load
    // again once it is drawn, once per batch (the launch pass draws many).
    cx.spawn(async move |cx| {
        while drawn_receive.recv().await.is_some() {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(250))
                .await;
            while drawn_receive.try_recv().is_ok() {}
            let _ = cx.update(|cx| {
                if let Some(meetings) = crate::meetings::Meetings::try_global(cx) {
                    meetings.update(cx, |_, cx| {
                        cx.emit(crate::meetings::MeetingEvent::LibraryChanged)
                    });
                }
            });
        }
    })
    .detach();
    cx.spawn(async move |_| {
        let mut told: HashMap<PathBuf, Instant> = HashMap::new();
        while let Some(bundle) = refused_receive.recv().await {
            // One hand-out can be refused on more than one path at once.
            if told
                .get(&bundle)
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(2))
            {
                continue;
            }
            // A modal alert re-enters gpui, so it runs outside any update.
            crate::platform::alert_dialog(
                tr::screenshot_canvas::redraw::failed_title(),
                tr::screenshot_canvas::redraw::failed(),
            );
            told.insert(bundle, Instant::now());
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle_with(dir: &Path, redaction: Option<cap_project::RedactStyle>, mark_it: bool) {
        let mut config = crate::screenshot_output::capture_config();
        if let Some(style) = redaction {
            config.annotations.push(cap_project::Annotation {
                id: "mask".into(),
                annotation_type: AnnotationType::Mask,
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
                    redact_style: Some(style),
                    ..Default::default()
                }),
            });
        }
        config.write(dir).unwrap();
        let rgb = vec![200u8; 4 * 4 * 3];
        let png =
            cap_gpui_kernels::png::encode(&rgb, 4, 4, image::ExtendedColorType::Rgb8).unwrap();
        let png = if mark_it {
            with_project(
                mark(png),
                super::super::output::project_digest(dir).as_deref(),
            )
        } else {
            png
        };
        std::fs::write(super::super::output::edited_path(dir), png).unwrap();
    }

    #[test]
    fn only_an_unmarked_edit_over_a_redaction_is_stale() {
        use cap_project::RedactStyle;
        for (redaction, marked, stale) in [
            (Some(RedactStyle::Pixelate), false, true),
            (Some(RedactStyle::SmoothBlur), false, true),
            (Some(RedactStyle::Pixelate), true, false),
            (Some(RedactStyle::BlackOut), false, false),
            (None, false, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            bundle_with(dir.path(), redaction, marked);
            assert_eq!(is_stale(dir.path()), stale, "{redaction:?} {marked}");
        }
        let empty = tempfile::tempdir().unwrap();
        assert!(!is_stale(empty.path()));

        let older = tempfile::tempdir().unwrap();
        bundle_with(older.path(), Some(RedactStyle::Pixelate), false);
        let edited = super::super::output::edited_path(older.path());
        let png = std::fs::read(&edited).unwrap();
        std::fs::write(&edited, image_meta::with_text(png, KEYWORD, "2")).unwrap();
        assert!(
            is_stale(older.path()),
            "an edit marked by an older version is drawn again"
        );
        assert!(
            !older_version_only(older.path()),
            "an edit that does not say what it was drawn from is drawn at launch"
        );

        let current = tempfile::tempdir().unwrap();
        bundle_with(current.path(), Some(RedactStyle::Pixelate), true);
        let edited = super::super::output::edited_path(current.path());
        let png = std::fs::read(&edited).unwrap();
        std::fs::write(&edited, image_meta::with_text(png, KEYWORD, "2")).unwrap();
        assert!(is_stale(current.path()));
        assert!(
            older_version_only(current.path()),
            "drawn from the project there, so it waits for a hand-out"
        );
        let mut changed = ProjectConfiguration::load(current.path()).unwrap();
        changed.annotations[0].x = 1.;
        changed.write(current.path()).unwrap();
        assert!(
            !older_version_only(current.path()),
            "the project changed after the edit"
        );

        let unreadable = tempfile::tempdir().unwrap();
        bundle_with(unreadable.path(), Some(RedactStyle::Pixelate), false);
        std::fs::write(unreadable.path().join("project-config.json"), b"{ not json").unwrap();
        assert!(
            is_stale(unreadable.path()),
            "an unreadable project is never trusted"
        );
        // Written again without its redactions (the editor opens a project
        // that does not read as an empty one): still not trusted.
        std::thread::sleep(std::time::Duration::from_millis(20));
        crate::screenshot_output::capture_config()
            .write(unreadable.path())
            .unwrap();
        assert!(
            is_stale(unreadable.path()),
            "a project read again after it was lost is never trusted"
        );
    }

    /// No edit drawn yet: the capture itself would go out, so a project that
    /// hides anything (Black Out too) or cannot be read waits for one.
    #[test]
    fn with_no_edit_a_project_that_hides_anything_is_stale() {
        use cap_project::RedactStyle;
        let no_edit = |redaction: Option<RedactStyle>| {
            let dir = tempfile::tempdir().unwrap();
            bundle_with(dir.path(), redaction, false);
            std::fs::remove_file(super::super::output::edited_path(dir.path())).unwrap();
            dir
        };
        for (redaction, stale) in [
            (Some(RedactStyle::Pixelate), true),
            (Some(RedactStyle::BlackOut), true),
            (None, false),
        ] {
            let dir = no_edit(redaction);
            assert_eq!(is_stale(dir.path()), stale, "{redaction:?}");
        }
        let unreadable = no_edit(None);
        std::fs::write(unreadable.path().join("project-config.json"), b"{ not json").unwrap();
        assert!(
            is_stale(unreadable.path()),
            "an unreadable project is never trusted"
        );
        let bare = tempfile::tempdir().unwrap();
        assert!(
            !is_stale(bare.path()),
            "a capture with no project hides nothing"
        );
    }

    /// Sets the modification time of the bundle's project and edit to
    /// `step` seconds, so each step below is a new (edit, project) pair to
    /// the cache whatever the file system's time resolution.
    fn at_step(dir: &Path, step: u64) {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + step);
        for path in [
            dir.join("project-config.json"),
            super::super::output::edited_path(dir),
        ] {
            if let Ok(file) = std::fs::File::options().write(true).open(&path) {
                file.set_modified(time).unwrap();
            }
        }
    }

    /// An edit drawn from one project and a project changed since that hides
    /// something (a redaction added with no edit written after it).
    #[test]
    fn an_edit_drawn_before_its_project_changed_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        super::super::output::write_edit(&image, dir.path()).unwrap();
        at_step(dir.path(), 1);
        assert!(!is_stale(dir.path()), "drawn from the project there");

        bundle_with(dir.path(), Some(cap_project::RedactStyle::BlackOut), true);
        at_step(dir.path(), 2);
        assert!(!is_stale(dir.path()), "drawn from the project there");

        let rgb = vec![200u8; 4 * 4 * 3];
        let png =
            cap_gpui_kernels::png::encode(&rgb, 4, 4, image::ExtendedColorType::Rgb8).unwrap();
        std::fs::write(super::super::output::edited_path(dir.path()), mark(png)).unwrap();
        at_step(dir.path(), 3);
        assert!(
            is_stale(dir.path()),
            "an edit that does not say what it was drawn from"
        );

        super::super::output::write_edit(&image, dir.path()).unwrap();
        at_step(dir.path(), 4);
        assert!(!is_stale(dir.path()), "drawn from the project there");

        let mut changed = ProjectConfiguration::load(dir.path()).unwrap();
        changed.annotations[0].x = 1.;
        changed.write(dir.path()).unwrap();
        at_step(dir.path(), 5);
        assert!(is_stale(dir.path()), "the project changed after the edit");

        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        at_step(dir.path(), 6);
        assert!(
            !is_stale(dir.path()),
            "a project that hides nothing needs no new edit"
        );
    }

    /// A hand-out of a capture open in an editor waits for the editor to
    /// write what it shows; with no editor it goes at once.
    #[gpui::test]
    fn a_hand_out_waits_for_an_open_editor(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        let dir = tempfile::tempdir().unwrap();
        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        editor_open(dir.path(), true);
        let ran = Rc::new(Cell::new(false));
        let done = ran.clone();
        cx.update(|cx| when_ready(dir.path(), cx, move |_| done.set(true)));
        assert!(!ran.get(), "not before the editor writes what it shows");
        cx.run_until_parked();
        assert!(ran.get());

        editor_open(dir.path(), false);
        let ran = Rc::new(Cell::new(false));
        let done = ran.clone();
        cx.update(|cx| when_ready(dir.path(), cx, move |_| done.set(true)));
        assert!(ran.get(), "no editor: at once");
    }

    #[test]
    fn only_a_redrawn_edit_says_it_was_drawn_again() {
        let dir = tempfile::tempdir().unwrap();
        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        let edited = super::super::output::write_redrawn_edit(&image, dir.path()).unwrap();
        assert!(drawn_again(&edited) && marked(&edited));
        super::super::output::write_edit(&image, dir.path()).unwrap();
        assert!(!drawn_again(&edited) && marked(&edited));
    }

    #[test]
    fn a_rewritten_edit_is_checked_again() {
        let dir = tempfile::tempdir().unwrap();
        bundle_with(dir.path(), Some(cap_project::RedactStyle::Pixelate), false);
        assert!(is_stale(dir.path()));
        std::thread::sleep(std::time::Duration::from_millis(20));
        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        super::super::output::write_edit(&image, dir.path()).unwrap();
        assert!(!is_stale(dir.path()));
    }

    #[test]
    fn a_lost_project_is_reported_until_a_new_edit_is_written() {
        let load = |dir: &Path| ProjectConfiguration::load(dir);
        let dir = tempfile::tempdir().unwrap();
        bundle_with(dir.path(), Some(cap_project::RedactStyle::Pixelate), false);
        assert!(!project_lost(dir.path(), &load(dir.path())));

        std::fs::write(dir.path().join("project-config.json"), b"{ not json").unwrap();
        assert!(project_lost(dir.path(), &load(dir.path())));

        crate::screenshot_output::capture_config()
            .write(dir.path())
            .unwrap();
        assert!(
            project_lost(dir.path(), &load(dir.path())),
            "read again, but what it held is gone"
        );

        let image = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        super::super::output::write_edit(&image, dir.path()).unwrap();
        assert!(!project_lost(dir.path(), &load(dir.path())));

        // The good edit saved after the recovery, marked by an earlier
        // version: still handed out, and still not reported as lost.
        let edited = super::super::output::edited_path(dir.path());
        let png = std::fs::read(&edited).unwrap();
        std::fs::write(&edited, image_meta::with_text(png, KEYWORD, "2")).unwrap();
        assert!(!project_lost(dir.path(), &load(dir.path())));
        assert!(!is_stale(dir.path()));
        assert_eq!(redacted_edit(dir.path()), Some(edited));

        let missing = tempfile::tempdir().unwrap();
        assert!(!project_lost(missing.path(), &load(missing.path())));

        // No edit at all: the project's redactions were the only ones.
        let unedited = tempfile::tempdir().unwrap();
        std::fs::write(unedited.path().join("project-config.json"), b"{ not json").unwrap();
        assert!(project_lost(unedited.path(), &load(unedited.path())));
        crate::screenshot_output::capture_config()
            .write(unedited.path())
            .unwrap();
        assert!(project_lost(unedited.path(), &load(unedited.path())));
    }
}
